//! Calls: functions, methods, constructors and built-ins.
use super::decl::type_text;
use super::*;

/// Arguments whose type depends on what is expected of them.
fn needs_context(e: &ast::Expr) -> bool {
    match &e.kind {
        ast::Kind::Int(_) | ast::Kind::List(_) => true,
        ast::Kind::Name(n) => n == "None",
        ast::Kind::Call(c, _) => matches!(&c.kind, ast::Kind::Name(n) if prelude_variant(n).is_some()),
        _ => false,
    }
}

/// `Some`, `None`, `Ok` and `Err` can be written without their enum's name.
pub(super) fn prelude_variant(n: &str) -> Option<(&'static str, usize)> {
    Some(match n {
        "Some" => (OPTION, 0),
        "None" => (OPTION, 1),
        "Ok" => (RESULT, 0),
        "Err" => (RESULT, 1),
        _ => return None,
    })
}

fn nothing_value(span: Span) -> ast::Expr {
    let ty = Box::new(ast::Expr { kind: ast::Kind::Name("Nothing".into()), span });
    ast::Expr { kind: ast::Kind::Attr(ty, "Nothing".into(), span), span }
}

fn plural(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

impl<'a> Cx<'a> {
    pub(super) fn plain(&mut self, a: &Arg) -> R<()> {
        if let Some((n, s)) = &a.name {
            return self.err(Diag::error(*s, format!("unexpected named argument `{n}`")).help("only struct constructors take named arguments"));
        }
        if a.is_mut {
            return self.err(Diag::error(a.value.span, "this argument is not modified by the callee; remove `mut`"));
        }
        Ok(())
    }

    fn arity<T>(&mut self, name: &str, want: &str, found: usize, span: Span) -> R<T> {
        self.err(Diag::error(span, format!("`{name}` takes {want}, found {found}")))
    }

    pub(super) fn call(&mut self, e: &ast::Expr, c: &ast::Expr, args: &[Arg], want: Option<&Ty>) -> R<Expr> {
        let (c, explicit) = match &c.kind {
            ast::Kind::TypeArgs(c, ts) => {
                let mut v = vec![];
                for t in ts {
                    v.push(self.ty(t)?);
                }
                (&**c, Some(v))
            }
            _ => (c, None),
        };
        match &c.kind {
            ast::Kind::Name(n) => {
                if self.lookup(n).is_some() {
                    return self.err(Diag::error(c.span, format!("`{n}` is a variable, not a function")));
                }
                let q = self.qualified(n);
                if self.fn_decls.contains_key(&q) {
                    return self.invoke(&q, None, args, explicit, want, e.span);
                }
                if self.type_decls.contains_key(&q) {
                    return self.construct(&q, None, args, explicit, want, e.span);
                }
                if let Some((q, k)) = prelude_variant(n) {
                    return self.construct(q, Some(k), args, explicit, want, e.span);
                }
                if explicit.is_some() {
                    return self.err(Diag::error(c.span, format!("`{n}` is not a generic function or type")));
                }
                if BUILTINS.contains(&n.as_str()) || SOFT_BUILTINS.contains(&n.as_str()) {
                    return self.call_builtin(n, args, e.span, want);
                }
                self.undefined(n, c.span)
            }
            ast::Kind::Attr(b, name, ns) => {
                if let Some(q) = self.enum_ref(b) {
                    let k = self.variant_index(&q, name, *ns)?;
                    return self.construct(&q, Some(k), args, explicit, want, e.span);
                }
                if let ast::Kind::Name(m) = &b.kind {
                    if self.lookup(m).is_none() && self.is_module(m) {
                        let q = format!("{m}.{name}");
                        if self.fn_decls.contains_key(&q) {
                            return self.invoke(&q, None, args, explicit, want, e.span);
                        }
                        if self.type_decls.contains_key(&q) {
                            return self.construct(&q, None, args, explicit, want, e.span);
                        }
                        return self.err(Diag::error(*ns, format!("module `{m}` has no function `{name}`")));
                    }
                }
                self.method(e.span, b, name, *ns, args, want)
            }
            _ => self.err(Diag::error(c.span, "this is not callable")),
        }
    }

    /// Declaration name if `e` names an enum.
    pub(super) fn enum_ref(&self, e: &ast::Expr) -> Option<String> {
        let q = match &e.kind {
            ast::Kind::Name(n) if self.lookup(n).is_none() => self.qualified(n),
            ast::Kind::Attr(b, n, _) => match &b.kind {
                ast::Kind::Name(m) if self.lookup(m).is_none() && self.is_module(m) => format!("{m}.{n}"),
                _ => return None,
            },
            _ => return None,
        };
        self.type_decls.get(&q)?.1.variants.is_some().then_some(q)
    }

    pub(super) fn variant_index(&mut self, q: &str, name: &str, span: Span) -> R<usize> {
        let vs = self.type_decls[q].1.variants.as_ref().unwrap();
        if let Some(k) = vs.iter().position(|v| v.0 == name) {
            return Ok(k);
        }
        let mut d = Diag::error(span, format!("enum `{}` has no variant `{name}`", display(q)));
        d.help = Some(match suggest(name, vs.iter().map(|v| v.0.as_str())) {
            Some(h) => format!("did you mean `{h}`?"),
            None => format!("its variants are {}", vs.iter().map(|v| format!("`{}`", v.0)).collect::<Vec<_>>().join(", ")),
        });
        self.err(d)
    }

    fn cannot_infer<T>(&mut self, q: &str, tparams: &[String], env: &Env, span: Span) -> R<T> {
        let t = tparams.iter().find(|t| !env.contains_key(*t)).unwrap();
        let n = display(q);
        let help = if self.type_decls.contains_key(q) {
            format!("annotate the variable, e.g. `x: {n}[...] = ...`")
        } else {
            format!("state it in the call, e.g. `{n}[int](...)`")
        };
        self.err(Diag::error(span, format!("cannot infer type parameter `{t}` of `{n}`")).help(help))
    }

    fn type_env(&mut self, q: &str, tparams: &[String], explicit: Option<Vec<Ty>>, span: Span) -> R<Env> {
        let Some(v) = explicit else { return Ok(Env::new()) };
        if v.len() != tparams.len() {
            return self.err(Diag::error(span, format!("`{}` takes {}, found {}", display(q), plural(tparams.len(), "type argument"), v.len())));
        }
        Ok(tparams.iter().cloned().zip(v).collect())
    }

    /// Call a declared function or method, inferring type arguments that are not given.
    pub(super) fn invoke(&mut self, q: &str, recv: Option<(Operand, Span)>, args: &[Arg], explicit: Option<Vec<Ty>>, want: Option<&Ty>, span: Span) -> R<Expr> {
        let d = &self.fn_decls[q];
        let (module, f, tparams, is_method, extra) = (d.module, d.f, d.tparams, d.owner.is_some(), d.extra.clone());
        let skip = recv.is_some() as usize;
        let name = display(q).to_string();
        if args.len() + skip != f.params.len() {
            let n = f.params.len().saturating_sub(skip);
            let list: Vec<_> = f.params.iter().skip(skip).map(|p| format!("{}: {}", p.name, p.ty.as_ref().map_or("Self".into(), type_text))).collect();
            return self.err(
                Diag::error(span, format!("`{name}` takes {}, found {}", plural(n, "argument"), args.len()))
                    .note(f.span, format!("defined as ({})", list.join(", "))),
            );
        }
        let mut env = self.type_env(q, tparams, explicit, span)?;
        env.extend(extra);
        if let (Some((o, _)), false) = (&recv, is_method) {
            self.unify(module, f.params[0].ty.as_ref().unwrap(), &o.ty(), tparams, &mut env);
        }
        let mut out = vec![];
        for (a, p) in args.iter().zip(&f.params[skip..]) {
            if let Some((n, s)) = &a.name {
                return self.err(Diag::error(*s, format!("unexpected named argument `{n}`")).help("only struct constructors take named arguments"));
            }
            let pn = &p.name;
            if p.conv == Conv::Mut && !a.is_mut {
                return self.err(
                    Diag::error(a.value.span, format!("`{name}` modifies `{pn}`; the call must say so")).help("write `mut` before the argument"),
                );
            }
            if p.conv != Conv::Mut && a.is_mut {
                return self.err(Diag::error(a.value.span, format!("`{name}` does not modify `{pn}`; remove `mut`")));
            }
            let te = p.ty.as_ref().unwrap();
            if let (true, false, Some(w), Some(r)) = (needs_context(&a.value), Self::bound(te, tparams, &env), want, &f.ret) {
                self.unify(module, r, w, tparams, &mut env);
            }
            let t = if Self::bound(te, tparams, &env) { Some(self.ty_in(module, &env, te)?) } else { None };
            let v = match p.conv {
                Conv::Borrow => self.arg_read(&a.value, t.as_ref())?,
                Conv::Own => self.value(&a.value, t.as_ref())?,
                Conv::Mut => {
                    let p = self.place_mut(&a.value, "modify", true)?;
                    Expr { ty: p.ty().clone(), kind: Kind::BorrowMut(p), span: a.value.span }
                }
            };
            if v.ty == Ty::Unit {
                return self.err(Diag::error(a.value.span, "this call returns nothing, so it cannot be an argument"));
            }
            if t.is_none() {
                self.unify(module, te, &v.ty, tparams, &mut env);
            }
            out.push(v);
        }
        if let (Some(w), Some(r)) = (want, &f.ret) {
            self.unify(module, r, w, tparams, &mut env);
        }
        if tparams.iter().any(|t| !env.contains_key(t)) {
            self.infer_from_bounds(module, &f.bounds, tparams, &mut env);
        }
        if tparams.iter().any(|t| !env.contains_key(t)) {
            if self.lacks_methods(module, &f.bounds, &env, q, span) {
                return Err(());
            }
            return self.cannot_infer(q, tparams, &env, span);
        }
        let targs = tparams.iter().map(|t| env[t].clone()).collect();
        let id = self.instantiate_fn(q, targs, Some(span))?;
        let sig = self.sigs[id].clone();
        if sig.ret == Ty::Unit && f.ret.is_some() {
            return Err(()); // its result type was rejected
        }
        for (v, (_, _, t)) in out.iter().zip(&sig.params[skip..]) {
            self.expect(v, t, None)?;
        }
        if let Some((o, rs)) = recv {
            let v = match sig.params[0].1 {
                Conv::Borrow => read(o, rs),
                Conv::Own => self.own(o, rs)?,
                Conv::Mut => self.exclusive(o, rs)?,
            };
            self.expect(&v, &sig.params[0].2, None)?;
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

    /// Build a struct, or with `variant` an enum value.
    pub(super) fn construct(&mut self, q: &str, variant: Option<usize>, args: &[Arg], explicit: Option<Vec<Ty>>, want: Option<&Ty>, span: Span) -> R<Expr> {
        let (module, s) = self.type_decls[q];
        // `Ok()`
        let nothing = [Arg { name: None, is_mut: false, value: nothing_value(span) }];
        let args = if q == RESULT && variant == Some(0) && args.is_empty() { &nothing } else { args };
        if let Some(a) = args.iter().find(|_| s.fields.iter().any(|f| f.name.starts_with('_')) && module == self.std && self.module != self.std) {
            return self.err(Diag::error(a.value.span, format!("`{0}` cannot be built from its parts", display(q))));
        }
        let (fields, name): (&'a [ast::Field], String) = match (variant, &s.variants) {
            (Some(k), Some(vs)) => (&vs[k].2, if prelude_variant(&vs[k].0).is_some() { vs[k].0.clone() } else { format!("{}.{}", display(q), vs[k].0) }),
            (None, Some(vs)) => {
                return self.err(
                    Diag::error(span, format!("`{}` is an enum; construct one of its variants", display(q)))
                        .help(format!("for example `{}.{}`", display(q), vs.first().map_or("", |v| &v.0))),
                )
            }
            _ => (&s.fields, display(q).to_string()),
        };
        if args.len() > fields.len() {
            return self.arity(&name, &plural(fields.len(), "field"), args.len(), span);
        }
        let mut env = self.type_env(q, &s.tparams, explicit, span)?;
        if let (true, Some(Ty::Struct(i))) = (env.is_empty(), want) {
            if self.structs[*i].origin == q {
                env = s.tparams.iter().cloned().zip(self.structs[*i].args.iter().cloned()).collect();
            }
        }
        let named = args.iter().any(|a| a.name.is_some());
        let mut vals: Vec<Option<Expr>> = vec![];
        let mut rest = args.iter().peekable();
        // Fields are evaluated and stored in declaration order.
        for f in fields {
            let Some(a) = rest.peek() else {
                vals.push(None);
                continue;
            };
            match &a.name {
                Some((n, s)) if *n != f.name => {
                    if !fields.iter().any(|f| f.name == *n) {
                        let mut d = Diag::error(*s, format!("`{name}` has no field `{n}`"));
                        d.help = suggest(n, fields.iter().map(|f| f.name.as_str())).map(|h| format!("did you mean `{h}`?"));
                        return self.err(d);
                    }
                    vals.push(None);
                    continue;
                }
                None if named => return self.err(Diag::error(a.value.span, "name either all fields or none")),
                _ => {}
            }
            let a = rest.next().unwrap();
            if a.is_mut {
                return self.err(Diag::error(a.value.span, "`mut` is not allowed here"));
            }
            let t = if Self::bound(&f.ty, &s.tparams, &env) { Some(self.ty_in(module, &env, &f.ty)?) } else { None };
            let v = self.value(&a.value, t.as_ref())?;
            if v.ty == Ty::Unit {
                return self.err(Diag::error(a.value.span, "this call returns nothing, so there is no value to store"));
            }
            self.unify(module, &f.ty, &v.ty, &s.tparams, &mut env);
            vals.push(Some(v));
        }
        if let Some(a) = rest.next() {
            let (n, s) = a.name.as_ref().unwrap();
            return self.err(Diag::error(*s, format!("field `{n}` is out of order")).help("named fields must be in declaration order"));
        }
        let missing: Vec<_> = fields.iter().zip(&vals).filter(|(f, v)| v.is_none() && f.default.is_none()).map(|(f, _)| format!("`{}`", f.name)).collect();
        if !missing.is_empty() {
            return self.err(Diag::error(span, format!("missing {} in `{name}(...)`", missing.join(", "))));
        }
        if s.tparams.iter().any(|t| !env.contains_key(t)) {
            self.infer_from_bounds(module, &s.bounds, &s.tparams, &mut env);
        }
        if s.tparams.iter().any(|t| !env.contains_key(t)) {
            if self.lacks_methods(module, &s.bounds, &env, q, span) {
                return Err(());
            }
            return self.cannot_infer(q, &s.tparams, &env, span);
        }
        let id = self.instantiate_type(q, s.tparams.iter().map(|t| env[t].clone()).collect(), span)?;
        let types: Vec<Ty> = match variant {
            Some(k) => self.structs[id].variants.as_ref().unwrap()[k].fields.iter().map(|f| f.1.clone()).collect(),
            None => self.structs[id].fields.iter().map(|f| f.1.clone()).collect(),
        };
        if types.len() != fields.len() {
            return Err(()); // a field type failed to resolve; already reported
        }
        if types.iter().any(|t| matches!(t, Ty::Struct(i) if self.unmet.contains(i))) {
            return Err(()); // likewise
        }
        let mut out = vec![];
        for ((f, v), t) in fields.iter().zip(vals).zip(&types) {
            let v = match v {
                Some(v) => v,
                None => self.default_value(f.default.as_ref().unwrap(), module, &env, t)?,
            };
            self.expect(&v, t, None)?;
            out.push(v);
        }
        let kind = match variant {
            Some(k) => Kind::Variant(id, k, out),
            None => Kind::Struct(id, out),
        };
        Ok(Expr { kind, ty: Ty::Struct(id), span })
    }

    /// Field defaults see the declaring module, not the variables at the construction site.
    fn default_value(&mut self, e: &ast::Expr, module: usize, env: &Env, t: &Ty) -> R<Expr> {
        let saved = (self.module, std::mem::replace(&mut self.env, env.clone()), std::mem::replace(&mut self.scopes, vec![HashMap::new()]));
        self.module = module;
        let r = self.value(e, Some(t));
        (self.module, self.env, self.scopes) = saved;
        r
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
            return self.arity(n, &plural(n_args, "argument"), v.len(), span);
        }
        let t0 = v.first().map_or(Ty::Unit, |e| e.ty.clone());
        let (op, ret) = match (n, &t0) {
            ("len", Ty::List(_)) => (B::LenList, Ty::Int),
            ("len", Ty::Str) => (B::LenStr, Ty::Int),
            ("len", Ty::Struct(i)) if self.fn_decls.contains_key(&format!("{}.len", self.structs[*i].origin)) => {
                let (q, targs) = (format!("{}.len", self.structs[*i].origin), self.structs[*i].args.clone());
                let id = self.instantiate_fn(&q, targs, Some(span))?;
                if self.sigs[id].params.len() != 1 || self.sigs[id].params[0].1 != Conv::Borrow || self.sigs[id].ret != Ty::Int {
                    return self.err(Diag::error(span, "to work with `len(...)`, the method must be `def len(self) -> int:`"));
                }
                return Ok(Expr { kind: Kind::Call { func: id, args: v, recv_last: false }, ty: Ty::Int, span });
            }
            ("str", t) if *t != Ty::Unit => {
                let kind = Kind::Format(vec![FmtPart::Val(v.pop().unwrap(), t0, None)]);
                return Ok(Expr { kind, ty: Ty::Str, span });
            }
            ("hash", t) if *t != Ty::Unit => {
                if let Some(why) = self.unhashable(t) {
                    let t = self.show(t);
                    return self.err(Diag::error(span, format!("`{t}` cannot be hashed")).help(if self.is_opaque(&why) { self.declare_as(&why, "Hash") } else { format!("it contains `{why}`; equal floats can have different bits") }));
                }
                (B::Hash, Ty::Int)
            }
            ("panic", _) => {
                self.expect(&v[0].clone(), &Ty::Str, None)?;
                (B::Panic, Ty::Unit)
            }
            ("int", Ty::Float) => (B::IntOfFloat, Ty::Int),
            ("int", Ty::Byte | Ty::Bool) => (B::IntOfByte, Ty::Int),
            ("int", Ty::Str) => (B::IntOfStr, Ty::Int),
            ("int", Ty::Int) | ("float", Ty::Float) => return Ok(v.pop().unwrap()),
            ("float", Ty::Int) => (B::FloatOfInt, Ty::Float),
            ("float", Ty::Str) => (B::FloatOfStr, Ty::Float),
            ("byte", Ty::Int) => (B::ByteOfInt, Ty::Byte),
            // `T: Number`
            ("float", Ty::Struct(_)) if self.is_number(&t0) => (B::FloatOfInt, Ty::Float),
            ("abs" | "min" | "max", t) if matches!(t, Ty::Int | Ty::Float) || self.is_number(t) => {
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

    pub(super) fn check_clonable(&mut self, t: &Ty, span: Span) -> R<()> {
        if let Some(n) = self.unclonable(t) {
            let t = self.show(t);
            if self.is_opaque(&n) {
                return self.err(Diag::error(span, format!("`{t}` cannot be cloned")).code("E07").help(self.declare_as(&n, "Clone")));
            }
            return self.err(
                Diag::error(span, format!("`{t}` cannot be cloned"))
                    .code("E07")
                    .help(format!("`{n}` has a `drop` method, so two copies would release the same resource twice; move or borrow it instead")),
            );
        }
        Ok(())
    }

    fn method(&mut self, span: Span, b: &ast::Expr, name: &str, ns: Span, args: &[Arg], want: Option<&Ty>) -> R<Expr> {
        use Builtin as B;
        let recv = self.operand(b, None)?;
        let rt = recv.ty();
        if let Ty::Struct(i) = rt {
            let (origin, targs) = (self.structs[i].origin.clone(), self.structs[i].args.clone());
            let fallible = origin == OPTION || origin == RESULT;
            if fallible && ((name == "unwrap" && args.is_empty()) || (name == "expect" && args.len() == 1)) {
                let msg = match args.first().map(|a| &a.value.kind) {
                    None => format!("called `unwrap` on `{}`", if origin == OPTION { "None" } else { "Err" }),
                    Some(ast::Kind::Str(s)) => s.clone(),
                    Some(_) => return self.err(Diag::error(args[0].value.span, "`expect` takes a string literal")),
                };
                let v = self.own(recv, b.span)?;
                return Ok(Expr { kind: Kind::Try(Box::new(v), OnFail::Panic(msg)), ty: targs[0].clone(), span });
            }
            self.check_private(i, name, ns)?;
            let q = format!("{origin}.{name}");
            if name == "drop" && self.fn_decls.contains_key(&q) {
                return self.err(Diag::error(ns, "`drop` is called automatically at the end of the value's scope").help("to release it earlier, pass it to a function that takes it `own`"));
            }
            if self.fn_decls.contains_key(&q) {
                return self.invoke(&q, Some((recv, b.span)), args, Some(targs), want, span);
            }
        }
        if name == "clone" && args.is_empty() && rt.is_scalar() {
            return self.own(recv, b.span); // useful in generic code
        }
        if name == "clone" && args.is_empty() {
            self.check_clonable(&rt, span)?;
            return Ok(builtin(B::Clone, vec![read(recv, b.span)], rt, span, true));
        }
        if let Ty::Struct(i) = rt {
            let prefix = format!("{}.", self.structs[i].origin);
            let hint = suggest(name, self.fn_decls.keys().filter_map(|k| k.strip_prefix(&prefix))).map(|h| format!("did you mean `{h}`?"));
            let mut d = Diag::error(ns, format!("`{}` has no method `{name}`", self.structs[i].name));
            d.help = hint.or_else(|| {
                self.opaque.contains_key(&i).then(|| format!("state what `{}` must have: an `interface` with `{name}`, as a constraint", self.structs[i].name))
            });
            return self.err(d);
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
                // The rest of the `List` and `str` methods are written in Wanger.
                let prefix = match rt {
                    Ty::List(_) => "list_",
                    Ty::Str => "str_",
                    _ => "?",
                };
                let q = format!("{STD}.{prefix}{name}");
                if self.fn_decls.contains_key(&q) {
                    return self.invoke(&q, Some((recv, b.span)), args, None, want, span);
                }
                let t = self.show(&rt);
                let own: &[&str] = match rt {
                    Ty::List(_) => &["append", "pop", "clear", "swap", "clone", "load4", "store4"],
                    Ty::Str => &["slice", "find", "split", "clone"],
                    _ => &[],
                };
                let lib = self.fn_decls.keys().filter_map(|k| display(k).strip_prefix(prefix));
                let mut d = Diag::error(ns, format!("`{t}` has no method `{name}`"));
                d.help = match name {
                    "push" | "push_back" => Some("lists grow with `.append(...)`".into()),
                    "len" | "size" | "length" => Some("use `len(x)`".into()),
                    _ => suggest(name, own.iter().copied().chain(lib)).map(|h| format!("did you mean `{h}`?")),
                };
                return self.err(d);
            }
        };
        for a in args {
            self.plain(a)?;
        }
        if args.len() != params.len() {
            return self.arity(name, &plural(params.len(), "argument"), args.len(), span);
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
