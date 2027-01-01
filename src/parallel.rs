//! Data-race freedom for `parallel for`.
//!
//! The body may freely read outer variables. It may write to them in exactly two ways:
//!   * `xs[i] = ...` where `i` is the loop variable: iterations touch disjoint elements;
//!   * `total += ...` on a numeric variable not otherwise used: a reduction.
//! Everything else is rejected.
use crate::ast::BinOp;
use crate::diag::{Diag, Span};
use crate::hir::*;
use std::collections::BTreeSet;

#[derive(PartialEq, Clone, Copy)]
enum Acc {
    Read,
    Write,
    Move,
    Reduce,
}

struct Access {
    local: LocalId,
    fields: Vec<usize>,
    /// First index projection is exactly the loop variable.
    by_var: bool,
    acc: Acc,
    span: Span,
}

struct Walk {
    var: LocalId,
    first: LocalId,
    out: Vec<Access>,
}

pub fn analyze(locals: &[Local], first: LocalId, mut p: Parallel) -> Result<Parallel, Vec<Diag>> {
    let mut w = Walk { var: p.var, first, out: vec![] };
    w.stmts(&p.body);
    let mut errs: Vec<Diag> = vec![];
    let mut reductions = BTreeSet::new();
    for a in &w.out {
        let n = &locals[a.local].name;
        match a.acc {
            Acc::Read => {}
            Acc::Move => errs.push(
                Diag::error(a.span, format!("cannot move `{n}` inside `parallel for`"))
                    .label("every iteration would take ownership of the same value")
                    .help(format!("use `{n}.clone()`")),
            ),
            Acc::Reduce => {
                if let Some(o) = w.out.iter().find(|o| o.local == a.local && o.acc != Acc::Reduce) {
                    errs.push(
                        Diag::error(o.span, format!("data race on `{n}`")).label("used here")
                            .note(a.span, "while other iterations add to it here")
                            .help("inside `parallel for`, an accumulator may only appear in `+=`"),
                    );
                }
                reductions.insert(a.local);
            }
            Acc::Write if !a.by_var => errs.push(
                Diag::error(a.span, format!("data race: iterations of `parallel for` would all modify `{n}`")).help(format!(
                    "write only to `xs[{v}]` where `{v}` is the loop variable, or accumulate a number with `+=`",
                    v = locals[p.var].name
                )),
            ),
            Acc::Write => {
                for o in w.out.iter().filter(|o| o.local == a.local) {
                    let overlap = o.fields.starts_with(&a.fields) || a.fields.starts_with(&o.fields);
                    if overlap && !(o.by_var && o.fields == a.fields) {
                        errs.push(
                            Diag::error(o.span, format!("data race on `{n}`")).label("may touch another iteration's element")
                                .note(a.span, "written here")
                                .help(format!("a list modified in `parallel for` can only be accessed at `[{}]`", locals[p.var].name)),
                        );
                    }
                }
            }
        }
    }
    if !errs.is_empty() {
        let mut seen = BTreeSet::new();
        errs.retain(|e| seen.insert((e.span, e.msg.clone())));
        return Err(errs);
    }
    let caps: BTreeSet<_> = w.out.iter().map(|a| a.local).filter(|l| !reductions.contains(l)).collect();
    p.captures = caps.into_iter().collect();
    p.reductions = reductions.into_iter().collect();
    Ok(p)
}

impl Walk {
    fn place(&mut self, p: &Place, acc: Acc) {
        for (pr, _) in &p.proj {
            if let Proj::Index(e) = pr {
                self.expr(e);
            }
        }
        match &p.root {
            Root::Temp(e) => self.expr(e),
            Root::Local(l) if *l < self.first => {
                let mut fields = vec![];
                let mut by_var = false;
                for (pr, _) in &p.proj {
                    match pr {
                        Proj::Field(k) => fields.push(*k),
                        Proj::Index(e) => {
                            by_var = matches!(&e.kind, Kind::Copy(q) if q.local() == Some(self.var) && q.proj.is_empty());
                            break;
                        }
                    }
                }
                self.out.push(Access { local: *l, fields, by_var, acc, span: p.span });
            }
            _ => {}
        }
    }
    fn exprs(&mut self, es: &[Expr]) {
        es.iter().for_each(|e| self.expr(e));
    }
    fn parts(&mut self, ps: &[FmtPart]) {
        for p in ps {
            if let FmtPart::Val(e, ..) = p {
                self.expr(e);
            }
        }
    }
    fn expr(&mut self, e: &Expr) {
        match &e.kind {
            Kind::Int(_) | Kind::Float(_) | Kind::Bool(_) | Kind::Byte(_) | Kind::Str(_) => {}
            Kind::Copy(p) | Kind::Borrow(p) => self.place(p, Acc::Read),
            Kind::BorrowMut(p) => self.place(p, Acc::Write),
            Kind::Move(p) => self.place(p, Acc::Move),
            Kind::BorrowTemp(a) | Kind::Not(a) | Kind::Neg(a) => self.expr(a),
            Kind::Bin(_, a, b) | Kind::Logic(_, a, b) | Kind::Repeat(a, b) => {
                self.expr(a);
                self.expr(b);
            }
            Kind::IfElse(a, b, c) => {
                self.expr(a);
                self.expr(b);
                self.expr(c);
            }
            Kind::List(v) | Kind::Struct(_, v) => self.exprs(v),
            Kind::Call { args, .. } | Kind::Builtin { args, .. } => self.exprs(args),
            Kind::Format(ps) => self.parts(ps),
            Kind::Block(b, r) => {
                self.stmts(b);
                self.expr(r);
            }
        }
    }
    fn stmts(&mut self, b: &[Stmt]) {
        for s in b {
            match &s.kind {
                StmtKind::Let(_, e) | StmtKind::Expr(e) | StmtKind::Assert(e) | StmtKind::Return(Some(e)) => self.expr(e),
                StmtKind::Assign(p, e) => {
                    self.expr(e);
                    self.place(p, Acc::Write);
                }
                StmtKind::Aug(p, op, e) => {
                    self.expr(e);
                    let red = *op == BinOp::Add && p.proj.is_empty() && matches!(p.ty(), Ty::Int | Ty::Float);
                    self.place(p, if red { Acc::Reduce } else { Acc::Write });
                }
                StmtKind::Print(ps) => self.parts(ps),
                StmtKind::If(c, a, b) => {
                    self.expr(c);
                    self.stmts(a);
                    self.stmts(b);
                }
                StmtKind::While(c, b) => {
                    self.expr(c);
                    self.stmts(b);
                }
                StmtKind::ForRange { start, end, body, .. } => {
                    self.expr(start);
                    self.expr(end);
                    self.stmts(body);
                }
                StmtKind::ForList { list, is_mut, body, .. } => {
                    self.place(list, if *is_mut { Acc::Write } else { Acc::Read });
                    self.stmts(body);
                }
                StmtKind::Parallel(q) => {
                    self.expr(&q.start);
                    self.expr(&q.end);
                    self.stmts(&q.body);
                }
                StmtKind::Return(None) | StmtKind::Break | StmtKind::Continue => {}
            }
        }
    }
}
