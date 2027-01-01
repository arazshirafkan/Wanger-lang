//! Interfaces and constraints on type parameters.
//!
//! An interface is satisfied structurally: a struct or enum conforms if it has the methods, with equal
//! signatures. The constraints in `BUILT_IN` are answered by the compiler, since they stand for operators.
//! Nothing here affects code generation.
//!
//! Declarations that state a constraint are also checked once on their own (`definitions`), with opaque
//! types standing in for the type parameters. An opaque type is a struct without fields whose methods
//! come from its constraints. This happens in a `Cx` of its own, whose output is thrown away.
use super::*;

const BUILT_IN: &[&str] = &["Equal", "Order", "Hash", "Clone", "Copy", "Number"];

/// An interface with its type arguments.
pub(super) type Goal = (String, Vec<Ty>);

/// Why a type does not satisfy an interface.
#[derive(Clone)]
pub(super) struct Why {
    /// A declaration involved has errors, which are reported already.
    pub broken: bool,
    pub reason: String,
    pub help: Option<String>,
}

fn why<T>(reason: String, help: impl Into<Option<String>>) -> Result<T, Why> {
    Err(Why { broken: false, reason, help: help.into() })
}

fn broken(_: ()) -> Why {
    Why { broken: true, reason: String::new(), help: None }
}

/// Parameter kinds and types, including `self`, and the result.
type Shape = (Vec<(Conv, Ty)>, Ty);

/// A specialized type whose constraints wait until the layout of all types involved is known.
pub(super) struct Pending {
    pub id: usize,
    pub at: Span,
    /// Specialized types whose fields led here: where each was used, and its name.
    pub within: Vec<(Span, String)>,
}

/// Built-in constraint name, if `q` is one.
fn built_in(q: &str) -> Option<&str> {
    q.strip_prefix(STD).map(|r| &r[1..]).filter(|n| BUILT_IN.contains(n))
}

/// The standard library spells `xs.sort()` as `list_sort(xs)`.
pub(super) fn spoken(q: &str) -> String {
    match q.strip_prefix(STD).map(|r| &r[1..]) {
        Some(n) if n.starts_with("list_") => format!("List.{}", &n[5..]),
        Some(n) if n.starts_with("str_") => format!("str.{}", &n[4..]),
        _ => display(q).to_string(),
    }
}

fn type_text(t: &TypeExpr) -> String {
    match t {
        TypeExpr::List(e) => format!("List[{}]", type_text(e)),
        TypeExpr::Name(n, _, a) if a.is_empty() => n.clone(),
        TypeExpr::Name(n, _, a) => format!("{n}[{}]", a.iter().map(type_text).collect::<Vec<_>>().join(", ")),
    }
}

impl<'a> Cx<'a> {
    // ---- declarations ----

    /// Resolve an interface mentioned in `module`. Type arguments are left unevaluated.
    fn iface_ref<'t>(&mut self, module: usize, t: &'t TypeExpr) -> R<(String, &'t [TypeExpr])> {
        let saved = std::mem::replace(&mut self.module, module);
        let r = self.iface_ref_here(t);
        self.module = saved;
        r
    }

    fn iface_ref_here<'t>(&mut self, t: &'t TypeExpr) -> R<(String, &'t [TypeExpr])> {
        // The parser rejects `List[...]` here.
        let TypeExpr::Name(n, span, args) = t else { return Err(()) };
        if let Some((m, _)) = n.split_once('.') {
            if !self.is_module(m) {
                return self.err(Diag::error(*span, format!("module `{m}` is not imported")).help(format!("add `import {m}`")));
            }
        }
        let q = self.qualified(n);
        if let Some((_, i)) = self.ifaces.get(&q) {
            let want = i.tparams.len();
            if args.len() != want {
                let d = Diag::error(*span, format!("interface `{n}` takes {want} type argument{}, found {}", if want == 1 { "" } else { "s" }, args.len()));
                return self.err(if want == 0 { d } else { d.help(format!("write `{n}[{}]`", i.tparams.join(", "))) });
            }
            return Ok((q, args));
        }
        let is_type = self.type_decls.contains_key(&q) || ["int", "float", "bool", "byte", "str", "float4"].contains(&n.as_str()) || self.env.contains_key(n);
        if is_type {
            return self.err(Diag::error(*span, format!("`{n}` is a type, not an interface")).help("a constraint names an interface, such as `Order`, or one declared with `interface`"));
        }
        let mut d = Diag::error(*span, format!("unknown interface `{n}`"));
        d.help = suggest(n, self.ifaces.keys().map(|k| display(k))).map(|h| format!("did you mean `{h}`?"));
        self.err(d)
    }

    fn goal(&mut self, module: usize, env: &Env, t: &TypeExpr) -> R<Goal> {
        let (q, args) = self.iface_ref(module, t)?;
        let args = args.iter().map(|a| self.ty_in(module, env, a)).collect::<R<Vec<_>>>()?;
        Ok((q, args))
    }

    /// Validate what does not depend on types, and break inheritance cycles.
    pub(super) fn collect_interfaces(&mut self) {
        let all: Vec<(String, usize, &'a ast::Interface)> = self.ifaces.iter().map(|(q, (m, i))| (q.clone(), *m, *i)).collect();
        for (q, _, i) in &all {
            for (k, f) in i.methods.iter().enumerate() {
                if let Some(prev) = i.methods[..k].iter().find(|g| g.name == f.name) {
                    self.diags.push(Diag::error(f.span, format!("method `{}` is declared twice", f.name)).note(prev.span, "first declared here"));
                }
                if f.name == "drop" {
                    self.diags.push(Diag::error(f.span, "an interface cannot require `drop`").help("it is never called by hand, and every type can be dropped"));
                }
                if !f.tparams.is_empty() || !f.bounds.is_empty() {
                    self.diags.push(Diag::error(f.span, "methods of an interface cannot have type parameters or constraints").help("declare the type parameter on the interface"));
                }
            }
            // Does `q` reach itself through its parents?
            let mut todo = vec![q.clone()];
            let mut seen: Vec<String> = vec![];
            while let Some(x) = todo.pop() {
                let (m, d) = self.ifaces[&x];
                for p in &d.parents {
                    let n = self.diags.len();
                    let r = self.iface_ref(m, p);
                    self.diags.truncate(n); // reported when the interface itself is checked
                    let Ok((p, _)) = r else { continue };
                    if p == *q {
                        self.cyclic.insert(q.clone());
                    }
                    if !seen.contains(&p) {
                        seen.push(p.clone());
                        todo.push(p);
                    }
                }
            }
            if self.cyclic.contains(q) {
                self.diags.push(Diag::error(i.span, format!("interface `{}` includes itself", i.name)));
            }
        }
    }

    fn parents(&mut self, goal: &Goal) -> R<Vec<Goal>> {
        if self.cyclic.contains(&goal.0) {
            return Ok(vec![]);
        }
        let (m, i) = self.ifaces[&goal.0];
        let env: Env = i.tparams.iter().cloned().zip(goal.1.iter().cloned()).collect();
        i.parents.iter().map(|p| self.goal(m, &env, p)).collect()
    }

    /// Check `param` names in constraints of a declaration with these type parameters.
    pub(super) fn check_bound_names(&mut self, bounds: &[ast::Bound], tparams: &[String], what: &str) {
        for b in bounds.iter().filter(|b| !tparams.contains(&b.param)) {
            self.diags.push(Diag::error(b.span, format!("`{}` is not a type parameter of {what}", b.param)));
        }
    }

    // ---- satisfaction ----

    fn shape(&mut self, module: usize, env: &Env, self_ty: &Ty, f: &ast::Func) -> R<Shape> {
        let mut ps = vec![];
        for p in &f.params {
            ps.push((p.conv, match &p.ty {
                Some(t) => self.ty_in(module, env, t)?,
                None => self_ty.clone(),
            }));
        }
        let ret = f.ret.as_ref().map_or(Ok(Ty::Unit), |t| self.ty_in(module, env, t))?;
        Ok((ps, ret))
    }

    /// Declaration of method `name` of `t`, and its type parameters.
    fn method_of(&self, t: &Ty, name: &str) -> Option<(usize, Env, &'a ast::Func)> {
        let Ty::Struct(i) = t else { return None };
        let s = &self.structs[*i];
        let d = self.fn_decls.get(&format!("{}.{name}", s.origin))?;
        let mut env: Env = d.tparams.iter().cloned().zip(s.args.iter().cloned()).collect();
        env.extend(d.extra.iter().map(|(k, v)| (k.clone(), v.clone())));
        Some((d.module, env, d.f))
    }

    /// `def area(mut self, x: int) -> float`, with type parameters filled in.
    fn signature_text(&self, f: &ast::Func, env: &Env) -> String {
        fn fill(cx: &Cx, t: &TypeExpr, env: &Env) -> String {
            match t {
                TypeExpr::List(e) => format!("List[{}]", fill(cx, e, env)),
                TypeExpr::Name(n, _, a) if a.is_empty() => env.get(n).map_or(n.clone(), |t| cx.show(t)),
                TypeExpr::Name(n, _, a) => format!("{n}[{}]", a.iter().map(|t| fill(cx, t, env)).collect::<Vec<_>>().join(", ")),
            }
        }
        let ps: Vec<_> = f.params.iter().map(|p| {
            let conv = match p.conv {
                Conv::Borrow => "",
                Conv::Mut => "mut ",
                Conv::Own => "own ",
            };
            format!("{conv}{}{}", p.name, p.ty.as_ref().map_or(String::new(), |t| format!(": {}", fill(self, t, env))))
        }).collect();
        format!("def {}({}){}", f.name, ps.join(", "), f.ret.as_ref().map_or(String::new(), |t| format!(" -> {}", fill(self, t, env))))
    }

    pub(super) fn show_goal(&self, g: &Goal) -> String {
        let n = display(&g.0);
        if g.1.is_empty() { n.into() } else { format!("{n}[{}]", g.1.iter().map(|t| self.show(t)).collect::<Vec<_>>().join(", ")) }
    }

    /// Does `t` satisfy `goal`? Answers are remembered. A question that comes up while it is being
    /// answered counts as yes, so recursive types work. If the answer turns out to be no, the answers
    /// that may rely on it are forgotten. (A `no` never relies on it: requirements are only combined by "and".)
    pub(super) fn satisfies(&mut self, t: &Ty, goal: &Goal) -> Result<(), Why> {
        let key = (t.clone(), goal.clone());
        match self.solved.get(&key) {
            Some(Some(r)) => return r.clone(),
            Some(None) => return Ok(()),
            None => {}
        }
        self.solved.insert(key.clone(), None);
        let start = self.solved_yes.len();
        let r = self.solve(t, goal);
        if r.is_err() {
            for k in self.solved_yes.drain(start..) {
                self.solved.remove(&k);
            }
        } else {
            self.solved_yes.push(key.clone());
        }
        self.solved.insert(key, Some(r.clone()));
        r
    }

    fn solve(&mut self, t: &Ty, goal: &Goal) -> Result<(), Why> {
        if let Some(n) = built_in(&goal.0) {
            self.solve_built_in(t, n)?;
        }
        for p in self.parents(goal).map_err(broken)? {
            self.satisfies(t, &p).map_err(|w| Why { reason: format!("`{}` includes `{}`, and {}", self.show_goal(goal), self.show_goal(&p), w.reason), ..w })?;
        }
        let (m, i) = self.ifaces[&goal.0];
        let mut env: Env = i.tparams.iter().cloned().zip(goal.1.iter().cloned()).collect();
        env.insert("Self".into(), t.clone());
        for f in &i.methods {
            self.has_method(t, m, &env, f)?;
        }
        Ok(())
    }

    /// Does `t` have the method `f`, which is declared in `module` with `env`?
    fn has_method(&mut self, t: &Ty, module: usize, env: &Env, f: &'a ast::Func) -> Result<(), Why> {
        let text = self.signature_text(f, env);
        let n = &f.name;
        let Ty::Struct(id) = t else {
            return why(format!("it is a built-in type, which has no method `{n}` that an interface could use"), format!("wrap it in a struct with `{text}:`"));
        };
        let Some((m2, env2, g)) = self.method_of(t, n) else {
            let help = if self.opaque.contains_key(id) {
                format!("add a constraint to `{}` that provides it", self.show(t))
            } else {
                format!("add `{text}:` to `{}`", self.show(t))
            };
            return why(format!("it has no method `{n}`"), help);
        };
        let want = self.shape(module, env, t, f).map_err(broken)?;
        let have = self.shape(m2, &env2, t, g).map_err(broken)?;
        if want != have {
            return why(format!("its method `{n}` is `{}`", self.signature_text(g, &env2)), format!("the interface needs `{text}`"));
        }
        self.method_bounds(n, m2, &env2, g)
    }

    fn solve_built_in(&mut self, t: &Ty, name: &str) -> Result<(), Why> {
        if let Ty::Struct(i) = t {
            if let Some(known) = self.opaque.get(i) {
                let goal = (format!("{STD}.{name}"), vec![]);
                if known.contains(&goal) {
                    return Ok(());
                }
                let t = self.show(t);
                // `Order` may also follow from a method `less`, below.
                if name != "Order" || self.method_of(&Ty::Struct(*i), "less").is_none() {
                    return why(format!("nothing is known about `{t}` that implies it"), self.declare_as(&t, name));
                }
            }
        }
        match name {
            "Number" if !matches!(t, Ty::Int | Ty::Float) => why("only `int` and `float` do".into(), None),
            "Copy" if !is_copy(&self.structs, t) => why("it owns memory or has a `drop` method, so assigning it moves it".into(), "ask for `Clone` instead and call `.clone()`".to_string()),
            "Clone" => match self.unclonable(t) {
                Some(n) if self.is_opaque(&n) => why(format!("nothing says that `{n}` can be cloned"), self.declare_as(&n, "Clone")),
                Some(n) => why(format!("`{n}` has a `drop` method, so two copies would release the same resource twice"), None),
                // `x.clone()` calls a method of that name if there is one.
                None => self.defines(t, "clone", 1, t.clone(), &format!("def clone(self) -> {}", self.show(t))).map(|_| ()),
            },
            "Equal" => match self.incomparable(t) {
                Some(n) if self.is_opaque(&n) => why(format!("nothing says that `{n}` can be compared"), self.declare_as(&n, "Equal")),
                Some(n) => why(format!("`==` is not defined for `{n}`"), None),
                None => Ok(()),
            },
            "Hash" => match self.unhashable(t) {
                Some(n) if self.is_opaque(&n) => why(format!("nothing says that `{n}` can be hashed"), self.declare_as(&n, "Hash")),
                Some(n) => why(format!("{} and equal floats can have different bits", if n == self.show(t) { "it is a float type,".into() } else { format!("it contains `{n}`,") }), None),
                None => Ok(()),
            },
            "Order" => match t {
                Ty::Int | Ty::Float | Ty::Byte | Ty::Str => Ok(()),
                Ty::Struct(_) => {
                    let n = self.show(t);
                    match self.defines(t, "less", 2, Ty::Bool, &format!("def less(self, other: {n}) -> bool"))? {
                        true => Ok(()),
                        false => why("it has no method `less`".into(), format!("add `def less(self, other: {n}) -> bool:` to `{n}`")),
                    }
                }
                _ => why(format!("`<` is not defined for `{}`", self.show(t)), None),
            },
            _ => Ok(()),
        }
    }

    /// Does `t` declare `method` itself? If so, it must borrow `n` values of type `t` and return `ret`,
    /// since the language gives it a meaning.
    fn defines(&mut self, t: &Ty, method: &str, n: usize, ret: Ty, text: &str) -> Result<bool, Why> {
        let Some((m, env, f)) = self.method_of(t, method) else { return Ok(false) };
        if self.shape(m, &env, t, f).map_err(broken)? != (vec![(Conv::Borrow, t.clone()); n], ret) {
            return why(format!("its method `{method}` is `{}`", self.signature_text(f, &env)), format!("it must be `{text}`"));
        }
        self.method_bounds(method, m, &env, f)?;
        Ok(true)
    }

    /// Are the constraints met that method `f` itself states?
    fn method_bounds(&mut self, name: &str, module: usize, env: &Env, f: &ast::Func) -> Result<(), Why> {
        for b in &f.bounds {
            let Some(a) = env.get(&b.param).cloned() else { continue };
            let goal = self.goal(module, env, &b.iface).map_err(broken)?;
            self.satisfies(&a, &goal).map_err(|w| Why {
                reason: format!("its method `{name}` needs `{}` to satisfy `{}`, but {}", self.show(&a), self.show_goal(&goal), w.reason),
                ..w
            })?;
        }
        Ok(())
    }

    /// Report each of `bounds` that the types in `env` do not satisfy.
    pub(super) fn require(&mut self, module: usize, bounds: &[ast::Bound], env: &Env, who: &str, at: Span) -> R<()> {
        let mut ok = Ok(());
        for b in bounds {
            let Some(t) = env.get(&b.param).cloned() else { continue };
            let goal = self.goal(module, env, &b.iface)?;
            if let Err(w) = self.satisfies(&t, &goal) {
                ok = Err(());
                if w.broken {
                    continue;
                }
                let mut d = Diag::error(at, format!("`{}` does not satisfy `{}`, which `{}` requires", self.show(&t), self.show_goal(&goal), spoken(who)))
                    .code("E09")
                    .why(w.reason);
                if module != self.std {
                    d = d.note(b.span, format!("required here of `{}`", b.param));
                }
                d.help = w.help;
                self.diags.push(d);
            }
        }
        ok
    }

    // ---- inference ----

    /// Find type parameters that only occur in constraints: given `T: Into[U]` and `T`, the method that
    /// `Into` asks for determines `U`.
    pub(super) fn infer_from_bounds(&mut self, module: usize, bounds: &[ast::Bound], tparams: &[String], env: &mut Env) {
        for _ in 0..tparams.len() {
            let before = env.len();
            for b in bounds {
                let Some(t) = env.get(&b.param).cloned() else { continue };
                self.infer_from(module, &b.iface, &t, tparams, env, 0);
            }
            if env.len() == before {
                return;
            }
        }
    }

    /// When inference fails: report types that cannot satisfy their constraints whatever is inferred.
    pub(super) fn lacks_methods(&mut self, module: usize, bounds: &[ast::Bound], env: &Env, who: &str, at: Span) -> bool {
        for b in bounds {
            let Some(t) = env.get(&b.param).cloned() else { continue };
            let n = self.diags.len();
            let r = self.iface_ref(module, &b.iface);
            self.diags.truncate(n);
            let Ok((q, _)) = r else { continue };
            let (_, i) = self.ifaces[&q];
            let Some(f) = i.methods.iter().find(|f| self.method_of(&t, &f.name).is_none()) else { continue };
            let d = Diag::error(at, format!("`{}` does not satisfy `{}`, which `{}` requires", self.show(&t), type_text(&b.iface), spoken(who)))
                .code("E09")
                .why(format!("it has no method `{}`", f.name))
                .note(b.span, format!("required here of `{}`", b.param));
            self.diags.push(d);
            return true;
        }
        false
    }

    fn infer_from(&mut self, module: usize, iface: &TypeExpr, t: &Ty, tparams: &[String], env: &mut Env, level: usize) {
        let n = self.diags.len();
        let r = self.iface_ref(module, iface);
        self.diags.truncate(n); // reported when the constraint is checked
        let Ok((q, args)) = r else { return };
        if level > 32 || args.iter().all(|a| Self::bound(a, tparams, env)) {
            return;
        }
        let (m, i) = self.ifaces[&q];
        let mut found = Env::new();
        for p in &i.parents {
            self.infer_from(m, p, t, &i.tparams, &mut found, level + 1);
        }
        for f in &i.methods {
            let Some((m2, env2, g)) = self.method_of(t, &f.name) else { continue };
            let Ok((ps, ret)) = self.shape(m2, &env2, t, g) else { continue };
            for (p, (_, a)) in f.params.iter().zip(&ps) {
                if let Some(e) = &p.ty {
                    self.unify(m, e, a, &i.tparams, &mut found);
                }
            }
            if let Some(e) = &f.ret {
                self.unify(m, e, &ret, &i.tparams, &mut found);
            }
        }
        for (a, p) in args.iter().zip(&i.tparams) {
            if let Some(t) = found.get(p) {
                self.unify(module, a, t, tparams, env);
            }
        }
    }

    // ---- opaque types ----

    pub(super) fn is_opaque(&self, name: &str) -> bool {
        self.opaque.keys().any(|i| self.structs[*i].name == name)
    }

    /// Stand-ins for type parameters of which only `bounds` are known.
    fn stand_ins(&mut self, module: usize, tparams: &[(String, Span)], bounds: &[&ast::Bound]) -> Vec<Ty> {
        self.nesting += 1;
        let mut env = Env::new();
        for (n, span) in tparams {
            let id = self.structs.len();
            let origin = format!("<{id}>.{n}");
            self.type_ids.insert((origin.clone(), vec![]), id);
            self.structs.push(StructDef { name: n.clone(), origin, args: vec![], span: *span, fields: vec![], copy: false, variants: None, drop: None });
            self.depths.push(1);
            self.opaque.insert(id, vec![]);
            env.insert(n.clone(), Ty::Struct(id));
        }
        for b in bounds {
            let Some(Ty::Struct(id)) = env.get(&b.param).cloned() else { continue };
            if let Ok(g) = self.goal(module, &env, &b.iface) {
                self.assume(id, g, b.span);
            }
        }
        self.settle();
        tparams.iter().map(|(n, _)| env[n].clone()).collect()
    }

    /// Record that opaque type `id` satisfies `goal`, and give it the methods.
    fn assume(&mut self, id: usize, goal: Goal, at: Span) {
        if self.opaque[&id].contains(&goal) {
            return;
        }
        self.opaque.get_mut(&id).unwrap().push(goal.clone());
        if built_in(&goal.0) == Some("Copy") {
            self.structs[id].copy = true;
        }
        for p in self.parents(&goal).unwrap_or_default() {
            self.assume(id, p, at);
        }
        let (module, i) = self.ifaces[&goal.0];
        let mut extra: Env = i.tparams.iter().cloned().zip(goal.1.iter().cloned()).collect();
        extra.insert("Self".into(), Ty::Struct(id));
        for f in &i.methods {
            let t = Ty::Struct(id);
            let q = format!("{}.{}", self.structs[id].origin, f.name);
            if let Some((m2, env2, g)) = self.method_of(&t, &f.name) {
                let (a, b) = (self.shape(module, &extra, &t, f), self.shape(m2, &env2, &t, g));
                if let (Ok(a), Ok(b)) = (a, b) {
                    if a != b {
                        let d = Diag::error(at, format!("no type can satisfy these constraints: they disagree about method `{}`", f.name))
                            .note(g.span, format!("here it is `{}`", self.signature_text(g, &env2)))
                            .note(f.span, format!("here it is `{}`", self.signature_text(f, &extra)));
                        self.diags.push(d);
                    }
                }
                continue;
            }
            self.fn_decls.insert(q, FnDecl { module, f, owner: Some(self.structs[id].origin.clone()), tparams: &[], extra: extra.clone() });
        }
    }

    /// How to state that type parameter `name` satisfies `needs`.
    pub(super) fn declare_as(&self, name: &str, needs: &str) -> String {
        let known = self.opaque.iter().find(|(i, _)| self.structs[**i].name == name && self.in_scope(**i)).map(|x| x.1);
        match known.and_then(|k| k.first()) {
            Some(g) => format!("add the constraint: `{name}: {} + {needs}`", self.show_goal(g)),
            None => format!("declare it as `{name}: {needs}`"),
        }
    }

    /// Is opaque type `i` one of the type parameters of the body being checked?
    fn in_scope(&self, i: usize) -> bool {
        self.env.is_empty() || self.env.values().any(|t| *t == Ty::Struct(i))
    }
}

/// Check every declaration that states constraints by itself, and the interfaces. Returns what was found
/// and the names of the functions that had errors.
pub(super) fn definitions(modules: &[ast::Module], with_std: bool) -> (Vec<Diag>, HashSet<String>) {
    let mut cx = Cx::new(modules);
    cx.collect();
    cx.diags.clear(); // the main pass reports these
    let std = cx.std;
    let mut roots: HashMap<usize, String> = HashMap::new();
    let mut failed = HashSet::new();
    let named = |v: &[String], s: Span| v.iter().map(|n| (n.clone(), s)).collect::<Vec<_>>();
    for (mi, m) in modules.iter().enumerate().filter(|(i, _)| *i != std || with_std) {
        cx.module = mi;
        for i in &m.interfaces {
            // `Self` and the interface's own parameters are opaque.
            let q = qualify(&m.name, &i.name);
            let mut ps = named(&i.tparams, i.span);
            let n_args = ps.len();
            ps.push(("Self".into(), i.span));
            let ts = cx.stand_ins(mi, &ps, &[]);
            let Ty::Struct(id) = ts[n_args] else { unreachable!() };
            let env: Env = ps.iter().map(|p| p.0.clone()).zip(ts.iter().cloned()).collect();
            // First, since the signatures may rely on it: `def grow(self) -> Wrap[Self]`.
            cx.assume(id, (q, ts[..n_args].to_vec()), i.span);
            for f in &i.methods {
                if f.params.first().map_or(true, |p| p.ty.is_some()) {
                    cx.diags.push(Diag::error(f.span, format!("method `{}` must take `self` first", f.name)));
                }
                for p in f.params.iter().skip(1).filter(|p| p.ty.is_none()) {
                    cx.diags.push(Diag::error(p.span, "`self` is only allowed as the first parameter of a method"));
                }
                let _ = cx.shape(mi, &env, &ts[n_args], f);
            }
            for p in &i.parents {
                let _ = cx.goal(mi, &env, p);
            }
        }
        let mut define = |cx: &mut Cx, q: String, tparams: &[String], bounds: Vec<&ast::Bound>, span: Span, is_type: bool| {
            let n = cx.diags.len();
            let args = cx.stand_ins(mi, &named(tparams, span), &bounds);
            if cx.diags.len() > n {
                // The constraints themselves are wrong.
            } else if is_type {
                let _ = cx.instantiate_type(&q, args, span);
            } else if let Ok(id) = cx.instantiate_fn(&q, args, None) {
                roots.insert(id, q.clone());
            }
            if cx.diags.len() > n {
                failed.insert(q);
            }
        };
        for s in &m.structs {
            let q = qualify(&m.name, &s.name);
            if !s.bounds.is_empty() {
                define(&mut cx, q.clone(), &s.tparams, s.bounds.iter().collect(), s.span, true);
            }
            for f in s.methods.iter().filter(|f| !s.bounds.is_empty() || !f.bounds.is_empty()) {
                define(&mut cx, format!("{q}.{}", f.name), &s.tparams, s.bounds.iter().chain(&f.bounds).collect(), f.span, false);
            }
        }
        for f in m.funcs.iter().filter(|f| !f.bounds.is_empty()) {
            define(&mut cx, qualify(&m.name, &f.name), &f.tparams, f.bounds.iter().collect(), f.span, false);
        }
    }
    let mut id = 0;
    while id < cx.bodies.len() {
        let b = &cx.bodies[id];
        let d = &cx.fn_decls[&b.q];
        let constrained = !d.f.bounds.is_empty() || d.owner.as_ref().is_some_and(|o| cx.type_decls.get(o).is_some_and(|t| !t.1.bounds.is_empty()));
        // Constrained callees are checked by themselves, ordinary functions by the main pass.
        let skip = b.f.body.is_none() || !roots.contains_key(&id) && (constrained || b.env.is_empty());
        if !skip {
            let n = cx.diags.len();
            let f = cx.body(id);
            if let (Some(f), true) = (f, cx.diags[n..].iter().all(|d| d.level != Level::Error)) {
                let m = cx.diags.len();
                cx.diags.extend(crate::borrowck::check(&f));
                cx.trace(id, m);
            }
            if cx.diags[n..].iter().any(|d| d.level == Level::Error) {
                let mut at = Some(id);
                while let Some(k) = at {
                    failed.extend(roots.get(&k).cloned());
                    at = cx.bodies[k].parent;
                }
            }
        }
        id += 1;
    }
    (cx.diags, failed)
}
