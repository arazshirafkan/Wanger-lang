//! Which safety checks inside a counted loop can be decided before the loop starts.
//!
//! For `for v in range(a, b)`, consider an integer expression built from `v`, loop invariants and
//! `+ - *`, with `v` on at most one side of each `*`. Over the mathematical integers it is affine in
//! `v`, and so is each of its subexpressions. An affine function takes its extreme values at the ends
//! of the interval. Hence, if evaluating the expression at the first and at the last value of `v`
//! neither overflows in any subexpression nor leaves `0 <= index < len`, then no value in between does.
//!
//! Codegen evaluates the endpoints before the loop. If all hold it enters a copy of the loop without
//! those checks; otherwise it enters the ordinary checked loop, which panics at exactly the iteration,
//! and after exactly the side effects, that the program prescribes. Nothing is assumed, only tested.
//!
//! The list header (`ptr`, `len`) used by a check must not change during the loop. `Effects` collects
//! everything the body may write; exclusivity (borrowck.rs) rules out writes through other names.
use crate::ast::BinOp;
use crate::hir::*;
use std::collections::HashSet;

pub struct Check<'a> {
    pub index: &'a Expr,
    /// List being indexed: the place and how many of its projections lead to the list.
    /// `None` for arithmetic that only needs its overflow checks discharged.
    pub list: Option<(&'a Place, usize)>,
    /// Number of consecutive elements accessed.
    pub width: i64,
    /// Whether `index` mentions the loop variable.
    pub varies: bool,
}

/// More distinct checks than this cost more up front than they are likely to save.
const MAX_CHECKS: usize = 24;

#[derive(Default)]
struct Effects {
    /// Locals assigned, moved, declared or mutably borrowed in the body.
    written: HashSet<LocalId>,
    /// Locals whose list headers may change, or that do not exist before the loop.
    unstable: HashSet<LocalId>,
    /// Body contains another loop (or a construct that hides one).
    nested: bool,
}

struct Plan<'a, 's> {
    var: LocalId,
    fx: Effects,
    structs: &'s [StructDef],
    checks: Vec<Check<'a>>,
}

pub fn plan<'a>(var: LocalId, body: &'a [Stmt], structs: &[StructDef]) -> Vec<Check<'a>> {
    let mut p = Plan { var, fx: Effects::default(), structs, checks: vec![] };
    p.effects(body);
    if p.fx.nested {
        return vec![];
    }
    let mut places = vec![];
    each_expr(body, &mut |e| p.expr(e), &mut |pl, _| places.push(pl));
    places.into_iter().for_each(|pl| p.place(pl));
    let mut seen = HashSet::new();
    p.checks.iter().for_each(|c| {
        seen.insert(key(c));
    });
    if seen.len() > MAX_CHECKS || !p.checks.iter().any(|c| c.varies) {
        return vec![];
    }
    p.checks
}

/// Structural identity of a check, ignoring source positions.
pub fn key(c: &Check) -> String {
    let mut s = expr_key(c.index);
    if let Some((p, n)) = c.list {
        s += &format!("@{}", place_key(p, n));
    }
    format!("{s}#{}", c.width)
}

pub fn expr_key(e: &Expr) -> String {
    match &e.kind {
        Kind::Int(v) => v.to_string(),
        Kind::Copy(p) | Kind::Borrow(p) => place_key(p, p.proj.len()),
        Kind::Bin(op, a, b) => format!("({}{}{})", expr_key(a), op.sym(), expr_key(b)),
        Kind::Builtin { args, .. } => format!("len({})", expr_key(&args[0])),
        _ => unreachable!("not an index expression"),
    }
}

pub fn place_key(p: &Place, n: usize) -> String {
    let mut s = format!("v{}", p.local().unwrap());
    for (pr, _) in &p.proj[..n] {
        s += &match pr {
            Proj::Field(k) => format!(".{k}"),
            Proj::Index(i) => format!("[{}]", expr_key(i)),
        };
    }
    s
}

impl<'a> Plan<'a, '_> {
    fn effects(&mut self, body: &[Stmt]) {
        let fx = &mut self.fx;
        let structs = self.structs;
        each_stmt(body, &mut |s| match &s.kind {
            StmtKind::Let(l, _) => {
                fx.written.insert(*l);
                fx.unstable.insert(*l);
            }
            StmtKind::While(..) | StmtKind::ForRange { .. } | StmtKind::ForList { .. } | StmtKind::Parallel(_) => fx.nested = true,
            StmtKind::Match(m) => m.arms.iter().flat_map(|a| a.binds.iter()).for_each(|b| {
                fx.written.insert(b.0);
                fx.unstable.insert(b.0);
            }),
            _ => {}
        });
        // Builtins that take `mut` access but leave the header alone.
        let mut keeps: HashSet<*const Place> = HashSet::new();
        each_expr(
            body,
            &mut |e| match &e.kind {
                Kind::Block(..) => fx.nested = true,
                Kind::Builtin { op: Builtin::Store4, args, .. } => {
                    if let Kind::BorrowMut(p) = &args[0].kind {
                        keeps.insert(p);
                    }
                }
                Kind::Builtin { op: Builtin::Swap, args, .. } => {
                    if let (Kind::BorrowMut(p), Ty::List(t)) = (&args[0].kind, &args[0].ty) {
                        if is_copy(structs, t) {
                            keeps.insert(p);
                        }
                    }
                }
                _ => {}
            },
            &mut |_, _| {},
        );
        each_expr(body, &mut |_| {}, &mut |p, u| {
            let Some(l) = p.local() else { return };
            if u == Use::Read {
                return;
            }
            fx.written.insert(l);
            // Overwriting a copyable element or field cannot touch a header: copyable types hold none.
            let scalar_store = u == Use::Write && !p.proj.is_empty() && is_copy(structs, p.ty());
            if !scalar_store && !keeps.contains(&(p as *const Place)) {
                fx.unstable.insert(l);
            }
        });
    }

    /// `Some(depends on the loop variable)` if `e` is affine and has no side effects.
    fn affine(&self, e: &Expr) -> Option<bool> {
        match &e.kind {
            Kind::Int(_) => Some(false),
            Kind::Copy(p) if p.ty() == &Ty::Int => {
                let l = p.local()?;
                if l == self.var {
                    return Some(true);
                }
                let fields_only = p.proj.iter().all(|(pr, _)| matches!(pr, Proj::Field(_)));
                (fields_only && !self.fx.written.contains(&l)).then_some(false)
            }
            Kind::Builtin { op: Builtin::LenList | Builtin::LenStr, args, .. } => match &args[0].kind {
                Kind::Borrow(p) if p.proj.iter().all(|(pr, _)| matches!(pr, Proj::Field(_))) => {
                    (!self.fx.unstable.contains(&p.local()?)).then_some(false)
                }
                _ => None,
            },
            Kind::Bin(op, a, b) if e.ty == Ty::Int => {
                let (x, y) = (self.affine(a)?, self.affine(b)?);
                match op {
                    BinOp::Add | BinOp::Sub | BinOp::WAdd | BinOp::WSub => Some(x || y),
                    BinOp::Mul | BinOp::WMul if !(x && y) => Some(x || y),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// The list reached by the first `n` projections is the same object in every iteration, and can be
    /// located before the loop.
    fn fixed_list(&self, p: &Place, n: usize) -> bool {
        let Some(l) = p.local() else { return false };
        !self.fx.unstable.contains(&l)
            && p.proj[..n].iter().all(|(pr, _)| match pr {
                Proj::Field(_) => true,
                Proj::Index(i) => self.affine(i) == Some(false),
            })
    }

    fn place(&mut self, p: &'a Place) {
        for (k, (pr, _)) in p.proj.iter().enumerate() {
            let Proj::Index(i) = pr else { continue };
            if let (Some(varies), true) = (self.affine(i), self.fixed_list(p, k)) {
                self.checks.push(Check { index: i, list: Some((p, k)), width: 1, varies });
            }
        }
    }

    fn expr(&mut self, e: &'a Expr) {
        match &e.kind {
            Kind::Bin(BinOp::Add | BinOp::Sub | BinOp::Mul, ..) if e.ty == Ty::Int => {
                if let Some(varies) = self.affine(e) {
                    self.checks.push(Check { index: e, list: None, width: 1, varies });
                }
            }
            Kind::Builtin { op: op @ (Builtin::Load4 | Builtin::Store4 | Builtin::StrIndex), args, .. } => {
                let (Kind::Borrow(p) | Kind::BorrowMut(p)) = &args[0].kind else { return };
                if let (Some(varies), true) = (self.affine(&args[1]), self.fixed_list(p, p.proj.len())) {
                    let width = if *op == Builtin::StrIndex { 1 } else { 4 };
                    self.checks.push(Check { index: &args[1], list: Some((p, p.proj.len())), width, varies });
                }
            }
            _ => {}
        }
    }
}
