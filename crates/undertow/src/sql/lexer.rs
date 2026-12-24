//! SQL lexer. Produces tokens with byte spans; keywords stay identifiers and are matched by the parser.

use crate::error::{Error, Result, Span};

#[derive(Clone, Debug, PartialEq)]
pub enum Token {
    /// Unquoted identifier or keyword, lower-cased.
    Word(String),
    /// "Quoted" identifier, case preserved.
    Quoted(String),
    Number(String),
    String(String),
    /// Punctuation and operators.
    Sym(&'static str),
    Eof,
}

/// Longest symbols first so that `<=` wins over `<`.
const SYMBOLS: [&str; 22] = [
    "<>", "<=", ">=", "!=", "||", "//", "::", "(", ")", ",", ";", ".", "+", "-", "*", "/", "%", "=", "<", ">", "[", "]",
];

pub fn lex(sql: &str) -> Result<Vec<(Token, Span)>> {
    let bytes = sql.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    'next: while i < bytes.len() {
        let start = i;
        let c = bytes[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if sql[i..].starts_with("--") {
            i += sql[i..].find('\n').unwrap_or(sql.len() - i);
        } else if sql[i..].starts_with("/*") {
            let end = sql[i + 2..].find("*/").ok_or_else(|| {
                Error::syntax("Comment is never closed", Span::new(start, start + 2)).hint("Add `*/`.")
            })?;
            i += end + 4;
        } else if c.is_ascii_alphabetic() || c == b'_' || c >= 0x80 {
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] >= 0x80) {
                i += 1;
            }
            out.push((Token::Word(sql[start..i].to_lowercase()), Span::new(start, i)));
        } else if c.is_ascii_digit() || (c == b'.' && bytes.get(i + 1).is_some_and(u8::is_ascii_digit)) {
            let mut dot = false;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || (bytes[i] == b'.' && !dot)) {
                dot |= bytes[i] == b'.';
                i += 1;
            }
            if i < bytes.len() && (bytes[i].is_ascii_alphabetic() || bytes[i] == b'_') {
                return Err(Error::syntax("A number runs into a letter", Span::new(start, i + 1))
                    .hint("Names cannot start with a digit."));
            }
            out.push((Token::Number(sql[start..i].to_string()), Span::new(start, i)));
        } else if c == b'\'' || c == b'"' {
            let quote = c as char;
            let mut text = String::new();
            i += 1;
            loop {
                let Some(ch) = sql[i..].chars().next() else {
                    let what = if quote == '\'' { "Text" } else { "Name" };
                    return Err(Error::syntax(format!("{what} is never closed"), Span::new(start, start + 1))
                        .hint(format!("Add a closing {quote}.")));
                };
                i += ch.len_utf8();
                if ch == quote {
                    if bytes.get(i) == Some(&c) {
                        i += 1;
                    } else {
                        break;
                    }
                }
                text.push(ch);
            }
            let token = if quote == '\'' { Token::String(text) } else { Token::Quoted(text) };
            out.push((token, Span::new(start, i)));
        } else {
            for sym in SYMBOLS {
                if sql[i..].starts_with(sym) {
                    i += sym.len();
                    out.push((Token::Sym(sym), Span::new(start, i)));
                    continue 'next;
                }
            }
            return Err(Error::syntax(format!("Unexpected character `{}`", c as char), Span::new(i, i + 1)));
        }
    }
    out.push((Token::Eof, Span::new(sql.len(), sql.len())));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(sql: &str) -> Vec<Token> {
        lex(sql).unwrap().into_iter().map(|(t, _)| t).collect()
    }

    #[test]
    fn lexes_strings_numbers_and_operators() {
        assert_eq!(
            tokens("a<>1.5 -- x\n'it''s' \"Q\""),
            vec![
                Token::Word("a".into()),
                Token::Sym("<>"),
                Token::Number("1.5".into()),
                Token::String("it's".into()),
                Token::Quoted("Q".into()),
                Token::Eof
            ]
        );
    }

    #[test]
    fn reports_unclosed_text_at_its_start() {
        let err = lex("select 'abc").unwrap_err();
        assert_eq!(err.span, Some(Span::new(7, 8)));
    }

    #[test]
    fn umlauts_are_valid_in_names_and_text() {
        assert_eq!(tokens("größe 'Köln'")[..2], [Token::Word("größe".into()), Token::String("Köln".into())]);
    }
}
