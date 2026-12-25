//! Recursive-descent parser with precedence climbing for expressions.

use super::ast::*;
use super::lexer::{Token, lex};
use crate::error::{Error, Result, Span, closest};
use crate::types::Type;

/// Words that end an expression or FROM item, so they cannot be an alias without AS.
const RESERVED: [&str; 45] = [
    "select",
    "from",
    "where",
    "group",
    "having",
    "order",
    "limit",
    "offset",
    "union",
    "except",
    "intersect",
    "join",
    "inner",
    "left",
    "right",
    "full",
    "cross",
    "outer",
    "on",
    "using",
    "as",
    "and",
    "or",
    "not",
    "in",
    "is",
    "between",
    "like",
    "ilike",
    "case",
    "when",
    "then",
    "else",
    "end",
    "null",
    "distinct",
    "with",
    "set",
    "values",
    "qualify",
    "exists",
    "by",
    "asc",
    "desc",
    "filter",
];

const STATEMENTS: [&str; 12] = [
    "select", "with", "create", "insert", "update", "delete", "drop", "begin", "commit", "rollback", "explain", "start",
];

/// Guards the recursive descent (and every later tree walk) against stack overflow.
const MAX_DEPTH: usize = 96;

pub struct Parser<'a> {
    sql: &'a str,
    tokens: Vec<(Token, Span)>,
    pos: usize,
    depth: usize,
}

/// Parses a script of `;`-separated statements, each with the span it covers.
pub fn parse(sql: &str) -> Result<Vec<(Statement, Span)>> {
    let mut p = Parser { sql, tokens: lex(sql)?, pos: 0, depth: 0 };
    let mut out = Vec::new();
    loop {
        while p.eat_sym(";") {}
        if *p.peek() == Token::Eof {
            return Ok(out);
        }
        let start = p.span();
        let statement = p.statement()?;
        out.push((statement, start.to(p.prev_span())));
        if *p.peek() != Token::Eof && !p.eat_sym(";") {
            return Err(p.unexpected("the end of the statement"));
        }
    }
}

/// Parses exactly one query.
pub fn parse_query(sql: &str) -> Result<Query> {
    let mut statements = parse(sql)?;
    match (statements.len(), statements.pop()) {
        (1, Some((Statement::Query(q), _))) => Ok(q),
        _ => Err(Error::syntax("Expected a single SELECT", Span::new(0, sql.len()))),
    }
}

impl Parser<'_> {
    fn peek(&self) -> &Token {
        &self.tokens[self.pos].0
    }

    fn peek_at(&self, n: usize) -> &Token {
        &self.tokens[(self.pos + n).min(self.tokens.len() - 1)].0
    }

    fn span(&self) -> Span {
        self.tokens[self.pos].1
    }

    fn prev_span(&self) -> Span {
        self.tokens[self.pos.saturating_sub(1)].1
    }

    fn advance(&mut self) -> Token {
        let token = self.tokens[self.pos].0.clone();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        token
    }

    fn is_word(&self, word: &str) -> bool {
        matches!(self.peek(), Token::Word(w) if w == word)
    }

    fn eat(&mut self, word: &str) -> bool {
        let hit = self.is_word(word);
        if hit {
            self.advance();
        }
        hit
    }

    fn is_sym(&self, sym: &str) -> bool {
        matches!(self.peek(), Token::Sym(s) if *s == sym)
    }

    fn eat_sym(&mut self, sym: &str) -> bool {
        let hit = self.is_sym(sym);
        if hit {
            self.advance();
        }
        hit
    }

    fn unexpected(&self, wanted: &str) -> Error {
        let found = match self.peek() {
            Token::Eof => "the end of the text".into(),
            _ => format!("`{}`", &self.sql[self.span().start..self.span().end]),
        };
        let err = Error::syntax(format!("Expected {wanted}, found {found}"), self.span());
        // A misspelled keyword surfaces as an unexpected word: here, or just before if it was taken for an alias.
        let candidates = [self.peek_at(0), &self.tokens[self.pos.saturating_sub(1)].0];
        for token in candidates {
            if let Token::Word(w) = token
                && !RESERVED.contains(&w.as_str())
                && w.len() > 2
                && let Some(k) = closest(w, RESERVED)
            {
                return err.hint(format!("Did you mean `{}` instead of `{w}`?", k.to_uppercase()));
            }
        }
        err
    }

    fn expect(&mut self, word: &str) -> Result<()> {
        if self.eat(word) { Ok(()) } else { Err(self.unexpected(&word.to_uppercase())) }
    }

    fn expect_sym(&mut self, sym: &str) -> Result<()> {
        if self.eat_sym(sym) { Ok(()) } else { Err(self.unexpected(&format!("`{sym}`"))) }
    }

    fn ident(&mut self, what: &str) -> Result<Ident> {
        let span = self.span();
        match self.peek().clone() {
            Token::Word(name) if RESERVED.contains(&name.as_str()) => {
                Err(Error::syntax(format!("Expected {what}, found `{}`", name.to_uppercase()), span)
                    .hint(format!("`{name}` is a keyword. Write \"{name}\" to use it as a name.")))
            }
            Token::Word(name) | Token::Quoted(name) => {
                self.advance();
                Ok(Ident { name, span })
            }
            _ => Err(self.unexpected(what)),
        }
    }

    fn ident_list(&mut self) -> Result<Vec<Ident>> {
        self.expect_sym("(")?;
        let list = self.comma(|p| p.ident("a column name"))?;
        self.expect_sym(")")?;
        Ok(list)
    }

    fn optional_ident_list(&mut self) -> Result<Vec<Ident>> {
        if self.is_sym("(") { self.ident_list() } else { Ok(vec![]) }
    }

    fn comma<T>(&mut self, mut item: impl FnMut(&mut Self) -> Result<T>) -> Result<Vec<T>> {
        let mut out = vec![item(self)?];
        while self.eat_sym(",") {
            out.push(item(self)?);
        }
        Ok(out)
    }

    fn nested<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(Error::syntax("The query is nested too deeply", self.span()));
        }
        let out = f(self);
        self.depth -= 1;
        out
    }

    // --- statements ---

    fn statement(&mut self) -> Result<Statement> {
        let Token::Word(word) = self.peek().clone() else {
            if self.is_sym("(") {
                return Ok(Statement::Query(self.query()?));
            }
            return Err(self.unexpected("a statement"));
        };
        match word.as_str() {
            "select" | "with" => return Ok(Statement::Query(self.query()?)),
            "create" => return self.create(),
            "insert" => return self.insert(),
            _ => {}
        }
        let span = self.span();
        self.advance();
        match word.as_str() {
            "explain" => Ok(Statement::Explain(self.query()?)),
            "drop" => {
                let view = self.eat("view");
                if !view {
                    self.expect("table")?;
                }
                let if_exists = self.eat("if");
                if if_exists {
                    self.expect("exists")?;
                }
                Ok(Statement::Drop { name: self.ident("a name")?, view, if_exists })
            }
            "update" => {
                let table = self.ident("a table name")?;
                self.expect("set")?;
                let set = self.comma(|p| {
                    let column = p.ident("a column name")?;
                    p.expect_sym("=")?;
                    Ok((column, p.expr()?))
                })?;
                Ok(Statement::Update { table, set, filter: self.where_clause()? })
            }
            "delete" => {
                self.expect("from")?;
                let table = self.ident("a table name")?;
                Ok(Statement::Delete { table, filter: self.where_clause()? })
            }
            "begin" | "start" => {
                self.eat("transaction");
                Ok(Statement::Begin)
            }
            "commit" => Ok(Statement::Commit),
            "rollback" => Ok(Statement::Rollback),
            other => {
                Err(Error::syntax(format!("Unknown statement `{}`", other.to_uppercase()), span)
                    .suggest(other, STATEMENTS))
            }
        }
    }

    fn where_clause(&mut self) -> Result<Option<Expr>> {
        if self.eat("where") { Ok(Some(self.expr()?)) } else { Ok(None) }
    }

    fn create(&mut self) -> Result<Statement> {
        self.expect("create")?;
        let replace = self.eat("or");
        if replace {
            self.expect("replace")?;
        }
        self.eat("materialized");
        if self.eat("view") {
            let name = self.ident("a view name")?;
            let columns = self.optional_ident_list()?;
            self.expect("as")?;
            return Ok(Statement::CreateView { name, columns, query: self.query()?, replace });
        }
        if replace || !self.is_word("table") {
            return Err(self.unexpected(if replace { "VIEW" } else { "TABLE or VIEW" }));
        }
        self.advance();
        let name = self.ident("a table name")?;
        self.expect_sym("(")?;
        let mut columns: Vec<ColumnDef> = Vec::new();
        let mut primary_key = Vec::new();
        loop {
            if self.eat("primary") {
                self.expect("key")?;
                primary_key = self.ident_list()?;
            } else {
                columns.push(self.column_def()?);
            }
            if !self.eat_sym(",") {
                break;
            }
        }
        self.expect_sym(")")?;
        Ok(Statement::CreateTable { name, columns, primary_key })
    }

    fn column_def(&mut self) -> Result<ColumnDef> {
        let name = self.ident("a column name")?;
        let ty = self.type_name()?;
        let mut def = ColumnDef { name, ty, not_null: false, primary_key: false };
        loop {
            if self.eat("not") {
                self.expect("null")?;
                def.not_null = true;
            } else if self.eat("primary") {
                self.expect("key")?;
                def.primary_key = true;
            } else if !self.eat("null") {
                return Ok(def);
            }
        }
    }

    fn insert(&mut self) -> Result<Statement> {
        self.expect("insert")?;
        self.expect("into")?;
        let table = self.ident("a table name")?;
        let columns = self.optional_ident_list()?;
        self.expect("values")?;
        let rows = self.comma(|p| {
            p.expect_sym("(")?;
            let row = p.comma(Self::expr)?;
            p.expect_sym(")")?;
            Ok(row)
        })?;
        Ok(Statement::Insert { table, columns, rows })
    }

    fn type_name(&mut self) -> Result<Type> {
        const NAMES: [&str; 15] = [
            "int", "integer", "bigint", "smallint", "decimal", "numeric", "double", "float", "real", "text", "varchar",
            "char", "string", "boolean", "date",
        ];
        let span = self.span();
        let Token::Word(name) = self.peek().clone() else {
            return Err(Error::syntax("Expected a type", span).hint("For example INT, DECIMAL(12,2), TEXT or DATE."));
        };
        self.advance();
        let mut args = Vec::new();
        if self.eat_sym("(") {
            args = self.comma(|p| p.count("a number"))?;
            self.expect_sym(")")?;
        }
        Ok(match name.as_str() {
            "int" | "integer" | "bigint" | "smallint" => Type::Int,
            "decimal" | "numeric" => {
                let precision = args.first().copied().unwrap_or(18);
                let scale = args.get(1).copied().unwrap_or(if args.is_empty() { 3 } else { 0 });
                if precision == 0 || precision > 38 || scale > precision {
                    return Err(Error::syntax("DECIMAL needs 1 to 38 digits and a scale not above that", span));
                }
                Type::Decimal { precision: precision as u8, scale: scale as u8 }
            }
            "double" | "float" | "real" => {
                self.eat("precision");
                Type::Double
            }
            "text" | "varchar" | "char" | "string" => Type::Text,
            "boolean" | "bool" => Type::Bool,
            "date" => Type::Date,
            _ => return Err(Error::syntax(format!("Unknown type `{name}`"), span).suggest(&name, NAMES)),
        })
    }

    fn count(&mut self, what: &str) -> Result<u64> {
        let span = self.span();
        let Token::Number(n) = self.peek().clone() else { return Err(self.unexpected(what)) };
        self.advance();
        n.parse().map_err(|_| Error::syntax(format!("Expected {what} without decimals"), span))
    }

    // --- queries ---

    fn query(&mut self) -> Result<Query> {
        self.nested(|p| {
            let start = p.span();
            let mut ctes = Vec::new();
            if p.eat("with") {
                if p.is_word("recursive") {
                    return Err(Error::syntax("Recursive CTEs are not supported", p.span()));
                }
                ctes = p.comma(|p| {
                    let name = p.ident("a CTE name")?;
                    let columns = p.optional_ident_list()?;
                    p.expect("as")?;
                    p.expect_sym("(")?;
                    let query = p.query()?;
                    p.expect_sym(")")?;
                    Ok(Cte { name, columns, query })
                })?;
            }
            let body = p.set_expr()?;
            let mut order_by = vec![];
            if p.eat("order") {
                p.expect("by")?;
                order_by = p.order_items()?;
            }
            let (mut limit, mut offset) = (None, 0);
            loop {
                if limit.is_none() && p.eat("limit") {
                    limit = Some(p.count("a row count after LIMIT")?);
                } else if offset == 0 && p.eat("offset") {
                    offset = p.count("a row count after OFFSET")?;
                } else {
                    break;
                }
            }
            Ok(Query { ctes, body, order_by, limit, offset, span: start.to(p.prev_span()) })
        })
    }

    fn order_items(&mut self) -> Result<Vec<OrderItem>> {
        self.comma(|p| {
            let expr = p.expr()?;
            let desc = p.eat("desc");
            if !desc {
                p.eat("asc");
            }
            let mut nulls_first = false;
            if p.eat("nulls") {
                nulls_first = p.eat("first");
                if !nulls_first {
                    p.expect("last")?;
                }
            }
            Ok(OrderItem { expr, desc, nulls_first })
        })
    }

    /// UNION and EXCEPT are left-associative; INTERSECT binds tighter.
    fn set_expr(&mut self) -> Result<Body> {
        let start = self.span();
        let mut left = self.intersect_expr()?;
        let mut chain = 0;
        loop {
            let op = if self.eat("union") {
                SetOp::Union
            } else if self.eat("except") {
                SetOp::Except
            } else {
                return Ok(left);
            };
            chain += 1;
            if chain > MAX_DEPTH {
                return Err(Error::syntax("Too many set operations in one query", self.span()));
            }
            let all = self.set_quantifier();
            let right = self.intersect_expr()?;
            let span = start.to(self.prev_span());
            left = Body::SetOp { op, all, left: Box::new(left), right: Box::new(right), span };
        }
    }

    fn set_quantifier(&mut self) -> bool {
        let all = self.eat("all");
        if !all {
            self.eat("distinct");
        }
        all
    }

    fn intersect_expr(&mut self) -> Result<Body> {
        let start = self.span();
        let mut left = self.query_primary()?;
        let mut chain = 0;
        while self.eat("intersect") {
            chain += 1;
            if chain > MAX_DEPTH {
                return Err(Error::syntax("Too many set operations in one query", self.span()));
            }
            let all = self.set_quantifier();
            let right = self.query_primary()?;
            let span = start.to(self.prev_span());
            left = Body::SetOp { op: SetOp::Intersect, all, left: Box::new(left), right: Box::new(right), span };
        }
        Ok(left)
    }

    fn query_primary(&mut self) -> Result<Body> {
        if self.eat_sym("(") {
            let query = self.query()?;
            self.expect_sym(")")?;
            return Ok(Body::Query(Box::new(query)));
        }
        self.select().map(|s| Body::Select(Box::new(s)))
    }

    fn select(&mut self) -> Result<Select> {
        let start = self.span();
        self.expect("select")?;
        let distinct = self.eat("distinct");
        if !distinct {
            self.eat("all");
        }
        if self.is_word("from") {
            return Err(Error::syntax("SELECT has no columns", self.span()).hint("Write `*` or a column list."));
        }
        let items = self.comma(Self::select_item)?;
        let from = if self.eat("from") { Some(self.parse_from_list()?) } else { None };
        let filter = self.where_clause()?;
        let mut group_by = Vec::new();
        if self.eat("group") {
            self.expect("by")?;
            group_by = self.comma(Self::expr)?;
        }
        let having = if self.eat("having") { Some(self.expr()?) } else { None };
        let qualify = if self.eat("qualify") { Some(self.expr()?) } else { None };
        let span = start.to(self.prev_span());
        Ok(Select { distinct, items, from, filter, group_by, having, qualify, span })
    }

    fn select_item(&mut self) -> Result<SelectItem> {
        let span = self.span();
        if self.eat_sym("*") {
            return Ok(SelectItem::Star { table: None, span });
        }
        if matches!(self.peek(), Token::Word(_) | Token::Quoted(_))
            && *self.peek_at(1) == Token::Sym(".")
            && *self.peek_at(2) == Token::Sym("*")
        {
            let table = self.ident("a table name")?;
            self.advance();
            self.advance();
            return Ok(SelectItem::Star { table: Some(table), span: span.to(self.prev_span()) });
        }
        let expr = self.expr()?;
        Ok(SelectItem::Expr { expr, alias: self.alias()? })
    }

    fn alias(&mut self) -> Result<Option<Ident>> {
        let bare = match self.peek() {
            Token::Quoted(_) => true,
            Token::Word(w) => !RESERVED.contains(&w.as_str()),
            _ => false,
        };
        if self.eat("as") || bare { self.ident("an alias").map(Some) } else { Ok(None) }
    }

    fn parse_from_list(&mut self) -> Result<From> {
        let mut left = self.parse_from_joins()?;
        while self.eat_sym(",") {
            let right = self.parse_from_joins()?;
            left = Self::cross(left, right, self.prev_span());
        }
        Ok(left)
    }

    fn cross(left: From, right: From, span: Span) -> From {
        From::Join { left: Box::new(left), right: Box::new(right), kind: JoinKind::Inner, on: JoinOn::None, span }
    }

    fn parse_from_joins(&mut self) -> Result<From> {
        let mut left = self.parse_from_item()?;
        let mut chain = 0;
        loop {
            chain += 1;
            if chain > MAX_DEPTH {
                return Err(Error::syntax("Too many joins in one query", self.span()));
            }
            let start = self.span();
            if self.eat("cross") {
                self.expect("join")?;
                let right = self.parse_from_item()?;
                left = Self::cross(left, right, start.to(self.prev_span()));
                continue;
            }
            let kind = if self.eat("left") {
                JoinKind::Left
            } else if self.eat("right") {
                JoinKind::Right
            } else if self.eat("full") {
                JoinKind::Full
            } else if self.eat("inner") || self.is_word("join") {
                JoinKind::Inner
            } else {
                return Ok(left);
            };
            if kind != JoinKind::Inner {
                self.eat("outer");
            }
            self.expect("join")?;
            let right = self.parse_from_item()?;
            let on = if self.eat("on") {
                JoinOn::Expr(self.expr()?)
            } else if self.eat("using") {
                JoinOn::Using(self.ident_list()?)
            } else {
                return Err(self.unexpected("ON or USING").hint("Use CROSS JOIN if you want every combination."));
            };
            let span = start.to(self.prev_span());
            left = From::Join { left: Box::new(left), right: Box::new(right), kind, on, span };
        }
    }

    fn parse_from_item(&mut self) -> Result<From> {
        if self.eat_sym("(") {
            if self.is_word("select") || self.is_word("with") || self.is_sym("(") {
                let query = Box::new(self.query()?);
                self.expect_sym(")")?;
                self.eat("as");
                let alias = self.ident("an alias for the subquery")?;
                return Ok(From::Query { query, alias, columns: self.optional_ident_list()? });
            }
            let inner = self.nested(Self::parse_from_list)?;
            self.expect_sym(")")?;
            return Ok(inner);
        }
        let name = self.ident("a table name")?;
        Ok(From::Table { name, alias: self.alias()? })
    }

    // --- expressions ---

    fn expr(&mut self) -> Result<Expr> {
        self.nested(|p| p.binary(0))
    }

    fn infix(&self) -> Option<(BinOp, u8)> {
        Some(match self.peek() {
            Token::Word(w) if w == "or" => (BinOp::Or, 1),
            Token::Word(w) if w == "and" => (BinOp::And, 2),
            Token::Sym(s) => match *s {
                "=" => (BinOp::Eq, 4),
                "<>" | "!=" => (BinOp::Ne, 4),
                "<" => (BinOp::Lt, 4),
                "<=" => (BinOp::Le, 4),
                ">" => (BinOp::Gt, 4),
                ">=" => (BinOp::Ge, 4),
                "||" => (BinOp::Concat, 6),
                "+" => (BinOp::Add, 7),
                "-" => (BinOp::Sub, 7),
                "*" => (BinOp::Mul, 8),
                "/" => (BinOp::Div, 8),
                "//" => (BinOp::IntDiv, 8),
                "%" => (BinOp::Mod, 8),
                _ => return None,
            },
            _ => return None,
        })
    }

    /// Precedence climbing. NOT sits at 3, the postfix predicates (IS, IN, LIKE, BETWEEN) at 5.
    fn binary(&mut self, min: u8) -> Result<Expr> {
        let start = self.span();
        let mut left = if min <= 3 && self.eat("not") {
            let inner = self.nested(|p| p.binary(3))?;
            Expr { span: start.to(inner.span), kind: ExprKind::Not(Box::new(inner)) }
        } else {
            self.unary()?
        };
        let mut chain = 0;
        loop {
            chain += 1;
            if chain > MAX_DEPTH {
                return Err(Error::syntax("The expression is too long", self.span()));
            }
            if min <= 5 && self.at_postfix() {
                left = self.postfix(left)?;
                continue;
            }
            let Some((op, precedence)) = self.infix() else { return Ok(left) };
            if precedence < min {
                return Ok(left);
            }
            self.advance();
            let right = self.nested(|p| p.binary(precedence + 1))?;
            let span = left.span.to(right.span);
            left = Expr { kind: ExprKind::Binary { op, left: Box::new(left), right: Box::new(right) }, span };
        }
    }

    fn at_postfix(&self) -> bool {
        let token = if self.is_word("not") { self.peek_at(1) } else { self.peek() };
        match token {
            Token::Word(w) if w == "is" => !self.is_word("not"),
            Token::Word(w) => matches!(w.as_str(), "in" | "like" | "ilike" | "between"),
            _ => false,
        }
    }

    fn postfix(&mut self, left: Expr) -> Result<Expr> {
        let start = left.span;
        let left = Box::new(left);
        let kind = if self.eat("is") {
            let negated = self.eat("not");
            if self.eat("distinct") {
                self.expect("from")?;
                ExprKind::IsDistinct { left, right: Box::new(self.binary(6)?), negated }
            } else if self.eat("null") {
                ExprKind::IsNull { expr: left, negated }
            } else if self.is_word("true") || self.is_word("false") {
                let value = self.is_word("true");
                self.advance();
                let right = Box::new(Expr { kind: ExprKind::Bool(value), span: self.prev_span() });
                ExprKind::IsDistinct { left, right, negated: !negated }
            } else {
                return Err(self.unexpected("NULL, TRUE, FALSE or DISTINCT FROM"));
            }
        } else {
            let negated = self.eat("not");
            if self.eat("between") {
                let low = Box::new(self.binary(6)?);
                self.expect("and")?;
                ExprKind::Between { expr: left, low, high: Box::new(self.binary(6)?), negated }
            } else if self.eat("in") {
                self.expect_sym("(")?;
                let kind = if self.is_word("select") || self.is_word("with") {
                    ExprKind::InQuery { expr: left, query: Box::new(self.query()?), negated }
                } else {
                    ExprKind::InList { expr: left, list: self.comma(Self::expr)?, negated }
                };
                self.expect_sym(")")?;
                kind
            } else {
                let ignore_case = self.eat("ilike");
                if !ignore_case {
                    self.expect("like")?;
                }
                ExprKind::Like { expr: left, pattern: Box::new(self.binary(6)?), negated, ignore_case }
            }
        };
        Ok(Expr { kind, span: start.to(self.prev_span()) })
    }

    fn unary(&mut self) -> Result<Expr> {
        let start = self.span();
        if self.eat_sym("-") {
            let inner = self.nested(Self::unary)?;
            return Ok(Expr { span: start.to(inner.span), kind: ExprKind::Neg(Box::new(inner)) });
        }
        if self.eat_sym("+") {
            return self.nested(Self::unary);
        }
        let mut expr = self.primary()?;
        while self.eat_sym("::") {
            let to = self.type_name()?;
            expr = Expr { span: start.to(self.prev_span()), kind: ExprKind::Cast { expr: Box::new(expr), to } };
        }
        Ok(expr)
    }

    fn primary(&mut self) -> Result<Expr> {
        let start = self.span();
        let kind = match self.peek().clone() {
            Token::Number(n) => {
                self.advance();
                ExprKind::Number(n)
            }
            Token::String(s) => {
                self.advance();
                ExprKind::Text(s)
            }
            Token::Sym("(") => {
                self.advance();
                let kind = if self.is_word("select") || self.is_word("with") {
                    ExprKind::Scalar(Box::new(self.query()?))
                } else {
                    self.expr()?.kind
                };
                self.expect_sym(")")?;
                kind
            }
            Token::Word(word) => match word.as_str() {
                "null" => {
                    self.advance();
                    ExprKind::Null
                }
                "true" | "false" => {
                    self.advance();
                    ExprKind::Bool(word == "true")
                }
                "case" => self.case()?,
                "exists" => {
                    self.advance();
                    self.expect_sym("(")?;
                    let query = Box::new(self.query()?);
                    self.expect_sym(")")?;
                    ExprKind::Exists { query }
                }
                "cast" if *self.peek_at(1) == Token::Sym("(") => {
                    self.advance();
                    self.advance();
                    let expr = Box::new(self.expr()?);
                    self.expect("as")?;
                    let to = self.type_name()?;
                    self.expect_sym(")")?;
                    ExprKind::Cast { expr, to }
                }
                "extract" if *self.peek_at(1) == Token::Sym("(") => {
                    self.advance();
                    self.advance();
                    let name = self.ident("YEAR, MONTH or DAY")?;
                    self.expect("from")?;
                    let args = vec![self.expr()?];
                    self.expect_sym(")")?;
                    ExprKind::Call { name, args, star: false, distinct: false, filter: None, over: None }
                }
                "date" if matches!(self.peek_at(1), Token::String(_)) => {
                    self.advance();
                    match self.advance() {
                        Token::String(s) => ExprKind::Date(s),
                        _ => return Err(self.unexpected("a date")),
                    }
                }
                _ => return self.column_or_call(),
            },
            Token::Quoted(_) => return self.column_or_call(),
            _ => return Err(self.unexpected("an expression")),
        };
        Ok(Expr { kind, span: start.to(self.prev_span()) })
    }

    fn case(&mut self) -> Result<ExprKind> {
        self.expect("case")?;
        let operand = if self.is_word("when") { None } else { Some(Box::new(self.expr()?)) };
        let mut whens = Vec::new();
        while self.eat("when") {
            let when = self.expr()?;
            self.expect("then")?;
            whens.push((when, self.expr()?));
        }
        if whens.is_empty() {
            return Err(self.unexpected("WHEN"));
        }
        let otherwise = if self.eat("else") { Some(Box::new(self.expr()?)) } else { None };
        self.expect("end")?;
        Ok(ExprKind::Case { operand, whens, otherwise })
    }

    fn column_or_call(&mut self) -> Result<Expr> {
        let start = self.span();
        let name = self.ident("an expression")?;
        if self.eat_sym("(") {
            return self.call(name, start);
        }
        let (table, name) = if self.eat_sym(".") { (Some(name), self.ident("a column name")?) } else { (None, name) };
        Ok(Expr { kind: ExprKind::Column { table, name }, span: start.to(self.prev_span()) })
    }

    fn call(&mut self, name: Ident, start: Span) -> Result<Expr> {
        let distinct = self.eat("distinct");
        let star = !distinct && self.eat_sym("*");
        let mut args = Vec::new();
        if !star && !self.is_sym(")") {
            args = self.comma(Self::expr)?;
        }
        self.expect_sym(")")?;
        let mut filter = None;
        if self.eat("filter") {
            self.expect_sym("(")?;
            self.expect("where")?;
            filter = Some(Box::new(self.expr()?));
            self.expect_sym(")")?;
        }
        let over =
            if self.is_word("over") && *self.peek_at(1) == Token::Sym("(") { Some(self.window()?) } else { None };
        Ok(Expr { kind: ExprKind::Call { name, args, star, distinct, filter, over }, span: start.to(self.prev_span()) })
    }

    fn window(&mut self) -> Result<WindowSpec> {
        self.expect("over")?;
        self.expect_sym("(")?;
        let mut spec = WindowSpec { partition_by: vec![], order_by: vec![], frame: None };
        if self.eat("partition") {
            self.expect("by")?;
            spec.partition_by = self.comma(Self::expr)?;
        }
        if self.eat("order") {
            self.expect("by")?;
            spec.order_by = self.order_items()?;
        }
        if self.is_word("rows") || self.is_word("range") {
            spec.frame = Some(self.frame()?);
        }
        self.expect_sym(")")?;
        Ok(spec)
    }

    fn frame(&mut self) -> Result<Frame> {
        let start = self.span();
        let rows = self.is_word("rows");
        self.advance();
        self.expect("between")?;
        let preceding = if self.eat("unbounded") {
            None
        } else {
            let n = self.count("a row count or UNBOUNDED")?;
            Some(u32::try_from(n).map_err(|_| Error::syntax("The frame is too large", start))?)
        };
        self.expect("preceding")?;
        self.expect("and")?;
        let whole = self.eat("unbounded");
        if whole {
            self.expect("following")?;
        } else {
            self.expect("current")?;
            self.expect("row")?;
        }
        Ok(match (rows, preceding, whole) {
            (_, None, true) => Frame::Whole,
            (true, None, false) => Frame::RowsToCurrent,
            (true, Some(n), false) => Frame::RowsPreceding(n),
            (false, None, false) => Frame::RangeToCurrent,
            _ => {
                return Err(Error::syntax("This window frame is not supported", start.to(self.prev_span()))
                    .hint("Frames end at CURRENT ROW, or cover the whole partition."));
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn err(sql: &str) -> Error {
        parse(sql).unwrap_err()
    }

    /// Fully parenthesised rendering, to pin precedence.
    fn show(e: &Expr) -> String {
        match &e.kind {
            ExprKind::Column { name, .. } => name.name.clone(),
            ExprKind::Number(n) => n.clone(),
            ExprKind::Not(e) => format!("not({})", show(e)),
            ExprKind::Neg(e) => format!("neg({})", show(e)),
            ExprKind::IsNull { expr, .. } => format!("isnull({})", show(expr)),
            ExprKind::Between { expr, low, high, .. } => format!("btw({},{},{})", show(expr), show(low), show(high)),
            ExprKind::Binary { op, left, right } => format!("{op:?}({},{})", show(left), show(right)),
            other => format!("{other:?}"),
        }
    }

    fn expr(sql: &str) -> String {
        let q = parse_query(&format!("select {sql}")).unwrap();
        let Body::Select(s) = q.body else { panic!() };
        let SelectItem::Expr { expr, .. } = &s.items[0] else { panic!() };
        show(expr)
    }

    #[test]
    fn precedence() {
        assert_eq!(expr("a + b * c - d"), "Sub(Add(a,Mul(b,c)),d)");
        assert_eq!(expr("not a = b and c or d"), "Or(And(not(Eq(a,b)),c),d)");
        assert_eq!(expr("a between 1 and 2 + 3 and b"), "And(btw(a,1,Add(2,3)),b)");
        assert_eq!(expr("a + 1 is null"), "isnull(Add(a,1))");
        assert_eq!(expr("-a * b"), "Mul(neg(a),b)");
    }

    #[test]
    fn misspelled_keywords_get_a_hint() {
        assert_eq!(err("select a form t").hint.as_deref(), Some("Did you mean `FROM` instead of `form`?"));
        assert_eq!(err("selct a from t").hint.as_deref(), Some("Did you mean `select`?"));
        assert_eq!(err("select a from t gruop by a").hint.as_deref(), Some("Did you mean `GROUP` instead of `gruop`?"));
    }

    #[test]
    fn keywords_as_names_are_explained() {
        assert!(err("select a from order").hint.unwrap().contains("keyword"));
    }

    #[test]
    fn deep_nesting_is_an_error_not_a_crash() {
        let sql = format!("select {}1{}", "(".repeat(5000), ")".repeat(5000));
        assert!(err(&sql).message.contains("nested too deeply"));
        let sql = format!("select 1{}", " + 1".repeat(5000));
        assert!(err(&sql).message.contains("too long"));
    }

    #[test]
    fn parses_the_whole_surface() {
        parse(
            "create table t (id int primary key, x decimal(12,2) not null, d date, primary key (id));
             insert into t (id, x) values (1, -2.5), (2, 3);
             update t set x = x + 1 where id = 1; delete from t;
             begin; commit;
             create or replace view v as with a(n) as (select count(*) from t) select * from a;
             select t.*, sum(x) filter (where x > 0) over (partition by d order by id desc nulls first
               rows between 2 preceding and current row) s
             from t left join (select 1 as id) u using (id), t t2
             where exists (select 1 from t) and id in (1,2) and d not like 'a%' and x not between 1 and 2
             group by 1 having count(distinct x) > 1
             union all (select 1 intersect select 2) order by 1 desc limit 3 offset 1;",
        )
        .unwrap();
    }
}
