//! Name resolution, type inference and lowering to HIR.
mod call;
mod constraint;
mod decl;

use crate::ast::{self, Arg, BinOp, Conv, TypeExpr};
use crate::diag::{suggest, Diag, Level, Span};
use crate::hir::*;
use constraint::{Goal, Pending, Why};
use decl::{Body, FnDecl};
use std::collections::{HashMap, HashSet};

/// `Err(())` means a diagnostic was already recorded.
type R<T> = Result<T, ()>;
/// Type parameters in scope.
type Env = HashMap<String, Ty>;

const BUILTINS: &[&str] = &[
    "print", "len", "range", "str", "int", "float", "byte", "float4", "sqrt", "sin", "cos", "exp", "log", "pow",
    "floor", "abs", "min", "max", "read_file", "write_file", "args", "clock",
];
/// Added after 0.1, so programs may still define their own functions with these names.
const SOFT_BUILTINS: &[&str] = &["hash", "panic"];

/// Name of the module holding the standard library; not a valid identifier, so it cannot clash.
pub const STD: &str = "<std>";
const OPTION: &str = "<std>.Option";
const RESULT: &str = "<std>.Result";
const NOTHING: &str = "<std>.Nothing";
const ERROR: &str = "<std>.Error";
const DICT: &str = "<std>.Dict";
const SET: &str = "<std>.Set";

const PARAM: &str = "a parameter (read-only by default)";
const LOOP_VAR: &str = "a loop variable";
const BINDING: &str = "a read-only view of the matched value";

enum Operand {
    Place(Place),
    Value(Expr),
}

impl Operand {
    fn ty(&self) -> Ty {
        match self {
            Operand::Place(p) => p.ty().clone(),
            Operand::Value(v) => v.ty.clone(),
        }
    }
}

struct Cx<'a> {
    modules: &'a [ast::Module],
    /// Index of the standard library module (the last one).
    std: usize,
    type_decls: HashMap<String, (usize, &'a ast::Struct)>,
    fn_decls: HashMap<String, FnDecl<'a>>,
    ifaces: HashMap<String, (usize, &'a ast::Interface)>,
    /// Interfaces that include themselves; an error.
    cyclic: HashSet<String>,
    consts: HashMap<String, &'a ast::Expr>,
    structs: Vec<StructDef>,
    type_ids: HashMap<(String, Vec<Ty>), usize>,
    sigs: Vec<Sig>,
    fn_ids: HashMap<(String, Vec<Ty>), usize>,
    /// Parallel to `sigs`.
    bodies: Vec<Body<'a>>,
    /// How deeply type arguments are nested, parallel to `structs`.
    depths: Vec<usize>,
    /// Stand-ins for type parameters and what is known about them (see constraint.rs).
    opaque: HashMap<usize, Vec<Goal>>,
    /// Answers of `satisfies`; `None` while being worked out.
    solved: HashMap<(Ty, Goal), Option<Result<(), Why>>>,
    /// Keys of positive answers, in the order found.
    solved_yes: Vec<(Ty, Goal)>,
    /// Types whose constraints are still to be checked, and those that failed.
    pending: Vec<Pending>,
    /// Types whose fields are being resolved, outermost first.
    building: Vec<(Span, String)>,
    unmet: HashSet<usize>,
    /// Body being checked.
    current: Option<usize>,
    /// Types being laid out together, and how deep the recursion is.
    batch: Vec<usize>,
    nesting: usize,
    diags: Vec<Diag>,
    // Per function:
    module: usize,
    env: Env,
    locals: Vec<Local>,
    scopes: Vec<HashMap<String, LocalId>>,
    /// Names whose scope already ended, for better "not defined" errors.
    ended: HashMap<String, Span>,
    /// Variables whose initializer failed to check; uses are silently ignored.
    poisoned: Vec<String>,
    ret: Ty,
    loops: Vec<bool>, // true = parallel
}

fn qualify(module: &str, name: &str) -> String {
    if module.is_empty() { name.to_string() } else { format!("{module}.{name}") }
}

/// Declaration name as the user writes it.
fn display(q: &str) -> &str {
    // `<std>.` or, for stand-ins of type parameters, `<number>.`
    if q.starts_with('<') { q.split_once(">.").map_or(q, |x| x.1) } else { q }
}

/// The last module must be the standard library. `check_std` also verifies its constrained definitions,
/// which do not change from program to program.
pub fn check(modules: &[ast::Module], test_mode: bool, check_std: bool) -> (Program, Vec<Diag>) {
    let (found, failed) = constraint::definitions(modules, check_std);
    let mut cx = Cx::new(modules);
    cx.diags = found;
    cx.collect();
    cx.start();
    let main = cx.fn_ids.get(&("main".to_string(), vec![])).copied();
    let mut report = None;
    if !test_mode {
        match main {
            None => cx.diags.push(
                Diag::error(Span::default(), "no `main` function").help("add `def main():` as the program entry point"),
            ),
            Some(m) => {
                let sig = cx.sigs[m].clone();
                if sig.params.is_empty() && cx.origin(&sig.ret) == RESULT {
                    let Ty::Struct(i) = sig.ret else { unreachable!() };
                    let args = cx.structs[i].args.clone();
                    report = cx.instantiate_fn(&format!("{STD}._report"), args, Some(sig.span)).ok();
                } else if !sig.params.is_empty() || sig.ret != Ty::Unit {
                    cx.diags.push(
                        Diag::error(sig.span, "`main` takes no parameters and returns nothing or a `Result`")
                            .help("use `args()` to read command-line arguments"),
                    );
                }
            }
        }
    }
    // Checking a body may add more specializations to the list.
    let mut funcs: Vec<Option<Func>> = vec![];
    while funcs.len() < cx.bodies.len() {
        let id = funcs.len();
        // The errors of a definition would only be repeated in terms of its uses.
        let f = if failed.contains(&cx.bodies[id].q) { None } else { cx.body(id) };
        funcs.push(f);
    }
    let tests = (0..cx.sigs.len())
        .filter(|&i| {
            let s = &cx.sigs[i];
            s.name.starts_with("test_") && !s.name.contains('.') && s.params.is_empty() && s.ret == Ty::Unit && !s.is_extern
        })
        .collect();
    // Different specializations of one body repeat the same findings.
    let mut seen = HashSet::new();
    cx.diags.retain(|d| seen.insert((d.span, d.msg.clone())));
    (Program { structs: cx.structs, sigs: cx.sigs, funcs, report, tests }, cx.diags)
}

impl<'a> Cx<'a> {
    fn new(modules: &'a [ast::Module]) -> Cx<'a> {
        Cx {
            modules,
            std: modules.len() - 1,
            type_decls: HashMap::new(),
            fn_decls: HashMap::new(),
            ifaces: HashMap::new(),
            cyclic: HashSet::new(),
            consts: HashMap::new(),
            structs: vec![],
            type_ids: HashMap::new(),
            sigs: vec![],
            fn_ids: HashMap::new(),
            bodies: vec![],
            depths: vec![],
            opaque: HashMap::new(),
            solved: HashMap::new(),
            solved_yes: vec![],
            pending: vec![],
            building: vec![],
            unmet: HashSet::new(),
            current: None,
            batch: vec![],
            nesting: 0,
            diags: vec![],
            module: 0,
            env: Env::new(),
            locals: vec![],
            scopes: vec![],
            ended: HashMap::new(),
            poisoned: vec![],
            ret: Ty::Unit,
            loops: vec![],
        }
    }

    /// Check the body of function `id`. Errors in generic code also show the uses that led there.
    fn body(&mut self, id: usize) -> Option<Func> {
        let b = &self.bodies[id];
        let (f, n) = (b.f, self.diags.len());
        self.module = b.module;
        self.env = b.env.clone();
        self.current = Some(id);
        let out = f.body.as_ref().map(|b| self.func(id, f, b));
        self.current = None;
        if self.module == self.std {
            let mut k = 0;
            self.diags.retain(|d| {
                k += 1;
                k <= n || d.level == Level::Error
            });
        }
        self.trace(id, n);
        out
    }

    /// Add to the errors from number `n` on by which uses specialization `id` came about.
    fn trace(&mut self, id: usize, n: usize) {
        let mut uses = vec![];
        let mut at = Some(id);
        while let Some(k) = at.filter(|_| uses.len() < 8) {
            let b = &self.bodies[k];
            if let (true, Some(span)) = (!b.env.is_empty() || b.module == self.std, b.used_at) {
                uses.push((span, format!("needed by this use of `{}`", display(&self.sigs[k].name))));
            }
            at = b.parent;
        }
        // Recursion inside one function adds nothing.
        uses.dedup_by(|a, b| a.0 == b.0);
        for d in self.diags[n..].iter_mut().filter(|d| d.level == Level::Error) {
            d.notes.extend(uses.iter().cloned());
        }
    }

    fn err<T>(&mut self, d: Diag) -> R<T> {
        self.diags.push(d);
        Err(())
    }

    // ---- functions and scopes ----

    fn func(&mut self, id: usize, f: &ast::Func, body: &[ast::Stmt]) -> Func {
        let sig = self.sigs[id].clone();
        self.locals = vec![];
        self.scopes = vec![HashMap::new()];
        self.ended.clear();
        self.poisoned.clear();
        self.loops.clear();
        self.ret = sig.ret.clone();
        let mut params = vec![];
        for (p, (n, conv, t)) in f.params.iter().zip(&sig.params) {
            let by_ref = *conv == Conv::Mut || (*conv == Conv::Borrow && !t.is_scalar());
            let storage = if by_ref { Storage::Ref } else { Storage::Owned };
            let imm = (*conv == Conv::Borrow).then_some(PARAM);
            let l = self.local(n, t.clone(), p.span, storage, imm);
            self.locals[l].read = true;
            params.push(l);
            if *t == Ty::Unit {
                // Its type was rejected already; do not complain about every use.
                self.scopes[0].remove(n);
                self.poisoned.push(n.clone());
            }
        }
        let out = self.stmts(body);
        if sig.ret != Ty::Unit && !diverges(&out) && self.diags.iter().all(|d| d.level != Level::Error) {
            self.diags.push(
                Diag::error(f.span, format!("`{}` must return `{}` on every path", f.name, self.show(&sig.ret)))
                    .label("some path reaches the end without `return`"),
            );
        }
        for l in &self.locals {
            if !l.read && !l.name.starts_with('_') {
                self.diags.push(
                    Diag::warning(l.span, format!("variable `{}` is never read", l.name))
                        .help(format!("if this is not a typo, rename it to `_{}`", l.name)),
                );
            }
        }
        Func { name: sig.name, params, ret: sig.ret, locals: std::mem::take(&mut self.locals), body: out }
    }

    fn local(&mut self, name: &str, ty: Ty, span: Span, storage: Storage, immutable: Option<&'static str>) -> LocalId {
        let id = self.locals.len();
        self.locals.push(Local { name: name.into(), ty, span, storage, immutable, read: false });
        self.scopes.last_mut().unwrap().insert(name.into(), id);
        id
    }
    fn lookup(&self, n: &str) -> Option<LocalId> {
        self.scopes.iter().rev().find_map(|s| s.get(n).copied())
    }
    fn push(&mut self) {
        self.scopes.push(HashMap::new());
    }
    fn pop(&mut self) {
        for (n, id) in self.scopes.pop().unwrap() {
            self.ended.insert(n, self.locals[id].span);
        }
    }

    fn block(&mut self, b: &[ast::Stmt]) -> Vec<Stmt> {
        self.push();
        let r = self.stmts(b);
        self.pop();
        r
    }
    fn stmts(&mut self, b: &[ast::Stmt]) -> Vec<Stmt> {
        let mut out = vec![];
        for s in b {
            // On error, keep checking later statements so one run reports as much as possible.
            if let Ok(Some(kind)) = self.stmt(s) {
                out.push(Stmt { kind, span: s.span });
            }
        }
        out
    }

    fn cond(&mut self, e: &ast::Expr) -> R<Expr> {
        let c = self.value(e, Some(&Ty::Bool))?;
        if c.ty != Ty::Bool {
            let t = self.show(&c.ty);
            let d = Diag::error(e.span, format!("condition must be `bool`, found `{t}`"));
            return self.err(match c.ty {
                Ty::Int => d.help("there is no implicit truthiness; compare explicitly, e.g. `x != 0`"),
                Ty::Str | Ty::List(_) => d.help("there is no implicit truthiness; write `len(x) > 0`"),
                _ => d,
            });
        }
        Ok(c)
    }

    fn stmt(&mut self, s: &ast::Stmt) -> R<Option<StmtKind>> {
        use ast::StmtKind as S;
        Ok(Some(match &s.kind {
            S::Pass => return Ok(None),
            S::Expr(e) => {
                if let ast::Kind::Call(c, args) = &e.kind {
                    if matches!(&c.kind, ast::Kind::Name(n) if n == "print" && self.lookup(n).is_none()) {
                        let mut parts = vec![];
                        for (i, a) in args.iter().enumerate() {
                            self.plain(a)?;
                            if i > 0 {
                                parts.push(FmtPart::Lit(" ".into()));
                            }
                            parts.push(self.fmt_part(&a.value, None)?);
                        }
                        parts.push(FmtPart::Lit("\n".into()));
                        return Ok(Some(StmtKind::Print(parts)));
                    }
                }
                let v = self.value(e, None)?;
                if !matches!(e.kind, ast::Kind::Call(..) | ast::Kind::Try(_)) {
                    return self.err(Diag::error(e.span, "this expression has no effect").help("did you mean to assign or `return` it?"));
                }
                if self.origin(&v.ty) == RESULT {
                    self.diags.push(
                        Diag::warning(e.span, "this `Result` is ignored, so a failure would go unnoticed")
                            .help("propagate it with `?`, `match` on it, or assign it to `_ignored`"),
                    );
                }
                StmtKind::Expr(v)
            }
            S::Assert(e) => StmtKind::Assert(self.cond(e)?),
            S::Assign { target, ty, value } => {
                if let (ast::Kind::Index(b, k), None) = (&target.kind, ty) {
                    if self.peek_ty(b).is_some_and(|t| self.origin(&t) == DICT) {
                        let recv = self.operand(b, None)?;
                        let Ty::Struct(i) = recv.ty() else { unreachable!() };
                        let targs = self.structs[i].args.clone();
                        let args = [&**k, value].map(|v| Arg { name: None, is_mut: false, value: v.clone() });
                        let call = self.invoke(&format!("{DICT}.set"), Some((recv, b.span)), &args, Some(targs), None, s.span)?;
                        return Ok(Some(StmtKind::Expr(call)));
                    }
                }
                let new = match &target.kind {
                    ast::Kind::Name(n) if ty.is_some() || self.lookup(n).is_none() => Some(n),
                    _ => None,
                };
                if let Some(n) = new {
                    if let Some(prev) = self.lookup(n) {
                        let sp = self.locals[prev].span;
                        return self.err(
                            Diag::error(target.span, format!("`{n}` is already declared")).note(sp, "declared here")
                                .help("drop the type annotation to assign to it, or pick another name"),
                        );
                    }
                    if self.consts.contains_key(&self.qualified(n)) {
                        return self.err(Diag::error(target.span, format!("cannot assign to constant `{n}`")));
                    }
                    let r = (|| {
                        let want = ty.as_ref().map(|t| self.ty(t)).transpose()?;
                        let v = self.value(value, want.as_ref())?;
                        if let Some(w) = &want {
                            self.expect(&v, w, None)?;
                        }
                        if v.ty == Ty::Unit {
                            return self.err(Diag::error(value.span, "this call returns nothing, so there is no value to assign"));
                        }
                        Ok(v)
                    })();
                    let Ok(v) = r else {
                        self.poisoned.push(n.clone());
                        return Err(());
                    };
                    let id = self.local(n, v.ty.clone(), target.span, Storage::Owned, None);
                    return Ok(Some(StmtKind::Let(id, v)));
                }
                if ty.is_some() {
                    return self.err(Diag::error(target.span, "type annotations are only allowed when declaring a variable"));
                }
                // Right-hand side first, matching evaluation order.
                let want = self.peek_ty(target);
                let v = self.value(value, want.as_ref())?;
                let p = self.place_mut(target, "assign to", false)?;
                let decl = p.proj.is_empty().then(|| p.local()).flatten().map(|l| self.locals[l].span);
                let t = p.ty().clone();
                self.expect(&v, &t, decl)?;
                StmtKind::Assign(p, v)
            }
            S::Aug { target, op, value } => {
                let want = self.peek_ty(target);
                if want == Some(Ty::Str) && *op == BinOp::Add {
                    let v = self.arg_read(value, None)?;
                    self.expect(&v, &Ty::Str, None)?;
                    let p = self.place_mut(target, "append to", true)?;
                    let recv = Expr { ty: Ty::Str, span: target.span, kind: Kind::BorrowMut(p) };
                    return Ok(Some(StmtKind::Expr(builtin(Builtin::StrAppend, vec![recv, v], Ty::Unit, s.span, true))));
                }
                let v = self.value(value, want.as_ref())?;
                let p = self.place_mut(target, "assign to", false)?;
                let t = p.ty().clone();
                // float4 op= float broadcasts the scalar.
                let v = if t == Ty::Float4 && v.ty == Ty::Float { builtin(Builtin::Splat4, vec![v], Ty::Float4, value.span, false) } else { v };
                let out = self.bin_ty(*op, &t, &v.ty, target.span, value.span, s.span)?;
                if out != t {
                    return self.err(Diag::error(s.span, format!("`{}=` would change the type from `{}` to `{}`", op.sym(), self.show(&t), self.show(&out))));
                }
                StmtKind::Aug(p, *op, v)
            }
            S::If { arms, els } => {
                let mut r = els.as_ref().map_or(vec![], |b| self.block(b));
                // Check arms in source order for stable diagnostics, then nest from the back.
                let mut done = vec![];
                let mut failed = false;
                for (c, b) in arms {
                    let c2 = self.cond(c);
                    let b = self.block(b);
                    match c2 {
                        Ok(c2) => done.push((c2, b, c.span)),
                        Err(()) => failed = true,
                    }
                }
                if failed {
                    return Err(());
                }
                while done.len() > 1 {
                    let (c, b, span) = done.pop().unwrap();
                    r = vec![Stmt { kind: StmtKind::If(c, b, r), span }];
                }
                let (c, b, _) = done.pop().unwrap();
                StmtKind::If(c, b, r)
            }
            S::While { cond, body } => {
                let c = self.cond(cond);
                self.loops.push(false);
                let b = self.block(body);
                self.loops.pop();
                StmtKind::While(c?, b)
            }
            S::For { var, is_mut, parallel, iter, body } => {
                let first_local = self.locals.len();
                self.loops.push(*parallel);
                let r = self.for_loop(var, *is_mut, iter, &mut |cx| Ok(cx.stmts(body)));
                self.loops.pop();
                let k = r?;
                if *parallel {
                    let StmtKind::ForRange { var, start, end, step: 1, body } = k else {
                        return self.err(Diag::error(iter.span, "`parallel for` iterates over `range(n)` or `range(a, b)`"));
                    };
                    let p = crate::parallel::analyze(&self.locals, first_local, Parallel { var, start, end, body, captures: vec![], reductions: vec![] });
                    match p {
                        Ok(p) => StmtKind::Parallel(p),
                        Err(ds) => {
                            self.diags.extend(ds);
                            return Err(());
                        }
                    }
                } else {
                    k
                }
            }
            S::Match { on, conv, arms } => StmtKind::Match(self.match_stmt(on, *conv, arms)?),
            S::Return(e) => {
                if self.loops.contains(&true) {
                    return self.err(Diag::error(s.span, "cannot `return` from inside `parallel for`"));
                }
                let ret = self.ret.clone();
                match e {
                    None if ret == Ty::Unit => StmtKind::Return(None),
                    None => return self.err(Diag::error(s.span, format!("expected a return value of type `{}`", self.show(&ret)))),
                    Some(e) if ret == Ty::Unit => {
                        if self.current.is_some_and(|i| self.bodies[i].f.ret.is_some()) {
                            return Err(()); // the declared type was rejected
                        }
                        return self.err(Diag::error(e.span, "this function does not declare a return type").help("add `-> TYPE` to its signature"))
                    }
                    Some(e) => {
                        let v = self.value(e, Some(&ret))?;
                        self.expect(&v, &ret, None)?;
                        StmtKind::Return(Some(v))
                    }
                }
            }
            S::Break | S::Continue => {
                let brk = matches!(s.kind, S::Break);
                match self.loops.last() {
                    None => return self.err(Diag::error(s.span, "`break` and `continue` only work inside a loop")),
                    Some(true) if brk => {
                        return self.err(Diag::error(s.span, "cannot `break` out of `parallel for`").help("iterations run concurrently; use `continue` to skip one"))
                    }
                    _ => {}
                }
                if brk { StmtKind::Break } else { StmtKind::Continue }
            }
        }))
    }

    /// Shared by `for` statements and list comprehensions.
    fn for_loop(
        &mut self,
        var: &(String, Span),
        is_mut: bool,
        iter: &ast::Expr,
        body: &mut dyn FnMut(&mut Self) -> R<Vec<Stmt>>,
    ) -> R<StmtKind> {
        const IMM: Option<&str> = Some(LOOP_VAR);
        if let ast::Kind::Call(c, args) = &iter.kind {
            if matches!(&c.kind, ast::Kind::Name(n) if n == "range" && self.lookup(n).is_none()) {
                if is_mut {
                    return self.err(Diag::error(var.1, "`for mut` needs a list to modify, not a range"));
                }
                let mut vals = vec![];
                for a in args.iter() {
                    self.plain(a)?;
                    let v = self.value(&a.value, None)?;
                    self.expect(&v, &Ty::Int, None)?;
                    vals.push(v);
                }
                let zero = Expr { kind: Kind::Int(0), ty: Ty::Int, span: iter.span };
                let mut it = vals.into_iter();
                let (start, end, step) = match args.len() {
                    1 => (zero, it.next().unwrap(), 1),
                    2 => (it.next().unwrap(), it.next().unwrap(), 1),
                    3 => {
                        let (a, b, s) = (it.next().unwrap(), it.next().unwrap(), it.next().unwrap());
                        match s.kind {
                            Kind::Int(n) if n != 0 => (a, b, n),
                            _ => return self.err(Diag::error(s.span, "the step of `range` must be a non-zero integer literal")),
                        }
                    }
                    n => return self.err(Diag::error(iter.span, format!("`range` takes 1 to 3 arguments, found {n}"))),
                };
                self.push();
                let id = self.local(&var.0, Ty::Int, var.1, Storage::Owned, IMM);
                self.locals[id].read = true;
                let b = body(self);
                self.pop();
                return Ok(StmtKind::ForRange { var: id, start, end, step, body: b? });
            }
        }
        let mut list = if is_mut { self.place_mut(iter, "iterate mutably over", true)? } else { self.place_any(iter, None)? };
        if let (Ty::Struct(i), false) = (list.ty().clone(), is_mut) {
            let origin = self.structs[i].origin.clone();
            if origin == DICT || origin == SET {
                // Iterate over the keys in place. They are field 0 of `Dict`, which is field 0 of `Set`.
                while let Ty::Struct(i) = *list.ty() {
                    let t = self.structs[i].fields[0].1.clone();
                    list.proj.push((Proj::Field(0), t));
                }
            } else if self.fn_decls.contains_key(&format!("{origin}.next")) {
                return self.iterator_loop(var, iter, list, i, body);
            }
        }
        let Ty::List(elem) = list.ty().clone() else {
            let t = self.show(list.ty());
            let d = Diag::error(iter.span, format!("cannot iterate over `{t}`"));
            return self.err(match list.ty() {
                Ty::Int => d.help("use `range(n)` to count"),
                _ => d.help("`for` works on lists, dictionaries, sets, `range(...)` and types with `def next(mut self) -> Option[T]`"),
            });
        };
        self.push();
        let storage = if elem.is_scalar() && !is_mut { Storage::Owned } else { Storage::Ref };
        let id = self.local(&var.0, *elem, var.1, storage, if is_mut { None } else { IMM });
        self.locals[id].read = true;
        let b = body(self);
        self.pop();
        Ok(StmtKind::ForList { var: id, list, is_mut, body: b? })
    }

    /// `for x in it` for a user-defined iterator: repeat `match it.next()` until `None`.
    fn iterator_loop(&mut self, var: &(String, Span), iter: &ast::Expr, it: Place, sid: usize, body: &mut dyn FnMut(&mut Self) -> R<Vec<Stmt>>) -> R<StmtKind> {
        let span = iter.span;
        let id = self.instantiate_fn(&format!("{}.next", self.structs[sid].origin), self.structs[sid].args.clone(), Some(span))?;
        let sig = self.sigs[id].clone();
        if self.origin(&sig.ret) != OPTION || sig.params.len() != 1 || sig.params[0].1 != Conv::Mut {
            return self.err(Diag::error(sig.span, "to be used in `for`, this must be `def next(mut self) -> Option[T]:`").note(span, "iterated here"));
        }
        let Ty::Struct(opt) = sig.ret else { unreachable!() };
        let st = |kind| Stmt { kind, span };
        let truth = || Expr { kind: Kind::Bool(true), ty: Ty::Bool, span };
        let value = match it {
            Place { root: Root::Temp(e), proj, .. } if proj.is_empty() => *e,
            p => self.own(Operand::Place(p), span)?,
        };
        self.push();
        let hidden = self.local("[iterator]", Ty::Struct(sid), span, Storage::Owned, None);
        self.locals[hidden].read = true;
        self.push();
        let x = self.local(&var.0, self.structs[opt].args[0].clone(), var.1, Storage::Owned, None);
        self.locals[x].read = true;
        let b = body(self);
        self.pop();
        self.pop();
        let recv = Place { root: Root::Local(hidden), proj: vec![], root_ty: Ty::Struct(sid), span };
        let next = Expr { ty: Ty::Struct(sid), span, kind: Kind::BorrowMut(recv) };
        let next = Expr { ty: Ty::Struct(opt), span, kind: Kind::Call { func: id, args: vec![next], recv_last: true } };
        let arms = vec![
            crate::hir::Arm { variant: Some(0), binds: vec![(x, 0)], body: b? },
            crate::hir::Arm { variant: Some(1), binds: vec![], body: vec![st(StmtKind::Break)] },
        ];
        let step = st(StmtKind::Match(Match { on: MatchOn::Own(next), ty: opt, arms }));
        let run = vec![st(StmtKind::Let(hidden, value)), st(StmtKind::While(truth(), vec![step]))];
        Ok(StmtKind::If(truth(), run, vec![]))
    }

    fn match_stmt(&mut self, on: &ast::Expr, conv: Option<Conv>, arms: &[ast::Arm]) -> R<Match> {
        let on_hir = match conv {
            Some(Conv::Mut) => MatchOn::Mut(self.place_mut(on, "match mutably on", true)?),
            Some(_) => MatchOn::Own(self.value(on, None)?),
            None => match self.operand(on, None)? {
                Operand::Place(p) => MatchOn::Ref(p),
                Operand::Value(v) => MatchOn::Own(v),
            },
        };
        let t = match &on_hir {
            MatchOn::Ref(p) | MatchOn::Mut(p) => p.ty().clone(),
            MatchOn::Own(e) => e.ty.clone(),
        };
        let sid = match t {
            Ty::Struct(i) if self.structs[i].variants.is_some() => i,
            _ => {
                let t = self.show(&t);
                return self.err(Diag::error(on.span, format!("`match` works on enums, found `{t}`")).help("use `if` / `elif` to compare other values"));
            }
        };
        if matches!(on_hir, MatchOn::Own(_)) && self.structs[sid].drop.is_some() {
            return self.err(Diag::error(on.span, "cannot take apart a value whose type has a `drop` method").help("store it in a variable and match on that"));
        }
        let variants = self.structs[sid].variants.clone().unwrap();
        let mut seen: Vec<Option<usize>> = vec![];
        let mut out = vec![];
        let mut failed = false;
        for a in arms {
            let (n, span) = &a.variant;
            let k = if n == "_" {
                if !a.binds.is_empty() {
                    return self.err(Diag::error(*span, "`case _` matches every variant, so it cannot name fields"));
                }
                None
            } else {
                let q = self.structs[sid].origin.clone();
                match self.variant_index(&q, n, *span) {
                    Ok(k) => Some(k),
                    Err(()) => {
                        failed = true;
                        continue;
                    }
                }
            };
            if seen.contains(&k) || seen.contains(&None) {
                self.diags.push(Diag::error(*span, "this case can never run").label("already covered by an earlier case"));
                failed = true;
                continue;
            }
            seen.push(k);
            self.push();
            let mut binds = vec![];
            if let Some(k) = k {
                let fs = &variants[k].fields;
                if a.binds.len() != fs.len() {
                    let names = fs.iter().map(|f| f.0.clone()).collect::<Vec<_>>().join(", ");
                    let d = Diag::error(*span, format!("`{n}` has {} field{}, but this case names {}", fs.len(), if fs.len() == 1 { "" } else { "s" }, a.binds.len()));
                    self.diags.push(if fs.is_empty() { d } else { d.help(format!("write `case {n}({names}):`, with `_` for fields you do not need")) });
                    failed = true;
                }
                for (i, ((bn, bs), (_, t, _))) in a.binds.iter().zip(fs).enumerate() {
                    if bn == "_" {
                        continue;
                    }
                    if self.scopes.last().unwrap().contains_key(bn) {
                        self.diags.push(Diag::error(*bs, format!("`{bn}` is bound twice in this case")));
                        failed = true;
                    }
                    let (storage, imm) = match &on_hir {
                        MatchOn::Ref(_) if t.is_scalar() => (Storage::Owned, Some(BINDING)),
                        MatchOn::Ref(_) => (Storage::Ref, Some(BINDING)),
                        MatchOn::Mut(_) => (Storage::Ref, None),
                        MatchOn::Own(_) => (Storage::Owned, None),
                    };
                    binds.push((self.local(bn, t.clone(), *bs, storage, imm), i));
                }
            }
            let body = self.stmts(&a.body);
            self.pop();
            out.push(crate::hir::Arm { variant: k, binds, body });
        }
        if failed {
            return Err(());
        }
        let missing: Vec<_> = (0..variants.len()).filter(|k| !seen.contains(&None) && !seen.contains(&Some(*k))).map(|k| format!("`{}`", variants[k].name)).collect();
        if !missing.is_empty() {
            return self.err(
                Diag::error(on.span, format!("`match` does not handle {}", missing.join(", ")))
                    .code("E08")
                    .help("add the missing cases, or `case _:` for everything else"),
            );
        }
        Ok(Match { on: on_hir, ty: sid, arms: out })
    }

    /// `x?`
    fn try_expr(&mut self, x: &ast::Expr, span: Span) -> R<Operand> {
        let v = self.value(x, None)?;
        let origin = self.origin(&v.ty).to_string();
        if origin != OPTION && origin != RESULT {
            let t = self.show(&v.ty);
            return self.err(Diag::error(x.span, format!("`?` needs a `Result` or an `Option`, found `{t}`")));
        }
        if self.loops.contains(&true) {
            return self.err(Diag::error(span, "cannot use `?` inside `parallel for`").help("iterations run concurrently and cannot return from the function; store the `Result`s in a list"));
        }
        let (Ty::Struct(from), ret) = (v.ty.clone(), self.ret.clone()) else { unreachable!() };
        let ret_ok = self.origin(&ret) == origin;
        if !ret_ok {
            let (kind, r) = (display(&origin).to_string(), self.show(&ret));
            let d = Diag::error(span, format!("`?` would return a failed `{kind}`, but this function returns {}", if ret == Ty::Unit { "nothing".into() } else { format!("`{r}`") }));
            return self.err(if origin == OPTION && self.origin(&ret) == RESULT {
                d.help("turn the `Option` into a `Result` with `.ok_or(error)?`")
            } else {
                d.help(format!("declare `-> {kind}[...]`, or handle the failure here with `match` or `.unwrap_or(...)`"))
            });
        }
        let Ty::Struct(to) = ret else { unreachable!() };
        if origin == RESULT && self.structs[from].args[1] != self.structs[to].args[1] {
            let (a, b) = (self.show(&self.structs[from].args[1]), self.show(&self.structs[to].args[1]));
            return self.err(Diag::error(span, format!("this fails with `{a}`, but the function returns errors of type `{b}`")).help("convert the error in a `match`"));
        }
        let ty = self.structs[from].args[0].clone();
        Ok(Operand::Value(Expr { kind: Kind::Try(Box::new(v), OnFail::Return(to)), ty, span }))
    }

    /// `d[key]` on a dictionary is the place `d.vals[slot of key]`.
    fn dict_place(&mut self, mut p: Place, sid: usize, key: &ast::Expr, span: Span) -> R<Operand> {
        // The dictionary is mentioned twice (lookup, then access), so naming it must not have effects.
        let pure = |p: &Place| p.local().is_some() && p.proj.iter().all(|(pr, _)| match pr {
            Proj::Field(_) => true,
            Proj::Index(i) => matches!(&i.kind, Kind::Int(_)) || matches!(&i.kind, Kind::Copy(q) if q.local().is_some() && q.proj.iter().all(|(x, _)| matches!(x, Proj::Field(_)))),
        });
        if !pure(&p) {
            return self.err(Diag::error(p.span, "index a dictionary through a variable").help("store this dictionary or index in a variable first, or use `.get(key)`"));
        }
        let (kt, vt) = (self.structs[sid].args[0].clone(), self.structs[sid].args[1].clone());
        let k = self.arg_read(key, Some(&kt))?;
        self.expect(&k, &kt, None)?;
        let id = self.instantiate_fn(&format!("{DICT}.slot"), vec![kt, vt.clone()], Some(span))?;
        let d = Expr { kind: Kind::Borrow(p.clone()), ty: Ty::Struct(sid), span: p.span };
        let slot = Expr { kind: Kind::Call { func: id, args: vec![d, k], recv_last: true }, ty: Ty::Int, span };
        let slot = builtin(Builtin::Found, vec![slot], Ty::Int, span, false);
        let f = self.structs[sid].fields.iter().position(|f| f.0 == "_vals").unwrap();
        p.proj.push((Proj::Field(f), Ty::List(Box::new(vt.clone()))));
        p.proj.push((Proj::Index(slot), vt));
        p.span = span;
        Ok(Operand::Place(p))
    }

    /// `int`, `float`, or a type parameter with the constraint `Number`.
    fn is_number(&self, t: &Ty) -> bool {
        matches!(t, Ty::Int | Ty::Float) || self.opaque_has(t, "Number")
    }
    fn opaque_has(&self, t: &Ty, constraint: &str) -> bool {
        matches!(t, Ty::Struct(i) if self.opaque.get(i).is_some_and(|k| k.contains(&(format!("{STD}.{constraint}"), vec![]))))
    }

    // ---- expressions ----

    fn expect(&mut self, e: &Expr, want: &Ty, decl: Option<Span>) -> R<()> {
        if e.ty == *want {
            return Ok(());
        }
        let (w, f) = (self.show(want), self.show(&e.ty));
        let mut d = Diag::error(e.span, format!("expected `{w}`, found `{f}`"));
        if let Some(s) = decl {
            d = d.note(s, format!("declared as `{w}` here"));
        }
        d.help = match (want, &e.ty) {
            (Ty::Float, Ty::Int) => Some("convert explicitly with `float(...)`".into()),
            (Ty::Int, Ty::Float) => Some("convert explicitly with `int(...)`, which truncates toward zero".into()),
            (Ty::Str, t) if t.is_scalar() => Some("convert with `str(...)` or use an f-string".into()),
            (Ty::Int, Ty::Byte) => Some("convert explicitly with `int(...)`".into()),
            (Ty::Byte, Ty::Int) => Some("convert explicitly with `byte(...)`".into()),
            _ => None,
        };
        self.err(d)
    }

    /// Type of an assignment target without reporting errors (used to guide literals).
    fn peek_ty(&mut self, e: &ast::Expr) -> Option<Ty> {
        match &e.kind {
            ast::Kind::Name(n) => self.lookup(n).map(|l| self.locals[l].ty.clone()),
            ast::Kind::Attr(b, f, _) => match self.peek_ty(b)? {
                Ty::Struct(i) => self.structs[i].fields.iter().find(|x| x.0 == *f).map(|x| x.1.clone()),
                _ => None,
            },
            ast::Kind::Index(b, _) => match self.peek_ty(b)? {
                Ty::List(t) => Some(*t),
                t if self.origin(&t) == DICT => match t {
                    Ty::Struct(i) => Some(self.structs[i].args[1].clone()),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        }
    }

    fn place_any(&mut self, e: &ast::Expr, want: Option<&Ty>) -> R<Place> {
        Ok(match self.operand(e, want)? {
            Operand::Place(p) => p,
            Operand::Value(v) => Place { root_ty: v.ty.clone(), span: e.span, root: Root::Temp(Box::new(v)), proj: vec![] },
        })
    }

    fn place_mut(&mut self, e: &ast::Expr, what: &str, reads: bool) -> R<Place> {
        // A plain `x = ...` does not count as a use of `x` for the unused-variable lint.
        let before = match &e.kind {
            ast::Kind::Name(n) => self.lookup(n).map(|l| (l, self.locals[l].read)),
            _ => None,
        };
        let p = self.place_any(e, None)?;
        if let (Some((l, r)), false) = (before, reads) {
            self.locals[l].read = r;
        }
        self.writable(p, e.span, what)
    }

    fn writable(&mut self, p: Place, span: Span, what: &str) -> R<Place> {
        let Some(l) = p.local() else {
            return self.err(Diag::error(span, format!("cannot {what} a temporary value")).help("store it in a variable first"));
        };
        let loc = &self.locals[l];
        if let Some(why) = loc.immutable {
            let n = &loc.name;
            let d = Diag::error(span, format!("cannot {what} `{n}`: it is {why}")).note(loc.span, "declared here");
            return self.err(match why {
                PARAM => d.help(format!("declare it `mut {n}` to modify the caller's value, or copy it into a new variable")),
                LOOP_VAR => d.help("use `for mut` to modify list elements in place"),
                _ => d.help("use `match mut` to modify the value in place"),
            });
        }
        Ok(p)
    }

    /// An owned value: copies cheap types, moves the rest.
    fn value(&mut self, e: &ast::Expr, want: Option<&Ty>) -> R<Expr> {
        let o = self.operand(e, want)?;
        self.own(o, e.span)
    }

    fn own(&mut self, o: Operand, span: Span) -> R<Expr> {
        let p = match o {
            // A slice used as a value is a copy of that part.
            Operand::Value(v) if matches!(v.kind, Kind::View(..)) => {
                self.check_clonable(&v.ty, span)?;
                let ty = v.ty.clone();
                return Ok(builtin(Builtin::Clone, vec![v], ty, span, false));
            }
            Operand::Value(v) => return Ok(v),
            Operand::Place(p) => p,
        };
        let ty = p.ty().clone();
        if is_copy(&self.structs, &ty) {
            return Ok(Expr { kind: Kind::Copy(p), ty, span });
        }
        let t = self.show(&ty);
        if !p.proj.is_empty() {
            return self.err(
                Diag::error(span, format!("cannot move a `{t}` out of a list or struct"))
                    .code("E04")
                    .label("this would leave a hole behind")
                    .why("the container owns the value and will free it; moving it out would free it twice")
                    .help("use `.clone()` to copy it"),
            );
        }
        if let Some(l) = p.local() {
            let loc = &self.locals[l];
            if loc.storage == Storage::Ref {
                let n = loc.name.clone();
                let d = Diag::error(span, format!("cannot move `{n}`: it is borrowed, not owned")).note(loc.span, "borrowed here");
                let help = match loc.immutable {
                    Some(PARAM) => format!("declare the parameter `own {n}` to take ownership, or use `{n}.clone()`"),
                    Some(BINDING) => format!("use `match own ...` to take the value apart, or `{n}.clone()`"),
                    _ => "use `.clone()` to copy it".to_string(),
                };
                return self.err(d.code("E03").why("the owner still uses this value and will free it").help(help));
            }
        }
        Ok(Expr { kind: Kind::Move(p), ty, span })
    }

    /// Names starting with `_` in the standard library are not part of its interface.
    fn check_private(&mut self, sid: usize, name: &str, span: Span) -> R<()> {
        if self.module != self.std && name.starts_with('_') && self.structs[sid].origin.starts_with(STD) {
            let t = self.structs[sid].name.clone();
            return self.err(Diag::error(span, format!("`{name}` is internal to `{t}`")));
        }
        Ok(())
    }

    fn operand(&mut self, e: &ast::Expr, want: Option<&Ty>) -> R<Operand> {
        use ast::Kind as K;
        let val = |kind: Kind, ty: Ty| Ok(Operand::Value(Expr { kind, ty, span: e.span }));
        match &e.kind {
            K::Int(v) => {
                if want == Some(&Ty::Float) {
                    return val(Kind::Float(*v as f64), Ty::Float);
                }
                if want == Some(&Ty::Byte) {
                    return match u8::try_from(*v) {
                        Ok(b) => val(Kind::Byte(b), Ty::Byte),
                        Err(_) => self.err(Diag::error(e.span, format!("{v} does not fit in a `byte` (0 to 255)"))),
                    };
                }
                match i64::try_from(*v) {
                    // `x: T = 0` with `T: Number`
                    Ok(v) if want.is_some_and(|t| self.is_number(t) && matches!(t, Ty::Struct(_))) => val(Kind::Int(v), want.unwrap().clone()),
                    Ok(v) => val(Kind::Int(v), Ty::Int),
                    Err(_) => self.err(Diag::error(e.span, "integer literal is too large for `int` (64-bit)")),
                }
            }
            K::Float(v) => val(Kind::Float(*v), Ty::Float),
            K::Bool(v) => val(Kind::Bool(*v), Ty::Bool),
            // `s[i] == "x"`
            K::Str(s) if want == Some(&Ty::Byte) && s.len() == 1 => val(Kind::Byte(s.as_bytes()[0]), Ty::Byte),
            K::Str(s) => val(Kind::Str(s.clone()), Ty::Str),
            K::FStr(ps) => {
                let mut out = vec![];
                for p in ps {
                    out.push(match p {
                        ast::FPart::Lit(s) => FmtPart::Lit(s.clone()),
                        ast::FPart::Expr(e, prec) => self.fmt_part(e, *prec)?,
                    });
                }
                val(Kind::Format(out), Ty::Str)
            }
            K::Name(n) => {
                if let Some(l) = self.lookup(n) {
                    self.locals[l].read = true;
                    let ty = self.locals[l].ty.clone();
                    return Ok(Operand::Place(Place { root: Root::Local(l), proj: vec![], root_ty: ty, span: e.span }));
                }
                if self.poisoned.contains(n) {
                    return Err(());
                }
                if let Some((q, k)) = call::prelude_variant(n) {
                    return self.construct(q, Some(k), &[], None, want, e.span).map(Operand::Value);
                }
                if let Some(c) = self.consts.get(&self.qualified(n)).copied() {
                    let mut c = c.clone();
                    c.span = e.span;
                    return if matches!(c.kind, K::Int(_) | K::Float(_) | K::Bool(_) | K::Str(_)) { self.operand(&c, want) } else { Err(()) };
                }
                self.undefined(n, e.span)
            }
            K::Try(x) => self.try_expr(x, e.span),
            K::TypeArgs(..) => self.err(Diag::error(e.span, "type arguments are only allowed in a call")),
            K::In(negated, x, c) => {
                let recv = self.operand(c, None)?;
                let t = recv.ty();
                let (q, targs) = match &t {
                    Ty::List(_) => (format!("{STD}.list_contains"), None),
                    Ty::Str => (format!("{STD}.str_contains"), None),
                    Ty::Struct(i) => (format!("{}.contains", self.structs[*i].origin), Some(self.structs[*i].args.clone())),
                    _ => (String::new(), None),
                };
                if !self.fn_decls.contains_key(&q) {
                    let t = self.show(&t);
                    return self.err(Diag::error(c.span, format!("`in` does not work on `{t}`")).help("it works on lists, strings, dictionaries, sets and types with a `contains` method"));
                }
                let arg = [Arg { name: None, is_mut: false, value: (**x).clone() }];
                let v = self.invoke(&q, Some((recv, c.span)), &arg, targs, None, e.span)?;
                self.expect(&v, &Ty::Bool, None)?;
                Ok(Operand::Value(if *negated { Expr { kind: Kind::Not(Box::new(v)), ty: Ty::Bool, span: e.span } } else { v }))
            }
            K::Slice(b, lo, hi) => {
                let base = self.arg_read(b, None)?;
                if !matches!(base.ty, Ty::List(_) | Ty::Str) {
                    let t = self.show(&base.ty);
                    return self.err(Diag::error(b.span, format!("`{t}` cannot be sliced")));
                }
                let mut end = |x: &Option<Box<ast::Expr>>| -> R<Option<Box<Expr>>> {
                    let Some(x) = x else { return Ok(None) };
                    let v = self.value(x, None)?;
                    self.expect(&v, &Ty::Int, None)?;
                    if matches!(v.kind, Kind::Int(n) if n < 0) {
                        return self.err(Diag::error(x.span, "negative slice bounds are not supported").help("use `len(x) - n`"));
                    }
                    Ok(Some(Box::new(v)))
                };
                let (lo, hi) = (end(lo)?, end(hi)?);
                let ty = base.ty.clone();
                val(Kind::View(Box::new(base), lo, hi), ty)
            }
            K::Attr(b, f, fs) => {
                if let Some(q) = self.enum_ref(b) {
                    let k = self.variant_index(&q, f, *fs)?;
                    return self.construct(&q, Some(k), &[], None, want, e.span).map(Operand::Value);
                }
                if let K::Name(m) = &b.kind {
                    if self.lookup(m).is_none() && self.is_module(m) {
                        if let Some(c) = self.consts.get(&format!("{m}.{f}")).copied() {
                            let mut c = c.clone();
                            c.span = e.span;
                            return self.operand(&c, want);
                        }
                        return self.err(Diag::error(*fs, format!("module `{m}` has no constant `{f}`")));
                    }
                }
                let mut p = self.place_any(b, None)?;
                let t = p.ty().clone();
                if let (Ty::Struct(i), false) = (&t, matches!(&t, Ty::Struct(i) if self.structs[*i].variants.is_some())) {
                    let i = *i;
                    self.check_private(i, f, *fs)?;
                    if let Some(k) = self.structs[i].fields.iter().position(|x| x.0 == *f) {
                        p.proj.push((Proj::Field(k), self.structs[i].fields[k].1.clone()));
                        p.span = e.span;
                        return Ok(Operand::Place(p));
                    }
                }
                let mut d = Diag::error(*fs, format!("`{}` has no field `{f}`", self.show(&t)));
                if let Ty::Struct(i) = t {
                    if self.fn_decls.contains_key(&format!("{}.{f}", self.structs[i].origin)) {
                        d.help = Some(format!("`{f}` is a method; call it with `{f}()`"));
                    } else {
                        d.help = suggest(f, self.structs[i].fields.iter().map(|x| x.0.as_str())).map(|h| format!("did you mean `{h}`?"));
                    }
                }
                self.err(d)
            }
            K::Index(b, i) => {
                let mut p = self.place_any(b, None)?;
                let t = p.ty().clone();
                if let (Ty::Struct(sid), true) = (&t, self.origin(&t) == DICT) {
                    return self.dict_place(p, *sid, i, e.span);
                }
                let ix = self.value(i, None)?;
                self.expect(&ix, &Ty::Int, None)?;
                if let Kind::Int(v) = ix.kind {
                    if v < 0 {
                        return self.err(Diag::error(i.span, "negative indices are not supported").help("use `xs[len(xs) - 1]` for the last element"));
                    }
                }
                match t {
                    Ty::List(el) => {
                        p.proj.push((Proj::Index(ix), *el));
                        p.span = e.span;
                        Ok(Operand::Place(p))
                    }
                    Ty::Str => {
                        let s = Expr { kind: Kind::Borrow(p), ty: Ty::Str, span: b.span };
                        Ok(Operand::Value(builtin(Builtin::StrIndex, vec![s, ix], Ty::Byte, e.span, false)))
                    }
                    t => {
                        let t = self.show(&t);
                        self.err(Diag::error(b.span, format!("`{t}` cannot be indexed")))
                    }
                }
            }
            K::Neg(x) => {
                let v = self.value(x, want)?;
                if !self.is_number(&v.ty) && v.ty != Ty::Float4 {
                    let t = self.show(&v.ty);
                    return self.err(Diag::error(x.span, format!("cannot negate `{t}`")));
                }
                let ty = v.ty.clone();
                val(Kind::Neg(Box::new(v)), ty)
            }
            K::Not(x) => {
                let c = self.cond(x)?;
                val(Kind::Not(Box::new(c)), Ty::Bool)
            }
            K::Logic(and, l, r) => {
                let (l, r) = (self.cond(l)?, self.cond(r)?);
                val(Kind::Logic(*and, Box::new(l), Box::new(r)), Ty::Bool)
            }
            K::IfElse(c, a, b) => {
                let c = self.cond(c)?;
                let a = self.value(a, want)?;
                let at = a.ty.clone();
                let b = self.value(b, Some(&at))?;
                self.expect(&b, &at, Some(a.span))?;
                val(Kind::IfElse(Box::new(c), Box::new(a), Box::new(b)), at)
            }
            K::List(items) => {
                let mut et = match want {
                    Some(Ty::List(t)) => Some((**t).clone()),
                    _ => None,
                };
                let mut out = vec![];
                for it in items {
                    let v = self.value(it, et.as_ref())?;
                    if v.ty == Ty::Unit {
                        return self.err(Diag::error(it.span, "this call returns nothing"));
                    }
                    if let Some(t) = &et {
                        let t = t.clone();
                        self.expect(&v, &t, None)?;
                    }
                    et = Some(v.ty.clone());
                    out.push(v);
                }
                match et {
                    Some(t) => val(Kind::List(out), Ty::List(Box::new(t))),
                    None => self.err(
                        Diag::error(e.span, "cannot tell the element type of this empty list").help("annotate it, e.g. `xs: List[int] = []`"),
                    ),
                }
            }
            K::Comp { elem, var, iter, cond } => {
                self.push();
                let want_el = match want {
                    Some(Ty::List(t)) => Some((**t).clone()),
                    _ => None,
                };
                let out = self.local("[comprehension]", Ty::Unit, e.span, Storage::Owned, None);
                self.locals[out].read = true;
                let mut ety = Ty::Unit;
                let place = |t: &Ty| Place { root: Root::Local(out), proj: vec![], root_ty: Ty::List(Box::new(t.clone())), span: e.span };
                let r = self.for_loop(var, false, iter, &mut |cx| {
                    let c = cond.as_ref().map(|c| cx.cond(c)).transpose()?;
                    let v = cx.value(elem, want_el.as_ref())?;
                    if v.ty == Ty::Unit {
                        return cx.err(Diag::error(elem.span, "this call returns nothing"));
                    }
                    ety = v.ty.clone();
                    let recv = Expr { ty: Ty::List(Box::new(ety.clone())), kind: Kind::BorrowMut(place(&ety)), span: e.span };
                    let push = builtin(Builtin::Append, vec![recv, v], Ty::Unit, e.span, true);
                    let push = Stmt { kind: StmtKind::Expr(push), span: e.span };
                    Ok(vec![match c {
                        Some(c) => Stmt { kind: StmtKind::If(c, vec![push], vec![]), span: e.span },
                        None => push,
                    }])
                });
                self.pop();
                let r = r?;
                let lt = Ty::List(Box::new(ety.clone()));
                self.locals[out].ty = lt.clone();
                let empty = Expr { kind: Kind::List(vec![]), ty: lt.clone(), span: e.span };
                let body = vec![Stmt { kind: StmtKind::Let(out, empty), span: e.span }, Stmt { kind: r, span: e.span }];
                let res = Expr { kind: Kind::Move(place(&ety)), ty: lt.clone(), span: e.span };
                val(Kind::Block(body, Box::new(res)), lt)
            }
            K::Bin(op, l, r) => self.binary(e, *op, l, r, want).map(Operand::Value),
            K::Call(c, args) => self.call(e, c, args, want).map(Operand::Value),
        }
    }

    fn undefined<T>(&mut self, n: &str, span: Span) -> R<T> {
        let mut d = Diag::error(span, format!("`{n}` is not defined"));
        if let Some(s) = self.ended.get(n) {
            d = d.note(*s, "declared here, inside a block that has ended")
                .help(format!("give `{n}` an initial value before the block"));
        } else if self.fn_decls.contains_key(&self.qualified(n)) || BUILTINS.contains(&n) {
            d = d.help(format!("`{n}` is a function; functions are not values yet, so call it directly"));
        } else {
            let prefix = qualify(self.mod_name(), "");
            let fns = self.fn_decls.keys().chain(self.consts.keys()).chain(self.type_decls.keys());
            let fns = fns.filter_map(|k| k.strip_prefix(&prefix).or(k.strip_prefix(STD).map(|k| &k[1..]))).filter(|k| !k.contains('.') && !k.starts_with('_'));
            let locals = self.scopes.iter().flat_map(|s| s.keys().map(|k| k.as_str()));
            d.help = suggest(n, locals.chain(fns).chain(BUILTINS.iter().copied())).map(|h| format!("did you mean `{h}`?"));
        }
        self.err(d)
    }

    fn fmt_part(&mut self, e: &ast::Expr, prec: Option<u32>) -> R<FmtPart> {
        if let ast::Kind::Str(s) = &e.kind {
            return Ok(FmtPart::Lit(s.clone()));
        }
        let v = self.arg_read(e, None)?;
        if v.ty == Ty::Unit {
            return self.err(Diag::error(e.span, "this call returns nothing, so it cannot be formatted"));
        }
        if prec.is_some() && v.ty != Ty::Float {
            let t = self.show(&v.ty);
            return self.err(Diag::error(e.span, format!("precision only applies to `float`, found `{t}`")));
        }
        let t = v.ty.clone();
        Ok(FmtPart::Val(v, t, prec))
    }

    /// Scalars by value, everything else by pointer.
    fn arg_read(&mut self, e: &ast::Expr, want: Option<&Ty>) -> R<Expr> {
        let o = self.operand(e, want)?;
        Ok(read(o, e.span))
    }

    fn binary(&mut self, e: &ast::Expr, op: BinOp, l: &ast::Expr, r: &ast::Expr, want: Option<&Ty>) -> R<Expr> {
        // `[x] * n`
        if let (BinOp::Mul, ast::Kind::List(items)) = (op, &l.kind) {
            if items.len() != 1 {
                return self.err(Diag::error(l.span, "`[value] * n` takes a list with exactly one element"));
            }
            let et = match want {
                Some(Ty::List(t)) => Some((**t).clone()),
                _ => None,
            };
            let v = self.value(&items[0], et.as_ref())?;
            let n = self.value(r, None)?;
            self.expect(&n, &Ty::Int, None)?;
            self.check_clonable(&v.ty, items[0].span)?;
            let ty = Ty::List(Box::new(v.ty.clone()));
            return Ok(Expr { kind: Kind::Repeat(Box::new(v), Box::new(n)), ty, span: e.span });
        }
        let is_int = |e: &ast::Expr| matches!(e.kind, ast::Kind::Int(_));
        let arith = matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div);
        let hint = want.filter(|t| arith && **t == Ty::Float).cloned();
        // Literals adopt the type of the other operand: `2 * x` works for float `x`.
        let (lv, rv);
        if is_int(l) && !is_int(r) {
            let rt = self.arg_read(r, hint.as_ref())?;
            rv = rt;
            let t = rv.ty.clone();
            lv = self.arg_read(l, Some(if t == Ty::Float4 { &Ty::Float } else { &t }))?;
        } else {
            lv = self.arg_read(l, hint.as_ref())?;
            let t = lv.ty.clone();
            rv = self.arg_read(r, Some(if t == Ty::Float4 { &Ty::Float } else { &t }))?;
        }
        let (mut lv, mut rv) = (lv, rv);
        // float4 op float broadcasts the scalar.
        if lv.ty == Ty::Float4 && rv.ty == Ty::Float {
            rv = builtin(Builtin::Splat4, vec![rv], Ty::Float4, r.span, false);
        } else if rv.ty == Ty::Float4 && lv.ty == Ty::Float {
            lv = builtin(Builtin::Splat4, vec![lv], Ty::Float4, l.span, false);
        }
        if let (BinOp::Lt, Ty::Struct(i), true) = (op, &lv.ty, lv.ty == rv.ty) {
            let q = format!("{}.less", self.structs[*i].origin);
            if self.fn_decls.contains_key(&q) {
                let id = self.instantiate_fn(&q, self.structs[*i].args.clone(), Some(e.span))?;
                let g = &self.sigs[id];
                let by_ref = |k: usize| g.params.get(k).is_some_and(|p| p.1 == Conv::Borrow && p.2 == lv.ty);
                if g.params.len() != 2 || !by_ref(0) || !by_ref(1) || g.ret != Ty::Bool {
                    let d = Diag::error(g.span, "to define `<`, this must be `def less(self, other: T) -> bool:`, with `T` the type itself");
                    return self.err(d.note(e.span, "used here"));
                }
                return Ok(Expr { kind: Kind::Call { func: id, args: vec![lv, rv], recv_last: false }, ty: Ty::Bool, span: e.span });
            }
        }
        let ty = self.bin_ty(op, &lv.ty, &rv.ty, l.span, r.span, e.span)?;
        if matches!(lv.ty, Ty::Struct(i) if self.opaque.contains_key(&i)) {
            return Ok(Expr { kind: Kind::Bin(op, Box::new(lv), Box::new(rv)), ty, span: e.span });
        }
        if lv.ty == Ty::Str {
            let b = if op == BinOp::Add { Builtin::StrCat } else { Builtin::StrCmp(op) };
            return Ok(builtin(b, vec![lv, rv], ty, e.span, false));
        }
        if !lv.ty.is_scalar() {
            let eq = builtin(Builtin::Eq, vec![lv, rv], Ty::Bool, e.span, false);
            return Ok(if op == BinOp::Eq { eq } else { Expr { kind: Kind::Not(Box::new(eq)), ty: Ty::Bool, span: e.span } });
        }
        Ok(Expr { kind: Kind::Bin(op, Box::new(lv), Box::new(rv)), ty, span: e.span })
    }

    fn bin_ty(&mut self, op: BinOp, l: &Ty, r: &Ty, ls: Span, rs: Span, span: Span) -> R<Ty> {
        use BinOp::*;
        if l == r {
            let ok = match l {
                Ty::Int => op != Div,
                Ty::Float => op.is_cmp() || matches!(op, Add | Sub | Mul | Div),
                Ty::Float4 => matches!(op, Add | Sub | Mul | Div),
                Ty::Byte => op.is_cmp(),
                Ty::Bool => matches!(op, Eq | Ne),
                Ty::Str => op.is_cmp() || op == Add,
                t if self.is_number(t) => op.is_cmp() || matches!(op, Add | Sub | Mul),
                Ty::Struct(_) if op == Lt && self.opaque_has(l, "Order") => true,
                Ty::Struct(_) | Ty::List(_) => matches!(op, Eq | Ne) && self.incomparable(l).is_none(),
                _ => false,
            };
            if ok {
                return Ok(if op.is_cmp() { Ty::Bool } else { l.clone() });
            }
        }
        let (a, b) = (self.show(l), self.show(r));
        let mut d = Diag::error(span, format!("cannot apply `{}` to `{a}` and `{b}`", op.sym()));
        if l != r {
            d.span = rs;
            d = d.label(format!("`{b}`")).note(ls, format!("`{a}`"));
        }
        d.help = match (op, l, r) {
            (Div, Ty::Int, Ty::Int) => Some("use `//` for integer division, or convert with `float(...)` for a fractional result".into()),
            (FloorDiv, Ty::Float, Ty::Float) => Some("use `floor(a / b)`".into()),
            (_, Ty::Int, Ty::Float) | (_, Ty::Float, Ty::Int) => Some("numbers are never converted implicitly; use `float(...)` or `int(...)`".into()),
            (_, Ty::Byte, Ty::Byte) => Some("convert with `int(...)` to do arithmetic on bytes".into()),
            (_, Ty::Bool, Ty::Bool) => Some("use `and` / `or` for logic".into()),
            (Add, Ty::Str, _) | (Add, _, Ty::Str) => Some("use an f-string, e.g. `f\"{x}\"`".into()),
            (Eq | Ne, _, _) if l == r && self.incomparable(l).is_some_and(|n| self.is_opaque(&n)) => {
                self.incomparable(l).map(|n| self.declare_as(&n, "Equal"))
            }
            (_, Ty::Struct(i), _) | (_, _, Ty::Struct(i)) if self.opaque.contains_key(i) => {
                let n = &self.structs[*i].name;
                Some(match op {
                    _ if l != r && self.is_number(&Ty::Struct(*i)) => format!("`{n}` can be `int` or `float`; only integer literals work with both"),
                    _ if l != r => format!("`{n}` can be any type that satisfies its constraints, not just one"),
                    Lt => self.declare_as(n, "Order"),
                    Add | Sub | Mul | Le | Gt | Ge => self.declare_as(n, "Number"),
                    _ => format!("no constraint provides `{}`; pass the operation in through an interface of your own", op.sym()),
                })
            }
            (Lt, Ty::Struct(_), _) if l == r => Some("define `def less(self, other: ...) -> bool` in the type".into()),
            (Add, Ty::List(_), _) => Some("use `.append(...)` to grow a list".into()),
            _ => None,
        };
        self.err(d)
    }
}

fn builtin(op: Builtin, args: Vec<Expr>, ty: Ty, span: Span, recv_last: bool) -> Expr {
    Expr { kind: Kind::Builtin { op, args, recv_last }, ty, span }
}

fn read(o: Operand, span: Span) -> Expr {
    match o {
        Operand::Place(p) => {
            let ty = p.ty().clone();
            let kind = if ty.is_scalar() { Kind::Copy(p) } else { Kind::Borrow(p) };
            Expr { ty, kind, span }
        }
        Operand::Value(v) if v.ty.is_scalar() || v.ty == Ty::Unit || matches!(v.kind, Kind::View(..)) => v,
        Operand::Value(v) => borrow_temp(v),
    }
}

fn borrow_temp(v: Expr) -> Expr {
    Expr { ty: v.ty.clone(), span: v.span, kind: Kind::BorrowTemp(Box::new(v)) }
}

fn diverges(b: &[Stmt]) -> bool {
    b.iter().any(|s| match &s.kind {
        StmtKind::Return(_) => true,
        StmtKind::If(_, a, b) => diverges(a) && diverges(b),
        StmtKind::Match(m) => m.arms.iter().all(|a| diverges(&a.body)),
        StmtKind::Expr(Expr { kind: Kind::Builtin { op: Builtin::Panic, .. }, .. }) => true,
        StmtKind::While(c, b) => matches!(c.kind, Kind::Bool(true)) && !has_break(b),
        _ => false,
    })
}

fn has_break(b: &[Stmt]) -> bool {
    b.iter().any(|s| match &s.kind {
        StmtKind::Break => true,
        StmtKind::If(_, a, b) => has_break(a) || has_break(b),
        StmtKind::Match(m) => m.arms.iter().any(|a| has_break(&a.body)),
        _ => false,
    })
}
