//! Untyped syntax tree.
use crate::diag::Span;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BinOp {
    Add, Sub, Mul, Div, FloorDiv, Mod,
    /// Wrapping (two's complement) variants: `+%`, `-%`, `*%`.
    WAdd, WSub, WMul,
    And, Or, Xor, Shl, Shr,
    Eq, Ne, Lt, Le, Gt, Ge,
}

impl BinOp {
    pub fn is_cmp(self) -> bool {
        matches!(self, BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge)
    }
    pub fn sym(self) -> &'static str {
        use BinOp::*;
        match self {
            Add => "+", Sub => "-", Mul => "*", Div => "/", FloorDiv => "//", Mod => "%",
            WAdd => "+%", WSub => "-%", WMul => "*%",
            And => "&", Or => "|", Xor => "^", Shl => "<<", Shr => ">>",
            Eq => "==", Ne => "!=", Lt => "<", Le => "<=", Gt => ">", Ge => ">=",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Conv {
    /// Default: shared, read-only access for the duration of the call.
    Borrow,
    /// Exclusive, writable access for the duration of the call.
    Mut,
    /// Ownership is transferred to the callee.
    Own,
}

#[derive(Clone, Debug)]
pub struct Expr {
    pub kind: Kind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum FPart {
    Lit(String),
    Expr(Expr, Option<u32>),
}

#[derive(Clone, Debug)]
pub enum Kind {
    Int(i128),
    Float(f64),
    Bool(bool),
    Str(String),
    FStr(Vec<FPart>),
    Name(String),
    Attr(Box<Expr>, String, Span),
    Index(Box<Expr>, Box<Expr>),
    Slice(Box<Expr>, Option<Box<Expr>>, Option<Box<Expr>>),
    /// `name[types]` directly before a call.
    TypeArgs(Box<Expr>, Vec<TypeExpr>),
    /// `x?`
    Try(Box<Expr>),
    /// `item in container`; `true` for `not in`.
    In(bool, Box<Expr>, Box<Expr>),
    Call(Box<Expr>, Vec<Arg>),
    Bin(BinOp, Box<Expr>, Box<Expr>),
    Logic(bool, Box<Expr>, Box<Expr>), // true = and
    Not(Box<Expr>),
    Neg(Box<Expr>),
    IfElse(Box<Expr>, Box<Expr>, Box<Expr>), // cond, then, else
    List(Vec<Expr>),
    Comp { elem: Box<Expr>, var: (String, Span), iter: Box<Expr>, cond: Option<Box<Expr>> },
}

#[derive(Clone, Debug)]
pub struct Arg {
    pub name: Option<(String, Span)>,
    pub is_mut: bool,
    pub value: Expr,
}

#[derive(Clone, Debug)]
pub enum TypeExpr {
    Name(String, Span, Vec<TypeExpr>),
    List(Box<TypeExpr>),
}

#[derive(Clone, Debug)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum StmtKind {
    Expr(Expr),
    Assign { target: Expr, ty: Option<TypeExpr>, value: Expr },
    Aug { target: Expr, op: BinOp, value: Expr },
    If { arms: Vec<(Expr, Vec<Stmt>)>, els: Option<Vec<Stmt>> },
    While { cond: Expr, body: Vec<Stmt> },
    For { var: (String, Span), is_mut: bool, parallel: bool, iter: Expr, body: Vec<Stmt> },
    /// How the value is accessed: `None` if unspecified.
    Match { on: Expr, conv: Option<Conv>, arms: Vec<Arm> },
    Return(Option<Expr>),
    Break,
    Continue,
    Pass,
    Assert(Expr),
}

#[derive(Clone, Debug)]
pub struct Arm {
    /// `_` for the wildcard.
    pub variant: (String, Span),
    pub binds: Vec<(String, Span)>,
    pub body: Vec<Stmt>,
}

/// `param: constraint` in `[...]` or after `where`.
#[derive(Clone, Debug)]
pub struct Bound {
    pub param: String,
    pub span: Span,
    /// An interface, with type arguments if it has parameters.
    pub iface: TypeExpr,
}

#[derive(Clone, Debug)]
pub struct Interface {
    pub name: String,
    pub span: Span,
    pub tparams: Vec<String>,
    pub parents: Vec<TypeExpr>,
    /// Signatures; `body` is always `None`.
    pub methods: Vec<Func>,
}

#[derive(Clone, Debug)]
pub struct Param {
    pub name: String,
    pub span: Span,
    pub conv: Conv,
    /// `None` only for `self`.
    pub ty: Option<TypeExpr>,
}

#[derive(Clone, Debug)]
pub struct Func {
    pub name: String,
    pub span: Span,
    pub tparams: Vec<String>,
    /// Constraints on `tparams` or, in a method, on the type parameters of its type.
    pub bounds: Vec<Bound>,
    pub params: Vec<Param>,
    pub ret: Option<TypeExpr>,
    /// `None` for `unsafe extern def` and in interfaces.
    pub body: Option<Vec<Stmt>>,
}

#[derive(Clone, Debug)]
pub struct Field {
    pub name: String,
    pub span: Span,
    pub ty: TypeExpr,
    pub default: Option<Expr>,
}

/// `struct` or, if `variants` is set, `enum`.
#[derive(Clone, Debug)]
pub struct Struct {
    pub name: String,
    pub span: Span,
    pub tparams: Vec<String>,
    pub bounds: Vec<Bound>,
    pub fields: Vec<Field>,
    pub variants: Option<Vec<(String, Span, Vec<Field>)>>,
    pub methods: Vec<Func>,
}

#[derive(Default, Debug)]
pub struct Module {
    /// Empty for the root module.
    pub name: String,
    pub imports: Vec<(String, Span)>,
    pub funcs: Vec<Func>,
    pub structs: Vec<Struct>,
    pub interfaces: Vec<Interface>,
    pub consts: Vec<(String, Span, Expr)>,
}
