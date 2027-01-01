//! HIR to LLVM IR (textual).
//!
//! Layout: `int` i64, `float` double, `bool`/`byte` i8, `float4` <4 x double>, structs are LLVM
//! structs stored inline, `List[T]` and `str` are { ptr, len, cap }. Nothing is boxed.
use crate::ast::{BinOp, Conv};
use crate::diag::{SourceMap, Span};
use crate::hir::*;
use crate::ranges::{self, Check};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write;

const PARALLEL_CHUNKS: usize = 256; // must match MAX_CHUNKS in runtime.c

const PRELUDE: &str = r#"%List = type { ptr, i64, i64 }
declare void @wr_panic(ptr, ptr) cold noreturn nounwind
declare void @wr_panic_bounds(i64, i64, ptr) cold noreturn nounwind
declare void @wr_panic_slice(i64, i64, i64, ptr) cold noreturn nounwind
declare void @wr_panic_str(ptr, ptr) cold noreturn nounwind
declare noalias ptr @wr_alloc(i64, i64, i32) nounwind
declare void @wr_grow(ptr, i64) nounwind
declare void @wr_free_buf(ptr) nounwind
declare void @wr_list_clone(ptr, ptr, i64) nounwind
declare void @wr_str_append(ptr, ptr, i64) nounwind
declare void @wr_str_cat(ptr, ptr, ptr) nounwind
declare i32 @wr_str_cmp(ptr, ptr) nounwind
declare zeroext i8 @wr_str_eq(ptr, ptr) nounwind
declare i64 @wr_hash_int(i64) nounwind
declare i64 @wr_hash_str(ptr) nounwind
declare i64 @wr_hash_mix(i64, i64) nounwind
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
    Eq,
    Hash,
}

#[derive(Default, Clone)]
pub struct Options {
    /// Also verify the constrained definitions of the standard library.
    pub check_std: bool,
    pub sanitize: Option<String>,
    /// Call the `test_*` functions instead of `main`.
    pub tests: bool,
    /// Decide safety checks of inner loops before entering them (ranges.rs).
    pub loop_opt: bool,
    /// Ask for stack probes (see target.rs).
    pub stack_probes: bool,
}

pub struct Gen<'a> {
    opt: &'a Options,
    /// Index expressions known to be in bounds, and operations known not to overflow, in the code
    /// currently being emitted.
    in_bounds: HashSet<*const Expr>,
    no_overflow: HashSet<*const Expr>,
    /// The current function contains `?`.
    tries: bool,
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

pub fn generate(p: &Program, sm: &SourceMap, opt: &Options) -> String {
    let mut g = Gen {
        opt,
        in_bounds: HashSet::new(),
        no_overflow: HashSet::new(),
        tries: false,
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
                    let ps: Vec<_> = s.params.iter().map(|(_, c, t)| if *c == Conv::Mut || !t.is_scalar() { "ptr".into() } else { abi(t) }).collect();
                    let _ = writeln!(g.out, "declare {} @{name}({}) nounwind", abi_ret(&s.ret), ps.join(", "));
                }
            }
        }
    }
    g.entry();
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
    let probe = if opt.stack_probes { " \"probe-stack\"=\"inline-asm\"" } else { "" };
    let san = opt.sanitize.as_ref().filter(|s| *s != "undefined").map_or(String::new(), |s| format!(" sanitize_{s}"));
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
/// C ABI spelling of an extern function's parameter. In return types the attribute comes first.
fn abi(t: &Ty) -> String {
    if matches!(t, Ty::Bool | Ty::Byte) { "i8 zeroext".into() } else { lty(t) }
}
fn abi_ret(t: &Ty) -> String {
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
            Helper::Eq => "eq",
            Helper::Hash => "hash",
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
    /// Like `temp`, but the value can be taken back with `unspill`.
    fn spill(&mut self, v: &str, t: &Ty) -> (String, String) {
        let (p, f) = (self.alloca(&lty(t)), self.alloca("i1"));
        self.store(t, v, &p);
        self.ins(format!("store i1 true, ptr {f}"));
        self.f.scopes.last_mut().unwrap().drops.push((p.clone(), Some(f.clone()), t.clone()));
        (p, f)
    }
    fn unspill(&mut self, (p, f): (String, String), t: &Ty) -> String {
        self.ins(format!("store i1 false, ptr {f}"));
        self.load(t, &p)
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
        self.tries = false;
        each_expr(&f.body, &mut |e| self.tries |= matches!(e.kind, Kind::Try(_, OnFail::Return(_))), &mut |_, _| {});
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
        self.finish(&format!("define internal {} @\"{}\"({}) #0", lty(&f.ret), fn_name(&f.name, id), ps.join(", ")));
    }

    fn entry(&mut self) {
        self.begin();
        if self.opt.tests {
            for &t in &self.p.tests {
                let name = &self.p.sigs[t].name;
                let c = self.cstr(name.as_bytes());
                self.ins(format!("call void @wr_test_begin(ptr {c})"));
                self.ins(format!("call void @\"{}\"()", fn_name(name, t)));
                self.ins("call void @wr_test_ok()");
            }
        } else if let Some(r) = self.p.report {
            let t = self.p.sigs[r].params[0].2.clone();
            self.push();
            let v = self.def(format!("call {} @\"{}\"()", lty(&t), fn_name("main", 0)));
            let p = self.temp(&v, &t);
            self.ins(format!("call void @\"{}\"(ptr {p})", fn_name(&self.p.sigs[r].name, r)));
            self.pop();
        } else {
            self.ins(format!("call void @\"{}\"()", fn_name("main", 0)));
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

    /// `for i in from..to` over `body`. Safety checks that hold for the whole range are tested once, up
    /// front; if any might fail, the loop runs with all its checks in place.
    fn range_loop(&mut self, var: LocalId, from: &str, to: &str, body: &[Stmt]) {
        let checks = if self.opt.loop_opt { ranges::plan(var, body, &self.p.structs) } else { vec![] };
        if checks.is_empty() {
            return self.plain_loop(var, from, to, body);
        }
        let (slow, done) = (self.label("checked"), self.label("loopend"));
        let some = self.def(format!("icmp slt i64 {from}, {to}"));
        self.require(&some, &slow);
        let last = self.def(format!("sub nsw i64 {to}, 1"));
        let mut seen = HashSet::new();
        for c in &checks {
            if seen.insert(ranges::key(c)) {
                self.precheck(c, var, from, &last, &slow);
            }
        }
        for c in &checks {
            if c.list.is_some() {
                self.in_bounds.insert(c.index);
            }
            walk_expr(c.index, &mut |e| {
                self.no_overflow.insert(e);
            }, &mut |_, _| {});
        }
        self.plain_loop(var, from, to, body);
        self.in_bounds.clear();
        self.no_overflow.clear();
        self.br(&done);
        self.start(&slow);
        self.plain_loop(var, from, to, body);
        self.br(&done);
        self.start(&done);
    }
    fn plain_loop(&mut self, var: LocalId, from: &str, to: &str, body: &[Stmt]) {
        self.count(from, to, &mut |g, i| {
            g.push();
            g.declare(var, i);
            g.stmts(body);
            g.pop();
        });
    }
    /// Continue if `ok`, otherwise jump to `other`.
    fn require(&mut self, ok: &str, other: &str) {
        let l = self.label("holds");
        self.cond_br(ok, &l, other);
        self.start(&l);
    }
    fn precheck(&mut self, c: &Check, var: LocalId, first: &str, last: &str, slow: &str) {
        let n = c.list.map(|(p, k)| {
            let mut ptr = self.f.vars[&p.local().unwrap()].0.clone();
            let mut t = &p.root_ty;
            for (pr, next) in &p.proj[..k] {
                ptr = match pr {
                    Proj::Field(k) => {
                        let Ty::Struct(s) = t else { unreachable!() };
                        self.field(*s, &ptr, *k)
                    }
                    Proj::Index(i) => {
                        let (i, n) = (self.probe(i, var, first, slow), self.len(&ptr));
                        let ok = self.def(format!("icmp ult i64 {i}, {n}"));
                        self.require(&ok, slow);
                        let d = self.data(&ptr);
                        self.def(format!("getelementptr inbounds {}, ptr {d}, i64 {i}", lty(next)))
                    }
                };
                t = next;
            }
            self.len(&ptr)
        });
        for v in [first, last].into_iter().take(1 + c.varies as usize) {
            let i = self.probe(c.index, var, v, slow);
            let Some(n) = &n else { continue };
            let ok = self.def(format!("icmp ult i64 {i}, {n}"));
            self.require(&ok, slow);
            if c.width > 1 {
                let left = self.def(format!("sub i64 {n}, {i}"));
                let ok = self.def(format!("icmp uge i64 {left}, {}", c.width));
                self.require(&ok, slow);
            }
        }
    }
    /// Value of an index expression when the loop variable is `v`; jumps to `slow` if any step overflows.
    fn probe(&mut self, e: &Expr, var: LocalId, v: &str, slow: &str) -> String {
        match &e.kind {
            Kind::Int(n) => n.to_string(),
            Kind::Copy(p) if p.local() == Some(var) => v.to_string(),
            Kind::Copy(p) => {
                let p = self.place(p);
                self.load(&Ty::Int, &p)
            }
            Kind::Builtin { args, .. } => {
                let p = self.expr(&args[0]);
                self.len(&p)
            }
            Kind::Bin(op, a, b) => {
                let (a, b) = (self.probe(a, var, v, slow), self.probe(b, var, v, slow));
                let op = match op {
                    BinOp::Add | BinOp::WAdd => "add",
                    BinOp::Sub | BinOp::WSub => "sub",
                    _ => "mul",
                };
                let (v, ok) = self.overflowing(op, &a, &b);
                self.require(&ok, slow);
                v
            }
            _ => unreachable!("not an index expression"),
        }
    }

    /// Run `f` for the active variant of enum `s` stored at `p`; the cases meet afterwards.
    fn switch(&mut self, s: usize, p: &str, f: &mut dyn FnMut(&mut Self, usize)) {
        let n = self.p.structs[s].variants.as_ref().unwrap().len();
        let q = self.field(s, p, 0);
        let tag = self.load(&Ty::Int, &q);
        self.switch_to(&tag, &(0..n).map(Some).collect::<Vec<_>>(), &mut |g, k| f(g, k));
    }
    /// One case per entry of `cases`; `None` catches the rest.
    fn switch_to(&mut self, tag: &str, cases: &[Option<usize>], f: &mut dyn FnMut(&mut Self, usize)) {
        let ls: Vec<_> = cases.iter().map(|_| self.label("case")).collect();
        let (end, other) = (self.label("endcase"), self.label("nocase"));
        let table: String = cases.iter().zip(&ls).filter_map(|(c, l)| c.map(|c| format!(" i64 {c}, label %{l}"))).collect();
        let default = cases.iter().position(|c| c.is_none()).map_or(&other, |k| &ls[k]);
        self.ins(format!("switch i64 {tag}, label %{default} [{table} ]"));
        if default == &other {
            self.start(&other);
            self.ins("unreachable");
        }
        let mut live = false;
        for (k, l) in ls.iter().enumerate() {
            self.start(l);
            f(self, k);
            live |= !self.f.dead;
            self.br(&end);
        }
        if live {
            self.start(&end);
        }
    }
    fn payload(&self, s: usize, k: usize) -> Vec<(String, Ty, usize)> {
        self.p.structs[s].variants.as_ref().unwrap()[k].fields.clone()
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
                        if let Some(d) = self.p.structs[*s].drop {
                            self.ins(format!("call void @\"{}\"(ptr %p)", fn_name(&self.p.sigs[d].name, d)));
                        }
                        if self.p.structs[*s].variants.is_some() {
                            self.switch(*s, "%p", &mut |g, k| {
                                for (_, ft, slot) in g.payload(*s, k) {
                                    let q = g.field(*s, "%p", slot);
                                    g.drop_value(&q, &ft);
                                }
                            });
                        } else {
                            for (k, (_, ft)) in self.p.structs[*s].fields.iter().enumerate() {
                                if !self.p.is_copy(ft) {
                                    let q = self.field(*s, "%p", k);
                                    self.drop_value(&q, ft);
                                }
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
                    Ty::Struct(s) if self.p.structs[*s].variants.is_some() => {
                        let out = self.alloca(&lty(t));
                        let v = self.load(t, "%p");
                        self.store(t, &v, &out);
                        self.switch(*s, "%p", &mut |g, k| {
                            for (_, ft, slot) in g.payload(*s, k).into_iter().filter(|f| !g.p.is_copy(&f.1)) {
                                let (from, to) = (g.field(*s, "%p", slot), g.field(*s, &out, slot));
                                let v = g.clone_value(&from, &ft);
                                g.store(&ft, &v, &to);
                            }
                        });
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
                    Ty::Struct(s) if matches!(self.p.structs[*s].origin.as_str(), "<std>.Dict" | "<std>.Set") => self.fmt_table(*s),
                    Ty::Struct(s) if self.p.structs[*s].origin == "<std>.Error" => {
                        let q = self.field(*s, "%p", 0);
                        self.fmt_ptr("%b", &q, &Ty::Str);
                    }
                    Ty::Struct(s) if self.p.structs[*s].variants.is_some() => {
                        let sd = &self.p.structs[*s];
                        let short = sd.origin.starts_with('<');
                        self.switch(*s, "%p", &mut |g, k| {
                            g.lit("%b", sd.variants.as_ref().unwrap()[k].name.as_bytes());
                            let fs = g.payload(*s, k);
                            for (i, (n, ft, slot)) in fs.iter().enumerate() {
                                let open = if i == 0 { "(" } else { ", " };
                                g.lit("%b", if short { open.to_string() } else { format!("{open}{n}=") }.as_bytes());
                                let q = g.field(*s, "%p", *slot);
                                g.fmt_nested(&q, ft);
                            }
                            if !fs.is_empty() {
                                g.lit("%b", b")");
                            }
                        });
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
            Helper::Eq => {
                match t {
                    Ty::List(e) => {
                        let (n, m) = (self.len("%p"), self.len("%q"));
                        let c = self.def(format!("icmp eq i64 {n}, {m}"));
                        self.or_false(&c);
                        let d = self.data("%q");
                        self.each("%p", e, &mut |g, p, i| {
                            let q = g.def(format!("getelementptr inbounds {}, ptr {d}, i64 {i}", lty(e)));
                            let c = g.eq(p, &q, e);
                            g.or_false(&c);
                        });
                    }
                    Ty::Struct(s) if self.p.structs[*s].variants.is_some() => {
                        let (a, b) = (self.field(*s, "%p", 0), self.field(*s, "%q", 0));
                        let c = self.eq(&a, &b, &Ty::Int);
                        self.or_false(&c);
                        self.switch(*s, "%p", &mut |g, k| {
                            for (_, ft, slot) in g.payload(*s, k) {
                                let (a, b) = (g.field(*s, "%p", slot), g.field(*s, "%q", slot));
                                let c = g.eq(&a, &b, &ft);
                                g.or_false(&c);
                            }
                        });
                    }
                    Ty::Struct(s) => {
                        for (k, (_, ft)) in self.p.structs[*s].fields.iter().enumerate() {
                            let (a, b) = (self.field(*s, "%p", k), self.field(*s, "%q", k));
                            let c = self.eq(&a, &b, ft);
                            self.or_false(&c);
                        }
                    }
                    _ => unreachable!(),
                }
                self.ins("ret i1 true");
                self.finish(&format!("define internal i1 {name}(ptr %p, ptr %q) #0"));
            }
            Helper::Hash => {
                let acc = self.alloca("i64");
                let mix = |g: &mut Self, p: &str, t: &Ty| {
                    let h = g.hash(p, t);
                    let a = g.def(format!("load i64, ptr {acc}"));
                    let v = g.def(format!("call i64 @wr_hash_mix(i64 {a}, i64 {h})"));
                    g.ins(format!("store i64 {v}, ptr {acc}"));
                };
                self.ins(format!("store i64 0, ptr {acc}"));
                match t {
                    Ty::List(e) => {
                        let n = self.len_ptr("%p");
                        mix(self, &n, &Ty::Int);
                        self.each("%p", e, &mut |g, p, _| mix(g, p, e));
                    }
                    Ty::Struct(s) if self.p.structs[*s].variants.is_some() => {
                        let q = self.field(*s, "%p", 0);
                        mix(self, &q, &Ty::Int);
                        self.switch(*s, "%p", &mut |g, k| {
                            for (_, ft, slot) in g.payload(*s, k) {
                                let q = g.field(*s, "%p", slot);
                                mix(g, &q, &ft);
                            }
                        });
                    }
                    Ty::Struct(s) => {
                        for (k, (_, ft)) in self.p.structs[*s].fields.iter().enumerate() {
                            let q = self.field(*s, "%p", k);
                            mix(self, &q, ft);
                        }
                    }
                    _ => unreachable!(),
                }
                let h = self.def(format!("load i64, ptr {acc}"));
                self.ins(format!("ret i64 {h}"));
                self.finish(&format!("define internal i64 {name}(ptr %p) #0"));
            }
        }
    }

    /// In a comparison helper: return false unless `c` holds.
    fn or_false(&mut self, c: &str) {
        let (y, n) = (self.label("same"), self.label("differ"));
        self.cond_br(c, &y, &n);
        self.start(&n);
        self.ins("ret i1 false");
        self.start(&y);
    }
    fn eq(&mut self, p: &str, q: &str, t: &Ty) -> String {
        match t {
            Ty::Float4 => {
                let (a, b) = (self.load(t, p), self.load(t, q));
                let c = self.def(format!("fcmp oeq <4 x double> {a}, {b}"));
                let m = self.def(format!("bitcast <4 x i1> {c} to i4"));
                self.def(format!("icmp eq i4 {m}, -1"))
            }
            _ if t.is_scalar() => {
                let (a, b) = (self.load(t, p), self.load(t, q));
                let cmp = if *t == Ty::Float { "fcmp oeq" } else { "icmp eq" };
                self.def(format!("{cmp} {} {a}, {b}", lty(t)))
            }
            Ty::Str => {
                let c = self.def(format!("call zeroext i8 @wr_str_eq(ptr {p}, ptr {q})"));
                self.is_true(&c)
            }
            _ => {
                let h = self.need(Helper::Eq, t);
                self.def(format!("call i1 {h}(ptr {p}, ptr {q})"))
            }
        }
    }
    fn hash(&mut self, p: &str, t: &Ty) -> String {
        match t {
            Ty::Str => self.def(format!("call i64 @wr_hash_str(ptr {p})")),
            _ if t.is_scalar() => {
                let v = self.load(t, p);
                let v = if *t == Ty::Int { v } else { self.def(format!("zext i8 {v} to i64")) };
                self.def(format!("call i64 @wr_hash_int(i64 {v})"))
            }
            _ => {
                let h = self.need(Helper::Hash, t);
                self.def(format!("call i64 {h}(ptr {p})"))
            }
        }
    }

    // ---- formatting ----

    /// `{k: v, ...}` for dictionaries and `{x, ...}` for sets.
    fn fmt_table(&mut self, s: usize) {
        let (mut s, mut p, set) = (s, "%p".to_string(), self.p.structs[s].origin.ends_with("Set"));
        if set {
            p = self.field(s, &p, 0);
            let Ty::Struct(d) = self.p.structs[s].fields[0].1 else { unreachable!() };
            s = d;
        }
        let fs = &self.p.structs[s].fields;
        let (Ty::List(kt), Ty::List(vt)) = (&fs[0].1, &fs[1].1) else { unreachable!() };
        self.lit("%b", b"{");
        let (ks, vs) = (self.field(s, &p, 0), self.field(s, &p, 1));
        let vd = self.data(&vs);
        self.each(&ks, kt, &mut |g, k, i| {
            g.comma(i);
            g.fmt_nested(k, kt);
            if !set {
                g.lit("%b", b": ");
                let v = g.def(format!("getelementptr inbounds {}, ptr {vd}, i64 {i}", lty(vt)));
                g.fmt_nested(&v, vt);
            }
        });
        self.lit("%b", b"}");
    }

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
        // If a part can return early, the text built so far must be freed.
        let flag = (self.tries && ps.iter().any(|p| matches!(p, FmtPart::Val(e, ..) if has_try(e)))).then(|| {
            let f = self.alloca("i1");
            self.ins(format!("store i1 true, ptr {f}"));
            self.f.scopes.last_mut().unwrap().drops.push((b.clone(), Some(f.clone()), Ty::Str));
            f
        });
        self.parts(&b, ps);
        if let Some(f) = flag {
            self.ins(format!("store i1 false, ptr {f}"));
        }
        b
    }
    /// Append each part to the string at `b`.
    fn parts(&mut self, b: &str, ps: &[FmtPart]) {
        for p in ps {
            match p {
                FmtPart::Lit(s) => self.lit(b, s.as_bytes()),
                FmtPart::Val(e, t, prec) => {
                    self.push();
                    let v = self.expr(e);
                    if t.is_scalar() {
                        self.fmt_scalar(b, &v, t, *prec);
                    } else {
                        self.fmt_ptr(b, &v, t);
                    }
                    self.pop();
                }
            }
        }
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
                let mut v = self.expr(e);
                let held = (self.tries && !self.p.is_copy(&t) && place_has_try(p)).then(|| self.spill(&v, &t));
                let ptr = self.place(p);
                if let Some(h) = held {
                    v = self.unspill(h, &t);
                }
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
            StmtKind::Match(m) => self.match_stmt(m),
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
                    return self.range_loop(*var, &a, &b, body);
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

    fn match_stmt(&mut self, m: &Match) {
        self.push();
        let owned = matches!(m.on, MatchOn::Own(_));
        let t = Ty::Struct(m.ty);
        let p = match &m.on {
            MatchOn::Ref(p) | MatchOn::Mut(p) => self.place(p),
            MatchOn::Own(e) => {
                self.push();
                let v = self.expr(e);
                self.pop();
                let p = self.alloca(&lty(&t));
                self.store(&t, &v, &p);
                p
            }
        };
        let q = self.field(m.ty, &p, 0);
        let tag = self.load(&Ty::Int, &q);
        let cases: Vec<_> = m.arms.iter().map(|a| a.variant).collect();
        self.switch_to(&tag, &cases, &mut |g, i| {
            let a = &m.arms[i];
            g.push();
            let fields = a.variant.map_or(vec![], |k| g.payload(m.ty, k));
            if a.variant.is_none() && owned && !g.p.is_copy(&t) {
                g.f.scopes.last_mut().unwrap().drops.push((p.clone(), None, t.clone()));
            }
            for (k, (_, ft, slot)) in fields.iter().enumerate() {
                let bind = a.binds.iter().find(|b| b.1 == k).map(|b| b.0);
                let q = g.field(m.ty, &p, *slot);
                match bind {
                    Some(l) if g.locals[l].storage == Storage::Ref => {
                        g.f.vars.insert(l, (q, None));
                    }
                    Some(l) => {
                        let v = g.load(ft, &q);
                        g.declare(l, &v);
                    }
                    None if owned && !g.p.is_copy(ft) => g.f.scopes.last_mut().unwrap().drops.push((q, None, ft.clone())),
                    None => {}
                }
            }
            g.stmts(&a.body);
            g.pop();
        });
        self.pop();
    }

    /// Payload of the success variant of `x`; otherwise return the failure or panic.
    fn try_value(&mut self, x: &Expr, fail: &OnFail, e: &Expr) -> String {
        let v = self.expr(x);
        let Ty::Struct(s) = x.ty else { unreachable!() };
        let p = self.alloca(&lty(&x.ty));
        self.store(&x.ty, &v, &p);
        let q = self.field(s, &p, 0);
        let tag = self.load(&Ty::Int, &q);
        let c = self.def(format!("icmp eq i64 {tag}, 0"));
        let (good, bad) = (self.label("some"), self.label("fail"));
        self.cond_br(&c, &good, &bad);
        self.start(&bad);
        let err = self.payload(s, 1).pop();
        match fail {
            OnFail::Return(to) => {
                let mut r = self.def(format!("insertvalue %S{to} zeroinitializer, i64 1, 0"));
                if let Some((_, t, slot)) = err {
                    let q = self.field(s, &p, slot);
                    let x = self.load(&t, &q);
                    let at = self.payload(*to, 1)[0].2;
                    r = self.def(format!("insertvalue %S{to} {r}, {} {x}, {at}", lty(&t)));
                }
                self.drop_from(0);
                self.ins(format!("ret %S{to} {r}"));
            }
            OnFail::Panic(msg) => {
                let b = self.alloca("%List");
                self.ins(format!("store %List zeroinitializer, ptr {b}"));
                self.lit(&b, msg.as_bytes());
                if let Some((_, t, slot)) = err {
                    self.lit(&b, b": ");
                    let q = self.field(s, &p, slot);
                    if t.is_scalar() {
                        let x = self.load(&t, &q);
                        self.fmt_scalar(&b, &x, &t, None);
                    } else {
                        self.fmt_ptr(&b, &q, &t);
                    }
                }
                let l = self.loc(e.span);
                self.ins(format!("call void @wr_panic_str(ptr {b}, ptr {l})"));
                self.ins("unreachable");
            }
        }
        self.f.dead = true;
        self.start(&good);
        let (_, t, slot) = self.payload(s, 0).remove(0);
        let q = self.field(s, &p, slot);
        self.load(&t, &q)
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
        self.range_loop(p.var, "%lo", "%hi", &p.body);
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
                // Views are already pointers and own nothing.
                if matches!(e.kind, Kind::View(..)) { v } else { self.temp(&v, &e.ty) }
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
                    if !self.in_bounds.contains(&(i as *const Expr)) {
                        let n = self.len(&ptr);
                        self.bounds(&iv, &n, p.span);
                    }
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

    /// Result of `add`, `sub` or `mul`, and whether it is exact.
    fn overflowing(&mut self, op: &str, l: &str, r: &str) -> (String, String) {
        let x = self.def(format!("call {{ i64, i1 }} @llvm.s{op}.with.overflow.i64(i64 {l}, i64 {r})"));
        let v = self.def(format!("extractvalue {{ i64, i1 }} {x}, 0"));
        let o = self.def(format!("extractvalue {{ i64, i1 }} {x}, 1"));
        (v, self.def(format!("xor i1 {o}, true")))
    }
    fn checked(&mut self, op: &str, l: &str, r: &str, span: Span) -> String {
        let (v, ok) = self.overflowing(op, l, r);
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
        if !recv_last {
            return self.operands(&args.iter().collect::<Vec<_>>());
        }
        let mut v = self.operands(&args[1..].iter().chain(&args[..1]).collect::<Vec<_>>());
        let recv = v.pop().unwrap();
        v.insert(0, recv);
        v
    }
    /// Evaluate in order. If a later operand can return early (`?`), the owned values already computed
    /// are kept where that return drops them.
    fn operands(&mut self, es: &[&Expr]) -> Vec<String> {
        if !self.tries {
            return es.iter().map(|e| self.expr(e)).collect();
        }
        let mut out = vec![];
        let mut held = vec![];
        for (k, e) in es.iter().enumerate() {
            let v = self.expr(e);
            let pointer = matches!(e.kind, Kind::Borrow(_) | Kind::BorrowMut(_) | Kind::BorrowTemp(_) | Kind::View(..));
            if !pointer && !self.p.is_copy(&e.ty) && es[k + 1..].iter().any(|e| has_try(e)) {
                held.push((k, self.spill(&v, &e.ty)));
            }
            out.push(v);
        }
        for (k, h) in held {
            out[k] = self.unspill(h, &es[k].ty);
        }
        out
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
                if self.no_overflow.contains(&(e as *const Expr)) {
                    let o = match op { BinOp::Add | BinOp::WAdd => "add", BinOp::Sub | BinOp::WSub => "sub", _ => "mul" };
                    return self.def(format!("{o} nsw i64 {a}, {b}"));
                }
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
                let vals = self.operands(&items.iter().collect::<Vec<_>>());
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
                let [v, n]: [String; 2] = self.operands(&[&**x, &**n]).try_into().unwrap();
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
            Kind::Variant(s, k, fs) => {
                let vals = self.operands(&fs.iter().collect::<Vec<_>>());
                let mut v = self.def(format!("insertvalue %S{s} zeroinitializer, i64 {k}, 0"));
                for (x, (_, t, slot)) in vals.iter().zip(self.payload(*s, *k)) {
                    v = self.def(format!("insertvalue %S{s} {v}, {} {x}, {slot}", lty(&t)));
                }
                v
            }
            Kind::Try(x, fail) => self.try_value(x, fail, e),
            Kind::View(base, lo, hi) => {
                let p = self.expr(base);
                let n = self.len(&p);
                let lo = lo.as_ref().map_or("0".into(), |e| self.expr(e));
                let hi = hi.as_ref().map_or(n.clone(), |e| self.expr(e));
                let a = self.def(format!("icmp ule i64 {lo}, {hi}"));
                let b = self.def(format!("icmp ule i64 {hi}, {n}"));
                let ok = self.def(format!("and i1 {a}, {b}"));
                let l = self.loc(e.span);
                self.guard(&ok, format!("@wr_panic_slice(i64 {lo}, i64 {hi}, i64 {n}, ptr {l})"));
                let et = if let Ty::List(t) = &e.ty { lty(t) } else { "i8".into() };
                let d = self.data(&p);
                let d = self.def(format!("getelementptr inbounds {et}, ptr {d}, i64 {lo}"));
                let len = self.def(format!("sub i64 {hi}, {lo}"));
                // Capacity 0: the view does not own its buffer.
                let h = self.header(&d, &len, "0");
                let out = self.alloca("%List");
                self.store(&e.ty, &h, &out);
                out
            }
            Kind::Struct(s, fs) => {
                let vals = self.operands(&fs.iter().collect::<Vec<_>>());
                let mut v = "undef".to_string();
                for (k, x) in vals.iter().enumerate() {
                    v = self.def(format!("insertvalue %S{s} {v}, {} {x}, {k}", lty(&fs[k].ty)));
                }
                v
            }
            Kind::Call { func, args, recv_last } => {
                let vals = self.args(args, *recv_last);
                let sig = &self.p.sigs[*func];
                let (mut ps, name) = (vec![], if sig.is_extern { sig.name.rsplit('.').next().unwrap().to_string() } else { format!("\"{}\"", fn_name(&sig.name, *func)) });
                for (v, (_, conv, t)) in vals.iter().zip(&sig.params) {
                    let by_ref = *conv == Conv::Mut || (*conv == Conv::Borrow && !t.is_scalar());
                    ps.push(if by_ref { format!("ptr {v}") } else if sig.is_extern { format!("{} {v}", abi(t)) } else { format!("{} {v}", lty(t)) });
                }
                let rt = if sig.is_extern { abi_ret(&sig.ret) } else { lty(&sig.ret) };
                let call = format!("call {rt} @{name}({})", ps.join(", "));
                if sig.ret == Ty::Unit {
                    self.ins(call);
                    String::new()
                } else {
                    self.def(call)
                }
            }
            Kind::Builtin { op: Builtin::StrAppend, args, .. } if appends_in_place(&args[0], &args[1]) => {
                let (Kind::BorrowMut(p), Kind::BorrowTemp(f)) = (&args[0].kind, &args[1].kind) else { unreachable!() };
                let Kind::Format(ps) = &f.kind else { unreachable!() };
                let b = self.place(p);
                self.parts(&b, ps);
                String::new()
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
                if !self.in_bounds.contains(&(&args[1] as *const Expr)) {
                    let n = self.len(&v[0]);
                    self.bounds(&v[1], &n, e.span);
                    let left = self.def(format!("sub i64 {n}, {}", v[1]));
                    let ok = self.def(format!("icmp uge i64 {left}, 4"));
                    let last = self.def(format!("add i64 {}, 3", v[1]));
                    let l = self.loc(e.span);
                    self.guard(&ok, format!("@wr_panic_bounds(i64 {last}, i64 {n}, ptr {l})"));
                }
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
                if !self.in_bounds.contains(&(&args[1] as *const Expr)) {
                    let n = self.len(&v[0]);
                    self.bounds(&v[1], &n, e.span);
                }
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
            B::Eq => {
                let c = self.eq(&v[0], &v[1], &args[0].ty);
                self.bool(&c)
            }
            B::Hash => {
                let t = &args[0].ty;
                let p = if t.is_scalar() { self.temp(&v[0], t) } else { v[0].clone() };
                self.hash(&p, t)
            }
            B::Found => {
                let ok = self.def(format!("icmp sge i64 {}, 0", v[0]));
                self.guard_msg(&ok, "key not found", e.span);
                v[0].clone()
            }
            B::Panic => {
                let l = self.loc(e.span);
                self.ins(format!("call void @wr_panic_str(ptr {}, ptr {l})", v[0]));
                self.ins("unreachable");
                self.f.dead = true;
                String::new()
            }
            B::StrCmp(op @ (BinOp::Eq | BinOp::Ne)) => {
                let c = self.def(format!("call zeroext i8 @wr_str_eq(ptr {}, ptr {})", v[0], v[1]));
                if op == BinOp::Eq { c } else { self.def(format!("xor i8 {c}, 1")) }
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

fn fn_name(n: &str, id: usize) -> String {
    // Abbreviated names of deeply nested types are not unique.
    if n.contains("...") { format!("wr.fn.{n}.{id}") } else { format!("wr.fn.{n}") }
}

fn has_try(e: &Expr) -> bool {
    let mut r = false;
    walk_expr(e, &mut |e| r |= matches!(e.kind, Kind::Try(_, OnFail::Return(_))), &mut |_, _| {});
    r
}
fn place_has_try(p: &Place) -> bool {
    p.proj.iter().any(|(pr, _)| matches!(pr, Proj::Index(i) if has_try(i)))
}

/// `s += f"..."` can format straight into `s` if building the text neither looks at `s` nor can be
/// abandoned half way, and if finding `s` has no effects of its own.
fn appends_in_place(dst: &Expr, text: &Expr) -> bool {
    let (Kind::BorrowMut(p), Kind::BorrowTemp(f)) = (&dst.kind, &text.kind) else { return false };
    let Some(l) = p.local() else { return false };
    let simple = matches!(f.kind, Kind::Format(_)) && p.proj.iter().all(|(pr, _)| matches!(pr, Proj::Field(_)));
    let mut mentioned = false;
    walk_expr(text, &mut |_| {}, &mut |q, _| mentioned |= q.local() == Some(l));
    simple && !mentioned && !has_try(text)
}
