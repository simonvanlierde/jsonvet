//! The tokens shared by formatting and editor requests.

use crate::Dialect;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Open,
    Close,
    Comma,
    Colon,
    Atom,
    Line,
    Block,
}

#[derive(Clone, Copy)]
pub(crate) struct Tok {
    pub(crate) kind: Kind,
    pub(crate) start: u32,
    pub(crate) end: u32,
    /// Line breaks in the white space before the token.
    pub(crate) nl: u32,
    pub(crate) unterminated: bool,
}

/// Splits valid text into tokens, one at a time. Strings, numbers, literals and bare keys are
/// all atoms. On text that is not valid it still ends, with tokens the parser ignores.
pub(crate) struct Lexer<'a> {
    pub(crate) text: &'a str,
    pub(crate) at: usize,
    pub(crate) dialect: Dialect,
}

impl Lexer<'_> {
    pub(crate) fn next(&mut self) -> Option<Tok> {
        let (text, dialect) = (self.text, self.dialect);
        let bytes = text.as_bytes();
        let mut i = self.at;
        let mut nl = 0;
        loop {
            let c = text.get(i..)?.chars().next()?;
            let start = i;
            let mut unterminated = false;
            let kind = match c {
                '\r' if bytes.get(i + 1) == Some(&b'\n') => {
                    i += 2;
                    nl += 1;
                    continue;
                }
                '\n' | '\r' => {
                    i += 1;
                    nl += 1;
                    continue;
                }
                '\u{2028}' | '\u{2029}' if dialect == Dialect::Json5 => {
                    i += c.len_utf8();
                    nl += 1;
                    continue;
                }
                c if c.is_whitespace() || c == '\u{feff}' => {
                    i += c.len_utf8();
                    continue;
                }
                '{' | '[' => {
                    i += 1;
                    Kind::Open
                }
                '}' | ']' => {
                    i += 1;
                    Kind::Close
                }
                ',' => {
                    i += 1;
                    Kind::Comma
                }
                ':' => {
                    i += 1;
                    Kind::Colon
                }
                '/' if bytes.get(i + 1) == Some(&b'/') => {
                    let line_end = |c: char| match c {
                        '\n' => true,
                        '\r' => dialect != Dialect::Jwcc,
                        '\u{2028}' | '\u{2029}' => dialect == Dialect::Json5,
                        _ => false,
                    };
                    i = text[i..].find(line_end).map_or(text.len(), |at| i + at);
                    Kind::Line
                }
                '/' if bytes.get(i + 1) == Some(&b'*') => {
                    i = text[i + 2..]
                        .find("*/")
                        .map_or(text.len(), |at| i + 2 + at + 2);
                    Kind::Block
                }
                '"' | '\'' => {
                    (i, unterminated) = quoted(text, start, bytes[i]);
                    Kind::Atom
                }
                _ => {
                    i += c.len_utf8();
                    // `matches!`, not `str::contains`: the closure runs per character of every
                    // atom, and the `contains` call is not inlined here.
                    let stop = |c: char| {
                        c.is_whitespace()
                            || matches!(
                                c,
                                '\u{feff}' | ',' | ':' | '[' | ']' | '{' | '}' | '"' | '\'' | '/'
                            )
                    };
                    i = text[i..].find(stop).map_or(text.len(), |at| i + at);
                    Kind::Atom
                }
            };
            self.at = i;
            let end = if kind == Kind::Line {
                start + text[start..i].trim_end().len()
            } else {
                i
            };
            return Some(Tok {
                kind,
                start: u32::try_from(start).unwrap_or(u32::MAX),
                end: u32::try_from(end).unwrap_or(u32::MAX),
                nl,
                unterminated,
            });
        }
    }
}
/// A quoted atom ends at its closing quote or at a raw line break or EOF.
fn quoted(text: &str, start: usize, quote: u8) -> (usize, bool) {
    let bytes = text.as_bytes();
    let mut i = start + 1;
    // Every byte searched for is ASCII, which never occurs inside a multi-byte character.
    while let Some(rest) = bytes.get(i..) {
        let found = memchr::memchr3(quote, b'\\', b'\n', rest).unwrap_or(rest.len());
        if let Some(cr) = memchr::memchr(b'\r', &rest[..found]) {
            return (i + cr, true);
        }
        i += found;
        match bytes.get(i) {
            None => break,
            Some(b'\\') => {
                i += if bytes[i + 1..].starts_with(b"\r\n") {
                    3
                } else {
                    2
                }
            }
            Some(b'\n') => return (i, true),
            Some(_) => return (i + 1, false),
        }
    }
    (text.len(), true)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{Dialect, Kind, Lexer, quoted};

    #[test]
    fn only_json5_counts_unicode_line_separators_as_line_breaks() {
        for (dialect, line_breaks) in [(Dialect::Jsonc, 0), (Dialect::Json5, 1)] {
            for text in ["\u{2028}0", "\u{2029}0"] {
                let mut lexer = Lexer {
                    text,
                    at: 0,
                    dialect,
                };
                let value = lexer.next().expect("value after the separator");
                assert_eq!(value.nl, line_breaks);
                assert_eq!(value.start, 3);
            }
        }
    }

    #[test]
    fn raw_line_break_ends_an_unclosed_quote() {
        for line_break in ["\r", "\n", "\r\n"] {
            let text = format!("\"x{line_break}0");
            let mut lexer = Lexer {
                text: &text,
                at: 0,
                dialect: Dialect::Jsonc,
            };
            let quote = lexer.next().expect("unclosed quote");
            assert!(quote.kind == Kind::Atom && quote.unterminated);
            assert_eq!((quote.start, quote.end), (0, 2));

            let value = lexer.next().expect("value on the next line");
            assert!(value.kind == Kind::Atom && !value.unterminated);
            assert_eq!(value.nl, 1);
            assert_eq!(&text[value.start as usize..value.end as usize], "0");
        }
    }

    proptest! {
        /// The byte scan ends each quoted atom where a walk over its characters does.
        #[test]
        fn quoted_atoms_end_where_a_character_walk_ends(
            body in prop::collection::vec(
                prop::sample::select(vec!["\"", "'", "\\", "\\\r\n", "\r", "\n", "é", "😀", "a"]),
                0..48,
            ),
        ) {
            let body = body.concat();
            for quote in ['"', '\''] {
                let text = format!("{quote}{body}");
                let mut chars = text[1..].char_indices();
                let mut walked = (text.len(), true);
                while let Some((at, ch)) = chars.next() {
                    match ch {
                        '\\' => {
                            if let Some((_, '\r')) = chars.next()
                                && chars.as_str().starts_with('\n')
                            {
                                chars.next();
                            }
                        }
                        '\r' | '\n' => {
                            walked = (1 + at, true);
                            break;
                        }
                        ch if ch == quote => {
                            walked = (at + 2, false);
                            break;
                        }
                        _ => {}
                    }
                }
                prop_assert_eq!(quoted(&text, 0, quote as u8), walked, "{:?}", text);
            }
        }
    }
}
