//! Recursive-descent parser.
use crate::ast::*;
use crate::diag::{Diag, Span};
use crate::lexer::{lex, FPiece, Tok};

type R<T> = Result<T, Diag>;

pub struct Parser<'a> {
    text: &'a str,
    base: u32,
    toks: Vec<(Tok, Span)>,
    pos: usize,
    depth: usize,
}

const MAX_DEPTH: usize = 200;

pub fn parse_module(name: &str, text: &str, base: u32) -> R<Module> {
    let toks = lex(text, base, 0, text.len(), false)?;
    let mut p = Parser { text, base, toks, pos: 0, depth: 0 };
    let mut m = Module { name: name.to_string(), ..Default::default() };
    while !matches!(p.peek(), Tok::Eof) {
        p.item(&mut m)?;
    }
    Ok(m)
}

fn describe(t: &Tok) -> String {
    match t {
        Tok::Ident(n) => format!("`{n}`"),
        Tok::Int(_) | Tok::Float(_) => "a number".into(),
        Tok::Str(_) | Tok::FStr(_) => "a string".into(),
        Tok::P(p) => format!("`{p}`"),
        Tok::Newline => "end of line".into(),
        Tok::Indent => "an indented block".into(),
        Tok::Dedent => "end of block".into(),
        Tok::Eof => "end of file".into(),
    }
}

impl<'a> Parser<'a> {
    fn peek(&self) -> &Tok {
        &self.toks[self.pos].0
    }
    fn span(&self) -> Span {
        self.toks[self.pos].1
    }
    fn prev_span(&self) -> Span {
        self.toks[self.pos.saturating_sub(1)].1
    }
    fn is(&self, p: &str) -> bool {
        matches!(self.peek(), Tok::P(q) if *q == p)
    }
    fn eat(&mut self, p: &str) -> bool {
        let y = self.is(p);
        if y {
            self.pos += 1;
        }
        y
    }
    fn unexpected(&self, want: &str) -> Diag {
        Diag::error(self.span(), format!("expected {want}, found {}", describe(self.peek())))
    }
    /// Closing bracket; on failure also show where the bracket was opened.
    fn close(&mut self, p: &str, open: Span) -> R<Span> {
        self.expect(p).map_err(|d| if d.notes.is_empty() { d.note(open, "opened here") } else { d })
    }
    fn expect(&mut self, p: &str) -> R<Span> {
        if self.eat(p) {
            return Ok(self.prev_span());
        }
        let d = self.unexpected(&format!("`{p}`"));
        Err(if p == ":" && self.is("=") {
            d.help("use `==` to compare values; `=` assigns")
        } else {
            d
        })
    }
    fn ident(&mut self, what: &str) -> R<(String, Span)> {
        if let Tok::Ident(n) = self.peek() {
            let n = n.clone();
            self.pos += 1;
            return Ok((n, self.prev_span()));
        }
        let d = self.unexpected(what);
        Err(if let Tok::P(k) = self.peek() {
            if k.as_bytes()[0].is_ascii_alphabetic() { d.help(format!("`{k}` is a reserved word")) } else { d }
        } else {
            d
        })
    }
    fn newline(&mut self) -> R<()> {
        if matches!(self.peek(), Tok::Newline) {
            self.pos += 1;
            return Ok(());
        }
        Err(self.unexpected("end of line"))
    }

    fn item(&mut self, m: &mut Module) -> R<()> {
        if self.eat("import") {
            let n = self.ident("a module name")?;
            m.imports.push(n);
            self.newline()
        } else if self.eat("const") {
            let (n, s) = self.ident("a constant name")?;
            self.expect("=")?;
            let e = self.expr()?;
            m.consts.push((n, s, e));
            self.newline()
        } else if self.eat("struct") {
            let st = self.strukt(false)?;
            m.structs.push(st);
            Ok(())
        } else if matches!(self.peek(), Tok::Ident(n) if n == "enum") {
            self.pos += 1;
            let st = self.strukt(true)?;
            m.structs.push(st);
            Ok(())
        } else if matches!(self.peek(), Tok::Ident(n) if n == "interface") {
            self.pos += 1;
            let i = self.interface()?;
            m.interfaces.push(i);
            Ok(())
        } else if self.is("def") {
            let f = self.func(true)?;
            m.funcs.push(f);
            Ok(())
        } else if self.eat("unsafe") {
            self.expect("extern")?;
            let f = self.func(false)?;
            m.funcs.push(f);
            Ok(())
        } else if self.is("extern") {
            Err(Diag::error(self.span(), "foreign functions must be declared `unsafe extern def`")
                .help("the compiler cannot check that the signature matches the C function; `unsafe` marks that promise"))
        } else {
            Err(Diag::error(self.span(), format!("expected a top-level declaration, found {}", describe(self.peek())))
                .help("top level allows `def`, `struct`, `enum`, `interface`, `const`, `import`, `unsafe extern def`; put statements in `def main():`"))
        }
    }

    /// `A + B[int]` after `T:`.
    fn bounds(&mut self, param: &str, out: &mut Vec<Bound>) -> R<()> {
        loop {
            let start = self.span();
            let iface = self.ty()?;
            if matches!(iface, TypeExpr::List(_)) {
                return Err(Diag::error(start.to(self.prev_span()), "`List` is a type, not an interface"));
            }
            out.push(Bound { param: param.into(), span: start.to(self.prev_span()), iface });
            if !self.eat("+") {
                return Ok(());
            }
        }
    }

    /// `[T: Order, U]` after a declared name.
    fn tparams(&mut self) -> R<(Vec<String>, Vec<Bound>)> {
        let (mut v, mut bounds): (Vec<String>, _) = (vec![], vec![]);
        if self.eat("[") {
            let open = self.prev_span();
            while !self.is("]") {
                let (n, s) = self.ident("a type parameter")?;
                if v.contains(&n) {
                    return Err(Diag::error(s, format!("type parameter `{n}` is declared twice")));
                }
                if self.eat(":") {
                    self.bounds(&n, &mut bounds)?;
                }
                v.push(n);
                if !self.eat(",") {
                    break;
                }
            }
            self.close("]", open)?;
        }
        Ok((v, bounds))
    }

    /// `interface Name[T](Parent, ...):` and method signatures, or `pass`.
    fn interface(&mut self) -> R<Interface> {
        let (name, span) = self.ident("an interface name")?;
        let (tparams, bounds) = self.tparams()?;
        if let Some(b) = bounds.first() {
            return Err(Diag::error(b.span, "the type parameters of an interface cannot have constraints")
                .help("state them where the interface is used"));
        }
        let mut i = Interface { name, span, tparams, parents: vec![], methods: vec![] };
        if self.eat("(") {
            let open = self.prev_span();
            while !self.is(")") {
                let start = self.span();
                let p = self.ty()?;
                if matches!(p, TypeExpr::List(_)) {
                    return Err(Diag::error(start.to(self.prev_span()), "`List` is a type, not an interface"));
                }
                i.parents.push(p);
                if !self.eat(",") {
                    break;
                }
            }
            self.close(")", open)?;
        }
        self.expect(":")?;
        if self.eat("pass") {
            self.newline()?;
            return Ok(i);
        }
        self.newline()?;
        if !matches!(self.peek(), Tok::Indent) {
            return Err(self.unexpected("an indented block").help("use `pass` for an interface without methods of its own"));
        }
        self.pos += 1;
        while !matches!(self.peek(), Tok::Dedent | Tok::Eof) {
            if self.eat("pass") {
                self.newline()?;
            } else if self.is("def") {
                let f = self.func(false)?;
                i.methods.push(f);
            } else {
                return Err(self.unexpected("a method signature").help("interfaces list methods, e.g. `def area(self) -> float`"));
            }
        }
        self.pos += 1;
        Ok(i)
    }

    fn field(&mut self) -> R<Field> {
        let (name, span) = self.ident("a field or method")?;
        self.expect(":")?;
        let ty = self.ty()?;
        let default = if self.eat("=") { Some(self.expr()?) } else { None };
        Ok(Field { name, span, ty, default })
    }

    fn strukt(&mut self, is_enum: bool) -> R<Struct> {
        let (name, span) = self.ident(if is_enum { "an enum name" } else { "a struct name" })?;
        let (tparams, bounds) = self.tparams()?;
        self.expect(":")?;
        self.newline()?;
        if !matches!(self.peek(), Tok::Indent) {
            return Err(self.unexpected("an indented block"));
        }
        self.pos += 1;
        let mut s = Struct { name, span, tparams, bounds, fields: vec![], variants: is_enum.then(Vec::new), methods: vec![] };
        while !matches!(self.peek(), Tok::Dedent | Tok::Eof) {
            if self.is("def") {
                let f = self.func(true)?;
                s.methods.push(f);
            } else if let Some(vs) = &mut s.variants {
                let (n, sp) = self.ident("a variant or method")?;
                let mut fields = vec![];
                if self.eat("(") {
                    let open = self.prev_span();
                    while !self.is(")") {
                        fields.push(self.field()?);
                        if !self.eat(",") {
                            break;
                        }
                    }
                    self.close(")", open)?;
                }
                vs.push((n, sp, fields));
                self.newline()?;
            } else {
                let f = self.field()?;
                s.fields.push(f);
                self.newline()?;
            }
        }
        self.pos += 1;
        Ok(s)
    }

    /// Without `has_body`: an extern function or a signature in an interface.
    fn func(&mut self, has_body: bool) -> R<Func> {
        self.expect("def")?;
        let (name, span) = self.ident("a function name")?;
        let (tparams, mut bounds) = self.tparams()?;
        self.expect("(")?;
        let mut params = vec![];
        while !self.is(")") {
            let conv = if self.eat("mut") {
                Conv::Mut
            } else if self.eat("own") {
                Conv::Own
            } else {
                Conv::Borrow
            };
            let (n, s) = self.ident("a parameter name")?;
            let ty = if n == "self" {
                None
            } else if self.eat(":") {
                Some(self.ty()?)
            } else {
                return Err(Diag::error(s, format!("parameter `{n}` needs a type"))
                    .help(format!("write `{n}: int`; types are inferred inside functions, but signatures state them")));
            };
            params.push(Param { name: n, span: s, conv, ty });
            if !self.eat(",") {
                break;
            }
        }
        self.expect(")")?;
        let ret = if self.eat("->") { Some(self.ty()?) } else { None };
        if matches!(self.peek(), Tok::Ident(n) if n == "where") {
            self.pos += 1;
            loop {
                let (n, _) = self.ident("a type parameter")?;
                self.expect(":")?;
                self.bounds(&n, &mut bounds)?;
                if !self.eat(",") {
                    break;
                }
            }
        }
        let body = if !has_body {
            if self.is(":") {
                return Err(Diag::error(self.span(), "this declaration cannot have a body").help("it only states the signature; end the line here"));
            }
            self.newline()?;
            None
        } else {
            Some(self.block()?)
        };
        Ok(Func { name, span, tparams, bounds, params, ret, body })
    }

    fn ty(&mut self) -> R<TypeExpr> {
        let (mut n, mut s) = self.ident("a type")?;
        if n == "List" {
            if !self.eat("[") {
                return Err(Diag::error(s, "`List` needs an element type").help("for example `List[int]`"));
            }
            self.enter()?;
            let t = self.ty()?;
            self.depth -= 1;
            self.expect("]")?;
            return Ok(TypeExpr::List(Box::new(t)));
        }
        if self.eat(".") {
            let (n2, s2) = self.ident("a type name")?;
            n = format!("{n}.{n2}");
            s = s.to(s2);
        }
        let mut args = vec![];
        if self.eat("[") {
            let open = self.prev_span();
            self.enter()?;
            loop {
                args.push(self.ty()?);
                if !self.eat(",") {
                    break;
                }
            }
            self.depth -= 1;
            s = s.to(self.close("]", open)?);
        }
        Ok(TypeExpr::Name(n, s, args))
    }

    fn block(&mut self) -> R<Vec<Stmt>> {
        self.expect(":")?;
        if !matches!(self.peek(), Tok::Newline) {
            // `if x: return y` on one line.
            return Ok(vec![self.simple_stmt()?]);
        }
        self.pos += 1;
        if !matches!(self.peek(), Tok::Indent) {
            return Err(self.unexpected("an indented block").help("use `pass` for an empty block"));
        }
        self.pos += 1;
        self.enter()?;
        let mut out = vec![];
        while !matches!(self.peek(), Tok::Dedent | Tok::Eof) {
            out.push(self.stmt()?);
        }
        self.pos += 1;
        self.depth -= 1;
        Ok(out)
    }

    fn stmt(&mut self) -> R<Stmt> {
        let start = self.span();
        let kind = if self.eat("if") {
            let mut arms = vec![];
            let c = self.expr()?;
            arms.push((c, self.block()?));
            let mut els = None;
            loop {
                if self.eat("elif") {
                    let c = self.expr()?;
                    arms.push((c, self.block()?));
                } else if self.eat("else") {
                    els = Some(self.block()?);
                    break;
                } else {
                    break;
                }
            }
            StmtKind::If { arms, els }
        } else if self.eat("while") {
            let cond = self.expr()?;
            StmtKind::While { cond, body: self.block()? }
        } else if self.is("for") || self.is("parallel") {
            let parallel = self.eat("parallel");
            self.expect("for")?;
            let is_mut = self.eat("mut");
            let var = self.ident("a loop variable")?;
            self.expect("in")?;
            let iter = self.expr()?;
            StmtKind::For { var, is_mut, parallel, iter, body: self.block()? }
        } else if matches!(self.peek(), Tok::Indent) {
            return Err(Diag::error(self.span(), "unexpected indentation"));
        } else if let Some(r) = self.match_stmt() {
            r?
        } else {
            return self.simple_stmt();
        };
        Ok(Stmt { kind, span: start })
    }

    /// `match` and `case` are ordinary names elsewhere, so look ahead for `match <expr>:` at a line end.
    fn match_stmt(&mut self) -> Option<R<StmtKind>> {
        let word = |t: &Tok, w: &str| matches!(t, Tok::Ident(n) if n == w);
        if !word(self.peek(), "match") {
            return None;
        }
        let save = (self.pos, self.depth);
        self.pos += 1;
        let conv = if self.eat("mut") {
            Some(Conv::Mut)
        } else if self.eat("own") {
            Some(Conv::Own)
        } else {
            None
        };
        let on = self.expr();
        let header = on.is_ok() && self.is(":") && matches!(self.toks.get(self.pos + 1), Some((Tok::Newline, _)));
        if !header && conv.is_none() {
            (self.pos, self.depth) = save;
            return None;
        }
        Some((|| {
            let on = on?;
            self.expect(":")?;
            self.newline()?;
            if !matches!(self.peek(), Tok::Indent) {
                return Err(self.unexpected("an indented block of `case`s"));
            }
            self.pos += 1;
            self.enter()?;
            let mut arms = vec![];
            while !matches!(self.peek(), Tok::Dedent | Tok::Eof) {
                if !word(self.peek(), "case") {
                    return Err(self.unexpected("`case`"));
                }
                self.pos += 1;
                let variant = self.ident("a variant name or `_`")?;
                let mut binds = vec![];
                if self.eat("(") {
                    let open = self.prev_span();
                    while !self.is(")") {
                        binds.push(self.ident("a name for this field, or `_`")?);
                        if !self.eat(",") {
                            break;
                        }
                    }
                    self.close(")", open)?;
                }
                arms.push(Arm { variant, binds, body: self.block()? });
            }
            self.pos += 1;
            self.depth -= 1;
            Ok(StmtKind::Match { on, conv, arms })
        })())
    }

    fn simple_stmt(&mut self) -> R<Stmt> {
        let start = self.span();
        let kind = if self.eat("return") {
            StmtKind::Return(if matches!(self.peek(), Tok::Newline) { None } else { Some(self.expr()?) })
        } else if self.eat("break") {
            StmtKind::Break
        } else if self.eat("continue") {
            StmtKind::Continue
        } else if self.eat("pass") {
            StmtKind::Pass
        } else if self.eat("assert") {
            StmtKind::Assert(self.expr()?)
        } else {
            let e = self.expr()?;
            if self.eat(":") {
                let ty = Some(self.ty()?);
                self.expect("=")?;
                StmtKind::Assign { target: e, ty, value: self.expr()? }
            } else if self.eat("=") {
                StmtKind::Assign { target: e, ty: None, value: self.expr()? }
            } else {
                use BinOp::*;
                let op = match self.peek() {
                    Tok::P(p) => match *p {
                        "+=" => Some(Add), "-=" => Some(Sub), "*=" => Some(Mul), "/=" => Some(Div),
                        "//=" => Some(FloorDiv), "%=" => Some(Mod), "+%=" => Some(WAdd), "-%=" => Some(WSub),
                        "*%=" => Some(WMul), "&=" => Some(And), "|=" => Some(Or), "^=" => Some(Xor),
                        "<<=" => Some(Shl), ">>=" => Some(Shr),
                        _ => None,
                    },
                    _ => None,
                };
                match op {
                    Some(op) => {
                        self.pos += 1;
                        StmtKind::Aug { target: e, op, value: self.expr()? }
                    }
                    None => StmtKind::Expr(e),
                }
            }
        };
        let span = start.to(self.prev_span());
        self.newline()?;
        Ok(Stmt { kind, span })
    }

    fn enter(&mut self) -> R<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(Diag::error(self.span(), "code is nested too deeply"));
        }
        Ok(())
    }

    pub fn expr(&mut self) -> R<Expr> {
        self.enter()?;
        let then = self.or()?;
        let e = if self.eat("if") {
            let cond = self.or()?;
            self.expect("else")?;
            let els = self.expr()?;
            let span = then.span.to(els.span);
            Expr { kind: Kind::IfElse(Box::new(cond), Box::new(then), Box::new(els)), span }
        } else {
            then
        };
        self.depth -= 1;
        Ok(e)
    }

    fn or(&mut self) -> R<Expr> {
        let mut l = self.and()?;
        while self.eat("or") {
            let r = self.and()?;
            l = Expr { span: l.span.to(r.span), kind: Kind::Logic(false, Box::new(l), Box::new(r)) };
        }
        Ok(l)
    }
    fn and(&mut self) -> R<Expr> {
        let mut l = self.not()?;
        while self.eat("and") {
            let r = self.not()?;
            l = Expr { span: l.span.to(r.span), kind: Kind::Logic(true, Box::new(l), Box::new(r)) };
        }
        Ok(l)
    }
    fn not(&mut self) -> R<Expr> {
        let s = self.span();
        if self.eat("not") {
            self.enter()?;
            let e = self.not()?;
            self.depth -= 1;
            return Ok(Expr { span: s.to(e.span), kind: Kind::Not(Box::new(e)) });
        }
        let l = self.binary(0)?;
        let negated = self.is("not") && matches!(self.toks.get(self.pos + 1), Some((Tok::P("in"), _)));
        if negated || (self.is("in")) {
            self.pos += 1 + negated as usize;
            let r = self.binary(0)?;
            return Ok(Expr { span: l.span.to(r.span), kind: Kind::In(negated, Box::new(l), Box::new(r)) });
        }
        let Some(op) = self.cmp_op() else { return Ok(l) };
        self.pos += 1;
        let r = self.binary(0)?;
        if self.cmp_op().is_some() {
            return Err(Diag::error(self.span(), "chained comparisons are not supported")
                .help("join the two comparisons with `and`"));
        }
        Ok(Expr { span: l.span.to(r.span), kind: Kind::Bin(op, Box::new(l), Box::new(r)) })
    }
    fn cmp_op(&self) -> Option<BinOp> {
        let Tok::P(p) = self.peek() else { return None };
        Some(match *p {
            "==" => BinOp::Eq,
            "!=" => BinOp::Ne,
            "<" => BinOp::Lt,
            "<=" => BinOp::Le,
            ">" => BinOp::Gt,
            ">=" => BinOp::Ge,
            _ => return None,
        })
    }
    fn binary(&mut self, min: u8) -> R<Expr> {
        use BinOp::*;
        let mut l = self.unary()?;
        loop {
            let Tok::P(p) = self.peek() else { break };
            let (op, prec) = match *p {
                "|" => (Or, 1), "^" => (Xor, 2), "&" => (And, 3), "<<" => (Shl, 4), ">>" => (Shr, 4),
                "+" => (Add, 5), "-" => (Sub, 5), "+%" => (WAdd, 5), "-%" => (WSub, 5),
                "*" => (Mul, 6), "/" => (Div, 6), "//" => (FloorDiv, 6), "%" => (Mod, 6), "*%" => (WMul, 6),
                _ => break,
            };
            if prec <= min {
                break;
            }
            self.pos += 1;
            let r = self.binary(prec)?;
            l = Expr { span: l.span.to(r.span), kind: Kind::Bin(op, Box::new(l), Box::new(r)) };
        }
        Ok(l)
    }
    fn unary(&mut self) -> R<Expr> {
        let s = self.span();
        if self.eat("-") {
            self.enter()?;
            let e = self.unary()?;
            self.depth -= 1;
            let span = s.to(e.span);
            return Ok(match e.kind {
                Kind::Int(v) if v >= 0 => Expr { kind: Kind::Int(-v), span },
                Kind::Float(v) => Expr { kind: Kind::Float(-v), span },
                _ => Expr { kind: Kind::Neg(Box::new(e)), span },
            });
        }
        self.postfix()
    }
    /// After `name[`: the type arguments of a generic call such as `Stack[int](...)`. Functions are not
    /// values, so `name[...](` cannot mean anything else.
    fn type_args(&mut self) -> Option<Vec<TypeExpr>> {
        let save = (self.pos, self.depth);
        let mut v = vec![];
        while let Ok(t) = self.ty() {
            v.push(t);
            if self.eat(",") {
                continue;
            }
            if self.eat("]") && self.is("(") {
                return Some(v);
            }
            break;
        }
        (self.pos, self.depth) = save;
        None
    }

    fn postfix(&mut self) -> R<Expr> {
        let mut e = self.atom()?;
        loop {
            if self.eat(".") {
                let (n, s) = self.ident("a field or method name")?;
                e = Expr { span: e.span.to(s), kind: Kind::Attr(Box::new(e), n, s) };
            } else if self.eat("?") {
                e = Expr { span: e.span.to(self.prev_span()), kind: Kind::Try(Box::new(e)) };
            } else if self.eat("[") {
                let open = self.prev_span();
                if let (Kind::Name(_) | Kind::Attr(..), Some(args)) = (&e.kind, self.type_args()) {
                    e = Expr { span: e.span.to(self.prev_span()), kind: Kind::TypeArgs(Box::new(e), args) };
                    continue;
                }
                let start = e.span;
                let lo = if self.is(":") { None } else { Some(Box::new(self.expr()?)) };
                let kind = if self.eat(":") {
                    let hi = if self.is("]") { None } else { Some(Box::new(self.expr()?)) };
                    if self.is(":") {
                        return Err(Diag::error(self.span(), "slices have no step").help("use `range(start, end, step)` and index"));
                    }
                    Kind::Slice(Box::new(e), lo, hi)
                } else {
                    Kind::Index(Box::new(e), lo.unwrap())
                };
                let s = self.close("]", open)?;
                e = Expr { span: start.to(s), kind };
            } else if self.eat("(") {
                let open = self.prev_span();
                let mut args = vec![];
                while !self.is(")") {
                    let is_mut = self.eat("mut");
                    let mut value = self.expr()?;
                    let mut name = None;
                    if self.is("=") {
                        let Kind::Name(n) = value.kind else { return Err(self.unexpected("`,` or `)`")) };
                        name = Some((n, value.span));
                        self.pos += 1;
                        value = self.expr()?;
                    }
                    args.push(Arg { name, is_mut, value });
                    if !self.eat(",") {
                        break;
                    }
                }
                let s = self.close(")", open)?;
                e = Expr { span: e.span.to(s), kind: Kind::Call(Box::new(e), args) };
            } else {
                return Ok(e);
            }
        }
    }
    fn atom(&mut self) -> R<Expr> {
        let span = self.span();
        let kind = match self.peek().clone() {
            Tok::Ident(n) => Kind::Name(n),
            Tok::Int(v) => Kind::Int(v as i128),
            Tok::Float(v) => Kind::Float(v),
            Tok::Str(s) => Kind::Str(s),
            Tok::P("True") => Kind::Bool(true),
            Tok::P("False") => Kind::Bool(false),
            Tok::FStr(ps) => {
                let mut out = vec![];
                for p in ps {
                    out.push(match p {
                        FPiece::Lit(s) => FPart::Lit(s),
                        FPiece::Expr(s, prec) => {
                            let (lo, hi) = ((s.lo - self.base) as usize, (s.hi - self.base) as usize);
                            let toks = lex(self.text, self.base, lo, hi, true)?;
                            let mut sub = Parser { text: self.text, base: self.base, toks, pos: 0, depth: self.depth };
                            let e = sub.expr()?;
                            if !matches!(sub.peek(), Tok::Eof) {
                                return Err(sub.unexpected("`}`"));
                            }
                            FPart::Expr(e, prec)
                        }
                    });
                }
                Kind::FStr(out)
            }
            Tok::P("(") => {
                self.pos += 1;
                let mut e = self.expr()?;
                if self.is(",") {
                    return Err(Diag::error(self.span(), "tuples are not supported").help("declare a small `struct` instead"));
                }
                let end = self.close(")", span)?;
                e.span = span.to(end);
                return Ok(e);
            }
            Tok::P("[") => {
                self.pos += 1;
                let mut items = vec![];
                while !self.is("]") {
                    items.push(self.expr()?);
                    if items.len() == 1 && self.eat("for") {
                        let var = self.ident("a loop variable")?;
                        self.expect("in")?;
                        let iter = Box::new(self.or()?);
                        let cond = if self.eat("if") { Some(Box::new(self.or()?)) } else { None };
                        let end = self.close("]", span)?;
                        let elem = Box::new(items.pop().unwrap());
                        return Ok(Expr { kind: Kind::Comp { elem, var, iter, cond }, span: span.to(end) });
                    }
                    if !self.eat(",") {
                        break;
                    }
                }
                let end = self.close("]", span)?;
                return Ok(Expr { kind: Kind::List(items), span: span.to(end) });
            }
            _ => return Err(self.unexpected("an expression")),
        };
        self.pos += 1;
        Ok(Expr { kind, span })
    }
}
