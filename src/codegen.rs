//! HIR to LLVM IR (textual).
//!
//! Layout: `int` i64, `float` double, `bool`/`byte` i8, `float4` <4 x double>, structs are LLVM
//! structs stored inline, `List[T]` and `str` are { ptr, len, cap }. Nothing is boxed.
use crate::ast::{BinOp, Conv};
use crate::diag::{SourceMap, Span};
use crate::hir::*;
use std::collections::{BTreeSet, HashMap};
use std::fmt::Write;

const PARALLEL_CHUNKS: usize = 256; // must match MAX_CHUNKS in runtime.c

const PRELUDE: &str = r#"%List = type { ptr, i64, i64 }
declare void @wr_panic(ptr, ptr) cold noreturn nounwind
declare void @wr_panic_bounds(i64, i64, ptr) cold noreturn nounwind
declare noalias ptr @wr_alloc(i64, i64, i32) nounwind
declare void @wr_grow(ptr, i64) nounwind
declare void @wr_free_buf(ptr) nounwind
declare void @wr_list_clone(ptr, ptr, i64) nounwind
declare void @wr_str_append(ptr, ptr, i64) nounwind
declare void @wr_str_cat(ptr, ptr, ptr) nounwind
declare i32 @wr_str_cmp(ptr, ptr) nounwind
declare void @wr_str_slice(ptr, ptr, i64, i64, ptr) nounwind
declare i64 @wr_str_find(ptr, ptr) nounwind
declare void @wr_str_split(ptr, ptr, ptr, ptr) nounwind
declare i64 @wr_int_of_str(ptr, ptr) nounwind
declare double @wr_float_of_str(ptr, ptr) nounwind
declare void @wr_fmt_int(ptr, i64) nounwind
declare void @wr_fmt_float(ptr, double, i32) nounwind
declare void @wr_fmt_bool(ptr, i64) nounwind
declare void @wr_print(ptr) nounwind
declare void @wr_read_file(ptr, ptr, ptr) nounwind
declare void @wr_write_file(ptr, ptr, ptr) nounwind
declare void @wr_args(ptr) nounwind
declare double @wr_clock() nounwind
declare void @wr_parallel(ptr, ptr, i64, i64) nounwind
declare void @wr_test_begin(ptr) nounwind
declare void @wr_test_ok() nounwind
declare { i64, i1 } @llvm.sadd.with.overflow.i64(i64, i64)
declare { i64, i1 } @llvm.ssub.with.overflow.i64(i64, i64)
declare { i64, i1 } @llvm.smul.with.overflow.i64(i64, i64)
declare i64 @llvm.fptosi.sat.i64.f64(double)
declare double @llvm.sqrt.f64(double)
declare double @llvm.sin.f64(double)
declare double @llvm.cos.f64(double)
declare double @llvm.exp.f64(double)
declare double @llvm.log.f64(double)
declare double @llvm.pow.f64(double, double)
declare double @llvm.floor.f64(double)
declare double @llvm.fabs.f64(double)
declare double @llvm.minnum.f64(double, double)
declare double @llvm.maxnum.f64(double, double)
declare i64 @llvm.smin.i64(i64, i64)
declare i64 @llvm.smax.i64(i64, i64)
"#;

// Type-based alias info. List headers and elements never overlap in memory, so e.g. storing
// floats cannot change a list's length. This lets LLVM keep headers in registers inside loops.
const METADATA: &str = r#"
!0 = !{!"wanger"}
!1 = !{!"list.ptr", !0, i64 0}
!2 = !{!"list.len", !0, i64 0}
!3 = !{!"int", !0, i64 0}
!4 = !{!"float", !0, i64 0}
!5 = !{!"bool", !0, i64 0}
!6 = !{!"byte", !0, i64 0}
!11 = !{!1, !1, i64 0}
!12 = !{!2, !2, i64 0}
!13 = !{!3, !3, i64 0}
!14 = !{!4, !4, i64 0}
!15 = !{!5, !5, i64 0}
!16 = !{!6, !6, i64 0}
!20 = !{!"branch_weights", i32 1048575, i32 1}
!21 = !{i64 0, i64 9223372036854775807}
"#;

#[derive(Default)]
struct Scope {
    /// (pointer, drop flag, type) in declaration order.
    drops: Vec<(String, Option<String>, Ty)>,
}

/// State of the LLVM function being emitted.
#[derive(Default)]
struct F {
    allocas: String,
    body: String,
    /// Panic blocks, placed after all hot code.
    cold: String,
    n: usize,
    cur: String,
    /// Current point is unreachable; instructions are discarded.
    dead: bool,
    /// Storage pointer and optional drop flag per local.
    vars: HashMap<LocalId, (String, Option<String>)>,
    scopes: Vec<Scope>,
    /// (break label, continue label, scope depth)
    loops: Vec<(String, String, usize)>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Helper {
    Drop,
    Clone,
    Fmt,
}

pub struct Gen<'a> {
    p: &'a Program,
    sm: &'a SourceMap,
    out: String,
    globals: String,
    strs: HashMap<Vec<u8>, usize>,
    helpers: BTreeSet<(Helper, Ty)>,
    queue: Vec<(Helper, Ty)>,
    n_par: usize,
    f: F,
    locals: &'a [Local],
}

pub fn generate(p: &Program, sm: &SourceMap, sanitize: Option<&str>, test_mode: bool) -> String {
    let mut g = Gen {
        p,
        sm,
        out: String::new(),
        globals: String::new(),
        strs: HashMap::new(),
        helpers: BTreeSet::new(),
        queue: vec![],
        n_par: 0,
        f: F::default(),
        locals: &[],
    };
    let mut externs = BTreeSet::new();
    for (i, f) in p.funcs.iter().enumerate() {
        match f {
            Some(f) => g.func(i, f),
            None => {
                let s = &p.sigs[i];
                let name = s.name.rsplit('.').next().unwrap();
                if externs.insert(name) {
                    let ps: Vec<_> = s.params.iter().map(|p| abi(&p.2)).collect();
                    let _ = writeln!(g.out, "declare {} @{name}({}) nounwind", abi(&s.ret), ps.join(", "));
                }
            }
        }
    }
    g.entry(test_mode);
    while let Some((h, t)) = g.queue.pop() {
        g.helper(h, &t);
    }
    let mut m = String::from(PRELUDE);
    for (i, s) in p.structs.iter().enumerate() {
        let fs: Vec<_> = s.fields.iter().map(|f| lty(&f.1)).collect();
        let _ = writeln!(m, "%S{i} = type {{ {} }}", fs.join(", "));
    }
    m += &g.globals;
    m += &g.out;
    let probe = if cfg!(target_arch = "x86_64") { " \"probe-stack\"=\"inline-asm\"" } else { "" };
    let san = sanitize.map_or(String::new(), |s| format!(" sanitize_{s}"));
    let _ = writeln!(m, "attributes #0 = {{ nounwind{san}{probe} }}");
    m += METADATA;
    m
}

fn lty(t: &Ty) -> String {
    match t {
        Ty::Unit => "void".into(),
        Ty::Int => "i64".into(),
        Ty::Float => "double".into(),
        Ty::Bool | Ty::Byte => "i8".into(),
        Ty::Float4 => "<4 x double>".into(),
        Ty::Str | Ty::List(_) => "%List".into(),
        Ty::Struct(i) => format!("%S{i}"),
    }
}
/// C ABI spelling for extern functions.
fn abi(t: &Ty) -> String {
    if matches!(t, Ty::Bool | Ty::Byte) { "zeroext i8".into() } else { lty(t) }
}
fn tbaa(t: &Ty) -> &'static str {
    match t {
        Ty::Int => ", !tbaa !13",
        Ty::Float | Ty::Float4 => ", !tbaa !14",
        Ty::Bool => ", !tbaa !15",
        Ty::Byte => ", !tbaa !16",
        _ => "",
    }
}
fn mangle(t: &Ty) -> String {
    match t {
        Ty::List(e) => format!("list.{}", mangle(e)),
        Ty::Struct(i) => format!("s{i}"),
        Ty::Str => "str".into(),
        t => format!("{t:?}").to_lowercase(),
    }
}

impl<'a> Gen<'a> {
    // ---- emission primitives ----

    fn tmp(&mut self) -> String {
        self.f.n += 1;
        format!("%t{}", self.f.n)
    }
    fn label(&mut self, hint: &str) -> String {
        self.f.n += 1;
        format!("{hint}{}", self.f.n)
    }
    fn ins(&mut self, s: impl AsRef<str>) {
        if !self.f.dead {
            self.f.body += "  ";
            self.f.body += s.as_ref();
            self.f.body.push('\n');
        }
    }
    /// Emit `%tN = <s>` and return `%tN`.
    fn def(&mut self, s: impl AsRef<str>) -> String {
        let t = self.tmp();
        self.ins(format!("{t} = {}", s.as_ref()));
        t
    }
    fn br(&mut self, l: &str) {
        self.ins(format!("br label %{l}"));
        self.f.dead = true;
    }
    fn cond_br(&mut self, c: &str, a: &str, b: &str) {
        self.ins(format!("br i1 {c}, label %{a}, label %{b}"));
        self.f.dead = true;
    }
    fn start(&mut self, l: &str) {
        let _ = writeln!(self.f.body, "{l}:");
        self.f.cur = l.to_string();
        self.f.dead = false;
    }
    fn alloca(&mut self, ty: &str) -> String {
        let t = self.tmp();
        let _ = writeln!(self.f.allocas, "  {t} = alloca {ty}");
        t
    }
    /// Lists guarantee only malloc alignment (16), so vectors are accessed as 8-aligned.
    fn align(&self, t: &Ty) -> usize {
        match t {
            Ty::Bool | Ty::Byte => 1,
            Ty::Struct(i) => self.p.structs[*i].fields.iter().map(|f| self.align(&f.1)).max().unwrap_or(1),
            _ => 8,
        }
    }
    fn load(&mut self, t: &Ty, p: &str) -> String {
        let a = self.align(t);
        self.def(format!("load {}, ptr {p}, align {a}{}", lty(t), tbaa(t)))
    }
    fn store(&mut self, t: &Ty, v: &str, p: &str) {
        let a = self.align(t);
        self.ins(format!("store {} {v}, ptr {p}, align {a}{}", lty(t), tbaa(t)));
    }
    fn sizeof(&self, t: &Ty) -> String {
        format!("ptrtoint (ptr getelementptr ({}, ptr null, i64 1) to i64)", lty(t))
    }
    fn data(&mut self, l: &str) -> String {
        self.def(format!("load ptr, ptr {l}, align 8, !tbaa !11"))
    }
    fn len_ptr(&mut self, l: &str) -> String {
        self.def(format!("getelementptr inbounds %List, ptr {l}, i32 0, i32 1"))
    }
    fn len(&mut self, l: &str) -> String {
        let p = self.len_ptr(l);
        self.def(format!("load i64, ptr {p}, align 8, !tbaa !12, !range !21"))
    }
    /// Private constant; NUL-terminated so it doubles as a C string.
    fn cstr(&mut self, b: &[u8]) -> String {
        if let Some(i) = self.strs.get(b) {
            return format!("@str.{i}");
        }
        let i = self.strs.len();
        self.strs.insert(b.to_vec(), i);
        let mut e = String::new();
        for &c in b {
            if (32..127).contains(&c) && c != b'"' && c != b'\\' {
                e.push(c as char);
            } else {
                let _ = write!(e, "\\{c:02X}");
            }
        }
        let _ = writeln!(self.globals, "@str.{i} = private unnamed_addr constant [{} x i8] c\"{e}\\00\"", b.len() + 1);
        format!("@str.{i}")
    }
    fn loc(&mut self, s: Span) -> String {
        let l = self.sm.loc(s);
        self.cstr(l.as_bytes())
    }
    /// Continue if `ok` (an i1) holds, otherwise run the noreturn `call` in a cold block.
    fn guard(&mut self, ok: &str, call: String) {
        if self.f.dead {
            return;
        }
        let (good, bad) = (self.label("ok"), self.label("panic"));
        self.ins(format!("br i1 {ok}, label %{good}, label %{bad}, !prof !20"));
        let _ = writeln!(self.f.cold, "{bad}:\n  call void {call}\n  unreachable");
        self.start(&good);
    }
    fn guard_msg(&mut self, ok: &str, msg: &str, span: Span) {
        let (m, l) = (self.cstr(msg.as_bytes()), self.loc(span));
        self.guard(ok, format!("@wr_panic(ptr {m}, ptr {l})"));
    }
    fn is_true(&mut self, v: &str) -> String {
        self.def(format!("icmp ne i8 {v}, 0"))
    }
    fn bool(&mut self, i1: &str) -> String {
        self.def(format!("zext i1 {i1} to i8"))
    }

    // ---- scopes and drops ----

    fn push(&mut self) {
        self.f.scopes.push(Scope::default());
    }
    fn pop(&mut self) {
        let d = self.f.scopes.len() - 1;
        self.drop_from(d);
        self.f.scopes.pop();
    }
    /// Emit drops for all scopes at depth >= `d`, innermost first, without leaving them.
    fn drop_from(&mut self, d: usize) {
        if self.f.dead {
            return;
        }
        let list: Vec<_> = self.f.scopes[d..].iter().rev().flat_map(|s| s.drops.iter().rev().cloned()).collect();
        for (p, flag, t) in list {
            self.drop_if(&p, flag.as_deref(), &t);
        }
    }
    fn drop_if(&mut self, p: &str, flag: Option<&str>, t: &Ty) {
        let Some(fl) = flag else { return self.drop_value(p, t) };
        let c = self.def(format!("load i1, ptr {fl}"));
        let (y, n) = (self.label("drop"), self.label("dropped"));
        self.cond_br(&c, &y, &n);
        self.start(&y);
        self.drop_value(p, t);
        self.br(&n);
        self.start(&n);
    }
    fn drop_value(&mut self, p: &str, t: &Ty) {
        if !self.p.is_copy(t) {
            let h = self.need(Helper::Drop, t);
            self.ins(format!("call void {h}(ptr {p})"));
        }
    }
    fn need(&mut self, h: Helper, t: &Ty) -> String {
        if self.helpers.insert((h, t.clone())) {
            self.queue.push((h, t.clone()));
        }
        let k = match h {
            Helper::Drop => "drop",
            Helper::Clone => "clone",
            Helper::Fmt => "fmt",
        };
        format!("@wr.{k}.{}", mangle(t))
    }
    /// Store an owned value in a temporary that is dropped at the end of the current scope.
    fn temp(&mut self, v: &str, t: &Ty) -> String {
        let p = self.alloca(&lty(t));
        self.store(t, v, &p);
        if !self.p.is_copy(t) {
            self.f.scopes.last_mut().unwrap().drops.push((p.clone(), None, t.clone()));
        }
        p
    }
    fn declare(&mut self, l: LocalId, v: &str) {
        let t = self.locals[l].ty.clone();
        let p = self.alloca(&lty(&t));
        self.store(&t, v, &p);
        let flag = (!self.p.is_copy(&t)).then(|| {
            let f = self.alloca("i1");
            self.ins(format!("store i1 true, ptr {f}"));
            self.f.scopes.last_mut().unwrap().drops.push((p.clone(), Some(f.clone()), t.clone()));
            f
        });
        self.f.vars.insert(l, (p, flag));
    }

    // ---- functions ----

    fn finish(&mut self, header: &str) {
        let f = std::mem::take(&mut self.f);
        let _ = writeln!(self.out, "{header} {{\nentry:\n{}  br label %start\n{}{}}}\n", f.allocas, f.body, f.cold);
    }
    fn begin(&mut self) {
        self.f = F::default();
        self.start("start");
    }

    fn func(&mut self, id: usize, f: &'a Func) {
        self.locals = &f.locals;
        self.begin();
        self.push();
        let mut ps = vec![];
        let sig = &self.p.sigs[id];
        for (i, (l, (_, conv, t))) in f.params.iter().zip(&sig.params).enumerate() {
            let a = format!("%arg{i}");
            if f.locals[*l].storage == Storage::Ref {
                let ro = if *conv == Conv::Borrow { " readonly" } else { "" };
                let deref = if matches!(t, Ty::Str | Ty::List(_)) { " dereferenceable(24)" } else { "" };
                ps.push(format!("ptr noalias{ro}{deref} {a}"));
                self.f.vars.insert(*l, (a, None));
            } else {
                ps.push(format!("{} {a}", lty(t)));
                self.declare(*l, &a);
            }
        }
        self.stmts(&f.body);
        self.pop();
        self.ins(if f.ret == Ty::Unit { "ret void" } else { "unreachable" });
        self.finish(&format!("define internal {} @\"{}\"({}) #0", lty(&f.ret), fn_name(&f.name), ps.join(", ")));
    }

    fn entry(&mut self, test_mode: bool) {
        self.begin();
        if test_mode {
            for &t in &self.p.tests {
                let name = &self.p.sigs[t].name;
                let c = self.cstr(name.as_bytes());
                self.ins(format!("call void @wr_test_begin(ptr {c})"));
                self.ins(format!("call void @\"{}\"()", fn_name(name)));
                self.ins("call void @wr_test_ok()");
            }
        } else {
            self.ins(format!("call void @\"{}\"()", fn_name("main")));
        }
        self.ins("ret void");
        self.finish("define void @wr_main() #0");
    }

    /// Loop over the elements of the list header at `l`; `f` receives the element pointer and index.
    fn each(&mut self, l: &str, et: &Ty, f: &mut dyn FnMut(&mut Self, &str, &str)) {
        let n = self.len(l);
        let d = self.data(l);
        self.count("0", &n, &mut |g, i| {
            let p = g.def(format!("getelementptr inbounds {}, ptr {d}, i64 {i}", lty(et)));
            f(g, &p, i);
        });
    }
    /// `for i in from..to` with unit step.
    fn count(&mut self, from: &str, to: &str, f: &mut dyn FnMut(&mut Self, &str)) {
        let iv = self.alloca("i64");
        self.ins(format!("store i64 {from}, ptr {iv}"));
        let (head, body, next, done) = (self.label("head"), self.label("body"), self.label("next"), self.label("done"));
        self.br(&head);
        self.start(&head);
        let i = self.def(format!("load i64, ptr {iv}"));
        let c = self.def(format!("icmp slt i64 {i}, {to}"));
        self.cond_br(&c, &body, &done);
        self.start(&body);
        let depth = self.f.scopes.len();
        self.f.loops.push((done.clone(), next.clone(), depth));
        f(self, &i);
        self.f.loops.pop();
        self.br(&next);
        self.start(&next);
        let i2 = self.def(format!("add nsw i64 {i}, 1"));
        self.ins(format!("store i64 {i2}, ptr {iv}"));
        self.br(&head);
        self.start(&done);
    }

    fn field(&mut self, s: usize, p: &str, k: usize) -> String {
        self.def(format!("getelementptr inbounds %S{s}, ptr {p}, i32 0, i32 {k}"))
    }

    fn helper(&mut self, h: Helper, t: &Ty) {
        let name = self.need(h, t);
        self.begin();
        match h {
            Helper::Drop => {
                match t {
                    Ty::Str => self.ins("call void @wr_free_buf(ptr %p)"),
                    Ty::List(e) => {
                        if !self.p.is_copy(e) {
                            self.each("%p", e, &mut |g, p, _| g.drop_value(p, e));
                        }
                        self.ins("call void @wr_free_buf(ptr %p)");
                    }
                    Ty::Struct(s) => {
                        for (k, (_, ft)) in self.p.structs[*s].fields.iter().enumerate() {
                            if !self.p.is_copy(ft) {
                                let q = self.field(*s, "%p", k);
                                self.drop_value(&q, ft);
                            }
                        }
                    }
                    _ => unreachable!(),
                }
                self.ins("ret void");
                self.finish(&format!("define internal void {name}(ptr %p) #0"));
            }
            Helper::Clone => {
                let r = match t {
                    _ if self.p.is_copy(t) => self.load(t, "%p"),
                    Ty::Str | Ty::List(_) => {
                        let out = self.alloca("%List");
                        match t {
                            Ty::List(e) if !self.p.is_copy(e) => {
                                let n = self.len("%p");
                                let sz = self.sizeof(e);
                                let d = self.def(format!("call ptr @wr_alloc(i64 {n}, i64 {sz}, i32 0)"));
                                self.each("%p", e, &mut |g, p, i| {
                                    let v = g.clone_value(p, e);
                                    let q = g.def(format!("getelementptr inbounds {}, ptr {d}, i64 {i}", lty(e)));
                                    g.store(e, &v, &q);
                                });
                                let v = self.header(&d, &n, &n);
                                self.store(t, &v, &out);
                            }
                            _ => {
                                let sz = if let Ty::List(e) = t { self.sizeof(e) } else { "1".into() };
                                self.ins(format!("call void @wr_list_clone(ptr {out}, ptr %p, i64 {sz})"));
                            }
                        }
                        self.load(t, &out)
                    }
                    Ty::Struct(s) => {
                        let mut v = "undef".to_string();
                        for (k, (_, ft)) in self.p.structs[*s].fields.iter().enumerate() {
                            let q = self.field(*s, "%p", k);
                            let x = self.clone_value(&q, ft);
                            v = self.def(format!("insertvalue %S{s} {v}, {} {x}, {k}", lty(ft)));
                        }
                        v
                    }
                    _ => unreachable!(),
                };
                self.ins(format!("ret {} {r}", lty(t)));
                self.finish(&format!("define internal {} {name}(ptr %p) #0", lty(t)));
            }
            Helper::Fmt => {
                match t {
                    Ty::Str => {
                        self.lit("%b", b"\"");
                        self.fmt_ptr("%b", "%p", t);
                        self.lit("%b", b"\"");
                    }
                    Ty::List(e) => {
                        self.lit("%b", b"[");
                        self.each("%p", e, &mut |g, p, i| {
                            g.comma(i);
                            g.fmt_nested(p, e);
                        });
                        self.lit("%b", b"]");
                    }
                    Ty::Float4 => {
                        self.lit("%b", b"float4(");
                        let v = self.load(t, "%p");
                        for k in 0..4 {
                            if k > 0 {
                                self.lit("%b", b", ");
                            }
                            let x = self.def(format!("extractelement <4 x double> {v}, i32 {k}"));
                            self.ins(format!("call void @wr_fmt_float(ptr %b, double {x}, i32 -1)"));
                        }
                        self.lit("%b", b")");
                    }
                    Ty::Struct(s) => {
                        let sd = &self.p.structs[*s];
                        for (k, (fname, ft)) in sd.fields.iter().enumerate() {
                            let open = if k == 0 { format!("{}(", sd.name) } else { ", ".into() };
                            self.lit("%b", format!("{open}{fname}=").as_bytes());
                            let q = self.field(*s, "%p", k);
                            self.fmt_nested(&q, ft);
                        }
                        self.lit("%b", b")");
                    }
                    _ => unreachable!(),
                }
                self.ins("ret void");
                self.finish(&format!("define internal void {name}(ptr %b, ptr %p) #0"));
            }
        }
    }

    // ---- formatting ----

    fn lit(&mut self, buf: &str, s: &[u8]) {
        let c = self.cstr(s);
        self.ins(format!("call void @wr_str_append(ptr {buf}, ptr {c}, i64 {})", s.len()));
    }
    fn comma(&mut self, i: &str) {
        let c = self.def(format!("icmp eq i64 {i}, 0"));
        let n = self.def(format!("select i1 {c}, i64 0, i64 2"));
        let s = self.cstr(b", ");
        self.ins(format!("call void @wr_str_append(ptr %b, ptr {s}, i64 {n})"));
    }
    /// Inside containers strings are quoted.
    fn fmt_nested(&mut self, p: &str, t: &Ty) {
        if t.is_scalar() && *t != Ty::Float4 {
            let v = self.load(t, p);
            self.fmt_scalar("%b", &v, t, None);
        } else {
            let h = self.need(Helper::Fmt, t);
            self.ins(format!("call void {h}(ptr %b, ptr {p})"));
        }
    }
    fn fmt_ptr(&mut self, buf: &str, p: &str, t: &Ty) {
        if *t == Ty::Str {
            let (d, n) = (self.data(p), self.len(p));
            self.ins(format!("call void @wr_str_append(ptr {buf}, ptr {d}, i64 {n})"));
        } else {
            let h = self.need(Helper::Fmt, t);
            self.ins(format!("call void {h}(ptr {buf}, ptr {p})"));
        }
    }
    fn fmt_scalar(&mut self, buf: &str, v: &str, t: &Ty, prec: Option<u32>) {
        match t {
            Ty::Int => self.ins(format!("call void @wr_fmt_int(ptr {buf}, i64 {v})")),
            Ty::Float => self.ins(format!("call void @wr_fmt_float(ptr {buf}, double {v}, i32 {})", prec.map_or(-1, |p| p as i32))),
            Ty::Float4 => {
                let p = self.temp(v, t);
                self.fmt_ptr(buf, &p, t);
            }
            _ => {
                let w = self.def(format!("zext i8 {v} to i64"));
                let f = if *t == Ty::Bool { "bool" } else { "int" };
                self.ins(format!("call void @wr_fmt_{f}(ptr {buf}, i64 {w})"));
            }
        }
    }
    fn format(&mut self, ps: &[FmtPart]) -> String {
        let b = self.alloca("%List");
        self.ins(format!("store %List zeroinitializer, ptr {b}"));
        for p in ps {
            match p {
                FmtPart::Lit(s) => self.lit(&b, s.as_bytes()),
                FmtPart::Val(e, t, prec) => {
                    self.push();
                    let v = self.expr(e);
                    if t.is_scalar() {
                        self.fmt_scalar(&b, &v, t, *prec);
                    } else {
                        self.fmt_ptr(&b, &v, t);
                    }
                    self.pop();
                }
            }
        }
        b
    }

    // ---- statements ----

    fn stmts(&mut self, b: &[Stmt]) {
        for s in b {
            if self.f.dead {
                return;
            }
            self.stmt(s);
        }
    }
    fn block(&mut self, b: &[Stmt]) {
        self.push();
        self.stmts(b);
        self.pop();
    }

    fn cond(&mut self, e: &Expr) -> String {
        self.push();
        let v = self.expr(e);
        self.pop();
        self.is_true(&v)
    }

    fn stmt(&mut self, s: &Stmt) {
        match &s.kind {
            StmtKind::Let(l, e) => {
                self.push();
                let v = self.expr(e);
                self.pop();
                self.declare(*l, &v);
            }
            StmtKind::Assign(p, e) => {
                self.push();
                let t = p.ty().clone();
                let v = self.expr(e);
                let ptr = self.place(p);
                let flag = match p.local() {
                    Some(l) if p.proj.is_empty() => self.f.vars[&l].1.clone(),
                    _ => None,
                };
                if !self.p.is_copy(&t) {
                    self.drop_if(&ptr, flag.as_deref(), &t);
                }
                self.store(&t, &v, &ptr);
                if let Some(f) = flag {
                    self.ins(format!("store i1 true, ptr {f}"));
                }
                self.pop();
            }
            StmtKind::Aug(p, op, e) => {
                self.push();
                let t = p.ty().clone();
                let r = self.expr(e);
                let ptr = self.place(p);
                let l = self.load(&t, &ptr);
                let v = self.arith(*op, &t, &l, &r, Some(e), s.span);
                self.store(&t, &v, &ptr);
                self.pop();
            }
            StmtKind::Expr(e) => {
                self.push();
                let v = self.expr(e);
                if !self.p.is_copy(&e.ty) {
                    self.temp(&v, &e.ty);
                }
                self.pop();
            }
            StmtKind::Print(ps) => {
                let b = self.format(ps);
                self.ins(format!("call void @wr_print(ptr {b})"));
            }
            StmtKind::Assert(e) => {
                let c = self.cond(e);
                let msg = format!("assertion failed: {}", self.sm.text(e.span));
                self.guard_msg(&c, &msg, s.span);
            }
            StmtKind::If(c, a, b) => {
                let c = self.cond(c);
                let (y, n, end) = (self.label("then"), self.label("else"), self.label("endif"));
                self.cond_br(&c, &y, &n);
                self.start(&y);
                self.block(a);
                let mut live = !self.f.dead;
                self.br(&end);
                self.start(&n);
                self.block(b);
                live |= !self.f.dead;
                self.br(&end);
                if live {
                    self.start(&end);
                }
            }
            StmtKind::While(c, b) => {
                let (head, body, done) = (self.label("while"), self.label("body"), self.label("done"));
                self.br(&head);
                self.start(&head);
                let cv = self.cond(c);
                self.cond_br(&cv, &body, &done);
                self.start(&body);
                let d = self.f.scopes.len();
                self.f.loops.push((done.clone(), head.clone(), d));
                self.block(b);
                self.f.loops.pop();
                self.br(&head);
                self.start(&done);
            }
            StmtKind::ForRange { var, start, end, step, body } => {
                let (a, b) = (self.expr(start), self.expr(end));
                if *step == 1 {
                    self.count(&a, &b, &mut |g, i| {
                        g.push();
                        g.declare(*var, i);
                        g.stmts(body);
                        g.pop();
                    });
                    return;
                }
                let iv = self.alloca("i64");
                self.ins(format!("store i64 {a}, ptr {iv}"));
                let (head, top, next, done) = (self.label("head"), self.label("body"), self.label("next"), self.label("done"));
                self.br(&head);
                self.start(&head);
                let i = self.def(format!("load i64, ptr {iv}"));
                let c = self.def(format!("icmp {} i64 {i}, {b}", if *step > 0 { "slt" } else { "sgt" }));
                self.cond_br(&c, &top, &done);
                self.start(&top);
                let d = self.f.scopes.len();
                self.f.loops.push((done.clone(), next.clone(), d));
                self.push();
                self.declare(*var, &i);
                self.stmts(body);
                self.pop();
                self.f.loops.pop();
                self.br(&next);
                self.start(&next);
                // Stepping past the int range ends the loop.
                let r = self.def(format!("call {{ i64, i1 }} @llvm.sadd.with.overflow.i64(i64 {i}, i64 {step})"));
                let v = self.def(format!("extractvalue {{ i64, i1 }} {r}, 0"));
                let o = self.def(format!("extractvalue {{ i64, i1 }} {r}, 1"));
                self.ins(format!("store i64 {v}, ptr {iv}"));
                self.cond_br(&o, &done, &head);
                self.start(&done);
            }
            StmtKind::ForList { var, list, body, .. } => {
                self.push();
                let Ty::List(et) = list.ty().clone() else { unreachable!() };
                let l = self.place(list);
                let by_ref = self.locals[*var].storage == Storage::Ref;
                self.each(&l, &et, &mut |g, p, _| {
                    g.push();
                    if by_ref {
                        g.f.vars.insert(*var, (p.to_string(), None));
                    } else {
                        let v = g.load(&et, p);
                        g.declare(*var, &v);
                    }
                    g.stmts(body);
                    g.pop();
                });
                self.pop();
            }
            StmtKind::Parallel(p) => self.parallel(p, s.span),
            StmtKind::Return(e) => {
                self.push();
                let v = e.as_ref().map(|e| self.expr(e));
                self.drop_from(0);
                match (v, e) {
                    (Some(v), Some(e)) => self.ins(format!("ret {} {v}", lty(&e.ty))),
                    _ => self.ins("ret void"),
                }
                self.f.dead = true;
                self.pop();
            }
            StmtKind::Break | StmtKind::Continue => {
                let (b, c, d) = self.f.loops.last().unwrap().clone();
                self.drop_from(d);
                self.br(if matches!(s.kind, StmtKind::Break) { &b } else { &c });
            }
        }
    }

    /// Outline the body into a function that processes one chunk of the range.
    fn parallel(&mut self, p: &Parallel, span: Span) {
        let (a, b) = (self.expr(&p.start), self.expr(&p.end));
        let n_env = p.captures.len() + p.reductions.len();
        let env = self.alloca(&format!("[{} x ptr]", n_env.max(1)));
        let mut slots = vec![];
        for (k, l) in p.captures.iter().chain(&p.reductions).enumerate() {
            let src = if k < p.captures.len() {
                self.f.vars[l].0.clone()
            } else {
                let t = lty(&self.locals[*l].ty);
                let s = self.alloca(&format!("[{PARALLEL_CHUNKS} x {t}]"));
                self.ins(format!("store [{PARALLEL_CHUNKS} x {t}] zeroinitializer, ptr {s}"));
                slots.push((*l, s.clone()));
                s
            };
            let e = self.def(format!("getelementptr inbounds ptr, ptr {env}, i64 {k}"));
            self.ins(format!("store ptr {src}, ptr {e}"));
        }
        self.n_par += 1;
        let name = format!("@wr.par.{}", self.n_par);
        self.ins(format!("call void @wr_parallel(ptr {name}, ptr {env}, i64 {a}, i64 {b})"));
        for (l, s) in &slots {
            let t = self.locals[*l].ty.clone();
            let dst = self.f.vars[l].0.clone();
            self.count("0", &PARALLEL_CHUNKS.to_string(), &mut |g, i| {
                let q = g.def(format!("getelementptr inbounds {}, ptr {s}, i64 {i}", lty(&t)));
                let x = g.load(&t, &q);
                let cur = g.load(&t, &dst);
                let v = g.arith(BinOp::Add, &t, &cur, &x, None, span);
                g.store(&t, &v, &dst);
            });
        }

        let saved = std::mem::take(&mut self.f);
        self.begin();
        self.push();
        for (k, l) in p.captures.iter().enumerate() {
            // Captured variables are read-only here, so a bitwise local copy is safe (it is never
            // dropped) and spares the optimizer from reasoning about aliasing with the caller.
            let t = self.locals[*l].ty.clone();
            let e = self.def(format!("getelementptr inbounds ptr, ptr %env, i64 {k}"));
            let src = self.def(format!("load ptr, ptr {e}"));
            let v = self.load(&t, &src);
            let q = self.alloca(&lty(&t));
            self.store(&t, &v, &q);
            self.f.vars.insert(*l, (q, None));
        }
        for l in &p.reductions {
            let t = self.locals[*l].ty.clone();
            let q = self.alloca(&lty(&t));
            self.ins(format!("store {} zeroinitializer, ptr {q}", lty(&t)));
            self.f.vars.insert(*l, (q, None));
        }
        self.count("%lo", "%hi", &mut |g, i| {
            g.push();
            g.declare(p.var, i);
            g.stmts(&p.body);
            g.pop();
        });
        for (k, l) in p.reductions.iter().enumerate() {
            let t = self.locals[*l].ty.clone();
            let e = self.def(format!("getelementptr inbounds ptr, ptr %env, i64 {}", p.captures.len() + k));
            let s = self.def(format!("load ptr, ptr {e}"));
            let q = self.def(format!("getelementptr inbounds {}, ptr {s}, i64 %chunk", lty(&t)));
            let acc = self.f.vars[l].0.clone();
            let v = self.load(&t, &acc);
            self.store(&t, &v, &q);
        }
        self.pop();
        self.ins("ret void");
        self.finish(&format!("define internal void {name}(ptr %env, i64 %chunk, i64 %lo, i64 %hi) #0"));
        self.f = saved;
    }

    // ---- expressions ----

    /// Pointer to the storage of a place.
    fn place(&mut self, p: &Place) -> String {
        let mut ptr = match &p.root {
            Root::Local(l) => self.f.vars[l].0.clone(),
            Root::Temp(e) => {
                let v = self.expr(e);
                self.temp(&v, &e.ty)
            }
        };
        let mut t = p.root_ty.clone();
        for (pr, next) in &p.proj {
            ptr = match pr {
                Proj::Field(k) => {
                    let Ty::Struct(s) = t else { unreachable!() };
                    self.field(s, &ptr, *k)
                }
                Proj::Index(i) => {
                    let iv = self.expr(i);
                    let n = self.len(&ptr);
                    self.bounds(&iv, &n, p.span);
                    let d = self.data(&ptr);
                    self.def(format!("getelementptr inbounds {}, ptr {d}, i64 {iv}", lty(next)))
                }
            };
            t = next.clone();
        }
        ptr
    }
    fn bounds(&mut self, i: &str, n: &str, span: Span) {
        let c = self.def(format!("icmp ult i64 {i}, {n}"));
        let l = self.loc(span);
        self.guard(&c, format!("@wr_panic_bounds(i64 {i}, i64 {n}, ptr {l})"));
    }
    fn header(&mut self, d: &str, len: &str, cap: &str) -> String {
        let a = self.def(format!("insertvalue %List undef, ptr {d}, 0"));
        let b = self.def(format!("insertvalue %List {a}, i64 {len}, 1"));
        self.def(format!("insertvalue %List {b}, i64 {cap}, 2"))
    }
    fn clone_value(&mut self, p: &str, t: &Ty) -> String {
        if self.p.is_copy(t) {
            return self.load(t, p);
        }
        let h = self.need(Helper::Clone, t);
        self.def(format!("call {} {h}(ptr {p})", lty(t)))
    }
    fn splat(&mut self, v: &str) -> String {
        let a = self.def(format!("insertelement <4 x double> undef, double {v}, i32 0"));
        self.def(format!("shufflevector <4 x double> {a}, <4 x double> undef, <4 x i32> zeroinitializer"))
    }

    fn checked(&mut self, op: &str, l: &str, r: &str, span: Span) -> String {
        let x = self.def(format!("call {{ i64, i1 }} @llvm.s{op}.with.overflow.i64(i64 {l}, i64 {r})"));
        let v = self.def(format!("extractvalue {{ i64, i1 }} {x}, 0"));
        let o = self.def(format!("extractvalue {{ i64, i1 }} {x}, 1"));
        let ok = self.def(format!("xor i1 {o}, true"));
        self.guard_msg(&ok, "integer overflow", span);
        v
    }

    /// `rhs` is the right operand's expression, used to skip checks for literal divisors.
    fn arith(&mut self, op: BinOp, t: &Ty, l: &str, r: &str, rhs: Option<&Expr>, span: Span) -> String {
        use BinOp::*;
        let ty = lty(t);
        if op.is_cmp() {
            let c = if *t == Ty::Float {
                let cc = match op { Eq => "oeq", Ne => "une", Lt => "olt", Le => "ole", Gt => "ogt", _ => "oge" };
                self.def(format!("fcmp {cc} double {l}, {r}"))
            } else {
                let sign = if *t == Ty::Int { "s" } else { "u" };
                let cc = match op { Eq => "eq".into(), Ne => "ne".into(), Lt => format!("{sign}lt"), Le => format!("{sign}le"), Gt => format!("{sign}gt"), _ => format!("{sign}ge") };
                self.def(format!("icmp {cc} {ty} {l}, {r}"))
            };
            return self.bool(&c);
        }
        if matches!(t, Ty::Float | Ty::Float4) {
            let o = match op { Add => "fadd", Sub => "fsub", Mul => "fmul", _ => "fdiv" };
            return self.def(format!("{o} {ty} {l}, {r}"));
        }
        let lit = match rhs.map(|e| &e.kind) {
            Some(Kind::Int(v)) => Some(*v),
            _ => None,
        };
        match op {
            Add => self.checked("add", l, r, span),
            Sub => self.checked("sub", l, r, span),
            Mul => self.checked("mul", l, r, span),
            WAdd => self.def(format!("add i64 {l}, {r}")),
            WSub => self.def(format!("sub i64 {l}, {r}")),
            WMul => self.def(format!("mul i64 {l}, {r}")),
            And => self.def(format!("and i64 {l}, {r}")),
            Or => self.def(format!("or i64 {l}, {r}")),
            Xor => self.def(format!("xor i64 {l}, {r}")),
            Shl | Shr => {
                let c = self.def(format!("icmp ult i64 {r}, 64"));
                self.guard_msg(&c, "shift amount must be between 0 and 63", span);
                self.def(format!("{} i64 {l}, {r}", if op == Shl { "shl" } else { "ashr" }))
            }
            FloorDiv | Mod => {
                // Floor semantics, like Python: the remainder has the sign of the divisor.
                if let Some(v) = lit.filter(|v| *v > 0 && v.count_ones() == 1) {
                    return if op == FloorDiv {
                        self.def(format!("ashr i64 {l}, {}", v.trailing_zeros()))
                    } else {
                        self.def(format!("and i64 {l}, {}", v - 1))
                    };
                }
                let mut d = r.to_string();
                if lit.map_or(true, |v| v == 0 || v == -1) {
                    let nz = self.def(format!("icmp ne i64 {r}, 0"));
                    self.guard_msg(&nz, "division by zero", span);
                    let m1 = self.def(format!("icmp eq i64 {r}, -1"));
                    if op == FloorDiv {
                        let min = self.def(format!("icmp eq i64 {l}, {}", i64::MIN));
                        let bad = self.def(format!("and i1 {m1}, {min}"));
                        let ok = self.def(format!("xor i1 {bad}, true"));
                        self.guard_msg(&ok, "integer overflow", span);
                    } else {
                        // x % -1 is always 0, but the hardware traps for the minimum int.
                        d = self.def(format!("select i1 {m1}, i64 1, i64 {r}"));
                    }
                }
                let rem = self.def(format!("srem i64 {l}, {d}"));
                let nz = self.def(format!("icmp ne i64 {rem}, 0"));
                let x = self.def(format!("xor i64 {rem}, {d}"));
                let neg = self.def(format!("icmp slt i64 {x}, 0"));
                let adj = self.def(format!("and i1 {nz}, {neg}"));
                if op == FloorDiv {
                    let q = self.def(format!("sdiv i64 {l}, {d}"));
                    let a = self.def(format!("sext i1 {adj} to i64"));
                    self.def(format!("add nsw i64 {q}, {a}"))
                } else {
                    let a = self.def(format!("select i1 {adj}, i64 {d}, i64 0"));
                    self.def(format!("add nsw i64 {rem}, {a}"))
                }
            }
            _ => unreachable!(),
        }
    }

    fn args(&mut self, args: &[Expr], recv_last: bool) -> Vec<String> {
        if recv_last {
            let mut v: Vec<_> = args[1..].iter().map(|a| self.expr(a)).collect();
            v.insert(0, self.expr(&args[0]));
            v
        } else {
            args.iter().map(|a| self.expr(a)).collect()
        }
    }

    /// Evaluate to an operand; `Borrow*` yields a pointer, everything else a value.
    fn expr(&mut self, e: &Expr) -> String {
        match &e.kind {
            Kind::Int(v) => v.to_string(),
            Kind::Float(v) => format!("0x{:016X}", v.to_bits()),
            Kind::Bool(v) => (*v as u8).to_string(),
            Kind::Byte(v) => v.to_string(),
            Kind::Str(s) => {
                let c = self.cstr(s.as_bytes());
                self.header(&c, &s.len().to_string(), "0")
            }
            Kind::Copy(p) => {
                let ptr = self.place(p);
                self.load(&e.ty, &ptr)
            }
            Kind::Move(p) => {
                let (ptr, flag) = self.f.vars[&p.local().unwrap()].clone();
                let v = self.load(&e.ty, &ptr);
                if let Some(f) = flag {
                    self.ins(format!("store i1 false, ptr {f}"));
                }
                v
            }
            Kind::Borrow(p) | Kind::BorrowMut(p) => self.place(p),
            Kind::BorrowTemp(x) => {
                let v = self.expr(x);
                self.temp(&v, &x.ty)
            }
            Kind::Bin(op, l, r) => {
                let (a, b) = (self.expr(l), self.expr(r));
                self.arith(*op, &l.ty, &a, &b, Some(r), e.span)
            }
            Kind::Neg(x) => {
                let v = self.expr(x);
                if x.ty == Ty::Int { self.checked("sub", "0", &v, e.span) } else { self.def(format!("fneg {} {v}", lty(&x.ty))) }
            }
            Kind::Not(x) => {
                let v = self.expr(x);
                self.def(format!("xor i8 {v}, 1"))
            }
            Kind::Logic(and, l, r) => {
                let a = self.expr(l);
                let c = self.is_true(&a);
                let from = self.f.cur.clone();
                let (rhs, end) = (self.label("rhs"), self.label("logic"));
                if *and { self.cond_br(&c, &rhs, &end) } else { self.cond_br(&c, &end, &rhs) }
                self.start(&rhs);
                self.push();
                let b = self.expr(r);
                self.pop();
                let rf = self.f.cur.clone();
                self.br(&end);
                self.start(&end);
                self.def(format!("phi i8 [ {}, %{from} ], [ {b}, %{rf} ]", !*and as u8))
            }
            Kind::IfElse(c, a, b) => {
                let c = self.cond(c);
                let (y, n, end) = (self.label("then"), self.label("else"), self.label("endif"));
                self.cond_br(&c, &y, &n);
                let side = |g: &mut Self, l: &str, x: &Expr| {
                    g.start(l);
                    g.push();
                    let v = g.expr(x);
                    g.pop();
                    let from = g.f.cur.clone();
                    g.br(&end);
                    (v, from)
                };
                let (va, fa) = side(self, &y, a);
                let (vb, fb) = side(self, &n, b);
                self.start(&end);
                self.def(format!("phi {} [ {va}, %{fa} ], [ {vb}, %{fb} ]", lty(&e.ty)))
            }
            Kind::List(items) => {
                if items.is_empty() {
                    return "zeroinitializer".into();
                }
                let Ty::List(et) = &e.ty else { unreachable!() };
                let vals: Vec<_> = items.iter().map(|i| self.expr(i)).collect();
                let n = vals.len().to_string();
                let sz = self.sizeof(et);
                let d = self.def(format!("call ptr @wr_alloc(i64 {n}, i64 {sz}, i32 0)"));
                for (k, v) in vals.iter().enumerate() {
                    let q = self.def(format!("getelementptr inbounds {}, ptr {d}, i64 {k}", lty(et)));
                    self.store(et, v, &q);
                }
                self.header(&d, &n, &n)
            }
            Kind::Repeat(x, n) => {
                let zero = match x.kind {
                    Kind::Int(0) | Kind::Bool(false) | Kind::Byte(0) => true,
                    Kind::Float(f) => f.to_bits() == 0,
                    _ => false,
                };
                let v = self.expr(x);
                let n = self.expr(n);
                let n = self.def(format!("call i64 @llvm.smax.i64(i64 {n}, i64 0)"));
                let sz = self.sizeof(&x.ty);
                let d = self.def(format!("call ptr @wr_alloc(i64 {n}, i64 {sz}, i32 {})", zero as u8));
                if !zero {
                    let t = x.ty.clone();
                    let src = self.temp(&v, &t);
                    self.count("0", &n, &mut |g, i| {
                        let c = if g.p.is_copy(&t) { v.clone() } else { g.clone_value(&src, &t) };
                        let q = g.def(format!("getelementptr inbounds {}, ptr {d}, i64 {i}", lty(&t)));
                        g.store(&t, &c, &q);
                    });
                }
                self.header(&d, &n, &n)
            }
            Kind::Struct(s, fs) => {
                let vals: Vec<_> = fs.iter().map(|f| self.expr(f)).collect();
                let mut v = "undef".to_string();
                for (k, x) in vals.iter().enumerate() {
                    v = self.def(format!("insertvalue %S{s} {v}, {} {x}, {k}", lty(&fs[k].ty)));
                }
                v
            }
            Kind::Call { func, args, recv_last } => {
                let vals = self.args(args, *recv_last);
                let sig = &self.p.sigs[*func];
                let (mut ps, name) = (vec![], if sig.is_extern { sig.name.rsplit('.').next().unwrap().to_string() } else { format!("\"{}\"", fn_name(&sig.name)) });
                for (v, (_, conv, t)) in vals.iter().zip(&sig.params) {
                    let by_ref = *conv == Conv::Mut || (*conv == Conv::Borrow && !t.is_scalar());
                    ps.push(if by_ref { format!("ptr {v}") } else if sig.is_extern { format!("{} {v}", abi(t)) } else { format!("{} {v}", lty(t)) });
                }
                let rt = if sig.is_extern { abi(&sig.ret) } else { lty(&sig.ret) };
                let call = format!("call {rt} @{name}({})", ps.join(", "));
                if sig.ret == Ty::Unit {
                    self.ins(call);
                    String::new()
                } else {
                    self.def(call)
                }
            }
            Kind::Builtin { op, args, recv_last } => {
                let v = self.args(args, *recv_last);
                self.builtin(*op, &v, args, e)
            }
            Kind::Format(ps) => {
                let b = self.format(ps);
                self.load(&Ty::Str, &b)
            }
            Kind::Block(b, r) => {
                self.push();
                self.stmts(b);
                let v = self.expr(r);
                self.pop();
                v
            }
        }
    }

    fn math(&mut self, f: &str, v: &[String]) -> String {
        let a: Vec<_> = v.iter().map(|x| format!("double {x}")).collect();
        self.def(format!("call double @llvm.{f}.f64({})", a.join(", ")))
    }

    fn builtin(&mut self, op: Builtin, v: &[String], args: &[Expr], e: &Expr) -> String {
        use Builtin as B;
        let elem = |k: usize| if let Ty::List(t) = &args[k].ty { (**t).clone() } else { unreachable!() };
        match op {
            B::LenList | B::LenStr => self.len(&v[0]),
            B::Append => {
                let t = elem(0);
                let lp = self.len_ptr(&v[0]);
                let n = self.len(&v[0]);
                let cp = self.def(format!("getelementptr inbounds %List, ptr {}, i32 0, i32 2", v[0]));
                let cap = self.def(format!("load i64, ptr {cp}, align 8, !tbaa !12"));
                let full = self.def(format!("icmp sge i64 {n}, {cap}"));
                let (grow, put) = (self.label("grow"), self.label("put"));
                self.cond_br(&full, &grow, &put);
                self.start(&grow);
                let sz = self.sizeof(&t);
                self.ins(format!("call void @wr_grow(ptr {}, i64 {sz})", v[0]));
                self.br(&put);
                self.start(&put);
                let d = self.data(&v[0]);
                let q = self.def(format!("getelementptr inbounds {}, ptr {d}, i64 {n}", lty(&t)));
                self.store(&t, &v[1], &q);
                let n2 = self.def(format!("add nsw i64 {n}, 1"));
                self.ins(format!("store i64 {n2}, ptr {lp}, align 8, !tbaa !12"));
                String::new()
            }
            B::Pop => {
                let t = elem(0);
                let lp = self.len_ptr(&v[0]);
                let n = self.len(&v[0]);
                let ok = self.def(format!("icmp ne i64 {n}, 0"));
                self.guard_msg(&ok, "pop from an empty list", e.span);
                let n2 = self.def(format!("sub nsw i64 {n}, 1"));
                self.ins(format!("store i64 {n2}, ptr {lp}, align 8, !tbaa !12"));
                let d = self.data(&v[0]);
                let q = self.def(format!("getelementptr inbounds {}, ptr {d}, i64 {n2}", lty(&t)));
                self.load(&t, &q)
            }
            B::Clear => {
                let t = elem(0);
                if !self.p.is_copy(&t) {
                    self.each(&v[0], &t, &mut |g, p, _| g.drop_value(p, &t));
                }
                let lp = self.len_ptr(&v[0]);
                self.ins(format!("store i64 0, ptr {lp}, align 8, !tbaa !12"));
                String::new()
            }
            B::Swap => {
                let t = elem(0);
                let n = self.len(&v[0]);
                self.bounds(&v[1], &n, e.span);
                self.bounds(&v[2], &n, e.span);
                let d = self.data(&v[0]);
                let a = self.def(format!("getelementptr inbounds {}, ptr {d}, i64 {}", lty(&t), v[1]));
                let b = self.def(format!("getelementptr inbounds {}, ptr {d}, i64 {}", lty(&t), v[2]));
                let (x, y) = (self.load(&t, &a), self.load(&t, &b));
                self.store(&t, &y, &a);
                self.store(&t, &x, &b);
                String::new()
            }
            B::Load4 | B::Store4 => {
                let n = self.len(&v[0]);
                self.bounds(&v[1], &n, e.span);
                let left = self.def(format!("sub i64 {n}, {}", v[1]));
                let ok = self.def(format!("icmp uge i64 {left}, 4"));
                let last = self.def(format!("add i64 {}, 3", v[1]));
                let l = self.loc(e.span);
                self.guard(&ok, format!("@wr_panic_bounds(i64 {last}, i64 {n}, ptr {l})"));
                let d = self.data(&v[0]);
                let q = self.def(format!("getelementptr inbounds double, ptr {d}, i64 {}", v[1]));
                if op == B::Load4 {
                    self.load(&Ty::Float4, &q)
                } else {
                    self.store(&Ty::Float4, &v[2], &q);
                    String::new()
                }
            }
            B::StrIndex => {
                let n = self.len(&v[0]);
                self.bounds(&v[1], &n, e.span);
                let d = self.data(&v[0]);
                let q = self.def(format!("getelementptr inbounds i8, ptr {d}, i64 {}", v[1]));
                self.load(&Ty::Byte, &q)
            }
            B::StrSlice | B::StrSplit | B::StrCat | B::ReadFile | B::Args => {
                let out = self.alloca("%List");
                let l = self.loc(e.span);
                self.ins(match op {
                    B::StrSlice => format!("call void @wr_str_slice(ptr {out}, ptr {}, i64 {}, i64 {}, ptr {l})", v[0], v[1], v[2]),
                    B::StrSplit => format!("call void @wr_str_split(ptr {out}, ptr {}, ptr {}, ptr {l})", v[0], v[1]),
                    B::StrCat => format!("call void @wr_str_cat(ptr {out}, ptr {}, ptr {})", v[0], v[1]),
                    B::ReadFile => format!("call void @wr_read_file(ptr {out}, ptr {}, ptr {l})", v[0]),
                    _ => format!("call void @wr_args(ptr {out})"),
                });
                self.load(&e.ty, &out)
            }
            B::StrFind => self.def(format!("call i64 @wr_str_find(ptr {}, ptr {})", v[0], v[1])),
            B::StrAppend => {
                let (d, n) = (self.data(&v[1]), self.len(&v[1]));
                self.ins(format!("call void @wr_str_append(ptr {}, ptr {d}, i64 {n})", v[0]));
                String::new()
            }
            B::StrCmp(op) => {
                let c = self.def(format!("call i32 @wr_str_cmp(ptr {}, ptr {})", v[0], v[1]));
                let w = self.def(format!("sext i32 {c} to i64"));
                self.arith(op, &Ty::Int, &w, "0", None, e.span)
            }
            B::Clone => self.clone_value(&v[0], &e.ty),
            B::IntOfFloat => self.def(format!("call i64 @llvm.fptosi.sat.i64.f64(double {})", v[0])),
            B::IntOfByte => self.def(format!("zext i8 {} to i64", v[0])),
            B::ByteOfInt => {
                let ok = self.def(format!("icmp ult i64 {}, 256", v[0]));
                self.guard_msg(&ok, "value does not fit in a byte", e.span);
                self.def(format!("trunc i64 {} to i8", v[0]))
            }
            B::FloatOfInt => self.def(format!("sitofp i64 {} to double", v[0])),
            B::IntOfStr | B::FloatOfStr => {
                let l = self.loc(e.span);
                let (t, f) = if op == B::IntOfStr { ("i64", "int") } else { ("double", "float") };
                self.def(format!("call {t} @wr_{f}_of_str(ptr {}, ptr {l})", v[0]))
            }
            B::Sqrt => self.math("sqrt", v),
            B::Sin => self.math("sin", v),
            B::Cos => self.math("cos", v),
            B::Exp => self.math("exp", v),
            B::Log => self.math("log", v),
            B::Pow => self.math("pow", v),
            B::Floor => self.math("floor", v),
            B::Abs | B::Min | B::Max if e.ty == Ty::Float => {
                self.math(match op { B::Abs => "fabs", B::Min => "minnum", _ => "maxnum" }, v)
            }
            B::Abs => {
                let n = self.checked("sub", "0", &v[0], e.span);
                self.def(format!("call i64 @llvm.smax.i64(i64 {}, i64 {n})", v[0]))
            }
            B::Min => self.def(format!("call i64 @llvm.smin.i64(i64 {}, i64 {})", v[0], v[1])),
            B::Max => self.def(format!("call i64 @llvm.smax.i64(i64 {}, i64 {})", v[0], v[1])),
            B::Splat4 => self.splat(&v[0]),
            B::Make4 => {
                let mut x = "undef".to_string();
                for (k, s) in v.iter().enumerate() {
                    x = self.def(format!("insertelement <4 x double> {x}, double {s}, i32 {k}"));
                }
                x
            }
            B::Sum4 => {
                let mut acc = self.def(format!("extractelement <4 x double> {}, i32 0", v[0]));
                for k in 1..4 {
                    let x = self.def(format!("extractelement <4 x double> {}, i32 {k}", v[0]));
                    acc = self.def(format!("fadd double {acc}, {x}"));
                }
                acc
            }
            B::WriteFile => {
                let l = self.loc(e.span);
                self.ins(format!("call void @wr_write_file(ptr {}, ptr {}, ptr {l})", v[0], v[1]));
                String::new()
            }
            B::Clock => self.def("call double @wr_clock()"),
        }
    }
}

fn fn_name(n: &str) -> String {
    format!("wr.fn.{n}")
}
