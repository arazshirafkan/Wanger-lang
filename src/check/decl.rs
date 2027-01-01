//! Declarations, type expressions and specialization of generics.
//!
//! Generic functions and types are compiled once per distinct list of type arguments. Their bodies
//! are checked for each such use, so an operation a type does not support is reported together with
//! the use that required it.
use super::*;

pub(super) struct FnDecl<'a> {
    pub module: usize,
    pub f: &'a ast::Func,
    /// Declaration name of the type this is a method of.
    pub owner: Option<String>,
    pub tparams: &'a [String],
    /// More names for types. Only used for methods required by an interface.
    pub extra: Env,
}

pub(super) struct Body<'a> {
    /// Declaration name.
    pub q: String,
    pub module: usize,
    pub f: &'a ast::Func,
    pub env: Env,
    pub used_at: Option<Span>,
    /// Body containing that use.
    pub parent: Option<usize>,
}

/// Instantiations nested deeper than this come from a type or function that grows forever.
const MAX_TYPE_DEPTH: usize = 24;

fn depth(cx: &Cx, t: &Ty) -> usize {
    match t {
        Ty::List(t) => 1 + depth(cx, t),
        Ty::Struct(i) => cx.depths[*i],
        _ => 0,
    }
}

/// `Pair[int, str]`. Long names are cut short: spelled out, `Pair[X, X]` doubles at every level.
fn applied(cx: &Cx, base: &str, args: &[Ty]) -> String {
    if args.is_empty() {
        return base.into();
    }
    let long = format!("{base}[{}]", args.iter().map(|t| cx.show(t)).collect::<Vec<_>>().join(", "));
    if long.len() <= 160 {
        return long;
    }
    let short = |t: &Ty| match t {
        Ty::Struct(i) if !cx.structs[*i].args.is_empty() => format!("{}[...]", display(&cx.structs[*i].origin)),
        Ty::List(_) => "List[...]".into(),
        t => cx.show(t),
    };
    format!("{base}[{}]", args.iter().map(short).collect::<Vec<_>>().join(", "))
}

pub(super) fn type_text(t: &TypeExpr) -> String {
    match t {
        TypeExpr::List(e) => format!("List[{}]", type_text(e)),
        TypeExpr::Name(n, _, a) if a.is_empty() => n.clone(),
        TypeExpr::Name(n, _, a) => format!("{n}[{}]", a.iter().map(type_text).collect::<Vec<_>>().join(", ")),
    }
}

impl<'a> Cx<'a> {
    /// Register all declarations.
    pub(super) fn collect(&mut self) {
        let modules = self.modules;
        let mut seen: HashMap<String, Span> = HashMap::new();
        let mut dup = |cx: &mut Self, q: &str, name: &str, span: Span| {
            if let Some(prev) = seen.insert(q.to_string(), span) {
                cx.diags.push(Diag::error(span, format!("`{name}` is defined more than once")).note(prev, "first defined here"));
            } else if BUILTINS.contains(&name) {
                cx.diags.push(Diag::error(span, format!("`{name}` is a built-in function and cannot be redefined")));
            }
        };
        for (mi, m) in modules.iter().enumerate() {
            for s in &m.structs {
                let q = qualify(&m.name, &s.name);
                dup(self, &q, &s.name, s.span);
                self.type_decls.insert(q.clone(), (mi, s));
                let mut names: HashMap<&str, Span> = HashMap::new();
                for f in &s.methods {
                    if let Some(prev) = names.insert(&f.name, f.span) {
                        self.diags.push(
                            Diag::error(f.span, format!("method `{}` is defined more than once", f.name)).note(prev, "first defined here"),
                        );
                    }
                    if !f.tparams.is_empty() {
                        self.diags.push(Diag::error(f.span, "methods cannot have type parameters of their own").help("use a generic function"));
                    }
                    self.check_bound_names(&f.bounds, &s.tparams, &format!("`{}`", s.name));
                    self.fn_decls.insert(format!("{q}.{}", f.name), FnDecl { module: mi, f, owner: Some(q.clone()), tparams: &s.tparams, extra: Env::new() });
                }
                self.check_members(s);
            }
            for i in &m.interfaces {
                let q = qualify(&m.name, &i.name);
                dup(self, &q, &i.name, i.span);
                self.ifaces.insert(q, (mi, i));
            }
            for (n, sp, e) in &m.consts {
                let q = qualify(&m.name, n);
                dup(self, &q, n, *sp);
                if !matches!(e.kind, ast::Kind::Int(_) | ast::Kind::Float(_) | ast::Kind::Bool(_) | ast::Kind::Str(_)) {
                    self.diags.push(Diag::error(e.span, "a `const` must be a literal"));
                }
                self.consts.insert(q, e);
            }
            for f in &m.funcs {
                let q = qualify(&m.name, &f.name);
                dup(self, &q, &f.name, f.span);
                self.check_bound_names(&f.bounds, &f.tparams, &format!("`{}`", f.name));
                self.fn_decls.insert(q, FnDecl { module: mi, f, owner: None, tparams: &f.tparams, extra: Env::new() });
            }
        }
        self.collect_interfaces();
    }

    /// Specialize everything that has no type parameters.
    pub(super) fn start(&mut self) {
        let modules = self.modules;
        // Everything that is not generic is checked even if unused. The standard library is not.
        for m in &modules[..self.std] {
            for s in m.structs.iter().filter(|s| s.tparams.is_empty()) {
                let _ = self.instantiate_type(&qualify(&m.name, &s.name), vec![], s.span);
            }
        }
        for m in &modules[..self.std] {
            for f in m.funcs.iter().filter(|f| f.tparams.is_empty()) {
                let _ = self.instantiate_fn(&qualify(&m.name, &f.name), vec![], None);
            }
            for s in m.structs.iter().filter(|s| s.tparams.is_empty()) {
                for f in &s.methods {
                    let _ = self.instantiate_fn(&format!("{}.{}", qualify(&m.name, &s.name), f.name), vec![], None);
                }
            }
        }
    }

    fn check_members(&mut self, s: &ast::Struct) {
        let mut groups: Vec<&[ast::Field]> = vec![&s.fields];
        if let Some(vs) = &s.variants {
            for (i, (n, sp, fs)) in vs.iter().enumerate() {
                if vs[..i].iter().any(|v| v.0 == *n) {
                    self.diags.push(Diag::error(*sp, format!("variant `{n}` is declared twice")));
                }
                groups.push(fs);
            }
            if vs.is_empty() {
                self.diags.push(Diag::error(s.span, format!("enum `{}` has no variants", s.name)));
            }
        } else if s.fields.is_empty() {
            self.diags.push(Diag::error(s.span, format!("struct `{}` has no fields", s.name)));
        }
        for g in groups {
            for (i, f) in g.iter().enumerate() {
                if g[..i].iter().any(|x| x.name == f.name) {
                    self.diags.push(Diag::error(f.span, format!("field `{}` is declared twice", f.name)));
                }
            }
        }
    }

    // ---- names ----

    pub(super) fn mod_name(&self) -> &'a str {
        &self.modules[self.module].name
    }

    /// Resolve `name` or `module.name` from the current module, falling back to the standard library.
    pub(super) fn qualified(&self, name: &str) -> String {
        if name.contains('.') {
            return name.to_string();
        }
        let q = qualify(self.mod_name(), name);
        let known = |q: &str| self.fn_decls.contains_key(q) || self.type_decls.contains_key(q) || self.consts.contains_key(q) || self.ifaces.contains_key(q);
        let std = format!("{STD}.{name}");
        // Names with a leading underscore are internal to the standard library.
        if !known(&q) && !name.starts_with('_') && known(&std) { std } else { q }
    }
    pub(super) fn is_module(&self, n: &str) -> bool {
        self.modules[self.module].imports.iter().any(|i| i.0 == n)
    }

    // ---- types ----

    pub(super) fn ty(&mut self, t: &TypeExpr) -> R<Ty> {
        let (n, span, args) = match t {
            TypeExpr::List(e) => return Ok(Ty::List(Box::new(self.ty(e)?))),
            TypeExpr::Name(n, span, args) => (n, *span, args),
        };
        let scalar = match n.as_str() {
            "int" => Some(Ty::Int),
            "float" => Some(Ty::Float),
            "bool" => Some(Ty::Bool),
            "byte" => Some(Ty::Byte),
            "str" => Some(Ty::Str),
            "float4" => Some(Ty::Float4),
            // `Result[None]`
            "None" => Some(Ty::Struct(self.instantiate_type(NOTHING, vec![], span)?)),
            _ => self.env.get(n).cloned(),
        };
        if let Some(t) = scalar {
            if !args.is_empty() {
                return self.err(Diag::error(span, format!("`{n}` takes no type arguments")));
            }
            return Ok(t);
        }
        if let Some((m, _)) = n.split_once('.') {
            if !self.is_module(m) {
                return self.err(Diag::error(span, format!("module `{m}` is not imported")).help(format!("add `import {m}`")));
            }
        }
        let q = self.qualified(n);
        if let Some((_, s)) = self.type_decls.get(&q).copied() {
            let mut v = vec![];
            for a in args {
                v.push(self.ty(a)?);
            }
            // `Result[T]` means `Result[T, Error]`.
            if q == RESULT && v.len() == 1 {
                let e = self.instantiate_type(ERROR, vec![], span)?;
                v.push(Ty::Struct(e));
            }
            if v.len() != s.tparams.len() {
                return self.err(
                    Diag::error(span, format!("`{n}` takes {} type argument{}, found {}", s.tparams.len(), if s.tparams.len() == 1 { "" } else { "s" }, v.len()))
                        .help(format!("write `{n}[{}]`", s.tparams.join(", "))),
                );
            }
            return Ok(Ty::Struct(self.instantiate_type(&q, v, span)?));
        }
        if self.ifaces.contains_key(&q) {
            return self.err(
                Diag::error(span, format!("`{n}` is an interface, not a type"))
                    .help(format!("use it as a constraint, e.g. `def f[T: {n}](x: T)`; the function is then compiled for each type it is used with")),
            );
        }
        let known = ["int", "float", "bool", "byte", "str", "List", "float4"];
        let hint = suggest(n, known.into_iter().chain(self.type_decls.keys().map(|s| display(s))).chain(self.env.keys().map(|s| s.as_str())));
        let mut d = Diag::error(span, format!("unknown type `{n}`"));
        d.help = match n.as_str() {
            "list" => Some("the list type is `List[T]`, e.g. `List[int]`".into()),
            "string" | "String" => Some("the string type is `str`".into()),
            "i64" | "i32" | "long" => Some("the integer type is `int` (64-bit)".into()),
            "f64" | "double" => Some("the floating-point type is `float` (64-bit)".into()),
            "dict" => Some("the map type is `Dict[K, V]`".into()),
            "set" => Some("the set type is `Set[T]`".into()),
            "Self" => Some("`Self` is only available in an `interface`; write the name of the type".into()),
            "Optional" => Some("write `Option[T]`".into()),
            _ => hint.map(|h| format!("did you mean `{h}`?")),
        };
        self.err(d)
    }

    /// Evaluate `t` as written in another module, with its type parameters bound.
    pub(super) fn ty_in(&mut self, module: usize, env: &Env, t: &TypeExpr) -> R<Ty> {
        let saved = (self.module, std::mem::replace(&mut self.env, env.clone()));
        self.module = module;
        let r = self.ty(t);
        (self.module, self.env) = saved;
        r
    }

    /// Bind type parameters in `t` by matching it against an actual type. Mismatches are left to the
    /// ordinary type check that follows.
    pub(super) fn unify(&self, module: usize, t: &TypeExpr, actual: &Ty, tparams: &[String], env: &mut Env) {
        match (t, actual) {
            (TypeExpr::List(e), Ty::List(a)) => self.unify(module, e, a, tparams, env),
            (TypeExpr::Name(n, _, args), _) if args.is_empty() => {
                if tparams.contains(n) && *actual != Ty::Unit {
                    env.entry(n.clone()).or_insert_with(|| actual.clone());
                }
            }
            (TypeExpr::Name(n, _, args), Ty::Struct(i)) => {
                let s = &self.structs[*i];
                if display(&s.origin) == n || s.origin == qualify(&self.modules[module].name, n) {
                    for (t, a) in args.iter().zip(&s.args) {
                        self.unify(module, t, a, tparams, env);
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn bound(t: &TypeExpr, tparams: &[String], env: &Env) -> bool {
        match t {
            TypeExpr::List(e) => Self::bound(e, tparams, env),
            TypeExpr::Name(n, _, args) => (!tparams.contains(n) || env.contains_key(n)) && args.iter().all(|a| Self::bound(a, tparams, env)),
        }
    }

    fn too_deep(&mut self, name: &str, args: &[Ty], span: Span) -> R<()> {
        if args.iter().any(|t| depth(self, t) > MAX_TYPE_DEPTH) {
            return self.err(
                Diag::error(span, format!("`{}` needs an endless series of types", display(name)))
                    .help("a generic type or function must not use itself with ever larger type arguments"),
            );
        }
        Ok(())
    }

    pub(super) fn instantiate_type(&mut self, q: &str, args: Vec<Ty>, span: Span) -> R<usize> {
        let key = (q.to_string(), args.clone());
        if let Some(&i) = self.type_ids.get(&key) {
            if self.unmet.contains(&i) {
                return self.meets_constraints(i, span).map(|_| i);
            }
            return Ok(i);
        }
        self.too_deep(q, &args, span)?;
        let (module, s) = self.type_decls[q];
        let id = self.structs.len();
        self.type_ids.insert(key, id);
        let name = applied(self, display(q), &args);
        self.depths.push(1 + args.iter().map(|t| depth(self, t)).max().unwrap_or(0));
        if !s.bounds.is_empty() {
            self.pending.push(Pending { id, at: span, within: self.building.clone() });
        }
        self.structs.push(StructDef { name: name.clone(), origin: q.into(), args: args.clone(), span: s.span, fields: vec![], copy: false, variants: None, drop: None });
        let env: Env = s.tparams.iter().cloned().zip(args.iter().cloned()).collect();
        self.nesting += 1;
        // A definition being checked is not a use.
        self.building.push((span, if span == s.span { String::new() } else { name }));
        let mut fields = vec![];
        for f in &s.fields {
            if let Ok(t) = self.ty_in(module, &env, &f.ty) {
                fields.push((f.name.clone(), t));
            }
        }
        if let Some(vs) = &s.variants {
            fields.push(("tag".into(), Ty::Int));
            let mut out = vec![];
            for (n, _, fs) in vs {
                let mut used = vec![0];
                let mut payload = vec![];
                for f in fs {
                    let Ok(t) = self.ty_in(module, &env, &f.ty) else { continue };
                    let slot = (1..fields.len()).find(|k| fields[*k].1 == t && !used.contains(k)).unwrap_or_else(|| {
                        fields.push((format!("slot{}", fields.len()), t.clone()));
                        fields.len() - 1
                    });
                    used.push(slot);
                    payload.push((f.name.clone(), t, slot));
                }
                out.push(Variant { name: n.clone(), fields: payload });
            }
            self.structs[id].variants = Some(out);
        }
        self.structs[id].fields = fields;
        self.building.pop();
        self.batch.push(id);
        self.settle();
        if self.unmet.contains(&id) { Err(()) } else { Ok(id) }
    }

    fn meets_constraints(&mut self, id: usize, at: Span) -> R<()> {
        let (q, args) = (self.structs[id].origin.clone(), self.structs[id].args.clone());
        let (module, s) = self.type_decls[&q];
        let env: Env = s.tparams.iter().cloned().zip(args).collect();
        self.require(module, &s.bounds, &env, &q, at)
    }

    /// Leave one level of type construction. At the outermost, all layouts are known and everything that
    /// depends on them follows.
    pub(super) fn settle(&mut self) {
        self.nesting -= 1;
        if self.nesting == 0 {
            let batch = std::mem::take(&mut self.batch);
            self.finish_types(&batch);
            for &i in &batch {
                let (origin, args) = (self.structs[i].origin.clone(), self.structs[i].args.clone());
                let drop = format!("{origin}.drop");
                if let Some(d) = self.fn_decls.get(&drop) {
                    let (f, span) = (d.f, d.f.span);
                    if f.params.len() != 1 || f.params[0].conv != Conv::Mut || f.ret.is_some() {
                        self.diags.push(Diag::error(span, "`drop` must be declared `def drop(mut self):`"));
                    } else {
                        self.structs[i].drop = self.instantiate_fn(&drop, args, None).ok();
                    }
                }
            }
            while let Some(p) = self.pending.pop() {
                let n = self.diags.len();
                if self.meets_constraints(p.id, p.at).is_err() {
                    for d in &mut self.diags[n..] {
                        d.notes.extend(p.within.iter().rev().filter(|w| w.1.contains('[')).map(|(s, n)| (*s, format!("needed by this use of `{n}`"))));
                    }
                    self.unmet.insert(p.id);
                }
            }
        }
    }

    fn has_drop(&self, i: usize) -> bool {
        self.fn_decls.contains_key(&format!("{}.drop", self.structs[i].origin))
    }

    fn finish_types(&mut self, batch: &[usize]) {
        // By-value recursion would give the type infinite size.
        for &id in batch {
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
                let what = if self.structs[id].variants.is_some() { "enum" } else { "struct" };
                self.diags.push(
                    Diag::error(sp, format!("{what} `{n}` contains itself by value"))
                        .help(format!("store children in a `List[{n}]`, which lives on the heap")),
                );
                // Break the cycle so later phases terminate.
                self.structs[id].fields.retain(|f| !matches!(f.1, Ty::Struct(_)));
            }
        }
        // Copyable iff all fields are and there is no `drop` (greatest fixpoint).
        for &i in batch {
            self.structs[i].copy = !self.has_drop(i);
        }
        loop {
            let mut changed = false;
            for &i in batch {
                if self.structs[i].copy && !self.structs[i].fields.iter().all(|f| is_copy(&self.structs, &f.1)) {
                    self.structs[i].copy = false;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
    }

    // ---- functions ----

    pub(super) fn instantiate_fn(&mut self, q: &str, args: Vec<Ty>, used_at: Option<Span>) -> R<usize> {
        let key = (q.to_string(), args.clone());
        if let Some(i) = self.fn_ids.get(&key) {
            return Ok(*i);
        }
        let d = &self.fn_decls[q];
        let (module, f, tparams, owner) = (d.module, d.f, d.tparams, d.owner.clone());
        let extra = d.extra.clone();
        self.too_deep(q, &args, used_at.unwrap_or(f.span))?;
        let mut env: Env = tparams.iter().cloned().zip(args.iter().cloned()).collect();
        env.extend(extra);
        if !f.bounds.is_empty() {
            self.require(module, &f.bounds, &env, q, used_at.unwrap_or(f.span))?;
        }
        let self_ty = match owner {
            Some(o) => Some(self.instantiate_type(&o, args.clone(), f.span)?),
            None => None,
        };
        let name = applied(self, q, &args);
        let first = self.diags.len();
        let saved = (self.module, std::mem::replace(&mut self.env, env.clone()));
        self.module = module;
        let sig = self.signature(name, f, self_ty);
        (self.module, self.env) = saved;
        if let (false, Some(at)) = (env.is_empty(), used_at) {
            for d in &mut self.diags[first..] {
                d.notes.push((at, format!("needed by this use of `{}`", display(q))));
            }
        }
        // Resolving the signature may have instantiated this function already (through `drop`).
        if let Some(i) = self.fn_ids.get(&key) {
            return Ok(*i);
        }
        let id = self.sigs.len();
        self.fn_ids.insert(key, id);
        self.sigs.push(sig);
        self.bodies.push(Body { q: q.into(), module, f, env, used_at, parent: self.current });
        Ok(id)
    }

    fn signature(&mut self, name: String, f: &ast::Func, self_ty: Option<usize>) -> Sig {
        let is_extern = f.body.is_none() && self_ty.is_none();
        let in_std = self.module == self.std;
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
            let scalar = p.conv == Conv::Borrow && matches!(t, Ty::Int | Ty::Float | Ty::Bool | Ty::Byte);
            // Only the bundled runtime may write strings: it knows how their buffers are managed.
            let text = t == Ty::Str && p.conv == Conv::Borrow || p.conv == Conv::Mut && in_std;
            if is_extern && !scalar && !text {
                self.diags.push(
                    Diag::error(p.span, "extern functions can only take `int`, `float`, `bool`, `byte` and read-only `str`")
                        .help("wrap richer C APIs in a small C shim"),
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
        if is_extern && !f.tparams.is_empty() {
            self.diags.push(Diag::error(f.span, "extern functions cannot be generic"));
        }
        let ret = f.ret.as_ref().map_or(Ty::Unit, |t| self.ty(t).unwrap_or(Ty::Unit));
        if is_extern && !matches!(ret, Ty::Unit | Ty::Int | Ty::Float | Ty::Bool | Ty::Byte) {
            self.diags.push(Diag::error(f.span, "extern functions can only return scalars or nothing"));
        }
        Sig { name, span: f.span, params, ret, is_extern }
    }

    // ---- derived operations ----

    /// Why values of this type cannot be duplicated, if so.
    pub(super) fn unclonable(&self, t: &Ty) -> Option<String> {
        match t {
            Ty::List(t) => self.unclonable(t),
            Ty::Struct(i) => {
                let bad = |cx: &Self, t: &Ty| matches!(t, Ty::Struct(k) if cx.has_drop(*k) || cx.unknown(*k, "Clone"));
                if bad(self, t) { Some(self.show(t)) } else { self.any_field(*i, &mut vec![], &bad) }
            }
            _ => None,
        }
    }

    /// Is struct `i` a stand-in for a type parameter that nothing says satisfies `constraint`?
    fn unknown(&self, i: usize, constraint: &str) -> bool {
        self.opaque.get(&i).is_some_and(|known| !known.iter().any(|g| display(&g.0) == constraint && g.0.starts_with(STD)))
    }

    /// Why `==` is not available for this type, if so.
    pub(super) fn incomparable(&self, t: &Ty) -> Option<String> {
        let bad = |cx: &Self, t: &Ty| matches!(t, Ty::Struct(k) if cx.unknown(*k, "Equal"));
        match t {
            Ty::Float4 | Ty::Unit => Some(self.show(t)),
            Ty::List(e) if **e == Ty::Float4 => None,
            Ty::List(e) => self.incomparable(e),
            t if bad(self, t) => Some(self.show(t)),
            Ty::Struct(i) => self.any_field(*i, &mut vec![], &bad),
            _ => None,
        }
    }

    /// Why hashing is not available for this type, if so.
    pub(super) fn unhashable(&self, t: &Ty) -> Option<String> {
        let bad = |cx: &Self, t: &Ty| matches!(t, Ty::Float | Ty::Float4) || matches!(t, Ty::Struct(k) if cx.unknown(*k, "Hash"));
        match t {
            Ty::List(t) => self.unhashable(t),
            t if bad(self, t) => Some(self.show(t)),
            Ty::Struct(i) => self.any_field(*i, &mut vec![], &bad),
            t => bad(self, t).then(|| self.show(t)),
        }
    }

    /// Name of some type satisfying `p` stored anywhere inside struct `i`.
    fn any_field(&self, i: usize, seen: &mut Vec<usize>, p: &dyn Fn(&Self, &Ty) -> bool) -> Option<String> {
        if seen.contains(&i) {
            return None;
        }
        seen.push(i);
        self.structs[i].fields.iter().find_map(|(_, t)| {
            let mut t = t;
            while let Ty::List(e) = t {
                t = e;
            }
            if p(self, t) {
                return Some(self.show(t));
            }
            if let Ty::Struct(k) = t { self.any_field(*k, seen, p) } else { None }
        })
    }

    pub(super) fn show(&self, t: &Ty) -> String {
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
    /// Declaration a struct or enum type comes from.
    pub(super) fn origin(&self, t: &Ty) -> &str {
        if let Ty::Struct(i) = t { &self.structs[*i].origin } else { "" }
    }
}
