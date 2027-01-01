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
    /// `recv_last`: argument 0 is a method receiver and is evaluated after the others.
    Call { func: usize, args: Vec<Expr>, recv_last: bool },
    Builtin { op: Builtin, args: Vec<Expr>, recv_last: bool },
    Format(Vec<FmtPart>),
    Block(Vec<Stmt>, Box<Expr>),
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
    pub name: String,
    pub span: Span,
    pub fields: Vec<(String, Ty)>,
    pub copy: bool,
}

#[derive(Debug)]
pub struct Program {
    pub structs: Vec<StructDef>,
    pub sigs: Vec<Sig>,
    /// Indexed like `sigs`; `None` for extern functions.
    pub funcs: Vec<Option<Func>>,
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
