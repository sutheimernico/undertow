//! Minimal JSON writer: the replies are small and flat, and the core stays free of dependencies.

use std::fmt::Write;

#[derive(Default)]
pub struct Json {
    out: String,
    /// Whether the next value or key needs a comma before it.
    comma: bool,
}

impl Json {
    fn separate(&mut self) {
        if self.comma {
            self.out.push(',');
        }
        self.comma = true;
    }

    fn block(&mut self, open: char, close: char, body: impl FnOnce(&mut Self)) {
        self.separate();
        self.out.push(open);
        self.comma = false;
        body(self);
        self.out.push(close);
        self.comma = true;
    }

    pub fn object(&mut self, body: impl FnOnce(&mut Self)) {
        self.block('{', '}', body);
    }

    pub fn array<T>(&mut self, items: impl IntoIterator<Item = T>, mut each: impl FnMut(&mut Self, T)) {
        self.block('[', ']', |j| items.into_iter().for_each(|item| each(j, item)));
    }

    /// Writes a key; the next value belongs to it.
    pub fn key(&mut self, key: &str) -> &mut Self {
        self.string(key);
        self.out.push(':');
        self.comma = false;
        self
    }

    pub fn string(&mut self, s: &str) {
        self.separate();
        self.out.push('"');
        for c in s.chars() {
            match c {
                '"' => self.out.push_str("\\\""),
                '\\' => self.out.push_str("\\\\"),
                c if (c as u32) < 0x20 => {
                    let _ = write!(self.out, "\\u{:04x}", c as u32);
                }
                c => self.out.push(c),
            }
        }
        self.out.push('"');
    }

    pub fn number(&mut self, n: impl std::fmt::Display) {
        self.separate();
        let _ = write!(self.out, "{n}");
    }

    pub fn bool(&mut self, b: bool) {
        self.number(b);
    }

    pub fn null(&mut self) {
        self.number("null");
    }

    pub fn finish(self) -> String {
        self.out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_nested_values_with_escapes() {
        let mut j = Json::default();
        j.object(|j| {
            j.key("a").array([1, 2], |j, n| j.number(n));
            j.key("b\"").string("x\n\\ü");
            j.key("c").object(|j| j.key("d").null());
        });
        assert_eq!(j.finish(), r#"{"a":[1,2],"b\"":"x\u000a\\ü","c":{"d":null}}"#);
    }
}
