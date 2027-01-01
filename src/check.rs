//! Name resolution, type inference and lowering to HIR.
use crate::ast::{self, Arg, BinOp, Conv, TypeExpr};
use crate::diag::{suggest, Diag, Span};
use crate::hir::*;
use std::collections::HashMap;

/// `Err(())` means a diagnostic was already recorded.
type R<T> = Result<T, ()>;

const BUILTINS: &[&str] = &[
    "print", "len", "range", "str", "int", "float", "byte", "float4", "sqrt", "sin", "cos", "exp", "log", "pow",
    "floor", "abs", "min", "max", "read_file", "write_file", "args", "clock",
];

enum Operand {
    Place(Place),
    Value(Expr),
}

struct Cx<'a> {
    modules: &'a [ast::Module],
    structs: Vec<StructDef>,
    struct_ids: HashMap<String, usize>,
    sigs: Vec<Sig>,
    fn_ids: HashMap<String, usize>,
    consts: HashMap<String, &'a ast::Expr>,
    diags: Vec<Diag>,
    // Per function:
    module: usize,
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

pub fn check(modules: &[ast::Module], test_mode: bool) -> (Program, Vec<Diag>) {
    let mut cx = Cx {
        modules,
        structs: vec![],
        struct_ids: HashMap::new(),
        sigs: vec![],
        fn_ids: HashMap::new(),
        consts: HashMap::new(),
        diags: vec![],
        module: 0,
        locals: vec![],
        scopes: vec![],
        ended: HashMap::new(),
        poisoned: vec![],
        ret: Ty::Unit,
        loops: vec![],
    };
    let mut bodies = vec![];
    cx.declare(&mut bodies);
    let mut funcs: Vec<Option<Func>> = vec![];
    for (id, (module, f)) in bodies.iter().enumerate() {
        cx.module = *module;
        funcs.push(f.body.as_ref().map(|b| cx.func(id, f, b)));
    }
    let main = cx.fn_ids.get("main").copied();
    if !test_mode {
        match main {
            None => cx.diags.push(
                Diag::error(Span::default(), "no `main` function").help("add `def main():` as the program entry point"),
            ),
            Some(m) if !cx.sigs[m].params.is_empty() || cx.sigs[m].ret != Ty::Unit => cx.diags.push(
                Diag::error(cx.sigs[m].span, "`main` takes no parameters and returns nothing")
                    .help("use `args()` to read command-line arguments"),
            ),
            _ => {}
        }
    }
    let tests = (0..cx.sigs.len())
        .filter(|&i| {
            let s = &cx.sigs[i];
            s.name.starts_with("test_") && !s.name.contains('.') && s.params.is_empty() && s.ret == Ty::Unit && !s.is_extern
        })
        .collect();
    (Program { structs: cx.structs, sigs: cx.sigs, funcs, tests }, cx.diags)
}

impl<'a> Cx<'a> {
    fn err<T>(&mut self, d: Diag) -> R<T> {
        self.diags.push(d);
        Err(())
    }

    // ---- declarations ----

    fn declare(&mut self, bodies: &mut Vec<(usize, &'a ast::Func)>) {
        let modules = self.modules;
        let mut seen: HashMap<String, Span> = HashMap::new();
        let mut dup = |cx: &mut Self, q: &str, name: &str, span: Span| {
            if let Some(prev) = seen.insert(q.to_string(), span) {
                cx.diags.push(Diag::error(span, format!("`{name}` is defined more than once")).note(prev, "first defined here"));
            } else if BUILTINS.contains(&name) {
                cx.diags.push(Diag::error(span, format!("`{name}` is a built-in function and cannot be redefined")));
            }
        };
        for m in modules {
            for s in &m.structs {
                let q = qualify(&m.name, &s.name);
                dup(self, &q, &s.name, s.span);
                self.struct_ids.insert(q.clone(), self.structs.len());
                self.structs.push(StructDef { name: q, span: s.span, fields: vec![], copy: false });
            }
            for (n, sp, e) in &m.consts {
                let q = qualify(&m.name, n);
                dup(self, &q, n, *sp);
                if !matches!(e.kind, ast::Kind::Int(_) | ast::Kind::Float(_) | ast::Kind::Bool(_) | ast::Kind::Str(_)) {
                    self.diags.push(Diag::error(e.span, "a `const` must be a literal"));
                }
                self.consts.insert(q, e);
            }
        }
        for (mi, m) in modules.iter().enumerate() {
            self.module = mi;
            for s in &m.structs {
                let id = self.struct_ids[&qualify(&m.name, &s.name)];
                let mut fields: Vec<(String, Ty)> = vec![];
                for (n, sp, t) in &s.fields {
                    if fields.iter().any(|f| f.0 == *n) {
                        self.diags.push(Diag::error(*sp, format!("field `{n}` is declared twice")));
                    }
                    if let Ok(t) = self.ty(t) {
                        fields.push((n.clone(), t));
                    }
                }
                if s.fields.is_empty() {
                    self.diags.push(Diag::error(s.span, format!("struct `{}` has no fields", s.name)));
                }
                self.structs[id].fields = fields;
            }
        }
        // By-value recursion would give the struct infinite size.
        for id in 0..self.structs.len() {
            let mut stack = vec![id];
            let mut seen = vec![false; self.structs.len()];
            while let Some(s) = stack.pop() {
                for (_, t) in &self.structs[s].fields {
                    if let Ty::Struct(n) = t {
                        if *n == id {
                            seen[id] = true;
                        } else if !seen[*n] {
                            seen[*n] = true;
                            stack.push(*n);
                        }
                    }
                }
            }
            if seen[id] {
                let (n, sp) = (self.structs[id].name.clone(), self.structs[id].span);
                self.diags.push(
                    Diag::error(sp, format!("struct `{n}` contains itself by value"))
                        .help(format!("store children in a `List[{n}]`, which lives on the heap")),
                );
                // Break the cycle so later phases terminate.
                self.structs[id].fields.retain(|f| !matches!(f.1, Ty::Struct(_)));
            }
        }
        // A struct is copyable iff all its fields are (least fixpoint from "all copyable").
        for s in &mut self.structs {
            s.copy = true;
        }
        loop {
            let mut changed = false;
            for i in 0..self.structs.len() {
                if self.structs[i].copy && !self.structs[i].fields.iter().all(|f| is_copy(&self.structs, &f.1)) {
                    self.structs[i].copy = false;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        for (mi, m) in modules.iter().enumerate() {
            self.module = mi;
            for f in &m.funcs {
                let q = qualify(&m.name, &f.name);
                dup(self, &q, &f.name, f.span);
                self.signature(q, f, None);
                bodies.push((mi, f));
            }
            for s in &m.structs {
                let sq = qualify(&m.name, &s.name);
                let id = self.struct_ids[&sq];
                for f in &s.methods {
                    let q = format!("{sq}.{}", f.name);
                    if let Some(prev) = self.fn_ids.get(&q) {
                        let prev = self.sigs[*prev].span;
                        self.diags.push(
                            Diag::error(f.span, format!("method `{}` is defined more than once", f.name))
                                .note(prev, "first defined here"),
                        );
                    }
                    self.signature(q, f, Some(id));
                    bodies.push((mi, f));
                }
            }
        }
    }

    fn signature(&mut self, q: String, f: &ast::Func, self_ty: Option<usize>) {
        let is_extern = f.body.is_none();
        let mut params = vec![];
        for (i, p) in f.params.iter().enumerate() {
            let t = match (&p.ty, self_ty) {
                (Some(t), _) => self.ty(t).unwrap_or(Ty::Unit),
                (None, Some(id)) if i == 0 => Ty::Struct(id),
                _ => {
                    self.diags.push(Diag::error(p.span, "`self` is only allowed as the first parameter of a method"));
                    Ty::Unit
                }
            };
            if params.iter().any(|(n, _, _): &(String, _, _)| *n == p.name) {
                self.diags.push(Diag::error(p.span, format!("parameter `{}` is declared twice", p.name)));
            }
            if is_extern && (p.conv != Conv::Borrow || !matches!(t, Ty::Int | Ty::Float | Ty::Bool | Ty::Byte)) {
                self.diags.push(
                    Diag::error(p.span, "extern functions can only take `int`, `float`, `bool` and `byte` by value")
                        .help("wrap richer C APIs in a small C shim with a scalar interface"),
                );
            }
            params.push((p.name.clone(), p.conv, t));
        }
        if self_ty.is_some() && f.params.first().map_or(true, |p| p.ty.is_some()) {
            self.diags.push(
                Diag::error(f.span, format!("method `{}` must take `self` first", f.name))
                    .help("use `self` to read, `mut self` to modify, `own self` to consume"),
            );
        }
        let ret = f.ret.as_ref().map_or(Ty::Unit, |t| self.ty(t).unwrap_or(Ty::Unit));
        if is_extern && !matches!(ret, Ty::Unit | Ty::Int | Ty::Float | Ty::Bool | Ty::Byte) {
            self.diags.push(Diag::error(f.span, "extern functions can only return scalars or nothing"));
        }
        self.fn_ids.insert(q.clone(), self.sigs.len());
        self.sigs.push(Sig { name: q, span: f.span, params, ret, is_extern });
    }

    fn mod_name(&self) -> &'a str {
        &self.modules[self.module].name
    }

    /// Resolve `name` or `module.name` from the current module.
    fn qualified(&self, name: &str) -> String {
        match name.split_once('.') {
            Some(_) => name.to_string(),
            None => qualify(self.mod_name(), name),
        }
    }
    fn is_module(&self, n: &str) -> bool {
        self.modules[self.module].imports.iter().any(|i| i.0 == n)
    }

    fn ty(&mut self, t: &TypeExpr) -> R<Ty> {
        match t {
            TypeExpr::List(e) => Ok(Ty::List(Box::new(self.ty(e)?))),
            TypeExpr::Name(n, span) => Ok(match n.as_str() {
                "int" => Ty::Int,
                "float" => Ty::Float,
                "bool" => Ty::Bool,
                "byte" => Ty::Byte,
                "str" => Ty::Str,
                "float4" => Ty::Float4,
                _ => {
                    if let Some((m, _)) = n.split_once('.') {
                        if !self.is_module(m) {
                            return self.err(Diag::error(*span, format!("module `{m}` is not imported")).help(format!("add `import {m}`")));
                        }
                    }
                    if let Some(id) = self.struct_ids.get(&self.qualified(n)) {
                        return Ok(Ty::Struct(*id));
                    }
                    let known = ["int", "float", "bool", "byte", "str", "List", "float4"];
                    let hint = suggest(n, known.into_iter().chain(self.struct_ids.keys().map(|s| s.as_str())));
                    let mut d = Diag::error(*span, format!("unknown type `{n}`"));
                    d.help = match n.as_str() {
                        "list" => Some("the list type is `List[T]`, e.g. `List[int]`".into()),
                        "string" | "String" => Some("the string type is `str`".into()),
                        "i64" | "i32" | "long" => Some("the integer type is `int` (64-bit)".into()),
                        "f64" | "double" => Some("the floating-point type is `float` (64-bit)".into()),
                        "dict" | "Dict" => Some("maps are not implemented yet; see docs/ROADMAP.md".into()),
                        _ => hint.map(|h| format!("did you mean `{h}`?")),
                    };
                    return self.err(d);
                }
            }),
        }
    }

    fn show(&self, t: &Ty) -> String {
        match t {
            Ty::Unit => "nothing".into(),
            Ty::Int => "int".into(),
            Ty::Float => "float".into(),
            Ty::Bool => "bool".into(),
            Ty::Byte => "byte".into(),
            Ty::Float4 => "float4".into(),
            Ty::Str => "str".into(),
            Ty::List(e) => format!("List[{}]", self.show(e)),
            Ty::Struct(i) => self.structs[*i].name.clone(),
        }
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
            let imm = (*conv == Conv::Borrow).then_some("a parameter (read-only by default)");
            let l = self.local(n, t.clone(), p.span, storage, imm);
            self.locals[l].read = true;
            params.push(l);
        }
        let out = self.stmts(body);
        if sig.ret != Ty::Unit && !diverges(&out) && self.diags.iter().all(|d| d.level != crate::diag::Level::Error) {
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
                if !matches!(e.kind, ast::Kind::Call(..)) {
                    return self.err(Diag::error(e.span, "this expression has no effect").help("did you mean to assign or `return` it?"));
                }
                StmtKind::Expr(v)
            }
            S::Assert(e) => StmtKind::Assert(self.cond(e)?),
            S::Assign { target, ty, value } => {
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
            S::Return(e) => {
                if self.loops.contains(&true) {
                    return self.err(Diag::error(s.span, "cannot `return` from inside `parallel for`"));
                }
                let ret = self.ret.clone();
                match e {
                    None if ret == Ty::Unit => StmtKind::Return(None),
                    None => return self.err(Diag::error(s.span, format!("expected a return value of type `{}`", self.show(&ret)))),
                    Some(e) if ret == Ty::Unit => {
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
        const IMM: Option<&str> = Some("a loop variable");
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
        let list = if is_mut { self.place_mut(iter, "iterate mutably over", true)? } else { self.place_any(iter, None)? };
        let Ty::List(elem) = list.ty().clone() else {
            let t = self.show(list.ty());
            let d = Diag::error(iter.span, format!("cannot iterate over `{t}`"));
            return self.err(match list.ty() {
                Ty::Int => d.help("use `range(n)` to count"),
                _ => d.help("`for` works on lists and `range(...)`"),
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

    // ---- expressions ----

    fn plain(&mut self, a: &Arg) -> R<()> {
        if let Some((n, s)) = &a.name {
            return self.err(Diag::error(*s, format!("unexpected named argument `{n}`")).help("only struct constructors take named arguments"));
        }
        if a.is_mut {
            return self.err(Diag::error(a.value.span, "this argument is not modified by the callee; remove `mut`"));
        }
        Ok(())
    }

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
            return self.err(if why.starts_with("a param") {
                d.help(format!("declare it `mut {n}` to modify the caller's value, or copy it into a new variable"))
            } else {
                d.help("use `for mut` to modify list elements in place")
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
            Operand::Value(v) => return Ok(v),
            Operand::Place(p) => p,
        };
        let ty = p.ty().clone();
        if is_copy(&self.structs, &ty) {
            return Ok(Expr { kind: Kind::Copy(p), ty, span: span });
        }
        let t = self.show(&ty);
        if !p.proj.is_empty() {
            return self.err(
                Diag::error(span, format!("cannot move a `{t}` out of a list or struct"))
                    .label("this would leave a hole behind")
                    .help("use `.clone()` to copy it"),
            );
        }
        if let Some(l) = p.local() {
            let loc = &self.locals[l];
            if loc.storage == Storage::Ref {
                let n = loc.name.clone();
                let d = Diag::error(span, format!("cannot move `{n}`: it is borrowed, not owned")).note(loc.span, "borrowed here");
                let help = if loc.immutable == Some("a loop variable") || loc.immutable.is_none() {
                    "use `.clone()` to copy it".to_string()
                } else {
                    format!("declare the parameter `own {n}` to take ownership, or use `{n}.clone()`")
                };
                return self.err(d.help(help));
            }
        }
        Ok(Expr { kind: Kind::Move(p), ty, span: span })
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
                    Ok(v) => val(Kind::Int(v), Ty::Int),
                    Err(_) => self.err(Diag::error(e.span, "integer literal is too large for `int` (64-bit)")),
                }
            }
            K::Float(v) => val(Kind::Float(*v), Ty::Float),
            K::Bool(v) => val(Kind::Bool(*v), Ty::Bool),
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
                if let Some(c) = self.consts.get(&self.qualified(n)).copied() {
                    let mut c = c.clone();
                    c.span = e.span;
                    return if matches!(c.kind, K::Int(_) | K::Float(_) | K::Bool(_) | K::Str(_)) { self.operand(&c, want) } else { Err(()) };
                }
                self.undefined(n, e.span)
            }
            K::Attr(b, f, fs) => {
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
                if let Ty::Struct(i) = t {
                    if let Some(k) = self.structs[i].fields.iter().position(|x| x.0 == *f) {
                        p.proj.push((Proj::Field(k), self.structs[i].fields[k].1.clone()));
                        p.span = e.span;
                        return Ok(Operand::Place(p));
                    }
                }
                let mut d = Diag::error(*fs, format!("`{}` has no field `{f}`", self.show(&t)));
                if let Ty::Struct(i) = t {
                    if self.fn_ids.contains_key(&format!("{}.{f}", self.structs[i].name)) {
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
                if !matches!(v.ty, Ty::Int | Ty::Float | Ty::Float4) {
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
        } else if self.fn_ids.contains_key(&self.qualified(n)) || BUILTINS.contains(&n) {
            d = d.help(format!("`{n}` is a function; functions are not values yet, so call it directly"));
        } else {
            let prefix = qualify(self.mod_name(), "");
            let fns = self.fn_ids.keys().chain(self.consts.keys()).chain(self.struct_ids.keys());
            let fns = fns.filter_map(|k| k.strip_prefix(&prefix)).filter(|k| !k.contains('.'));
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
        let ty = self.bin_ty(op, &lv.ty, &rv.ty, l.span, r.span, e.span)?;
        if lv.ty == Ty::Str {
            let b = if op == BinOp::Add { Builtin::StrCat } else { Builtin::StrCmp(op) };
            return Ok(builtin(b, vec![lv, rv], ty, e.span, false));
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
            (Add, Ty::List(_), _) => Some("use `.append(...)` to grow a list".into()),
            (Eq | Ne, Ty::Struct(_), _) | (Eq | Ne, Ty::List(_), _) => Some("compare fields or elements individually".into()),
            _ => None,
        };
        self.err(d)
    }

    // ---- calls ----

    fn arity<T>(&mut self, name: &str, want: &str, found: usize, span: Span) -> R<T> {
        self.err(Diag::error(span, format!("`{name}` takes {want}, found {found}")))
    }

    fn call(&mut self, e: &ast::Expr, c: &ast::Expr, args: &[Arg], want: Option<&Ty>) -> R<Expr> {
        match &c.kind {
            ast::Kind::Name(n) => {
                if self.lookup(n).is_some() {
                    return self.err(Diag::error(c.span, format!("`{n}` is a variable, not a function")));
                }
                let q = self.qualified(n);
                if let Some(id) = self.fn_ids.get(&q) {
                    return self.call_fn(*id, None, args, e.span);
                }
                if let Some(id) = self.struct_ids.get(&q) {
                    return self.construct(*id, args, e.span);
                }
                if BUILTINS.contains(&n.as_str()) {
                    return self.call_builtin(n, args, e.span, want);
                }
                self.undefined(n, c.span)
            }
            ast::Kind::Attr(b, name, ns) => {
                if let ast::Kind::Name(m) = &b.kind {
                    if self.lookup(m).is_none() && self.is_module(m) {
                        let q = format!("{m}.{name}");
                        if let Some(id) = self.fn_ids.get(&q) {
                            return self.call_fn(*id, None, args, e.span);
                        }
                        if let Some(id) = self.struct_ids.get(&q) {
                            return self.construct(*id, args, e.span);
                        }
                        return self.err(Diag::error(*ns, format!("module `{m}` has no function `{name}`")));
                    }
                }
                self.method(e.span, b, name, *ns, args)
            }
            _ => self.err(Diag::error(c.span, "this is not callable")),
        }
    }

    fn call_fn(&mut self, id: usize, recv: Option<(Operand, Span)>, args: &[Arg], span: Span) -> R<Expr> {
        let sig = self.sigs[id].clone();
        let skip = recv.is_some() as usize;
        if args.len() + skip != sig.params.len() {
            let n = sig.params.len() - skip;
            let list: Vec<_> = sig.params[skip..].iter().map(|(n, _, t)| format!("{n}: {}", self.show(t))).collect();
            return self.err(
                Diag::error(span, format!("`{}` takes {n} argument{}, found {}", sig.name, if n == 1 { "" } else { "s" }, args.len()))
                    .note(sig.span, format!("defined as ({})", list.join(", "))),
            );
        }
        let mut out = vec![];
        for (a, (pn, conv, t)) in args.iter().zip(&sig.params[skip..]) {
            if let Some((n, s)) = &a.name {
                return self.err(Diag::error(*s, format!("unexpected named argument `{n}`")).help("only struct constructors take named arguments"));
            }
            if *conv == Conv::Mut && !a.is_mut {
                return self.err(
                    Diag::error(a.value.span, format!("`{}` modifies `{pn}`; the call must say so", sig.name))
                        .help("write `mut` before the argument"),
                );
            }
            if *conv != Conv::Mut && a.is_mut {
                return self.err(Diag::error(a.value.span, format!("`{}` does not modify `{pn}`; remove `mut`", sig.name)));
            }
            let v = match conv {
                Conv::Borrow => self.arg_read(&a.value, Some(t))?,
                Conv::Own => self.value(&a.value, Some(t))?,
                Conv::Mut => {
                    let p = self.place_mut(&a.value, "modify", true)?;
                    Expr { ty: p.ty().clone(), kind: Kind::BorrowMut(p), span: a.value.span }
                }
            };
            self.expect(&v, t, None)?;
            out.push(v);
        }
        if let Some((o, rs)) = recv {
            let v = match sig.params[0].1 {
                Conv::Borrow => read(o, rs),
                Conv::Own => self.own(o, rs)?,
                Conv::Mut => self.exclusive(o, rs)?,
            };
            out.insert(0, v);
        }
        Ok(Expr { kind: Kind::Call { func: id, args: out, recv_last: skip == 1 }, ty: sig.ret, span })
    }

    fn exclusive(&mut self, o: Operand, span: Span) -> R<Expr> {
        let p = match o {
            Operand::Place(p) => p,
            Operand::Value(v) => Place { root_ty: v.ty.clone(), span, root: Root::Temp(Box::new(v)), proj: vec![] },
        };
        let p = self.writable(p, span, "modify")?;
        Ok(Expr { ty: p.ty().clone(), kind: Kind::BorrowMut(p), span })
    }

    fn construct(&mut self, id: usize, args: &[Arg], span: Span) -> R<Expr> {
        let fields = self.structs[id].fields.clone();
        let name = self.structs[id].name.clone();
        let named = args.iter().any(|a| a.name.is_some());
        let mut vals: Vec<Option<Expr>> = vec![None; fields.len()];
        if args.len() > fields.len() {
            return self.arity(&name, &format!("{} fields", fields.len()), args.len(), span);
        }
        for (i, a) in args.iter().enumerate() {
            let k = match &a.name {
                Some((n, s)) => match fields.iter().position(|f| f.0 == *n) {
                    Some(k) => k,
                    None => {
                        let mut d = Diag::error(*s, format!("`{name}` has no field `{n}`"));
                        d.help = suggest(n, fields.iter().map(|f| f.0.as_str())).map(|h| format!("did you mean `{h}`?"));
                        return self.err(d);
                    }
                },
                None if named => return self.err(Diag::error(a.value.span, "name either all fields or none")),
                None => i,
            };
            // Fields are evaluated and stored in declaration order.
            if named && k != i {
                return self.err(
                    Diag::error(a.name.as_ref().unwrap().1, "named fields must be in declaration order")
                        .help(format!("expected `{}` here", fields[i].0)),
                );
            }
            if a.is_mut {
                return self.err(Diag::error(a.value.span, "`mut` is not allowed here"));
            }
            let v = self.value(&a.value, Some(&fields[k].1))?;
            self.expect(&v, &fields[k].1, None)?;
            vals[k] = Some(v);
        }
        let missing: Vec<_> = fields.iter().zip(&vals).filter(|(_, v)| v.is_none()).map(|(f, _)| format!("`{}`", f.0)).collect();
        if !missing.is_empty() {
            return self.err(Diag::error(span, format!("missing {} in `{name}(...)`", missing.join(", "))));
        }
        Ok(Expr { kind: Kind::Struct(id, vals.into_iter().flatten().collect()), ty: Ty::Struct(id), span })
    }

    fn call_builtin(&mut self, n: &str, args: &[Arg], span: Span, want: Option<&Ty>) -> R<Expr> {
        use Builtin as B;
        if n == "print" {
            return self.err(Diag::error(span, "`print` returns nothing and must be a statement of its own"));
        }
        if n == "range" {
            return self.err(Diag::error(span, "`range` is only allowed in `for ... in range(...)`")
                .help("use `[i for i in range(n)]` to build a list"));
        }
        for a in args {
            self.plain(a)?;
        }
        let lit_float = matches!(n, "sqrt" | "sin" | "cos" | "exp" | "log" | "pow" | "floor" | "float4" | "float");
        let mut v = vec![];
        for a in args {
            // `min(x, 0)` with float x: literals follow the first argument.
            let prev = v.first().map(|e: &Expr| e.ty.clone());
            let w = if lit_float { Some(Ty::Float) } else if matches!(n, "min" | "max" | "abs") { prev.or(want.cloned()) } else { None };
            v.push(self.arg_read(&a.value, w.as_ref())?);
        }
        let n_args = match n {
            "args" | "clock" => 0,
            "pow" | "min" | "max" | "write_file" => 2,
            "float4" if v.len() == 4 => 4,
            _ => 1,
        };
        if v.len() != n_args {
            return self.arity(n, &format!("{n_args} argument{}", if n_args == 1 { "" } else { "s" }), v.len(), span);
        }
        let t0 = v.first().map_or(Ty::Unit, |e| e.ty.clone());
        let (op, ret) = match (n, &t0) {
            ("len", Ty::List(_)) => (B::LenList, Ty::Int),
            ("len", Ty::Str) => (B::LenStr, Ty::Int),
            ("str", t) if *t != Ty::Unit => {
                let kind = Kind::Format(vec![FmtPart::Val(v.pop().unwrap(), t0, None)]);
                return Ok(Expr { kind, ty: Ty::Str, span });
            }
            ("int", Ty::Float) => (B::IntOfFloat, Ty::Int),
            ("int", Ty::Byte | Ty::Bool) => (B::IntOfByte, Ty::Int),
            ("int", Ty::Str) => (B::IntOfStr, Ty::Int),
            ("int", Ty::Int) | ("float", Ty::Float) => return Ok(v.pop().unwrap()),
            ("float", Ty::Int) => (B::FloatOfInt, Ty::Float),
            ("float", Ty::Str) => (B::FloatOfStr, Ty::Float),
            ("byte", Ty::Int) => (B::ByteOfInt, Ty::Byte),
            ("abs" | "min" | "max", Ty::Int | Ty::Float) => {
                if let Some(b) = v.get(1).cloned() {
                    self.expect(&b, &t0, None)?;
                }
                (if n == "abs" { B::Abs } else if n == "min" { B::Min } else { B::Max }, t0.clone())
            }
            ("args", _) => (B::Args, Ty::List(Box::new(Ty::Str))),
            ("clock", _) => (B::Clock, Ty::Float),
            ("read_file", _) => {
                self.expect(&v[0].clone(), &Ty::Str, None)?;
                (B::ReadFile, Ty::Str)
            }
            ("write_file", _) => {
                for a in &v.clone() {
                    self.expect(a, &Ty::Str, None)?;
                }
                (B::WriteFile, Ty::Unit)
            }
            _ if lit_float && n != "float" => {
                for a in &v.clone() {
                    self.expect(a, &Ty::Float, None)?;
                }
                match n {
                    "sqrt" => (B::Sqrt, Ty::Float),
                    "sin" => (B::Sin, Ty::Float),
                    "cos" => (B::Cos, Ty::Float),
                    "exp" => (B::Exp, Ty::Float),
                    "log" => (B::Log, Ty::Float),
                    "pow" => (B::Pow, Ty::Float),
                    "floor" => (B::Floor, Ty::Float),
                    _ if n_args == 4 => (B::Make4, Ty::Float4),
                    _ => (B::Splat4, Ty::Float4),
                }
            }
            _ => {
                let t = self.show(&t0);
                return self.err(Diag::error(v[0].span, format!("`{n}` does not accept `{t}`")));
            }
        };
        Ok(builtin(op, v, ret, span, false))
    }

    fn method(&mut self, span: Span, b: &ast::Expr, name: &str, ns: Span, args: &[Arg]) -> R<Expr> {
        use Builtin as B;
        let recv = self.operand(b, None)?;
        let rt = match &recv {
            Operand::Place(p) => p.ty().clone(),
            Operand::Value(v) => v.ty.clone(),
        };
        if name == "clone" && args.is_empty() && !rt.is_scalar() {
            if let Ty::Struct(i) = &rt {
                if let Some(id) = self.fn_ids.get(&format!("{}.clone", self.structs[*i].name)) {
                    return self.call_fn(*id, Some((recv, b.span)), args, span);
                }
            }
            return Ok(builtin(B::Clone, vec![read(recv, b.span)], rt, span, true));
        }
        if let Ty::Struct(i) = rt {
            let sname = self.structs[i].name.clone();
            if let Some(id) = self.fn_ids.get(&format!("{sname}.{name}")) {
                return self.call_fn(*id, Some((recv, b.span)), args, span);
            }
            let prefix = format!("{sname}.");
            let hint = suggest(name, self.fn_ids.keys().filter_map(|k| k.strip_prefix(&prefix))).map(|h| format!("did you mean `{h}`?"));
            let mut d = Diag::error(ns, format!("`{sname}` has no method `{name}`"));
            d.help = hint;
            return self.err(d);
        }
        for a in args {
            self.plain(a)?;
        }
        // (operation, needs exclusive access, parameter types, result)
        let list_el = if let Ty::List(t) = &rt { Some((**t).clone()) } else { None };
        let (op, excl, params, ret): (B, bool, Vec<Ty>, Ty) = match (&rt, name) {
            (Ty::List(t), "append") => (B::Append, true, vec![(**t).clone()], Ty::Unit),
            (Ty::List(t), "pop") => (B::Pop, true, vec![], (**t).clone()),
            (Ty::List(_), "clear") => (B::Clear, true, vec![], Ty::Unit),
            (Ty::List(_), "swap") => (B::Swap, true, vec![Ty::Int, Ty::Int], Ty::Unit),
            (Ty::List(_), "load4") if list_el == Some(Ty::Float) => (B::Load4, false, vec![Ty::Int], Ty::Float4),
            (Ty::List(_), "store4") if list_el == Some(Ty::Float) => (B::Store4, true, vec![Ty::Int, Ty::Float4], Ty::Unit),
            (Ty::Str, "slice") => (B::StrSlice, false, vec![Ty::Int, Ty::Int], Ty::Str),
            (Ty::Str, "find") => (B::StrFind, false, vec![Ty::Str], Ty::Int),
            (Ty::Str, "split") => (B::StrSplit, false, vec![Ty::Str], Ty::List(Box::new(Ty::Str))),
            (Ty::Float4, "sum") => (B::Sum4, false, vec![], Ty::Float),
            _ => {
                let t = self.show(&rt);
                let cands: &[&str] = match rt {
                    Ty::List(_) => &["append", "pop", "clear", "swap", "clone", "load4", "store4"],
                    Ty::Str => &["slice", "find", "split", "clone"],
                    _ => &[],
                };
                let mut d = Diag::error(ns, format!("`{t}` has no method `{name}`"));
                d.help = match name {
                    "push" | "push_back" => Some("lists grow with `.append(...)`".into()),
                    "len" | "size" | "length" => Some("use `len(x)`".into()),
                    _ => suggest(name, cands.iter().copied()).map(|h| format!("did you mean `{h}`?")),
                };
                return self.err(d);
            }
        };
        if args.len() != params.len() {
            return self.arity(name, &format!("{} argument{}", params.len(), if params.len() == 1 { "" } else { "s" }), args.len(), span);
        }
        let mut out = vec![];
        for (a, t) in args.iter().zip(&params) {
            // `append` stores its argument, so it takes ownership; everything else reads.
            let v = if op == B::Append { self.value(&a.value, Some(t))? } else { self.arg_read(&a.value, Some(t))? };
            self.expect(&v, t, None)?;
            out.push(v);
        }
        let recv = if excl { self.exclusive(recv, b.span)? } else { read(recv, b.span) };
        out.insert(0, recv);
        Ok(builtin(op, out, ret, span, true))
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
        Operand::Value(v) if v.ty.is_scalar() || v.ty == Ty::Unit => v,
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
        StmtKind::While(c, b) => matches!(c.kind, Kind::Bool(true)) && !has_break(b),
        _ => false,
    })
}

fn has_break(b: &[Stmt]) -> bool {
    b.iter().any(|s| match &s.kind {
        StmtKind::Break => true,
        StmtKind::If(_, a, b) => has_break(a) || has_break(b),
        _ => false,
    })
}
