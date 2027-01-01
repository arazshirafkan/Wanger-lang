//! Ownership checking: no use after move, no conflicting access while borrowed.
//!
//! Wanger has no reference types, so a borrow only lasts for one call or one loop. A borrow is a
//! "loan" on a stack; any access that conflicts with an active loan is an error. No lifetimes
//! are needed because a loan cannot outlive the construct that created it.
use crate::diag::{Diag, Span};
use crate::hir::*;
use std::collections::BTreeMap;

#[derive(Clone, PartialEq)]
enum Path {
    Field(usize),
    Index,
}

struct Loan {
    local: LocalId,
    path: Vec<Path>,
    excl: bool,
    span: Span,
}

#[derive(Clone, Copy, PartialEq)]
enum Acc {
    Read,
    Write,
    Move,
}

#[derive(Clone)]
struct State {
    reach: bool,
    moved: BTreeMap<LocalId, Span>,
}

impl State {
    fn join(&mut self, o: &State) {
        if !o.reach {
            return;
        }
        if !self.reach {
            *self = o.clone();
            return;
        }
        for (k, v) in &o.moved {
            self.moved.entry(*k).or_insert(*v);
        }
    }
}

struct Ck<'a> {
    f: &'a Func,
    st: State,
    loans: Vec<Loan>,
    /// (break states, continue states) per loop.
    loops: Vec<(State, State)>,
    errs: BTreeMap<(Span, String), Diag>,
}

pub fn check(f: &Func) -> Vec<Diag> {
    let st = State { reach: true, moved: BTreeMap::new() };
    let mut c = Ck { f, st, loans: vec![], loops: vec![], errs: BTreeMap::new() };
    c.stmts(&f.body);
    c.errs.into_values().collect()
}

fn path(p: &[(Proj, Ty)]) -> Vec<Path> {
    p.iter().map(|(p, _)| if let Proj::Field(k) = p { Path::Field(*k) } else { Path::Index }).collect()
}

/// Two paths are disjoint only if they diverge at a struct field.
fn overlap(a: &[Path], b: &[Path]) -> bool {
    a.iter().zip(b).all(|(x, y)| x == y)
}

impl<'a> Ck<'a> {
    fn report(&mut self, d: Diag) {
        self.errs.entry((d.span, d.msg.clone())).or_insert(d);
    }

    /// Visit a place and perform `acc` on it. `loan` keeps it borrowed afterwards.
    fn place(&mut self, p: &Place, acc: Acc, loan: Option<bool>) {
        let l = match &p.root {
            Root::Temp(e) => {
                self.expr(e);
                for (pr, _) in &p.proj {
                    if let Proj::Index(i) = pr {
                        self.expr(i);
                    }
                }
                return;
            }
            Root::Local(l) => *l,
        };
        for (k, (pr, _)) in p.proj.iter().enumerate() {
            if let Proj::Index(i) = pr {
                // The list pointer is already loaded while the index is evaluated.
                let m = self.loans.len();
                self.loans.push(Loan { local: l, path: path(&p.proj[..k]), excl: false, span: p.span });
                self.expr(i);
                self.loans.truncate(m);
            }
        }
        let name = &self.f.locals[l].name;
        let whole_write = acc == Acc::Write && p.proj.is_empty() && loan.is_none();
        if let (Some(at), false) = (self.st.moved.get(&l).copied(), whole_write) {
            let d = if at == p.span {
                Diag::error(p.span, format!("`{name}` is moved here, in a previous iteration of the loop"))
                    .help(format!("use `{name}.clone()`, or assign `{name}` a new value before the next iteration"))
            } else {
                Diag::error(p.span, format!("`{name}` was moved and can no longer be used"))
                    .label("used here after the move")
                    .note(at, "ownership moved here")
                    .help(format!("use `{name}.clone()` at the move if you need both copies"))
            };
            self.report(d);
            return;
        }
        let pa = path(&p.proj);
        if let Some(c) = self.loans.iter().find(|n| n.local == l && (n.excl || acc != Acc::Read) && overlap(&n.path, &pa)) {
            let what = match acc {
                Acc::Read => "read",
                Acc::Write => "modify",
                Acc::Move => "move",
            };
            let d = Diag::error(p.span, format!("cannot {what} `{name}` while it is {}", if c.excl { "being modified" } else { "borrowed" }))
                .note(c.span, if c.excl { "exclusive access starts here" } else { "borrowed here" })
                .help("compute the value into a variable before this statement or loop");
            self.report(d);
        }
        match acc {
            Acc::Move => {
                self.st.moved.insert(l, p.span);
            }
            Acc::Write if whole_write => {
                self.st.moved.remove(&l);
            }
            _ => {}
        }
        if let Some(excl) = loan {
            self.loans.push(Loan { local: l, path: pa, excl, span: p.span });
        }
    }

    /// Evaluate operands left to right; borrows among them stay active until the last one is done.
    fn operands<'e>(&mut self, es: impl Iterator<Item = &'e Expr>) {
        let m = self.loans.len();
        for e in es {
            self.expr(e);
        }
        self.loans.truncate(m);
    }

    fn expr(&mut self, e: &Expr) {
        match &e.kind {
            Kind::Int(_) | Kind::Float(_) | Kind::Bool(_) | Kind::Byte(_) | Kind::Str(_) => {}
            Kind::Copy(p) => self.place(p, Acc::Read, None),
            Kind::Move(p) => self.place(p, Acc::Move, None),
            Kind::Borrow(p) => self.place(p, Acc::Read, Some(false)),
            Kind::BorrowMut(p) => self.place(p, Acc::Write, Some(true)),
            Kind::BorrowTemp(a) | Kind::Not(a) | Kind::Neg(a) => self.operands([&**a].into_iter()),
            Kind::Bin(_, a, b) | Kind::Repeat(a, b) => self.operands([&**a, &**b].into_iter()),
            Kind::Logic(_, a, b) => {
                self.operands([&**a].into_iter());
                let before = self.st.clone();
                self.operands([&**b].into_iter());
                self.st.join(&before);
            }
            Kind::IfElse(c, a, b) => {
                self.operands([&**c].into_iter());
                let before = self.st.clone();
                self.operands([&**a].into_iter());
                let after = std::mem::replace(&mut self.st, before);
                self.operands([&**b].into_iter());
                self.st.join(&after);
            }
            Kind::List(v) | Kind::Struct(_, v) => self.operands(v.iter()),
            Kind::Call { args, recv_last, .. } | Kind::Builtin { args, recv_last, .. } => {
                if *recv_last {
                    self.operands(args[1..].iter().chain(&args[..1]));
                } else {
                    self.operands(args.iter());
                }
            }
            Kind::Format(ps) => self.parts(ps),
            Kind::Block(b, r) => {
                let m = self.loans.len();
                self.stmts(b);
                self.expr(r);
                self.loans.truncate(m);
            }
        }
    }

    fn parts(&mut self, ps: &[FmtPart]) {
        for p in ps {
            if let FmtPart::Val(e, ..) = p {
                self.operands([e].into_iter());
            }
        }
    }

    /// `f` runs the body once; rerun it with the state of the back edge until nothing new is moved.
    fn looped(&mut self, infinite: bool, f: &mut dyn FnMut(&mut Self)) {
        loop {
            let entry = self.st.clone();
            let dead = State { reach: false, moved: BTreeMap::new() };
            self.loops.push((dead.clone(), dead));
            f(self);
            let (brk, cont) = self.loops.pop().unwrap();
            let mut back = self.st.clone();
            back.join(&cont);
            let mut next = entry.clone();
            next.join(&back);
            if next.moved.len() == entry.moved.len() {
                self.st = next;
                if infinite {
                    self.st.reach = false;
                }
                self.st.join(&brk);
                return;
            }
            self.st = next;
        }
    }

    fn stmts(&mut self, b: &[Stmt]) {
        for s in b {
            let m = self.loans.len();
            self.stmt(s);
            self.loans.truncate(m);
        }
    }

    fn stmt(&mut self, s: &Stmt) {
        match &s.kind {
            StmtKind::Let(l, e) => {
                self.expr(e);
                self.st.moved.remove(l);
            }
            StmtKind::Expr(e) | StmtKind::Assert(e) => self.expr(e),
            StmtKind::Assign(p, e) | StmtKind::Aug(p, _, e) => {
                let m = self.loans.len();
                self.expr(e);
                self.loans.truncate(m);
                if matches!(s.kind, StmtKind::Aug(..)) && p.proj.is_empty() {
                    self.place(p, Acc::Read, None);
                }
                self.place(p, Acc::Write, None);
            }
            StmtKind::Print(ps) => self.parts(ps),
            StmtKind::If(c, a, b) => {
                self.operands([c].into_iter());
                let before = self.st.clone();
                self.stmts(a);
                let after = std::mem::replace(&mut self.st, before);
                self.stmts(b);
                self.st.join(&after);
            }
            StmtKind::While(c, b) => self.looped(matches!(c.kind, Kind::Bool(true)), &mut |ck| {
                ck.operands([c].into_iter());
                // The condition also runs before leaving the loop.
                if !matches!(c.kind, Kind::Bool(true)) {
                    let exit = ck.st.clone();
                    ck.loops.last_mut().unwrap().0.join(&exit);
                }
                ck.stmts(b);
            }),
            StmtKind::ForRange { start, end, body, .. } => {
                self.operands([start, end].into_iter());
                self.looped(false, &mut |ck| ck.stmts(body));
            }
            StmtKind::Parallel(p) => {
                self.operands([&p.start, &p.end].into_iter());
                self.looped(false, &mut |ck| ck.stmts(&p.body));
            }
            StmtKind::ForList { list, is_mut, body, .. } => {
                let acc = if *is_mut { Acc::Write } else { Acc::Read };
                self.place(list, acc, Some(*is_mut));
                self.looped(false, &mut |ck| ck.stmts(body));
            }
            StmtKind::Return(e) => {
                if let Some(e) = e {
                    self.expr(e);
                }
                self.st.reach = false;
            }
            StmtKind::Break => {
                let st = self.st.clone();
                self.loops.last_mut().unwrap().0.join(&st);
                self.st.reach = false;
            }
            StmtKind::Continue => {
                let st = self.st.clone();
                self.loops.last_mut().unwrap().1.join(&st);
                self.st.reach = false;
            }
        }
    }
}
