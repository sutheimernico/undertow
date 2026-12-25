//! SQL types, runtime values and their text form.

use std::borrow::Cow;
use std::fmt::Write;

use crate::error::{Error, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Type {
    /// Type of a bare NULL until context decides.
    Unknown,
    Bool,
    Int,
    Decimal {
        precision: u8,
        scale: u8,
    },
    Double,
    Text,
    Date,
}

impl Type {
    pub fn name(self) -> String {
        match self {
            Type::Unknown => "NULL".into(),
            Type::Bool => "BOOLEAN".into(),
            Type::Int => "INT".into(),
            Type::Decimal { precision, scale } => format!("DECIMAL({precision},{scale})"),
            Type::Double => "DOUBLE".into(),
            Type::Text => "TEXT".into(),
            Type::Date => "DATE".into(),
        }
    }

    pub fn is_numeric(self) -> bool {
        matches!(self, Type::Int | Type::Decimal { .. } | Type::Double)
    }

    /// Digits after the decimal point; 0 for everything that is not DECIMAL.
    pub fn scale(self) -> u8 {
        if let Type::Decimal { scale, .. } = self { scale } else { 0 }
    }

    /// The type both sides are cast to before comparing, joining or merging columns.
    pub fn common(self, other: Type) -> Option<Type> {
        use Type::*;
        Some(match (self, other) {
            (a, b) if a == b => a,
            (Unknown, t) | (t, Unknown) => t,
            (Double, t) | (t, Double) if t.is_numeric() => Double,
            (Int | Decimal { .. }, Int | Decimal { .. }) => {
                Decimal { precision: 38, scale: self.scale().max(other.scale()) }
            }
            _ => return None,
        })
    }
}

/// A runtime value. INT, DECIMAL (scaled mantissa) and DATE (days since 1970-01-01) share the exact integer form;
/// the static type tells them apart.
#[derive(Clone, Debug, PartialEq)]
pub enum Datum<'a> {
    Null,
    Bool(bool),
    Int(i128),
    Double(f64),
    Text(Cow<'a, str>),
}

pub type Value = Datum<'static>;

impl<'a> Datum<'a> {
    pub fn text(s: &'a str) -> Self {
        Datum::Text(Cow::Borrowed(s))
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Datum::Null)
    }

    pub fn into_owned(self) -> Value {
        match self {
            Datum::Null => Datum::Null,
            Datum::Bool(b) => Datum::Bool(b),
            Datum::Int(i) => Datum::Int(i),
            Datum::Double(d) => Datum::Double(d),
            Datum::Text(t) => Datum::Text(Cow::Owned(t.into_owned())),
        }
    }

    pub fn display(&self, ty: Type) -> String {
        match self {
            Datum::Null => "NULL".into(),
            Datum::Bool(b) => b.to_string(),
            Datum::Int(i) => match ty {
                Type::Decimal { scale, .. } => format_decimal(*i, scale),
                Type::Date => format_date(*i),
                _ => i.to_string(),
            },
            Datum::Double(d) => format_double(*d),
            Datum::Text(t) => t.to_string(),
        }
    }
}

pub fn pow10(n: u8) -> i128 {
    10i128.pow(u32::from(n))
}

pub fn format_decimal(v: i128, scale: u8) -> String {
    if scale == 0 {
        return v.to_string();
    }
    let unit = pow10(scale).unsigned_abs();
    let sign = if v < 0 { "-" } else { "" };
    let abs = v.unsigned_abs();
    format!("{sign}{}.{:0width$}", abs / unit, abs % unit, width = usize::from(scale))
}

fn format_double(d: f64) -> String {
    if d.is_finite() && d.fract() == 0.0 && d.abs() < 1e15 { format!("{d:.1}") } else { format!("{d}") }
}

/// Parses `[-]digits[.digits]` to a mantissa at `scale`, rounding half away from zero.
pub fn parse_decimal(s: &str, scale: u8) -> Option<i128> {
    let s = s.trim();
    let (negative, digits) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let (whole, frac) = digits.split_once('.').unwrap_or((digits, ""));
    if (whole.is_empty() && frac.is_empty()) || !whole.bytes().chain(frac.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let keep = frac.len().min(usize::from(scale));
    let mut value: i128 = 0;
    for b in whole.bytes().chain(frac.bytes().take(keep)) {
        value = value.checked_mul(10)?.checked_add(i128::from(b - b'0'))?;
    }
    value = value.checked_mul(pow10(scale - keep as u8))?;
    if frac.as_bytes().get(keep).is_some_and(|b| *b >= b'5') {
        value = value.checked_add(1)?;
    }
    Some(if negative { -value } else { value })
}

/// Changes the scale of a mantissa, rounding half away from zero.
pub fn rescale(v: i128, from: u8, to: u8) -> Result<i128> {
    if to >= from {
        return v.checked_mul(pow10(to - from)).ok_or_else(overflow);
    }
    let unit = pow10(from - to);
    let (quotient, rest) = (v / unit, v % unit);
    // Not `rest * 2 >= unit`: at scale 38 that overflows.
    Ok(if rest.abs() >= unit - rest.abs() { quotient + v.signum() } else { quotient })
}

/// Days since 1970 that the calendar functions can show: years -9999 to 9999.
pub fn check_date(days: i128) -> Result<i128> {
    if (FIRST_DAY..=LAST_DAY).contains(&days) {
        Ok(days)
    } else {
        Err(Error::runtime("A date is outside the years -9999 to 9999"))
    }
}

const FIRST_DAY: i128 = -4_371_587;
const LAST_DAY: i128 = 2_932_896;

/// A sum that cannot overflow on the way: whether a statement succeeds must not depend on the order of the rows.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Wide {
    high: i64,
    low: u128,
}

impl Wide {
    pub fn from_words([a, b, c]: [u64; 3]) -> Self {
        Wide { high: c as i64, low: u128::from(b) << 64 | u128::from(a) }
    }

    pub fn words(self) -> [u64; 3] {
        [self.low as u64, (self.low >> 64) as u64, self.high as u64]
    }

    #[must_use]
    pub fn plus(self, other: Wide) -> Wide {
        let (low, carry) = self.low.overflowing_add(other.low);
        Wide { high: self.high.wrapping_add(other.high).wrapping_add(i64::from(carry)), low }
    }

    /// `v * w` in full.
    pub fn product(v: i128, w: i64) -> Wide {
        let (magnitude, times) = (v.unsigned_abs(), u128::from(w.unsigned_abs()));
        let below = (magnitude & u128::from(u64::MAX)) * times;
        let above = (magnitude >> 64) * times;
        let sum = Wide { high: 0, low: below }.plus(Wide { high: (above >> 64) as i64, low: above << 64 });
        if (v < 0) == (w < 0) { sum } else { Wide { high: !sum.high, low: !sum.low }.plus(Wide { high: 0, low: 1 }) }
    }

    pub fn exact(self) -> Result<i128> {
        let value = self.low as i128;
        if self.high == (value >> 127) as i64 { Ok(value) } else { Err(overflow()) }
    }

    pub fn to_double(self) -> f64 {
        self.exact().map_or_else(|_| self.high as f64 * 2f64.powi(128) + self.low as f64, |v| v as f64)
    }
}

pub fn overflow() -> Error {
    Error::runtime("A number has more than 38 digits")
}

// Civil calendar conversion after Howard Hinnant, "chrono-Compatible Low-Level Date Algorithms".

pub fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = i64::from((month + 9) % 12);
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

/// Dates outside years -9999..=9999 do not come from the calendar functions; clamp so formatting never overflows.
fn civil(days: i128) -> (i64, u32, u32) {
    civil_from_days(days.clamp(FIRST_DAY, LAST_DAY) as i64)
}

pub fn date_parts(days: i128) -> (i64, u32, u32) {
    civil(days)
}

pub fn format_date(days: i128) -> String {
    let (y, m, d) = civil(days);
    let mut out = String::with_capacity(10);
    let _ = write!(out, "{y:04}-{m:02}-{d:02}");
    out
}

pub fn parse_date(s: &str) -> Option<i128> {
    let mut parts = s.trim().splitn(3, '-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: u32 = parts.next()?.parse().ok()?;
    let day: u32 = parts.next()?.parse().ok()?;
    if !(0..=9999).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let days = days_from_civil(year, month, day);
    (civil_from_days(days) == (year, month, day)).then_some(i128::from(days))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_round_trip_and_reject_impossible_days() {
        for days in (-800_000..800_000).step_by(37) {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
        assert_eq!(parse_date("1970-01-01"), Some(0));
        assert_eq!(parse_date("2024-02-29").map(format_date).as_deref(), Some("2024-02-29"));
        assert_eq!(parse_date("2023-02-29"), None);
    }

    #[test]
    fn decimals_parse_round_and_print() {
        assert_eq!(parse_decimal("-1.005", 2), Some(-101));
        assert_eq!(parse_decimal("12", 2), Some(1200));
        assert_eq!(parse_decimal("1.2.3", 2), None);
        assert_eq!(format_decimal(-5, 2), "-0.05");
        assert_eq!(rescale(-250, 2, 0).unwrap(), -3);
        assert_eq!(rescale(249, 2, 0).unwrap(), 2);
    }
}

#[cfg(test)]
mod wide_tests {
    use super::*;

    #[test]
    fn wide_sums_are_exact_beyond_128_bits() {
        let big = i128::MAX;
        for (v, w) in [(big, 1), (-big, 3), (i128::MIN, -5), (7, -9), (0, -1), (-1, 1 << 40), (big, i64::MIN / 2)] {
            let twice = Wide::product(v, w).plus(Wide::product(v, w));
            // Taking everything back leaves exactly zero, whatever happened in between.
            assert_eq!(twice.plus(Wide::product(v, -(w + 1))).plus(Wide::product(v, -(w - 1))), Wide::default());
            assert_eq!(Wide::from_words(twice.words()), twice);
        }
        assert_eq!(Wide::product(-12, 5).exact().unwrap(), -60);
        assert!(Wide::product(big, 2).exact().is_err());
        assert_eq!(Wide::product(big, 2).plus(Wide::product(big, -1)).exact().unwrap(), big);
        assert!((Wide::product(-big, 4).to_double() / (-4.0 * big as f64) - 1.0).abs() < 1e-12);
    }
}
