//! Row format: every value is self-delimiting and ordered by plain byte comparison.
//!
//! One format serves equality (hash index), order (MIN/MAX, top-k, windows) and storage. Integers take one tag byte
//! plus only the bytes they need, so small numbers cost two bytes. The integer scheme is the one FoundationDB's tuple
//! layer describes; text escapes 0x00 so that its terminator is unambiguous.
//!
//! Tags stay between 0x01 and 0x5F. 0xFF is therefore greater than any continuation of a key prefix, and the
//! bit-inverted form used for DESC (0xA0..=0xFE) never collides with the NULL markers of sort keys.

use std::borrow::Cow;

use crate::types::{Datum, Value};

const NULL: u8 = 0x01;
const FALSE: u8 = 0x02;
const TRUE: u8 = 0x03;
/// 0x20 + n: non-negative integer with n payload bytes. 0x1F - n: negative.
const INT: u8 = 0x20;
const DOUBLE: u8 = 0x40;
const TEXT: u8 = 0x50;

const SORT_NULLS_FIRST: u8 = 0x00;
const SORT_NULLS_LAST: u8 = 0xFF;

pub fn encode(value: &Datum, out: &mut Vec<u8>) {
    match value {
        Datum::Null => out.push(NULL),
        Datum::Bool(b) => out.push(if *b { TRUE } else { FALSE }),
        Datum::Int(v) => {
            let negative = *v < 0;
            let magnitude = if negative { !*v } else { *v } as u128;
            let n = (128 - magnitude.leading_zeros() as usize).div_ceil(8);
            out.push(if negative { INT - 1 - n as u8 } else { INT + n as u8 });
            out.extend_from_slice(&(*v as u128).to_be_bytes()[16 - n..]);
        }
        Datum::Double(d) => {
            // -0.0 = 0.0 and NaN = NaN in SQL, so both need one canonical form. NaN sorts above everything.
            let d = if *d == 0.0 { 0.0 } else { *d };
            let bits = if d.is_nan() { f64::NAN.to_bits() & !(1 << 63) } else { d.to_bits() };
            let ordered = if bits >> 63 == 1 { !bits } else { bits | 1 << 63 };
            out.push(DOUBLE);
            out.extend_from_slice(&ordered.to_be_bytes());
        }
        Datum::Text(t) => {
            out.push(TEXT);
            for &b in t.as_bytes() {
                out.push(b);
                if b == 0 {
                    out.push(0xFF);
                }
            }
            out.push(0);
        }
    }
}

/// Encoded length of the first value in `bytes`.
#[inline]
fn value_len(bytes: &[u8]) -> usize {
    match bytes[0] {
        NULL | FALSE | TRUE => 1,
        DOUBLE => 9,
        TEXT => text_end(bytes, 0),
        tag if tag >= INT => 1 + usize::from(tag - INT),
        tag => 1 + usize::from(INT - 1 - tag),
    }
}

/// Position after the terminator. `flip` is 0xFF for bit-inverted text.
fn text_end(bytes: &[u8], flip: u8) -> usize {
    let mut i = 1;
    loop {
        if bytes[i] == flip {
            if bytes.get(i + 1) != Some(&!flip) {
                return i + 1;
            }
            i += 1;
        }
        i += 1;
    }
}

pub fn decode(bytes: &[u8]) -> Datum<'_> {
    match bytes[0] {
        NULL => Datum::Null,
        FALSE => Datum::Bool(false),
        TRUE => Datum::Bool(true),
        DOUBLE => {
            let mut raw = [0; 8];
            raw.copy_from_slice(&bytes[1..9]);
            let ordered = u64::from_be_bytes(raw);
            Datum::Double(f64::from_bits(if ordered >> 63 == 1 { ordered & !(1 << 63) } else { !ordered }))
        }
        TEXT => {
            let body = &bytes[1..text_end(bytes, 0) - 1];
            if body.contains(&0) {
                let mut raw = Vec::with_capacity(body.len());
                let mut i = 0;
                while i < body.len() {
                    raw.push(body[i]);
                    i += if body[i] == 0 { 2 } else { 1 };
                }
                Datum::Text(Cow::Owned(String::from_utf8(raw).expect("rows hold valid UTF-8")))
            } else {
                Datum::Text(Cow::Borrowed(std::str::from_utf8(body).expect("rows hold valid UTF-8")))
            }
        }
        tag => {
            let negative = tag < INT;
            let n = value_len(bytes) - 1;
            let mut raw = if negative { [0xFF; 16] } else { [0; 16] };
            raw[16 - n..].copy_from_slice(&bytes[1..=n]);
            Datum::Int(i128::from_be_bytes(raw))
        }
    }
}

/// Appends a value so that byte order matches the ORDER BY direction.
pub fn encode_sort(encoded: &[u8], desc: bool, nulls_first: bool, out: &mut Vec<u8>) {
    if encoded[0] == NULL {
        out.push(if nulls_first { SORT_NULLS_FIRST } else { SORT_NULLS_LAST });
    } else if desc {
        out.extend(encoded.iter().map(|b| !b));
    } else {
        out.extend_from_slice(encoded);
    }
}

pub fn encode_row(values: &[Value]) -> Vec<u8> {
    let mut out = Vec::new();
    for v in values {
        encode(v, &mut out);
    }
    out
}

pub fn decode_row(bytes: &[u8]) -> Vec<Value> {
    let mut ends = Vec::new();
    let row = Row::split(bytes, &mut ends);
    (0..row.len()).map(|i| row.get(i).into_owned()).collect()
}

/// A row with its field boundaries. The boundaries live in a caller-owned buffer that is reused between rows.
#[derive(Clone, Copy)]
pub struct Row<'a, 's> {
    bytes: &'a [u8],
    ends: &'s [u32],
}

impl<'a, 's> Row<'a, 's> {
    pub fn split(bytes: &'a [u8], ends: &'s mut Vec<u32>) -> Self {
        ends.clear();
        let mut at = 0;
        while at < bytes.len() {
            at += value_len(&bytes[at..]);
            ends.push(at as u32);
        }
        Row { bytes, ends }
    }

    pub fn len(&self) -> usize {
        self.ends.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ends.is_empty()
    }

    #[inline]
    pub fn field(&self, i: usize) -> &'a [u8] {
        let start = if i == 0 { 0 } else { self.ends[i - 1] as usize };
        &self.bytes[start..self.ends[i] as usize]
    }

    pub fn get(&self, i: usize) -> Datum<'a> {
        decode(self.field(i))
    }

    pub fn is_null(&self, i: usize) -> bool {
        self.field(i)[0] == NULL
    }

    /// Bytes of the first `n` fields.
    pub fn prefix(&self, n: usize) -> &'a [u8] {
        &self.bytes[..if n == 0 { 0 } else { self.ends[n - 1] as usize }]
    }

    /// Bytes after the first `n` fields.
    pub fn rest(&self, n: usize) -> &'a [u8] {
        &self.bytes[if n == 0 { 0 } else { self.ends[n - 1] as usize }..]
    }

    pub fn bytes(&self) -> &'a [u8] {
        self.bytes
    }
}

pub fn encode_null(out: &mut Vec<u8>) {
    out.push(NULL);
}

pub fn is_null(field: &[u8]) -> bool {
    field[0] == NULL
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc(d: &Datum) -> Vec<u8> {
        let mut out = Vec::new();
        encode(d, &mut out);
        out
    }

    #[test]
    fn integers_round_trip_and_keep_order() {
        let mut values: Vec<i128> = vec![0, 1, -1, 255, 256, -255, -256, -257, i128::MAX, i128::MIN];
        for shift in 0..126 {
            for delta in -1..=1 {
                values.push((1i128 << shift) + delta);
                values.push(-(1i128 << shift) + delta);
            }
        }
        values.sort_unstable();
        values.dedup();
        for v in &values {
            assert_eq!(decode(&enc(&Datum::Int(*v))), Datum::Int(*v));
        }
        for pair in values.windows(2) {
            assert!(enc(&Datum::Int(pair[0])) < enc(&Datum::Int(pair[1])), "{pair:?}");
        }
        assert_eq!(enc(&Datum::Int(100)).len(), 2);
    }

    #[test]
    fn doubles_keep_order_and_have_one_zero() {
        let values = [f64::NEG_INFINITY, -1e300, -1.5, -1e-300, 0.0, 1e-300, 1.5, 1e300, f64::INFINITY, f64::NAN];
        for pair in values.windows(2) {
            assert!(enc(&Datum::Double(pair[0])) < enc(&Datum::Double(pair[1])), "{pair:?}");
        }
        assert_eq!(enc(&Datum::Double(-0.0)), enc(&Datum::Double(0.0)));
        assert_eq!(enc(&Datum::Double(-f64::NAN)), enc(&Datum::Double(f64::NAN)));
        assert_eq!(decode(&enc(&Datum::Double(-1.5))), Datum::Double(-1.5));
    }

    #[test]
    fn text_with_zero_bytes_stays_delimited_and_ordered() {
        let values = ["", "\0", "\0a", "a", "a\0", "a\0b", "aa", "b", "ü"];
        for v in values {
            assert_eq!(decode(&enc(&Datum::text(v))), Datum::text(v));
        }
        for pair in values.windows(2) {
            assert!(enc(&Datum::text(pair[0])) < enc(&Datum::text(pair[1])), "{pair:?}");
        }
        let row = encode_row(&[Value::Text("a\0".into()), Value::Int(-7), Value::Null, Value::Bool(true)]);
        assert_eq!(decode_row(&row), vec![Value::Text("a\0".into()), Value::Int(-7), Value::Null, Value::Bool(true)]);
    }

    #[test]
    fn descending_keys_reverse_order_and_place_nulls() {
        let key = |d: &Datum, desc, nulls_first| {
            let mut out = Vec::new();
            encode_sort(&enc(d), desc, nulls_first, &mut out);
            out.push(0x01);
            out
        };
        let (a, ab, null) = (Datum::text("a"), Datum::text("ab"), Datum::Null);
        assert!(key(&ab, true, false) < key(&a, true, false));
        assert!(key(&a, true, false) < key(&null, true, false));
        assert!(key(&null, true, true) < key(&ab, true, true));
        assert!(key(&a, false, false) < key(&null, false, false));
    }
}
