use crate::types::{Type, TypeCtx};

#[derive(Clone, Debug)]
pub struct Obj {
    pub name: String,
    pub ty: Type,
    pub is_local: bool,
    pub is_static: bool,
    pub is_function: bool,
    pub is_definition: bool,
    pub offset: i64,
}

#[derive(Clone, Debug)]
pub enum Init {
    Expr(Expr),
    List(Vec<Init>),
    Str(Vec<u8>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnOp {
    Plus,
    Neg,
    Not,
    BitNot,
    PreInc,
    PreDec,
    PostInc,
    PostDec,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Shl,
    Shr,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
    BitAnd,
    BitXor,
    BitOr,
    LogAnd,
    LogOr,
}

#[derive(Clone, Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub ty: Type,
}

#[derive(Clone, Debug)]
pub enum ExprKind {
    Num(i64),
    Str(Vec<u8>),
    Var(usize),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Assign(Box<Expr>, Box<Expr>),
    CompoundAssign(BinOp, Box<Expr>, Box<Expr>),
    Cond(Box<Expr>, Box<Expr>, Box<Expr>),
    Comma(Box<Expr>, Box<Expr>),
    Call(Box<Expr>, Vec<Expr>),
    Cast(Box<Expr>),
    Addr(Box<Expr>),
    Deref(Box<Expr>),
    Member(Box<Expr>, usize),
}

#[derive(Clone, Debug)]
pub enum Stmt {
    Null,
    Expr(Expr),
    Block(Vec<Stmt>),
    Return(Option<Expr>),
    If {
        cond: Expr,
        then: Box<Stmt>,
        els: Option<Box<Stmt>>,
    },
    While {
        cond: Expr,
        body: Box<Stmt>,
    },
    DoWhile {
        body: Box<Stmt>,
        cond: Expr,
    },
    For {
        init: Vec<Stmt>,
        cond: Option<Expr>,
        inc: Option<Expr>,
        body: Box<Stmt>,
    },
    Switch {
        cond: Expr,
        body: Box<Stmt>,
    },
    Case {
        value: i64,
        body: Box<Stmt>,
    },
    Default {
        body: Box<Stmt>,
    },
    Break,
    Continue,
    Goto(String),
    Label(String, Box<Stmt>),
    Init {
        obj: usize,
        init: Init,
    },
}

#[derive(Clone, Debug)]
pub struct Function {
    pub obj: usize,
    pub params: Vec<usize>,
    pub body: Stmt,
    pub frame_size: usize,
    pub ret_ty: Type,
}

#[derive(Clone, Debug)]
pub struct Global {
    pub obj: usize,
    pub init: Option<Init>,
}

pub struct Program {
    pub ctx: TypeCtx,
    pub objs: Vec<Obj>,
    pub functions: Vec<Function>,
    pub globals: Vec<Global>,
}

impl Program {
    pub fn new(ctx: TypeCtx, objs: Vec<Obj>, functions: Vec<Function>, globals: Vec<Global>) -> Self {
        Program {
            ctx,
            objs,
            functions,
            globals,
        }
    }
}
