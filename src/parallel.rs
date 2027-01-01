//! Data-race freedom for `parallel for`.
//!
//! The body may freely read outer variables. It may write to them in exactly two ways:
//!   * `xs[i] = ...` where `i` is the loop variable: iterations touch disjoint elements;
//!   * `total += ...` on a numeric variable not otherwise used: a reduction.
//! Everything else is rejected.
use crate::ast::BinOp;
use crate::diag::{Diag, Span};
use crate::hir::*;
use std::collections::{BTreeSet, HashSet};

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

/// Every access to a variable declared before `first`.
fn accesses(var: LocalId, first: LocalId, body: &[Stmt]) -> Vec<Access> {
    let mut sums: HashSet<*const Place> = HashSet::new();
    each_stmt(body, &mut |s| {
        if let StmtKind::Aug(p, BinOp::Add, _) = &s.kind {
            // The only structs with `+=` are type parameters with the constraint `Number`.
            if p.proj.is_empty() && matches!(p.ty(), Ty::Int | Ty::Float | Ty::Struct(_)) {
                sums.insert(p);
            }
        }
    });
    let mut out = vec![];
    each_expr(body, &mut |_| {}, &mut |p, u| {
        let Some(local) = p.local().filter(|l| *l < first) else { return };
        let mut fields = vec![];
        let mut by_var = false;
        for (pr, _) in &p.proj {
            match pr {
                Proj::Field(k) => fields.push(*k),
                Proj::Index(e) => {
                    by_var = matches!(&e.kind, Kind::Copy(q) if q.local() == Some(var) && q.proj.is_empty());
                    break;
                }
            }
        }
        let acc = match u {
            _ if sums.contains(&(p as *const Place)) => Acc::Reduce,
            Use::Read => Acc::Read,
            Use::Move => Acc::Move,
            Use::Write | Use::Mut => Acc::Write,
        };
        out.push(Access { local, fields, by_var, acc, span: p.span });
    });
    out
}

pub fn analyze(locals: &[Local], first: LocalId, mut p: Parallel) -> Result<Parallel, Vec<Diag>> {
    let all = accesses(p.var, first, &p.body);
    let mut errs: Vec<Diag> = vec![];
    let mut reductions = BTreeSet::new();
    for a in &all {
        let n = &locals[a.local].name;
        match a.acc {
            Acc::Read => {}
            Acc::Move => errs.push(
                Diag::error(a.span, format!("cannot move `{n}` inside `parallel for`"))
                    .label("every iteration would take ownership of the same value")
                    .help(format!("use `{n}.clone()`")),
            ),
            Acc::Reduce => {
                if let Some(o) = all.iter().find(|o| o.local == a.local && o.acc != Acc::Reduce) {
                    errs.push(
                        Diag::error(o.span, format!("data race on `{n}`")).code("E06").label("used here")
                            .note(a.span, "while other iterations add to it here")
                            .help("inside `parallel for`, an accumulator may only appear in `+=`"),
                    );
                }
                reductions.insert(a.local);
            }
            Acc::Write if !a.by_var => errs.push(
                Diag::error(a.span, format!("data race: iterations of `parallel for` would all modify `{n}`"))
                    .code("E06")
                    .why("iterations run at the same time in no particular order")
                    .help(format!(
                    "write only to `xs[{v}]` where `{v}` is the loop variable, or accumulate a number with `+=`",
                    v = locals[p.var].name
                )),
            ),
            Acc::Write => {
                for o in all.iter().filter(|o| o.local == a.local) {
                    let overlap = o.fields.starts_with(&a.fields) || a.fields.starts_with(&o.fields);
                    if overlap && !(o.by_var && o.fields == a.fields) {
                        errs.push(
                            Diag::error(o.span, format!("data race on `{n}`")).code("E06").label("may touch another iteration's element")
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
    let caps: BTreeSet<_> = all.iter().map(|a| a.local).filter(|l| !reductions.contains(l)).collect();
    p.captures = caps.into_iter().collect();
    p.reductions = reductions.into_iter().collect();
    Ok(p)
}
