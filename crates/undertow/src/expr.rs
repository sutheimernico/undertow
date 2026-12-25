//! Bound expressions: typed, with columns resolved to positions, and their evaluation.

use std::cmp::Ordering;

use crate::codec::Row;
use crate::error::{Error, Result};
use crate::sql::ast::BinOp;
use crate::types::{self, Datum, Type, Value, overflow, pow10, rescale};

#[derive(Clone, Debug, PartialEq)]
pub struct Expr {
    pub kind: Kind,
    pub ty: Type,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Func {
    Abs,
    Upper,
    Lower,
    Length,
    Trim,
    Substr,
    Replace,
    StartsWith,
    Round,
    Year,
    Month,
    Day,
    Quarter,
    TruncYear,
    TruncQuarter,
    TruncMonth,
    Greatest,
    Least,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Column(usize),
    Literal(Value),
    Cast(Box<Expr>),
    Not(Box<Expr>),
    Neg(Box<Expr>),
    IsNull(Box<Expr>),
    /// Arithmetic, comparison and `||`. Both sides already share a representation.
    Binary(BinOp, Box<Expr>, Box<Expr>),
    /// Null-safe equality: `IS NOT DISTINCT FROM`.
    Same(Box<Expr>, Box<Expr>),
    And(Vec<Expr>),
    Or(Vec<Expr>),
    InList(Box<Expr>, Vec<Expr>),
    Like {
        expr: Box<Expr>,
        pattern: Box<Expr>,
        ignore_case: bool,
    },
    Case {
        whens: Vec<(Expr, Expr)>,
        otherwise: Box<Expr>,
    },
    Coalesce(Vec<Expr>),
    Call(Func, Vec<Expr>),
}

impl Expr {
    pub fn column(i: usize, ty: Type) -> Self {
        Expr { kind: Kind::Column(i), ty }
    }

    pub fn literal(value: Value, ty: Type) -> Self {
        Expr { kind: Kind::Literal(value), ty }
    }

    pub fn bool(kind: Kind) -> Self {
        Expr { kind, ty: Type::Bool }
    }

    pub fn is_true(&self) -> bool {
        self.kind == Kind::Literal(Value::Bool(true))
    }

    pub fn and(mut parts: Vec<Expr>) -> Self {
        match parts.len() {
            0 => Expr::literal(Value::Bool(true), Type::Bool),
            1 => parts.remove(0),
            _ => Expr::bool(Kind::And(parts)),
        }
    }

    pub fn cast(self, to: Type) -> Self {
        if self.ty == to
            || matches!((self.ty, to), (Type::Decimal { precision: p, scale: s }, Type::Decimal { precision, scale })
                if s == scale && p <= precision)
        {
            return Expr { ty: to, ..self };
        }
        Expr { kind: Kind::Cast(Box::new(self)), ty: to }
    }

    /// Splits nested ANDs into a flat list.
    pub fn conjuncts(self) -> Vec<Expr> {
        match self.kind {
            Kind::And(parts) => parts.into_iter().flat_map(Expr::conjuncts).collect(),
            _ if self.is_true() => vec![],
            _ => vec![self],
        }
    }

    pub fn children(&self) -> Vec<&Expr> {
        match &self.kind {
            Kind::Column(_) | Kind::Literal(_) => vec![],
            Kind::Cast(e) | Kind::Not(e) | Kind::Neg(e) | Kind::IsNull(e) => vec![e],
            Kind::Binary(_, a, b) | Kind::Same(a, b) => vec![a, b],
            Kind::And(v) | Kind::Or(v) | Kind::Coalesce(v) | Kind::Call(_, v) => v.iter().collect(),
            Kind::InList(e, v) => std::iter::once(&**e).chain(v).collect(),
            Kind::Like { expr, pattern, .. } => vec![expr, pattern],
            Kind::Case { whens, otherwise } => {
                whens.iter().flat_map(|(a, b)| [a, b]).chain(std::iter::once(&**otherwise)).collect()
            }
        }
    }

    fn children_mut(&mut self) -> Vec<&mut Expr> {
        match &mut self.kind {
            Kind::Column(_) | Kind::Literal(_) => vec![],
            Kind::Cast(e) | Kind::Not(e) | Kind::Neg(e) | Kind::IsNull(e) => vec![e],
            Kind::Binary(_, a, b) | Kind::Same(a, b) => vec![a, b],
            Kind::And(v) | Kind::Or(v) | Kind::Coalesce(v) | Kind::Call(_, v) => v.iter_mut().collect(),
            Kind::InList(e, v) => std::iter::once(&mut **e).chain(v).collect(),
            Kind::Like { expr, pattern, .. } => vec![expr, pattern],
            Kind::Case { whens, otherwise } => {
                whens.iter_mut().flat_map(|(a, b)| [a, b]).chain(std::iter::once(&mut **otherwise)).collect()
            }
        }
    }

    /// Bottom-up rewrite.
    pub fn transform(mut self, f: &mut impl FnMut(Expr) -> Expr) -> Expr {
        for child in self.children_mut() {
            let taken = std::mem::replace(child, Expr::literal(Value::Null, Type::Unknown));
            *child = taken.transform(f);
        }
        f(self)
    }

    /// Replaces every column reference.
    pub fn map_columns(self, f: &mut impl FnMut(usize, Type) -> Expr) -> Expr {
        self.transform(&mut |e| if let Kind::Column(i) = e.kind { f(i, e.ty) } else { e })
    }

    pub fn shift(self, by: isize) -> Expr {
        self.map_columns(&mut |i, ty| Expr::column(i.checked_add_signed(by).expect("column shift stays in range"), ty))
    }

    pub fn columns(&self, out: &mut Vec<usize>) {
        if let Kind::Column(i) = self.kind {
            out.push(i);
        }
        for child in self.children() {
            child.columns(out);
        }
    }

    pub fn as_column(&self) -> Option<usize> {
        if let Kind::Column(i) = self.kind { Some(i) } else { None }
    }

    /// Whether evaluation can fail on ordinary data (text that does not parse, a number too big for its new type). Such expressions must not be moved
    /// below a filter or join that might have removed the offending row. Overflow past 38 digits is not counted.
    pub fn can_fail(&self) -> bool {
        let narrows = |from: Type| match (from, self.ty) {
            (Type::Text, _) => true,
            (Type::Decimal { .. } | Type::Double, Type::Int) => true,
            (Type::Double | Type::Int, Type::Decimal { precision, .. }) => precision < 38,
            (Type::Decimal { precision: p, .. }, Type::Decimal { precision, .. }) => precision < p,
            _ => false,
        };
        matches!(&self.kind, Kind::Cast(e) if narrows(e.ty)) || self.children().into_iter().any(Expr::can_fail)
    }

    pub fn eval<'a>(&'a self, row: Row<'a, '_>) -> Result<Datum<'a>> {
        Ok(match &self.kind {
            Kind::Column(i) => row.get(*i),
            Kind::Literal(Datum::Text(t)) => Datum::text(t),
            Kind::Literal(v) => v.clone(),
            Kind::Cast(e) => cast(e.eval(row)?, e.ty, self.ty)?,
            Kind::Not(e) => match e.eval(row)? {
                Datum::Bool(b) => Datum::Bool(!b),
                _ => Datum::Null,
            },
            Kind::Neg(e) => match e.eval(row)? {
                Datum::Int(i) => Datum::Int(i.checked_neg().ok_or_else(overflow)?),
                Datum::Double(d) => Datum::Double(-d),
                _ => Datum::Null,
            },
            Kind::IsNull(e) => Datum::Bool(e.eval(row)?.is_null()),
            Kind::Binary(op, a, b) => {
                let (a, b) = (a.eval(row)?, b.eval(row)?);
                match if a.is_null() || b.is_null() { Datum::Null } else { binary(*op, a, b)? } {
                    Datum::Int(days) if self.ty == Type::Date => Datum::Int(types::check_date(days)?),
                    value => value,
                }
            }
            Kind::Same(a, b) => {
                let (a, b) = (a.eval(row)?, b.eval(row)?);
                Datum::Bool(match (a.is_null(), b.is_null()) {
                    (false, false) => compare(&a, &b) == Ordering::Equal,
                    (a_null, b_null) => a_null == b_null,
                })
            }
            Kind::And(parts) => connective(parts, row, false)?,
            Kind::Or(parts) => connective(parts, row, true)?,
            Kind::InList(e, list) => {
                let value = e.eval(row)?;
                if value.is_null() {
                    return Ok(Datum::Null);
                }
                let mut unknown = false;
                for item in list {
                    let item = item.eval(row)?;
                    if item.is_null() {
                        unknown = true;
                    } else if compare(&value, &item) == Ordering::Equal {
                        return Ok(Datum::Bool(true));
                    }
                }
                if unknown { Datum::Null } else { Datum::Bool(false) }
            }
            Kind::Like { expr, pattern, ignore_case } => match (expr.eval(row)?, pattern.eval(row)?) {
                (Datum::Text(t), Datum::Text(p)) if *ignore_case => {
                    Datum::Bool(like(&t.to_lowercase(), &p.to_lowercase()))
                }
                (Datum::Text(t), Datum::Text(p)) => Datum::Bool(like(&t, &p)),
                _ => Datum::Null,
            },
            Kind::Case { whens, otherwise } => {
                for (when, then) in whens {
                    if when.eval(row)? == Datum::Bool(true) {
                        return then.eval(row);
                    }
                }
                otherwise.eval(row)?
            }
            Kind::Coalesce(list) => {
                for e in list {
                    let value = e.eval(row)?;
                    if !value.is_null() {
                        return Ok(value);
                    }
                }
                Datum::Null
            }
            Kind::Call(f, args) => call(*f, args, row, self.ty)?,
        })
    }

    pub fn eval_true(&self, row: Row) -> Result<bool> {
        Ok(self.eval(row)? == Datum::Bool(true))
    }
}

/// Three-valued AND (`stop` = false) and OR (`stop` = true).
fn connective<'a>(parts: &'a [Expr], row: Row<'a, '_>, stop: bool) -> Result<Datum<'a>> {
    let mut unknown = false;
    for part in parts {
        match part.eval(row)? {
            Datum::Bool(b) if b == stop => return Ok(Datum::Bool(stop)),
            Datum::Bool(_) => {}
            _ => unknown = true,
        }
    }
    Ok(if unknown { Datum::Null } else { Datum::Bool(!stop) })
}

/// Total order on two non-null values of the same representation. NaN is greatest and equal to itself.
pub fn compare(a: &Datum, b: &Datum) -> Ordering {
    match (a, b) {
        (Datum::Int(a), Datum::Int(b)) => a.cmp(b),
        (Datum::Text(a), Datum::Text(b)) => a.as_bytes().cmp(b.as_bytes()),
        (Datum::Bool(a), Datum::Bool(b)) => a.cmp(b),
        (Datum::Double(a), Datum::Double(b)) => a.partial_cmp(b).unwrap_or_else(|| a.is_nan().cmp(&b.is_nan())),
        _ => unreachable!("the binder casts both sides to one type"),
    }
}

fn binary<'a>(op: BinOp, a: Datum<'a>, b: Datum<'a>) -> Result<Datum<'a>> {
    use BinOp::*;
    Ok(match op {
        Eq | Ne | Lt | Le | Gt | Ge => {
            let ordering = compare(&a, &b);
            Datum::Bool(match op {
                Eq => ordering.is_eq(),
                Ne => ordering.is_ne(),
                Lt => ordering.is_lt(),
                Le => ordering.is_le(),
                Gt => ordering.is_gt(),
                _ => ordering.is_ge(),
            })
        }
        _ => match (a, b) {
            (Datum::Int(a), Datum::Int(b)) => {
                if matches!(op, IntDiv | Mod) && b == 0 {
                    return Ok(Datum::Null);
                }
                let result = match op {
                    Add => a.checked_add(b),
                    Sub => a.checked_sub(b),
                    Mul => a.checked_mul(b),
                    IntDiv => a.checked_div(b),
                    _ => a.checked_rem(b),
                };
                Datum::Int(result.ok_or_else(overflow)?)
            }
            (Datum::Double(a), Datum::Double(b)) => match op {
                // Division by zero is NULL: a dashboard cell should stay empty, not read "inf".
                Div | Mod | IntDiv if b == 0.0 => Datum::Null,
                Add => Datum::Double(a + b),
                Sub => Datum::Double(a - b),
                Mul => Datum::Double(a * b),
                Div => Datum::Double(a / b),
                IntDiv => Datum::Double((a / b).trunc()),
                _ => Datum::Double(a % b),
            },
            (Datum::Text(a), Datum::Text(b)) => Datum::Text((a.into_owned() + &b).into()),
            _ => unreachable!("the binder rejects mixed operands"),
        },
    })
}

pub fn to_double(v: i128, scale: u8) -> f64 {
    if scale == 0 { v as f64 } else { v as f64 / pow10(scale) as f64 }
}

fn double_to_int(d: f64, scale: u8) -> Result<i128> {
    let scaled = (d * pow10(scale) as f64).round();
    // f64 -> i128 saturates, so the bound check has to come first.
    if scaled.is_finite() && scaled.abs() < 1e38 { Ok(scaled as i128) } else { Err(overflow()) }
}

pub fn cast<'a>(value: Datum<'a>, from: Type, to: Type) -> Result<Datum<'a>> {
    let out = convert(value, from, to)?;
    let fits = match (&out, to) {
        (Datum::Int(v), Type::Int) => i64::try_from(*v).is_ok(),
        (Datum::Int(v), Type::Decimal { precision, .. }) => precision >= 38 || v.abs() < pow10(precision),
        _ => true,
    };
    if fits { Ok(out) } else { Err(Error::runtime(format!("{} does not fit {}", out.display(to), to.name()))) }
}

fn convert<'a>(value: Datum<'a>, from: Type, to: Type) -> Result<Datum<'a>> {
    use Type::*;
    let bad = |v: &str| Error::runtime(format!("`{v}` is not a valid {}", to.name()));
    Ok(match (value, to) {
        (Datum::Null, _) => Datum::Null,
        (Datum::Text(t), Text) => Datum::Text(t),
        (v, Text) => Datum::Text(v.display(from).into()),
        (Datum::Text(t), Int) => Datum::Int(types::parse_decimal(&t, 0).ok_or_else(|| bad(&t))?),
        (Datum::Text(t), Decimal { scale, .. }) => Datum::Int(types::parse_decimal(&t, scale).ok_or_else(|| bad(&t))?),
        (Datum::Text(t), Double) => Datum::Double(t.trim().parse().map_err(|_| bad(&t))?),
        (Datum::Text(t), Date) => Datum::Int(types::parse_date(&t).ok_or_else(|| bad(&t))?),
        (Datum::Text(t), Bool) => match t.trim().to_lowercase().as_str() {
            "true" | "t" | "1" => Datum::Bool(true),
            "false" | "f" | "0" => Datum::Bool(false),
            _ => return Err(bad(&t)),
        },
        (Datum::Int(v), Int | Decimal { .. } | Date) => Datum::Int(rescale(v, from.scale(), to.scale())?),
        (Datum::Int(v), Double) => Datum::Double(to_double(v, from.scale())),
        (Datum::Int(v), Bool) => Datum::Bool(v != 0),
        (Datum::Double(d), Int | Decimal { .. }) => Datum::Int(double_to_int(d, to.scale())?),
        (Datum::Bool(b), Int | Decimal { .. }) => Datum::Int(i128::from(b) * pow10(to.scale())),
        (v, _) => v,
    })
}

/// LIKE with `%` and `_`, by backtracking to the last `%` only: linear in practice, quadratic at worst.
fn like(text: &str, pattern: &str) -> bool {
    let (t, p): (Vec<char>, Vec<char>) = (text.chars().collect(), pattern.chars().collect());
    let (mut i, mut j) = (0, 0);
    let mut retry: Option<(usize, usize)> = None;
    while i < t.len() {
        if j < p.len() && p[j] == '%' {
            retry = Some((i, j + 1));
            j += 1;
        } else if j < p.len() && (p[j] == '_' || p[j] == t[i]) {
            i += 1;
            j += 1;
        } else if let Some((ti, pj)) = retry {
            retry = Some((ti + 1, pj));
            (i, j) = (ti + 1, pj);
        } else {
            return false;
        }
    }
    p[j..].iter().all(|c| *c == '%')
}

fn call<'a>(f: Func, args: &'a [Expr], row: Row<'a, '_>, ty: Type) -> Result<Datum<'a>> {
    let mut values = Vec::with_capacity(args.len());
    for arg in args {
        values.push(arg.eval(row)?);
    }
    if matches!(f, Func::Greatest | Func::Least) {
        let present = values.into_iter().filter(|v| !v.is_null());
        let best = if f == Func::Greatest { present.max_by(compare) } else { present.min_by(compare) };
        return Ok(best.unwrap_or(Datum::Null));
    }
    if values.iter().any(Datum::is_null) {
        return Ok(Datum::Null);
    }
    let trunc = |days: i128, months: u32| {
        let (y, m, _) = types::date_parts(days);
        Datum::Int(i128::from(types::days_from_civil(y, (m - 1) / months * months + 1, 1)))
    };
    let mut values = values.into_iter();
    let mut next = || values.next().unwrap_or(Datum::Null);
    Ok(match (f, next()) {
        (Func::Abs, Datum::Int(i)) => Datum::Int(i.checked_abs().ok_or_else(overflow)?),
        (Func::Abs, Datum::Double(d)) => Datum::Double(d.abs()),
        (Func::Upper, Datum::Text(t)) => Datum::Text(t.to_uppercase().into()),
        (Func::Lower, Datum::Text(t)) => Datum::Text(t.to_lowercase().into()),
        (Func::Length, Datum::Text(t)) => Datum::Int(t.chars().count() as i128),
        (Func::Trim, Datum::Text(t)) => Datum::Text(t.trim_matches(' ').to_string().into()),
        (Func::Replace, Datum::Text(t)) => match (next(), next()) {
            (Datum::Text(from), Datum::Text(to)) if !from.is_empty() => Datum::Text(t.replace(&*from, &to).into()),
            _ => Datum::Text(t),
        },
        (Func::StartsWith, Datum::Text(t)) => match next() {
            Datum::Text(prefix) => Datum::Bool(t.starts_with(&*prefix)),
            _ => Datum::Null,
        },
        (Func::Substr, Datum::Text(t)) => {
            let Datum::Int(start) = next() else { return Ok(Datum::Null) };
            let len = if let Datum::Int(n) = next() { n.max(0) } else { i128::MAX };
            // A negative start counts from the end.
            let start = if start < 0 { start + t.chars().count() as i128 + 1 } else { start };
            // Positions are 1-based; a start before the text still consumes length, as in the standard.
            let end = start.saturating_add(len);
            let kept = t.chars().zip(1i128..).filter(|(_, i)| *i >= start && *i < end).map(|(c, _)| c);
            Datum::Text(kept.collect::<String>().into())
        }
        (Func::Round, Datum::Int(v)) => Datum::Int(rescale(v, args[0].ty.scale(), ty.scale())?),
        (Func::Round, Datum::Double(d)) => {
            let digits = if let Datum::Int(n) = next() { n.clamp(0, 15) as i32 } else { 0 };
            let unit = 10f64.powi(digits);
            Datum::Double((d * unit).round() / unit)
        }
        (Func::Year, Datum::Int(d)) => Datum::Int(i128::from(types::date_parts(d).0)),
        (Func::Month, Datum::Int(d)) => Datum::Int(i128::from(types::date_parts(d).1)),
        (Func::Day, Datum::Int(d)) => Datum::Int(i128::from(types::date_parts(d).2)),
        (Func::Quarter, Datum::Int(d)) => Datum::Int(i128::from((types::date_parts(d).1 - 1) / 3 + 1)),
        (Func::TruncYear, Datum::Int(d)) => trunc(d, 12),
        (Func::TruncQuarter, Datum::Int(d)) => trunc(d, 3),
        (Func::TruncMonth, Datum::Int(d)) => trunc(d, 1),
        _ => unreachable!("the binder checks argument types"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn like_patterns() {
        for (text, pattern, hit) in [
            ("abc", "a%", true),
            ("abc", "%c", true),
            ("abc", "a_c", true),
            ("abc", "a_", false),
            ("", "%", true),
            ("aXbXc", "%X%c", true),
            ("aab", "%ab", true),
            ("ü", "_", true),
        ] {
            assert_eq!(like(text, pattern), hit, "{text} LIKE {pattern}");
        }
    }

    #[test]
    fn and_or_follow_three_valued_logic() {
        let lit = |v: Value| Expr::literal(v, Type::Bool);
        let (t, f, n) = (lit(Value::Bool(true)), lit(Value::Bool(false)), lit(Value::Null));
        let mut ends = Vec::new();
        let row = Row::split(&[], &mut ends);
        let and = |a: &Expr, b: &Expr| Expr::bool(Kind::And(vec![a.clone(), b.clone()]));
        let or = |a: &Expr, b: &Expr| Expr::bool(Kind::Or(vec![a.clone(), b.clone()]));
        assert_eq!(and(&n, &f).eval(row).unwrap(), Datum::Bool(false));
        assert_eq!(and(&n, &t).eval(row).unwrap(), Datum::Null);
        assert_eq!(or(&n, &t).eval(row).unwrap(), Datum::Bool(true));
        assert_eq!(or(&n, &f).eval(row).unwrap(), Datum::Null);
    }
}
