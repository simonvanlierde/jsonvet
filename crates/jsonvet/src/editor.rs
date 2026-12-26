//! Cursor context for completion and hover, including in an unfinished document.

use std::{borrow::Cow, collections::HashSet, ops::Range};

use crate::parse::editor_key;
use crate::tokens::{Kind, Lexer, Tok};
use crate::{Config, Dialect};

/// One step from the document root to the cursor's object or value.
///
/// Public for jsonvet-cli only and outside the semver contract: it can change in any release.
#[doc(hidden)]
pub enum EditorStep<'a> {
    Key(Cow<'a, str>),
    Index(usize),
}

/// The kind of edit or lookup at the cursor.
///
/// Public for jsonvet-cli only and outside the semver contract: it can change in any release.
#[doc(hidden)]
pub enum CursorKind {
    Property { object: usize, has_colon: bool },
    Value { object: Option<usize> },
    Hover,
}

/// A replacement or hover span and the document path relevant to it.
///
/// Public for jsonvet-cli only and outside the semver contract: it can change in any release.
#[doc(hidden)]
pub struct Cursor<'a> {
    pub span: Range<usize>,
    pub path: Vec<EditorStep<'a>>,
    pub kind: CursorKind,
    pub decoded_prefix: Option<Cow<'a, str>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Key,
    Colon,
    Value,
    After,
}

struct Frame<'a> {
    open: usize,
    object: bool,
    key: Option<&'a str>,
    index: usize,
}

impl<'a> Frame<'a> {
    fn object_start(&self) -> Option<usize> {
        self.object.then_some(self.open)
    }

    fn step(&self, dialect: Dialect) -> Option<EditorStep<'a>> {
        if self.object {
            editor_key(self.key?, dialect).map(EditorStep::Key)
        } else {
            Some(EditorStep::Index(self.index))
        }
    }
}

fn next_code(lexer: &mut Lexer<'_>) -> Option<Tok> {
    std::iter::from_fn(|| lexer.next()).find(|t| !matches!(t.kind, Kind::Line | Kind::Block))
}

/// Find the slot or key at a byte offset. An unfinished token can be replaced without parsing
/// it as a valid key or value. Punctuation inside strings and comments never changes the path.
///
/// Public for jsonvet-cli only and outside the semver contract: it can change in any release.
#[doc(hidden)]
pub fn editor_cursor<'a>(
    text: &'a str,
    config: &Config,
    at: usize,
    hover: bool,
) -> Option<Cursor<'a>> {
    let dialect = config.dialect();
    if dialect == Dialect::JsonLines
        || !text.is_char_boundary(at)
        || u32::try_from(text.len()).is_err()
    {
        return None;
    }
    let mut lexer = Lexer {
        text,
        at: 0,
        dialect,
    };
    let mut stack = Vec::<Frame>::new();
    let mut state = State::Value;
    let (span, next) = loop {
        let Some(token) = lexer.next() else {
            break (at..at, None);
        };
        let (start, end) = (token.start as usize, lexer.at);
        if matches!(token.kind, Kind::Line | Kind::Block) {
            let open = token.kind == Kind::Line || !text[start + 2..end].ends_with("*/");
            if at >= start && (at < end || at == end && open) {
                return None;
            }
            if at < start {
                break (at..at, next_code(&mut lexer));
            }
            continue;
        }
        state = implied_comma(state, token.kind, text, start.min(at), &stack);
        if token.kind == Kind::Atom && at >= start && (at < end || at == end && !hover) {
            // An unclosed quote can lex the rest of the line as its content, including a
            // closing brace or another value. Do not remove anything after the caret.
            let object = stack.last().is_some_and(|frame| frame.object);
            if !hover
                && !token.unterminated
                && ambiguous_quote(text, config, start..end, at, object)
            {
                return None;
            }
            let end = if token.unterminated {
                lexer.at = at;
                at
            } else {
                end
            };
            break (start..end, next_code(&mut lexer));
        }
        if at <= start {
            break (at..at, Some(token));
        }
        state = advance(
            state,
            token.kind,
            &text[start..end],
            start,
            &mut stack,
            config.max_depth,
        )?;
    };
    let kind = if hover {
        if state != State::Key || span.is_empty() || next.is_none_or(|t| t.kind != Kind::Colon) {
            return None;
        }
        stack.last_mut()?.key = Some(&text[span.clone()]);
        CursorKind::Hover
    } else {
        // A missing quote can consume the next token's opening quote on the same line.
        // On a later line, a key can still follow the one being inserted.
        if next.is_some_and(|t| match (state, t.kind) {
            (_, Kind::Close | Kind::Comma) | (State::Key, Kind::Colon) => false,
            (State::Key, Kind::Atom) => !text[span.end..t.start as usize].contains(['\r', '\n']),
            _ => true,
        }) {
            return None;
        }
        match state {
            State::Key => {
                let frame = stack.pop()?;
                let has_colon = next.is_some_and(|t| t.kind == Kind::Colon);
                CursorKind::Property {
                    object: frame.open,
                    has_colon,
                }
            }
            State::Value => CursorKind::Value {
                object: stack.last().and_then(Frame::object_start),
            },
            _ => return None,
        }
    };
    let path = stack
        .iter()
        .map(|frame| frame.step(dialect))
        .collect::<Option<_>>()?;
    let decoded_prefix = (!hover)
        .then(|| decode_prefix(&text[span.start..at], dialect))
        .flatten();
    Some(Cursor {
        span,
        path,
        kind,
        decoded_prefix,
    })
}

/// A malformed document can make a later token's opening quote look like the end of this atom.
fn ambiguous_quote(
    text: &str,
    config: &Config,
    span: Range<usize>,
    at: usize,
    object: bool,
) -> bool {
    if at >= span.end - 1
        || !text[span.start..].starts_with(['"', '\''])
        || !text[at..span.end - 1].contains([':', ',', '}', ']'])
    {
        return false;
    }
    let report = crate::check(text, config);
    let Some(error) = report
        .problems()
        .iter()
        .find(|p| p.rule() == crate::Rule::Syntax)
    else {
        return false;
    };
    // A delimiter, and in an object the next key's colon, prove the error is in later text.
    let dialect = config.dialect();
    let mut lexer = Lexer {
        text,
        at: span.end,
        dialect,
    };
    let mut depth = 0;
    while let Some(token) = next_code(&mut lexer).filter(|t| (t.start as usize) < error.offset()) {
        match token.kind {
            Kind::Open => depth += 1,
            Kind::Close if depth == 0 => return false,
            Kind::Close => depth -= 1,
            Kind::Comma if depth == 0 => {
                if !object {
                    return false;
                }
                return !matches!((next_code(&mut lexer), next_code(&mut lexer)),
                    (Some(key), Some(colon))
                        if key.kind == Kind::Atom && colon.kind == Kind::Colon
                            && (colon.start as usize) < error.offset());
            }
            _ => {}
        }
    }
    true
}

/// A key that starts a later line than the value before it has an implied comma, as in recovery,
/// so a member typed below one that lacks its comma still completes. `start` is where the key
/// starts, or the cursor when that comes first: a key after the cursor does not make its line.
fn implied_comma(state: State, kind: Kind, text: &str, start: usize, stack: &[Frame<'_>]) -> State {
    // Only arrays read a frame's index, so an object needs no count for the implied comma.
    if state == State::After
        && kind == Kind::Atom
        && stack.last().is_some_and(|frame| frame.object)
        && text[..start]
            .rsplit(['\r', '\n'])
            .next()
            .is_some_and(|line| line.trim().is_empty())
    {
        State::Key
    } else {
        state
    }
}

fn advance<'a>(
    state: State,
    kind: Kind,
    raw: &'a str,
    open: usize,
    stack: &mut Vec<Frame<'a>>,
    max_depth: usize,
) -> Option<State> {
    Some(match (state, kind) {
        (State::Key, Kind::Atom) => {
            stack.last_mut()?.key = Some(raw);
            State::Colon
        }
        (State::Colon, Kind::Colon) => State::Value,
        (State::Value, Kind::Atom) => State::After,
        (State::Value, Kind::Open) if stack.len() < max_depth => {
            let object = raw.as_bytes()[0] == b'{';
            stack.push(Frame {
                open,
                object,
                key: None,
                index: 0,
            });
            if object { State::Key } else { State::Value }
        }
        (_, Kind::Close) => {
            let frame = stack.pop()?;
            if frame.object != (raw.as_bytes()[0] == b'}') {
                return None;
            }
            State::After
        }
        (_, Kind::Comma) => {
            let frame = stack.last_mut()?;
            frame.index += 1;
            if frame.object {
                State::Key
            } else {
                State::Value
            }
        }
        _ => return None,
    })
}

/// Decode the typed part of an escape without requiring a closing quote at the cursor.
fn decode_prefix(text: &str, dialect: Dialect) -> Option<Cow<'_, str>> {
    if let Some(quote @ ('"' | '\'')) = text.chars().next() {
        if let Some(decoded) = editor_key(text, dialect) {
            return Some(decoded);
        }
        let mut closed = text.to_owned();
        closed.push(quote);
        editor_key(&closed, dialect).map(|key| Cow::Owned(key.into_owned()))
    } else if text.contains('\\') {
        editor_key(text, dialect)
    } else {
        None
    }
}

/// Read the first root `$schema` declaration even if an earlier key or value is unfinished.
/// The caller still applies the usual file selection and confinement checks.
///
/// Public for jsonvet-cli only and outside the semver contract: it can change in any release.
#[doc(hidden)]
pub fn editor_schema(text: &str, dialect: Dialect) -> Option<(usize, Cow<'_, str>)> {
    if u32::try_from(text.len()).is_err() {
        return None;
    }
    let mut lexer = Lexer {
        text,
        at: 0,
        dialect,
    };
    let open = next_code(&mut lexer)?;
    if open.kind != Kind::Open || text.as_bytes()[open.start as usize] != b'{' {
        return None;
    }
    let raw = |token: Tok| &text[token.start as usize..token.end as usize];
    for (key, value) in object_members(lexer) {
        if editor_key(raw(key), dialect).as_deref() == Some("$schema") {
            let value = value?;
            let text = raw(value);
            if value.kind != Kind::Atom || !text.starts_with(['"', '\'']) {
                return None;
            }
            return Some((value.start as usize, editor_key(text, dialect)?));
        }
    }
    None
}

/// Existing keys that can affect completion, except the key under edit.
///
/// Public for jsonvet-cli only and outside the semver contract: it can change in any release.
#[doc(hidden)]
pub fn editor_existing_keys(
    text: &str,
    dialect: Dialect,
    object: usize,
    replacing: usize,
    wanted: impl Fn(&str) -> bool,
) -> HashSet<Cow<'_, str>> {
    let Some(at) = object
        .checked_add(1)
        .filter(|&at| text.is_char_boundary(at))
    else {
        return HashSet::new();
    };
    let lexer = Lexer { text, at, dialect };
    object_members(lexer)
        .filter_map(|(key, _)| {
            let start = key.start as usize;
            if start == replacing {
                return None;
            }
            let raw = text.get(start..key.end as usize)?;
            // Most keys have no escapes. Skip irrelevant ones before invoking the key parser.
            let bare = raw
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .or_else(|| raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
                .unwrap_or(raw);
            if !raw.contains('\\') && !wanted(bare) {
                return None;
            }
            editor_key(raw, dialect).filter(|key| wanted(key))
        })
        .collect()
}

/// Only keys belong in either the schema declaration search or the duplicate key check.
fn object_members(lexer: Lexer<'_>) -> impl Iterator<Item = (Tok, Option<Tok>)> {
    let mut tokens = object_tokens(lexer).peekable();
    std::iter::from_fn(move || {
        loop {
            let key = tokens.next()?;
            if key.kind == Kind::Atom && tokens.peek().is_some_and(|t| t.kind == Kind::Colon) {
                tokens.next();
                return Some((key, tokens.next()));
            }
        }
    })
}

/// The direct tokens in an object, starting after its opening brace.
fn object_tokens(mut lexer: Lexer<'_>) -> impl Iterator<Item = Tok> {
    let mut depth = 0usize;
    std::iter::from_fn(move || {
        loop {
            let token = next_code(&mut lexer)?;
            match token.kind {
                Kind::Open => {
                    depth += 1;
                    if depth == 1 {
                        return Some(token);
                    }
                }
                Kind::Close if depth == 0 => return None,
                Kind::Close => depth -= 1,
                _ if depth == 0 => return Some(token),
                _ => {}
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{Config, CursorKind, Dialect, editor_cursor, editor_existing_keys, editor_schema};

    /// A quoted token holding a delimiter after the caret may have swallowed the next token's
    /// quote. Completion replaces it only when later text proves the syntax error lies beyond it.
    #[test]
    fn a_quoted_token_is_replaced_only_when_the_syntax_error_is_later() {
        for (marked, replaced) in [
            (r#"{"a": "d|, "b": 1}"#, false),
            (r#"{"a": "x|:y", "b": }"#, true),
            // The comma after the token is not in it.
            (r#"{"a": "x|y", b: 1}"#, true),
            (r#"{"a": "x|:y", b: 1}"#, false),
            (r#"{"a": "x|:y", 2}"#, false),
            (r#"{"a": ["x|:y", 1 2]}"#, true),
            (r#"{"a": ["x|:y", "b": 1]}"#, true),
            (r#"{"a": "x|:y"} x"#, true),
            (r#"{"a": "x|:y", "b": [1] 2}"#, true),
            (r#"{"a": "x|}y" 1}"#, false),
            (r#"{"x|:y"}"#, false),
            (r#"{"x|:y":{"a":0,"b":?}}"#, false),
            (r#"{"x|:y":{},"a":?}"#, true),
            (r#"{"x|:y":{} ?}"#, false),
        ] {
            let (before, after) = marked.split_once('|').expect("cursor");
            let text = format!("{before}{after}");
            let cursor = editor_cursor(&text, &Config::new(Dialect::Jsonc), before.len(), false);
            assert_eq!(cursor.is_some(), replaced, "{marked}");
            if let Some(cursor) = cursor {
                assert!(text[cursor.span].ends_with("y\""), "{marked}");
            }
        }
    }

    #[test]
    fn a_key_on_a_later_line_completes_without_the_comma_before_it() {
        let config = Config::new(Dialect::Jsonc);
        for (marked, expected) in [
            ("{\"name\": \"x\"\n  \"ki|", Some(true)),
            ("{\"name\": \"x\" // note\r\n  \"ki|", Some(true)),
            ("{\"a\": {\"b\": 1}\n  \"c\": 2\n  \"ki|", Some(true)),
            ("{\"name\": \"x\"\n  \"kind\": |", Some(false)),
            ("{\"name\": \"x\" \"ki|", None),
            ("{\"name\": \"x\" |\n  \"kind\": 1}", None),
            ("{\"name\": \"x\"\n  |\n  \"kind\": 1}", Some(true)),
            ("[\"x\"\n  \"y|", None),
        ] {
            let (before, after) = marked.split_once('|').expect("cursor");
            let text = format!("{before}{after}");
            let cursor = editor_cursor(&text, &config, before.len(), false);
            let property = cursor.map(|c| matches!(c.kind, CursorKind::Property { .. }));
            assert_eq!(property, expected, "{marked:?}");
        }
    }

    #[test]
    fn hover_only_accepts_a_key_at_the_cursor_with_a_colon() {
        let config = Config::new(Dialect::Jsonc);
        for (marked, expected) in [
            (r#"{   /*x*/|"a":0}"#, true),
            (r#"{"a"|:0}"#, false),
            (r#"{"a":"|v":0}"#, false),
            (r#"{"|a"}"#, false),
        ] {
            let (before, after) = marked.split_once('|').expect("cursor");
            let text = format!("{before}{after}");
            assert_eq!(
                editor_cursor(&text, &config, before.len(), true).is_some(),
                expected,
                "{marked}"
            );
        }
    }

    #[test]
    fn cursor_at_the_end_of_an_unclosed_comment_is_still_inside_it() {
        let config = Config::new(Dialect::Jsonc);
        for text in ["{// ends */", "{   /*/"] {
            assert!(
                editor_cursor(text, &config, text.len(), false).is_none(),
                "{text}"
            );
        }
    }

    #[test]
    fn cursor_value_records_only_its_immediate_object() {
        let config = Config::new(Dialect::Json);
        for (text, expected) in [(r#"{"a":{"b":0}}"#, Some(5)), (r#"{"a":[0]}"#, None)] {
            let at = text.find('0').expect("value");
            let cursor = editor_cursor(text, &config, at, false).expect("value cursor");
            assert!(matches!(cursor.kind, CursorKind::Value { object } if object == expected));
        }
    }

    #[test]
    fn cursor_rejects_json_lines_and_non_character_boundaries() {
        let config = Config::new(Dialect::JsonLines);
        assert!(editor_cursor("[0]", &config, 1, false).is_none());

        let config = Config::new(Dialect::Json);
        assert!(editor_cursor(r#"["é"]"#, &config, 3, false).is_none());
    }

    #[test]
    fn existing_keys_are_compared_after_decoding_escapes() {
        let text = r#"{"\u0061":0}"#;
        let keys = editor_existing_keys(text, Dialect::Json, 0, text.len(), |key| key == "a");
        assert!(keys.contains("a"));
    }

    #[test]
    fn cursor_context_obeys_the_depth_limit() {
        let config = Config::new(Dialect::Json).max_depth(1);
        assert!(editor_cursor("[0]", &config, 1, false).is_some());
        assert!(editor_cursor("[[0]]", &config, 2, false).is_none());
    }

    #[test]
    fn schema_requires_a_root_object_and_a_string_value() {
        for (text, dialect) in [
            (r#"["$schema":"wrong.json"]"#, Dialect::Jsonc),
            (r#"{"$schema":{}"wrong.json"}"#, Dialect::Jsonc),
            ("{$schema:true}", Dialect::Json5),
        ] {
            assert_eq!(editor_schema(text, dialect), None, "{text}");
        }
    }

    proptest! {
        #[test]
        fn cursor_spans_are_character_boundaries_and_contain_the_cursor(
            body in prop::collection::vec(
                prop_oneof![
                    Just('{'), Just('}'), Just('['), Just(']'), Just(':'),
                    Just(','), Just('"'), Just('\''), Just('/'), Just('*'),
                    Just('\\'), Just('\r'), Just('\n'), any::<char>(),
                ],
                0..64,
            ),
        ) {
            let text = format!("{{{}}}", body.iter().collect::<String>());
            for dialect in [Dialect::Jsonc, Dialect::Json5] {
                let config = Config::new(dialect);
                for at in text.char_indices().map(|(at, _)| at).chain([text.len()]) {
                    for hover in [false, true] {
                        if let Some(cursor) = editor_cursor(&text, &config, at, hover) {
                            prop_assert!(cursor.span.start <= at && at <= cursor.span.end);
                            prop_assert!(text.get(cursor.span).is_some());
                        }
                    }
                }
                if let Some((at, _)) = editor_schema(&text, dialect) {
                    prop_assert!(text.is_char_boundary(at) && at < text.len());
                }
            }
        }
    }
}
