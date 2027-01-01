//! Typed IR. Every read of a variable is explicit about copying, moving or borrowing,
//! so ownership checking (borrowck.rs) and code generation (codegen.rs) agree by construction.
use crate::ast::BinOp;
use crate::diag::Span;

#[derive(Clone, PartialEq, Eq, Debug, Hash, PartialOrd, Ord)]
pub enum Ty {
    Unit,
    Int,
    Float,
    Bool,
    Byte,
    Float4,
    Str,
    List(Box<Ty>),
    Struct(usize),
}

impl Ty {
    /// Passed by value even when borrowed.
    pub fn is_scalar(&self) -> bool {
        matches!(self, Ty::Int | Ty::Float | Ty::Bool | Ty::Byte | Ty::Float4)
    }
}

pub type LocalId = usize;

/// How a place is accessed.
#[derive(PartialEq, Clone, Copy, Debug)]
pub enum Use {
    Read,
    Write,
    Mut,
    Move,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Storage {
    /// The local owns its value and drops it at scope end.
    Owned,
    /// The local is a pointer to someone else's value.
    Ref,
}

#[derive(Clone, Debug)]
pub struct Local {
    pub name: String,
    pub ty: Ty,
    pub span: Span,
    pub storage: Storage,
    /// `None` if writable, otherwise why not.
    pub immutable: Option<&'static str>,
    pub read: bool,
}

#[derive(Clone, Debug)]
pub enum Root {
    Local(LocalId),
    Temp(Box<Expr>),
}

#[derive(Clone, Debug)]
pub enum Proj {
    Field(usize),
    Index(Expr),
}

#[derive(Clone, Debug)]
pub struct Place {
    pub root: Root,
    /// Each projection with the type it yields.
    pub proj: Vec<(Proj, Ty)>,
    pub root_ty: Ty,
    pub span: Span,
}

impl Place {
    pub fn ty(&self) -> &Ty {
        self.proj.last().map_or(&self.root_ty, |p| &p.1)
    }
    pub fn local(&self) -> Option<LocalId> {
        match self.root {
            Root::Local(l) => Some(l),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub enum FmtPart {
    Lit(String),
    /// Scalar value or pointer to a non-scalar; optional float precision.
    Val(Expr, Ty, Option<u32>),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Builtin {
    LenList, LenStr,
    Append, Pop, Clear, Swap, Load4, Store4,
    StrIndex, StrSlice, StrFind, StrSplit, StrCat, StrAppend,
    StrCmp(BinOp),
    /// Structural equality and hashing of any type.
    Eq, Hash,
    /// Dictionary slot: panics if negative.
    Found,
    Panic,
    Clone,
    IntOfFloat, IntOfByte, IntOfStr, FloatOfInt, FloatOfStr, ByteOfInt,
    Sqrt, Sin, Cos, Exp, Log, Pow, Floor, Abs, Min, Max,
    Splat4, Make4, Sum4,
    ReadFile, WriteFile, Args, Clock,
}

#[derive(Clone, Debug)]
pub struct Expr {
    pub kind: Kind,
    pub ty: Ty,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum Kind {
    Int(i64),
    Float(f64),
    Bool(bool),
    Byte(u8),
    Str(String),
    Copy(Place),
    Move(Place),
    /// Pointer-valued; only valid as a call operand. `ty` is the pointee type.
    Borrow(Place),
    BorrowMut(Place),
    BorrowTemp(Box<Expr>),
    Bin(BinOp, Box<Expr>, Box<Expr>),
    Logic(bool, Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
    Neg(Box<Expr>),
    IfElse(Box<Expr>, Box<Expr>, Box<Expr>),
    List(Vec<Expr>),
    Repeat(Box<Expr>, Box<Expr>),
    Struct(usize, Vec<Expr>),
    /// Enum value: type, variant, payload.
    Variant(usize, usize, Vec<Expr>),
    /// Payload of the success variant of an `Option` or `Result`.
    Try(Box<Expr>, OnFail),
    /// Read-only view of part of a list or string (pointer-valued, like `Borrow`).
    View(Box<Expr>, Option<Box<Expr>>, Option<Box<Expr>>),
    /// `recv_last`: argument 0 is a method receiver and is evaluated after the others.
    Call { func: usize, args: Vec<Expr>, recv_last: bool },
    Builtin { op: Builtin, args: Vec<Expr>, recv_last: bool },
    Format(Vec<FmtPart>),
    Block(Vec<Stmt>, Box<Expr>),
}

#[derive(Clone, Debug)]
pub enum OnFail {
    /// `x?`: return the failure as a value of this enum type.
    Return(usize),
    /// `x.unwrap()` / `x.expect(message)`.
    Panic(String),
}

#[derive(Clone, Debug)]
pub enum MatchOn {
    Ref(Place),
    Mut(Place),
    /// The payload moves into the arms.
    Own(Expr),
}

#[derive(Clone, Debug)]
pub struct Arm {
    /// `None` for `case _`.
    pub variant: Option<usize>,
    /// (local, payload field)
    pub binds: Vec<(LocalId, usize)>,
    pub body: Vec<Stmt>,
}

#[derive(Clone, Debug)]
pub struct Match {
    pub on: MatchOn,
    pub ty: usize,
    pub arms: Vec<Arm>,
}

#[derive(Clone, Debug)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum StmtKind {
    Let(LocalId, Expr),
    Assign(Place, Expr),
    Aug(Place, BinOp, Expr),
    Expr(Expr),
    Print(Vec<FmtPart>),
    If(Expr, Vec<Stmt>, Vec<Stmt>),
    While(Expr, Vec<Stmt>),
    ForRange { var: LocalId, start: Expr, end: Expr, step: i64, body: Vec<Stmt> },
    ForList { var: LocalId, list: Place, is_mut: bool, body: Vec<Stmt> },
    Parallel(Parallel),
    Match(Match),
    Return(Option<Expr>),
    Break,
    Continue,
    Assert(Expr),
}

#[derive(Clone, Debug)]
pub struct Parallel {
    pub var: LocalId,
    pub start: Expr,
    pub end: Expr,
    pub body: Vec<Stmt>,
    /// Outer locals read by the body.
    pub captures: Vec<LocalId>,
    /// Outer scalars accumulated with `+=`.
    pub reductions: Vec<LocalId>,
}

#[derive(Debug)]
pub struct Func {
    pub name: String,
    pub params: Vec<LocalId>,
    pub ret: Ty,
    pub locals: Vec<Local>,
    pub body: Vec<Stmt>,
}

#[derive(Clone, Debug)]
pub struct Sig {
    pub name: String,
    pub span: Span,
    pub params: Vec<(String, crate::ast::Conv, Ty)>,
    pub ret: Ty,
    pub is_extern: bool,
}

#[derive(Debug)]
pub struct StructDef {
    /// As shown to the user, e.g. `Pair[int, str]`.
    pub name: String,
    /// Declaration this was specialized from, and with which types.
    pub origin: String,
    pub args: Vec<Ty>,
    pub span: Span,
    pub fields: Vec<(String, Ty)>,
    pub copy: bool,
    /// Enums are structs whose field 0 is the tag. Variants use the remaining fields as slots; slots of
    /// equal type are shared between variants, so no memory is ever read as a different type.
    pub variants: Option<Vec<Variant>>,
    /// User-defined `drop` method, run before the fields are dropped.
    pub drop: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct Variant {
    pub name: String,
    /// (field name, type, slot)
    pub fields: Vec<(String, Ty, usize)>,
}

#[derive(Debug)]
pub struct Program {
    pub structs: Vec<StructDef>,
    pub sigs: Vec<Sig>,
    /// Indexed like `sigs`; `None` for extern functions.
    pub funcs: Vec<Option<Func>>,
    /// Turns the `Result` returned by `main` into an exit status.
    pub report: Option<usize>,
    /// `test_*` functions of the root module.
    pub tests: Vec<usize>,
}

impl Program {
    pub fn is_copy(&self, t: &Ty) -> bool {
        is_copy(&self.structs, t)
    }
}

pub fn is_copy(structs: &[StructDef], t: &Ty) -> bool {
    match t {
        Ty::Str | Ty::List(_) => false,
        Ty::Struct(i) => structs[*i].copy,
        _ => true,
    }
}

/// Visit every statement, including nested ones but not those inside expressions.
pub fn each_stmt<'a>(b: &'a [Stmt], f: &mut dyn FnMut(&'a Stmt)) {
    for s in b {
        f(s);
        match &s.kind {
            StmtKind::If(_, a, b) => {
                each_stmt(a, f);
                each_stmt(b, f);
            }
            StmtKind::While(_, b) | StmtKind::ForRange { body: b, .. } | StmtKind::ForList { body: b, .. } => each_stmt(b, f),
            StmtKind::Parallel(p) => each_stmt(&p.body, f),
            StmtKind::Match(m) => m.arms.iter().for_each(|a| each_stmt(&a.body, f)),
            _ => {}
        }
    }
}

/// Visit every expression and every place access (with how it is used) in `b`, outermost first.
pub fn each_expr<'a>(b: &'a [Stmt], f: &mut dyn FnMut(&'a Expr), g: &mut dyn FnMut(&'a Place, Use)) {
    each_stmt(b, &mut |s| match &s.kind {
        StmtKind::Let(_, e) | StmtKind::Expr(e) | StmtKind::Assert(e) | StmtKind::Return(Some(e)) | StmtKind::If(e, ..) | StmtKind::While(e, _) => {
            walk_expr(e, f, g)
        }
        StmtKind::Assign(p, e) | StmtKind::Aug(p, _, e) => {
            walk_expr(e, f, g);
            walk_place(p, Use::Write, f, g);
        }
        StmtKind::Print(ps) => walk_parts(ps, f, g),
        StmtKind::ForRange { start, end, .. } => {
            walk_expr(start, f, g);
            walk_expr(end, f, g);
        }
        StmtKind::ForList { list, is_mut, .. } => walk_place(list, if *is_mut { Use::Mut } else { Use::Read }, f, g),
        StmtKind::Parallel(p) => {
            walk_expr(&p.start, f, g);
            walk_expr(&p.end, f, g);
        }
        StmtKind::Match(m) => match &m.on {
            MatchOn::Ref(p) => walk_place(p, Use::Read, f, g),
            MatchOn::Mut(p) => walk_place(p, Use::Mut, f, g),
            MatchOn::Own(e) => walk_expr(e, f, g),
        },
        StmtKind::Return(None) | StmtKind::Break | StmtKind::Continue => {}
    });
}

fn walk_parts<'a>(ps: &'a [FmtPart], f: &mut dyn FnMut(&'a Expr), g: &mut dyn FnMut(&'a Place, Use)) {
    for p in ps {
        if let FmtPart::Val(e, ..) = p {
            walk_expr(e, f, g);
        }
    }
}

fn walk_place<'a>(p: &'a Place, u: Use, f: &mut dyn FnMut(&'a Expr), g: &mut dyn FnMut(&'a Place, Use)) {
    g(p, u);
    if let Root::Temp(e) = &p.root {
        walk_expr(e, f, g);
    }
    for (pr, _) in &p.proj {
        if let Proj::Index(i) = pr {
            walk_expr(i, f, g);
        }
    }
}

pub fn walk_expr<'a>(e: &'a Expr, f: &mut dyn FnMut(&'a Expr), g: &mut dyn FnMut(&'a Place, Use)) {
    f(e);
    match &e.kind {
        Kind::Int(_) | Kind::Float(_) | Kind::Bool(_) | Kind::Byte(_) | Kind::Str(_) => {}
        Kind::Copy(p) | Kind::Borrow(p) => walk_place(p, Use::Read, f, g),
        Kind::BorrowMut(p) => walk_place(p, Use::Mut, f, g),
        Kind::Move(p) => walk_place(p, Use::Move, f, g),
        Kind::BorrowTemp(a) | Kind::Not(a) | Kind::Neg(a) | Kind::Try(a, _) => walk_expr(a, f, g),
        Kind::Bin(_, a, b) | Kind::Logic(_, a, b) | Kind::Repeat(a, b) => {
            walk_expr(a, f, g);
            walk_expr(b, f, g);
        }
        Kind::IfElse(a, b, c) => {
            walk_expr(a, f, g);
            walk_expr(b, f, g);
            walk_expr(c, f, g);
        }
        Kind::View(a, lo, hi) => {
            walk_expr(a, f, g);
            lo.iter().chain(hi).for_each(|x| walk_expr(x, f, g));
        }
        Kind::List(v) | Kind::Struct(_, v) | Kind::Variant(_, _, v) => v.iter().for_each(|x| walk_expr(x, f, g)),
        Kind::Call { args, .. } | Kind::Builtin { args, .. } => args.iter().for_each(|x| walk_expr(x, f, g)),
        Kind::Format(ps) => walk_parts(ps, f, g),
        Kind::Block(b, r) => {
            each_expr(b, f, g);
            walk_expr(r, f, g);
        }
    }
}
