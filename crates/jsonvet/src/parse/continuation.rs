//! Syntax-only continuation on the original input. The first pass owns every other finding.

use super::{Container, Frame, Parser, Resume, State, is_json5_space, line_comment_end};
use crate::problem::{Detail, SyntaxKind};
use crate::{Config, Dialect, Problem, recover};

const WORK_BYTES: usize = 64 * 1024;

#[cold]
pub(super) fn append<'a>(
    text: &'a str,
    config: &Config,
    mut at: Resume,
    stack: Vec<Frame<'a>>,
    depth: usize,
    first: Problem,
    problems: &mut Vec<Problem>,
) {
    let start = at.token_start.unwrap_or(first.offset()).max(first.offset());
    // Keep real EOF semantics. Do not feed the grammar an artificially truncated token.
    if text.len() - start > WORK_BYTES {
        return;
    }
    let mut parser = Parser::<false>::new(text, start, &recover::syntax_only(config), None, None);
    parser.stack = stack;
    parser.depth = depth;
    let mut recovery = Recovery {
        parser,
        work: WORK_BYTES,
    };
    let mut failure = first;
    let mut last = failure.offset();
    let mut left = config.max_syntax_errors - 1;
    loop {
        let Some((mut state, empty_member)) = recovery.resume(at, &failure) else {
            return;
        };
        let consumed =
            !empty_member && recovery.parser.pos > at.token_start.unwrap_or(failure.offset());
        let mut value_end = if at.token_start.is_some() {
            recovery.parser.pos
        } else {
            at.value_end
        };
        // A repair is not evidence that the next error is independent. A real grammar step is,
        // and so is the real closer a dropped trailing comma leaves behind.
        let mut advanced = consumed
            && matches!(&failure.detail, Detail::Syntax(error)
                if matches!(error.kind, SyntaxKind::TrailingComma { .. }));
        // After a virtual comma in an object, the next token is only a guessed key (often a bare
        // word in JSON5) until a real `:` follows it. Without one, it was junk after the value.
        let mut guessed_key = at.state == State::AfterValue && state == State::ObjectNext;
        let guess_from = at.value_end;
        loop {
            let parser = &mut recovery.parser;
            let (step, token_start) = match parser.trivia() {
                Ok(()) => {
                    let token = parser.pos;
                    (parser.document_step(state, value_end), Some(token))
                }
                Err(failure) => (Err(failure), None),
            };
            match step {
                Ok(None) => return,
                Ok(Some(next)) => {
                    // A separator immediately after a virtual empty slot does not confirm
                    // that the slot existed. For example, don't call the comma in [,] trailing.
                    let separator = matches!(
                        (state, next),
                        (State::AfterValue, State::ArrayNext | State::ObjectNext)
                            | (State::Colon, State::Value)
                    );
                    if guessed_key {
                        advanced |= state == State::Colon;
                        guessed_key = state == State::ObjectNext;
                    } else {
                        advanced |= consumed || !separator;
                    }
                    state = next;
                    value_end = recovery.parser.pos;
                }
                Err(fail) => {
                    failure = recovery.parser.syntax_problem(fail);
                    if advanced && failure.offset() > last {
                        last = failure.offset();
                        left -= 1;
                        if left == 0 {
                            problems.push(failure);
                            return;
                        }
                        problems.push(failure.clone());
                    }
                    at = if guessed_key && state == State::Colon && token_start.is_some() {
                        Resume {
                            state: State::AfterValue,
                            value_end: guess_from,
                            token_start,
                        }
                    } else {
                        Resume {
                            state,
                            value_end,
                            token_start,
                        }
                    };
                    break;
                }
            }
        }
    }
}

struct Recovery<'a> {
    parser: Parser<'a, 'a, false>,
    // Count repairs and examined ancestors, even when quiet mode doesn't emit a diagnostic.
    work: usize,
}

impl Recovery<'_> {
    fn resume(&mut self, at: Resume, problem: &Problem) -> Option<(State, bool)> {
        self.work = self.work.checked_sub(1)?;
        let Detail::Syntax(error) = &problem.detail else {
            return None;
        };
        let kind = &error.kind;
        if matches!(
            kind,
            SyntaxKind::UnterminatedString
                | SyntaxKind::UnterminatedComment
                | SyntaxKind::Unclosed { .. }
                | SyntaxKind::UnexpectedEnd { .. }
                | SyntaxKind::TooDeep { .. }
        ) {
            return None;
        }
        let parser = &mut self.parser;
        let Some(token) = at.token_start else {
            parser.pos = comment_end(parser.text, problem.offset(), parser.dialect)?;
            return Some((at.state, false));
        };
        if at.state == State::Done {
            return None;
        }
        let byte = *parser.bytes.get(token)?;
        parser.pos = token;
        if let SyntaxKind::TrailingComma { close, .. } = *kind {
            return parser.close(close, false).ok().map(|state| (state, false));
        }
        if skip_stray(parser, token) {
            return Some((at.state, false));
        }
        if let Some(container) = match byte {
            b']' => Some(Container::Array),
            b'}' => Some(Container::Object),
            _ => None,
        } {
            for index in (0..parser.depth).rev() {
                self.work = self.work.checked_sub(1)?;
                if parser.stack[index].container == container {
                    parser.depth = index;
                    parser.pos += 1;
                    return Some((parser.state_after_value(), false));
                }
            }
            // This closer does not belong to an open container. Leave the frames in place.
            parser.pos += 1;
            return Some((at.state, false));
        }
        let state = match at.state {
            State::AfterValue => {
                let object = parser.top()?.container == Container::Object;
                if parser.starts_item(byte, object) {
                    // Insert the separator in the grammar, not in the source.
                    Some(if object {
                        State::ObjectNext
                    } else {
                        State::ArrayNext
                    })
                } else if matches!(byte, b'[' | b'{') {
                    // Inside an object this is neither a key nor a reliable skip point.
                    None
                } else {
                    parser.pos = token_end(parser, token)?;
                    Some(State::AfterValue)
                }
            }
            State::Colon if parser.starts_item(byte, false) => Some(State::Value),
            State::Colon => {
                let (end, next) = member_boundary(parser, token)?;
                parser.pos = end;
                return Some((next, next == State::AfterValue));
            }
            State::ObjectFirst | State::ObjectNext => {
                if matches!(byte, b'"' | b'\'') {
                    parser.pos = string_end(parser, token, problem.offset())?;
                    return Some((State::Colon, false));
                }
                let (end, next) = member_boundary(parser, token.max(problem.offset()))?;
                parser.pos = end;
                return Some((next, next == State::AfterValue));
            }
            State::Value | State::ArrayFirst | State::ArrayNext => {
                // No token to discard implies a missing value at the separator.
                if matches!(byte, b'"' | b'\'') {
                    parser.pos = string_end(parser, token, problem.offset())?;
                } else {
                    let start = problem.offset().max(token);
                    parser.pos = if matches!(parser.bytes.get(start), Some(b',' | b']' | b'}'))
                        || (start > token
                            && (space(parser.char_at(start), parser.json5)
                                || matches!(
                                    parser.bytes.get(start),
                                    Some(b'/' | b'"' | b'\'' | b'[' | b'{')
                                ))) {
                        start
                    } else {
                        token_end(parser, start)?
                    };
                }
                Some(parser.state_after_value())
            }
            State::Done => None,
        }?;
        Some((state, false))
    }
}

/// Skip a stray space or control character at `at`, if there is one. Trivia never stops at white
/// space it accepts, so the grammar failed on this character. It is skipped alone: skipping the
/// token it touches would hide that token's own error.
fn skip_stray(parser: &mut Parser<'_, '_, false>, at: usize) -> bool {
    let c = parser.char_at(at);
    let stray = c.is_whitespace() || c.is_control() || c == '\u{feff}';
    if stray {
        parser.pos = at + c.len_utf8();
    }
    stray
}

fn space(c: char, json5: bool) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n') || (json5 && is_json5_space(c))
}

fn skip_space(parser: &Parser<'_, '_, false>, at: usize) -> usize {
    parser.text[at..]
        .char_indices()
        .find(|&(_, c)| !space(c, parser.json5))
        .map_or(parser.text.len(), |(n, _)| at + n)
}

/// Find the end of a broken key outside strings and comments. An opening bracket
/// makes the owner of a later colon ambiguous.
fn member_boundary(parser: &Parser<'_, '_, false>, mut at: usize) -> Option<(usize, State)> {
    loop {
        at = skip_space(parser, at);
        match parser.bytes.get(at)? {
            b':' => return Some((at, State::Colon)),
            b',' | b']' | b'}' => return Some((at, State::AfterValue)),
            b'[' | b'{' => return None,
            _ => at = token_end(parser, at)?,
        }
    }
}

/// Skip one bad atom or quoted token, leaving structural delimiters for the grammar.
fn token_end(parser: &Parser<'_, '_, false>, at: usize) -> Option<usize> {
    let rest = parser.text.get(at..)?;
    let first = rest.chars().next()?;
    if matches!(first, '"' | '\'') {
        return string_end(parser, at, at);
    }
    if rest.starts_with("//") || rest.starts_with("/*") {
        return comment_end(parser.text, at, parser.dialect);
    }
    let from = first.len_utf8();
    if ",:[]{}".contains(first) {
        return Some(at + from);
    }
    let end = rest[from..]
        .char_indices()
        .find(|&(_, c)| space(c, parser.json5) || ",:[]{}\"'/".contains(c))
        .map_or(rest.len(), |(n, _)| from + n);
    Some(at + end)
}

/// Close a bad string at its matching quote or raw line break, whichever comes first.
fn string_end(parser: &Parser<'_, '_, false>, quote_at: usize, failure_at: usize) -> Option<usize> {
    let quote = parser.bytes[quote_at];
    let start = (quote_at + 1).max(failure_at);
    let mut chars = parser.text.get(start..)?.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '\\' => {
                if chars.next()?.1 == '\r' && chars.clone().next().is_some_and(|(_, c)| c == '\n') {
                    chars.next();
                }
            }
            '\r' | '\n' => {
                let line_break = start + at;
                let next = skip_space(parser, line_break);
                // A lone quote before a separator can be the stranded end of this string.
                if parser.bytes.get(next) == Some(&quote)
                    && matches!(
                        parser.bytes.get(skip_space(parser, next + 1)),
                        Some(b',' | b']' | b'}' | b':')
                    )
                {
                    return Some(next + 1);
                }
                return Some(line_break);
            }
            c if u32::from(c) == u32::from(quote) => return Some(start + at + 1),
            _ => {}
        }
    }
    None
}

fn comment_end(text: &str, at: usize, dialect: Dialect) -> Option<usize> {
    let rest = text.get(at..)?;
    if rest.starts_with("//") {
        // In a dialect without comments, end where editor completion does: at CR or LF only.
        let dialect = if dialect.comments() {
            dialect
        } else {
            Dialect::Jsonc
        };
        Some(line_comment_end(text.as_bytes(), at + 2, dialect))
    } else if let Some(body) = rest.strip_prefix("/*") {
        Some(at + 4 + body.find("*/")?)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_recovery_preserves_a_boundary_only_after_the_bad_token() {
        let config = Config::new(Dialect::Json);
        for (text, next) in [
            ("[/ junk, 7, ?]", " junk"),
            ("[1ex, 7, ?]", ","),
            ("[1e 7 ?]", " 7"),
        ] {
            let mut parser = Parser::new(text, 0, &config, None, None);
            let mut at = None;
            let fail = parser.document(Some(&mut at)).expect_err("bad value");
            let problem = parser.syntax_problem(fail);
            let mut recovery = Recovery { parser, work: 1 };

            assert!(
                recovery
                    .resume(at.expect("resume point"), &problem)
                    .is_some()
            );
            assert_eq!(
                text.get(recovery.parser.pos..),
                text.find(next).map(|pos| &text[pos..])
            );
        }
    }

    #[test]
    fn the_usage_guide_states_the_recovery_limit() {
        let usage = include_str!("../../../../docs/usage.md");
        let limit = format!("at most {} KiB of the file follows", WORK_BYTES / 1024);
        assert!(usage.contains(&limit), "{limit}");
    }

    #[test]
    fn token_skip_leaves_the_following_delimiter() {
        let config = Config::new(Dialect::Json);
        for (text, start, end) in [
            ("[/* , */:]", 1, 8),
            ("[// ,\n:]", 1, 5),
            ("[é雪:]", 1, 6),
            ("[é :]", 1, 3),
            ("[::]", 1, 2),
        ] {
            let parser = Parser::new(text, 0, &config, None, None);
            assert_eq!(token_end(&parser, start), Some(end), "{text:?}");
        }
    }

    #[test]
    fn string_skip_only_consumes_the_lf_of_an_escaped_crlf() {
        let config = Config::new(Dialect::Json5);
        for (text, end) in [
            ("[\"é\\\r\n\",]", 8),
            ("[\"é\\\r\",]", 7),
            ("[\"é\\\n\nrest\",]", 6),
        ] {
            let parser = Parser::new(text, 0, &config, None, None);
            assert_eq!(string_end(&parser, 1, 1), Some(end), "{text:?}");
        }
    }
}
