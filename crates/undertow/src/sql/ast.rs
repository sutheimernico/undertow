//! Untyped syntax tree. Every node that can be blamed for an error keeps its span.

use crate::error::Span;
use crate::types::Type;

#[derive(Clone, Debug, PartialEq)]
pub struct Ident {
    pub name: String,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    IntDiv,
    Mod,
    Concat,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ExprKind {
    Column {
        table: Option<Ident>,
        name: Ident,
    },
    Null,
    Bool(bool),
    Number(String),
    Text(String),
    Date(String),
    Neg(Box<Expr>),
    Not(Box<Expr>),
    Binary {
        op: BinOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    IsNull {
        expr: Box<Expr>,
        negated: bool,
    },
    /// `a IS [NOT] DISTINCT FROM b`; `negated` means NOT DISTINCT.
    IsDistinct {
        left: Box<Expr>,
        right: Box<Expr>,
        negated: bool,
    },
    Between {
        expr: Box<Expr>,
        low: Box<Expr>,
        high: Box<Expr>,
        negated: bool,
    },
    InList {
        expr: Box<Expr>,
        list: Vec<Expr>,
        negated: bool,
    },
    InQuery {
        expr: Box<Expr>,
        query: Box<Query>,
        negated: bool,
    },
    Exists {
        query: Box<Query>,
    },
    Scalar(Box<Query>),
    Like {
        expr: Box<Expr>,
        pattern: Box<Expr>,
        negated: bool,
        ignore_case: bool,
    },
    Case {
        operand: Option<Box<Expr>>,
        whens: Vec<(Expr, Expr)>,
        otherwise: Option<Box<Expr>>,
    },
    Cast {
        expr: Box<Expr>,
        to: Type,
    },
    Call {
        name: Ident,
        args: Vec<Expr>,
        star: bool,
        distinct: bool,
        filter: Option<Box<Expr>>,
        over: Option<WindowSpec>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct WindowSpec {
    pub partition_by: Vec<Expr>,
    pub order_by: Vec<OrderItem>,
    pub frame: Option<Frame>,
}

/// Frames start at the partition start or `n` rows before the current row and end at the current row,
/// or cover the whole partition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Frame {
    /// RANGE UNBOUNDED PRECEDING .. CURRENT ROW: peers are included. SQL's default with ORDER BY.
    RangeToCurrent,
    RowsToCurrent,
    RowsPreceding(u32),
    Whole,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OrderItem {
    pub expr: Expr,
    pub desc: bool,
    pub nulls_first: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SelectItem {
    Star { table: Option<Ident>, span: Span },
    Expr { expr: Expr, alias: Option<Ident> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum JoinKind {
    Inner,
    Left,
    Right,
    Full,
    /// Produced by EXISTS and IN; there is no syntax for these.
    Semi,
    Anti,
}

#[derive(Clone, Debug, PartialEq)]
pub enum JoinOn {
    Expr(Expr),
    Using(Vec<Ident>),
    None,
}

#[derive(Clone, Debug, PartialEq)]
pub enum From {
    Table { name: Ident, alias: Option<Ident> },
    Query { query: Box<Query>, alias: Ident, columns: Vec<Ident> },
    Join { left: Box<From>, right: Box<From>, kind: JoinKind, on: JoinOn, span: Span },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Select {
    pub distinct: bool,
    pub items: Vec<SelectItem>,
    pub from: Option<From>,
    pub filter: Option<Expr>,
    pub group_by: Vec<Expr>,
    pub having: Option<Expr>,
    pub qualify: Option<Expr>,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SetOp {
    Union,
    Except,
    Intersect,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Body {
    Select(Box<Select>),
    SetOp { op: SetOp, all: bool, left: Box<Body>, right: Box<Body>, span: Span },
    Query(Box<Query>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cte {
    pub name: Ident,
    pub columns: Vec<Ident>,
    pub query: Query,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Query {
    pub ctes: Vec<Cte>,
    pub body: Body,
    pub order_by: Vec<OrderItem>,
    pub limit: Option<u64>,
    pub offset: u64,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ColumnDef {
    pub name: Ident,
    pub ty: Type,
    pub not_null: bool,
    pub primary_key: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Statement {
    CreateTable { name: Ident, columns: Vec<ColumnDef>, primary_key: Vec<Ident> },
    CreateView { name: Ident, columns: Vec<Ident>, query: Query, replace: bool },
    Drop { name: Ident, view: bool, if_exists: bool },
    Insert { table: Ident, columns: Vec<Ident>, rows: Vec<Vec<Expr>> },
    Update { table: Ident, set: Vec<(Ident, Expr)>, filter: Option<Expr> },
    Delete { table: Ident, filter: Option<Expr> },
    Begin,
    Commit,
    Rollback,
    Query(Query),
    Explain(Query),
}
