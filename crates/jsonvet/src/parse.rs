//! The parser: one pass over the bytes, a stack of open containers instead of recursion, and
//! each dialect rule applied where the syntax it governs appears.

mod continuation;

use std::borrow::Cow;
use std::hash::{BuildHasher, RandomState};

use hashbrown::HashTable;
use hashbrown::hash_table::Entry;

use crate::event::{Event, EventKind};
use crate::messages::{
    COMMENTS_NOT_ALLOWED, Message, NAN_AND_INFINITY_NOT_ALLOWED, NUMBER_FORM_NOT_ALLOWED,
    SINGLE_QUOTES_NOT_ALLOWED, UNQUOTED_KEYS_NOT_ALLOWED,
};
use crate::path::{self, PathStep};
use crate::problem::{Detail, SyntaxError, SyntaxKind};
use crate::suppress::{self, Applied};
use crate::unicode::{
    is_high_surrogate, is_identifier_part, is_identifier_start, is_json5_space, is_low_surrogate,
    is_noncharacter, is_surrogate, line_separator_at,
};
use crate::{Config, Dialect, Problem, Rule, Severity};

/// Past this many keys, an object's duplicate check switches from a linear scan to a hash map.
const LINEAR_KEYS: usize = 32;

/// The largest integer a double holds exactly: 2⁵³ − 1.
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// `MAX_SAFE_INTEGER` has 16 decimal digits, so an integer with more significant digits is past
/// it without parsing.
const SAFE_DECIMAL_DIGITS: usize = 16;

/// `MAX_SAFE_INTEGER` has 14 hex digits (`1FFFFFFFFFFFFF`), so a hex integer with more
/// significant digits is past it without parsing.
const SAFE_HEX_DIGITS: usize = 14;

/// A double rounds to infinity from 2¹⁰²⁴ − 2⁹⁷⁰: more than 256 hex digits, or 256 that start
/// with thirteen `F`s and a digit from `C` up.
const DOUBLE_HEX_DIGITS: usize = 256;

/// Check `text`; with `events`, also list its values (see [`Event`]) up to any syntax error.
pub(crate) fn check<'a>(
    text: &'a str,
    config: &Config,
    events: bool,
) -> (Vec<Problem>, Vec<Event<'a>>) {
    let mut list = Vec::new();
    let mut push = |event| list.push(event);
    let mut problems = walk(text, 0..text.len(), config, events.then_some(&mut push));
    crate::recover::json_lines(text, config, &mut problems);
    (problems, list)
}

/// Check the lines of `text` in `lines`, handing each value to `sink` as it is read, up to any
/// syntax error. For JSON Lines, `lines` can start at any line's start and end after a newline
/// or at the end, and the problems are those [`check`] finds there within the whole text:
/// offsets count from the start of `text`, and a byte order mark counts only at its start.
pub(crate) fn walk<'a>(
    text: &'a str,
    lines: std::ops::Range<usize>,
    config: &Config,
    sink: Option<&mut dyn FnMut(Event<'a>)>,
) -> Vec<Problem> {
    walk_scan::<false>(text, lines, config, sink, None, true).problems
}

/// What `--fix` needs besides the problems. With it, a trailing comma is noted here and read
/// past instead of ending the check, so one pass finds every one.
#[derive(Default)]
pub(crate) struct Scan {
    /// The offset of each trailing comma a dialect forbids, with the offset of the closing bracket
    /// `check` reports it at.
    pub(crate) commas: Vec<(usize, usize)>,
    /// Each object member that is followed by a `,`, in the order their commas appear, when
    /// `keep_members` is set.
    pub(crate) members: Vec<Member>,
    /// Whether to record `members`: only dropping a duplicate key reads them, and they take one
    /// entry per member of the file.
    keep_members: bool,
    /// The offset of the last `,` read.
    last_comma: usize,
    /// Where the current member's key starts, for each open object: kept here so the check
    /// path holds none of it.
    starts: Vec<usize>,
    /// Each line ending that is not the file's target one, as its offset and length. Filled only
    /// once the file is known to mix endings.
    pub(crate) endings: Vec<(usize, usize)>,
    /// The line ending `--fix` rewrites the others to, once the file has a first one.
    pub(crate) target: Option<Eol>,
    /// The first copy of each duplicate key that a suppression hides a later copy of.
    pub(crate) hidden: Vec<usize>,
    /// The lines the suppressions apply to, in order and apart.
    pub(crate) suppressed: Vec<std::ops::Range<usize>>,
}

/// A kind of line ending.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Eol {
    Lf,
    CrLf,
    Cr,
}

impl Eol {
    pub(crate) fn len(self) -> usize {
        self.text().len()
    }

    pub(crate) fn text(self) -> &'static str {
        match self {
            Eol::Lf => "\n",
            Eol::CrLf => "\r\n",
            Eol::Cr => "\r",
        }
    }
}

/// Which line endings a file uses, as far as the parser has seen. An LF is not looked at one by
/// one: the first ending that holds a CR settles whether the file began with an LF.
struct Endings {
    severity: Severity,
    /// The first line ending in the file, once known.
    first: Option<Eol>,
    /// Whether the mixed-line-endings problem is out already.
    reported: bool,
}

/// One object member, up to the `,` after it.
pub(crate) struct Member {
    /// Where its key starts.
    pub(crate) start: usize,
    /// Just past its value.
    pub(crate) end: usize,
    /// The offset of the `,` after it.
    pub(crate) comma: usize,
}

/// Check the whole `text` without recovery, and note what the fixes need.
pub(crate) fn scan(text: &str, config: &Config, keep_members: bool) -> (Vec<Problem>, Scan) {
    let mut scan = Scan {
        keep_members,
        ..Scan::default()
    };
    let problems =
        walk_scan::<true>(text, 0..text.len(), config, None, Some(&mut scan), false).problems;
    (problems, scan)
}

fn walk_scan<'a, 's, const SCAN: bool>(
    text: &'a str,
    lines: std::ops::Range<usize>,
    config: &Config,
    sink: Option<&'s mut dyn FnMut(Event<'a>)>,
    scan: Option<&'s mut Scan>,
    recover_document: bool,
) -> Walked {
    let dialect = config.dialect();
    let text = &text[..lines.end];
    let mut parser = Parser::<SCAN>::new(text, lines.start, config, sink, scan);
    if parser.endings.severity.is_on() {
        if parser.json_lines {
            // The ending of the first line, which a chunk of lines does not start with.
            parser.endings.first = text.find('\n').map(|i| {
                if text[..i].ends_with('\r') {
                    Eol::CrLf
                } else {
                    Eol::Lf
                }
            });
        } else if lines.start == 0 {
            parser.cr_mask = CR_BIT;
        }
    }
    if lines.start == 0 {
        parser.byte_order_mark(config.severity(Rule::ByteOrderMark));
    }
    let mut resume = None;
    let failure = if parser.json_lines {
        parser.json_lines(config.severity(Rule::MissingFinalNewline))
    } else {
        parser.document((recover_document && config.max_syntax_errors > 1).then_some(&mut resume))
    }
    .err();
    let mut checked = usize::MAX;
    if let Some(fail) = failure {
        checked = fail.offset;
        parser.problems.push(parser.syntax_problem(fail));
    }
    let applied = if parser.suppressions.is_empty() {
        Applied::default()
    } else {
        suppress::apply(
            text,
            &parser.suppressions,
            config,
            &mut parser.problems,
            checked,
        )
    };
    if let Some(scan) = parser.scan.as_deref_mut() {
        scan.hidden = applied
            .hidden
            .iter()
            .filter_map(|(_, p)| Some(p.related()?.offset))
            .collect();
        scan.suppressed.clone_from(&applied.targets);
        if let Some(first) = parser.endings.first {
            scan.target = Some(target_ending(first, dialect));
        }
    }
    if let Some(at) = resume
        && let Some(first) = parser.problems.iter().find(|p| p.rule() == Rule::Syntax)
    {
        continuation::append(
            text,
            config,
            at,
            std::mem::take(&mut parser.stack),
            parser.depth,
            first.clone(),
            &mut parser.problems,
        );
    }
    Walked {
        problems: parser.problems,
        first: parser.endings.first,
        hidden: applied.hidden,
        #[cfg(test)]
        lookahead_from: parser.lookahead_from,
    }
}

/// What a walk found.
struct Walked {
    problems: Vec<Problem>,
    /// The file's first line ending, as the mixed-line-endings rule sees it.
    first: Option<Eol>,
    /// Each problem a suppression hid, with the start of its comment.
    hidden: Vec<(usize, Problem)>,
    #[cfg(test)]
    lookahead_from: usize,
}

/// Check `text` as [`check`] does, and give the line ending `jsonvet fmt` writes: the file's
/// first one as the mixed-line-endings rule sees it, with the rule's fix target for JWCC, and LF
/// for a file with none. Also give each problem a suppression hid, with the start of its comment.
pub(crate) fn check_ending(
    text: &str,
    config: &Config,
) -> (Vec<Problem>, &'static str, Vec<(usize, Problem)>) {
    // The rule's first ending is what is wanted, so it is looked at even where the rule is off.
    let severity = config.severity(Rule::MixedLineEndings);
    let on;
    let config = if severity.is_on() {
        config
    } else {
        on = config
            .clone()
            .rule(Rule::MixedLineEndings, Severity::Warning);
        &on
    };
    let Walked {
        mut problems,
        first,
        hidden,
        ..
    } = walk_scan::<false>(text, 0..text.len(), config, None, None, false);
    if !severity.is_on() {
        problems.retain(|p| p.rule() != Rule::MixedLineEndings);
    }
    // No CR-bearing ending seen means every ending is an LF.
    let eol = first.map_or(Eol::Lf, |first| target_ending(first, config.dialect()));
    (problems, eol.text(), hidden)
}

/// Bit 2 (value 4) is set in a CR (0x0D) and not in a space, tab or LF.
const CR_BIT: u8 = 4;

/// The ending `--fix` rewrites a file that began with `first` to. A JWCC line comment ends only
/// at LF, so a lone CR would swallow the next line; `jsonvet fmt` uses LF there too.
fn target_ending(first: Eol, dialect: Dialect) -> Eol {
    if first == Eol::Cr && dialect == Dialect::Jwcc {
        Eol::Lf
    } else {
        first
    }
}

/// A decoded key as WTF-8: UTF-8, except that a lone surrogate escape such as `\\uD800` is kept
/// as its own three bytes (`ED A0 80`). Valid UTF-8 never holds those bytes, so two keys that
/// differ only in their lone surrogates stay different, as they are in Python.
pub(crate) type Key<'a> = Cow<'a, [u8]>;

/// A syntax error on its way out of the parser.
struct Fail {
    offset: usize,
    kind: SyntaxKind,
    started: Option<usize>,
}

impl Fail {
    fn at(offset: usize, kind: SyntaxKind) -> Fail {
        Fail {
            offset,
            kind,
            started: None,
        }
    }

    /// An error inside a string or comment, which the report also points back to the start of.
    fn inside(offset: usize, kind: SyntaxKind, started: usize) -> Fail {
        Fail {
            offset,
            kind,
            started: Some(started),
        }
    }
}

struct Parser<'a, 's, const SCAN: bool> {
    text: &'a str,
    bytes: &'a [u8],
    pos: usize,
    dialect: Dialect,
    json5: bool,
    /// JSON Lines: a newline ends the document instead of being whitespace.
    json_lines: bool,
    duplicate_key: Severity,
    invalid_number: Severity,
    invalid_code_point: Severity,
    /// Where a search may first run, or where the last search found a noncharacter. Strings
    /// check every non-ASCII character until this is `usize::MAX`, when the rule is off or no
    /// raw noncharacter is left.
    lookahead_from: usize,
    /// How many times strings stopped at a byte past ASCII, and where the scan began: together they
    /// tell whether searching ahead for noncharacters pays (see [`dense_past_ascii`]).
    non_ascii_stops: usize,
    scan_start: usize,
    max_depth: usize,
    problems: Vec<Problem>,
    /// The open containers are `stack[..depth]`. Frames past `depth` are closed ones kept for
    /// reuse in place, so a container's key list is not moved or allocated anew.
    stack: Vec<Frame<'a>>,
    depth: usize,
    /// Where each value goes as it is read, when the caller asked for them.
    events: Option<&'s mut dyn FnMut(Event<'a>)>,
    /// What the fixes need, when they are wanted.
    scan: Option<&'s mut Scan>,
    endings: Endings,
    /// ANDs with the OR of a white space run's bytes: nonzero when the run holds a CR (bit 2 is
    /// set in no other white space byte) and endings are checked, or always while every ending is.
    cr_mask: u8,
    /// Whether a line break followed by spaces can be skipped without looking at the break:
    /// not in JSON Lines, and not once an ending other than LF has come first.
    lf_fast: bool,
    /// The `(start, end)` of each `jsonvet-ignore` comment.
    suppressions: Vec<(usize, usize)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Container {
    Object,
    Array,
}

/// An open object or array.
struct Frame<'a> {
    container: Container,
    /// The offset of its `{` or `[`.
    opened: usize,
    /// The keys seen so far, for objects.
    keys: Keys<'a>,
    /// The current member's key, in an object.
    current_key: Key<'a>,
    /// The current element's position, in an array.
    element_index: usize,
}

/// `a == b`, but the first and last bytes are compared inline, so keys of one length that
/// differ there, such as `opt1` and `opt2`, skip the `memcmp` call.
#[inline]
fn key_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.first() == b.first() && a.last() == b.last() && a == b
}

/// An object's keys with the offset of each, in the order they came.
#[derive(Default)]
struct Keys<'a> {
    list: Vec<(Key<'a>, usize)>,
    /// `(hash, position in list)` per key once the list grows past `LINEAR_KEYS`. With the hash
    /// at hand a resize never rehashes a key, and a lookup compares keys only when hashes match.
    index: HashTable<(u32, u32)>,
    /// std's SipHash, with keys from the OS. A crafted file cannot make its keys collide without
    /// knowing those keys, so the duplicate check stays linear on untrusted input (SECURITY.md).
    state: RandomState,
}

impl<'a> Keys<'a> {
    /// The offset of `key`'s first appearance, or `None` after recording it at `at`.
    fn first_or_insert(&mut self, key: &Key<'a>, at: usize) -> Option<usize> {
        let list = &mut self.list;
        // NOTE: past u32::MAX keys (a 128 GiB list) the check falls back to the linear scan.
        let position = u32::try_from(list.len())
            .ok()
            .filter(|_| list.len() > LINEAR_KEYS);
        let Some(position) = position else {
            if let Some((_, first)) = list.iter().find(|(k, _)| key_eq(k, key)) {
                return Some(*first);
            }
            list.push((key.clone(), at));
            if list.len() == LINEAR_KEYS + 1 {
                // One allocation: growing key by key would take several, rehashing each time.
                self.index.reserve(2 * LINEAR_KEYS, |&(h, _)| spread(h));
                for (i, (k, _)) in (0..).zip(list.iter()) {
                    let hash = short_hash(&self.state, k);
                    self.index
                        .insert_unique(spread(hash), (hash, i), |&(h, _)| spread(h));
                }
            }
            return None;
        };
        let hash = short_hash(&self.state, key);
        let entry = self.index.entry(
            spread(hash),
            |&(h, i)| h == hash && key_eq(&list[i as usize].0, key),
            |&(h, _)| spread(h),
        );
        match entry {
            Entry::Occupied(found) => Some(list[found.get().1 as usize].1),
            Entry::Vacant(vacant) => {
                vacant.insert((hash, position));
                list.push((key.clone(), at));
                None
            }
        }
    }

    /// Empty, but keeping the allocations for the next object.
    fn clear(&mut self) {
        self.list.clear();
        // Clearing takes time in the table's capacity, so a big object's table must not pass to
        // the small ones after it: each would pay to clear it.
        if self.index.capacity() > 4 * self.index.len() {
            self.index = HashTable::new();
        } else {
            self.index.clear();
        }
    }
}

/// The low 32 bits of `key`'s hash.
#[expect(
    clippy::cast_possible_truncation,
    reason = "the low 32 bits are the point"
)]
fn short_hash(state: &RandomState, key: &[u8]) -> u32 {
    state.hash_one(key) as u32
}

/// How many of the eight bytes in `word`, read little-endian, are ASCII digits before the first
/// that is not. XOR with `0x30` turns a digit into 0 to 9, and a byte is a digit when neither it
/// nor it plus `0x76` has its top bit set. Adding `0x76` carries into the next byte only from
/// one that is `0x8A` or more after the XOR, which is no digit itself, so the bytes before the
/// first non-digit are always right.
fn digit_run(word: u64) -> usize {
    let x = word ^ 0x3030_3030_3030_3030;
    let other = (x | x.wrapping_add(0x7676_7676_7676_7676)) & 0x8080_8080_8080_8080;
    other.trailing_zeros() as usize / 8
}

/// `hash` in both halves of a `u64`: hashbrown picks the bucket from the low bits and its 7-bit
/// tag from the top ones.
fn spread(hash: u32) -> u64 {
    u64::from(hash) * 0x1_0000_0001
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    /// A value must come next.
    Value,
    /// Just after `[`: a value or `]`.
    ArrayFirst,
    /// Just after `,` in an array: a value, or `]` where trailing commas are allowed.
    ArrayNext,
    /// Just after `{`: a key or `}`.
    ObjectFirst,
    /// Just after `,` in an object: a key, or `}` where trailing commas are allowed.
    ObjectNext,
    /// After a key: `:`.
    Colon,
    /// After a value inside a container: `,` or the closing bracket.
    AfterValue,
    /// The document's value is complete.
    Done,
}

#[derive(Clone, Copy)]
struct Resume {
    state: State,
    value_end: usize,
    token_start: Option<usize>,
}

// Expand the grammar inside both loops so the first pass does not decode a step result on
// every token. Only the failure branches record the position needed by continuation.
macro_rules! grammar_step {
    ($parser:ident, $state:ident, $end:ident, $read:ident, $done:expr) => {
        match $state {
            State::ArrayFirst | State::ArrayNext if $parser.peek() == Some(b']') => {
                $read!($parser.close(']', $state == State::ArrayNext))
            }
            State::Value | State::ArrayFirst | State::ArrayNext => $read!($parser.value()),
            State::ObjectFirst | State::ObjectNext if $parser.peek() == Some(b'}') => {
                $read!($parser.close('}', $state == State::ObjectNext))
            }
            State::ObjectFirst | State::ObjectNext => {
                $read!($parser.key());
                State::Colon
            }
            State::Colon if $parser.peek() == Some(b':') => {
                $parser.pos += 1;
                State::Value
            }
            State::Colon => $read!(Err($parser.unexpected("`:`"))),
            State::AfterValue => $read!($parser.after_value($end)),
            State::Done => $done,
        }
    };
}

/// Decode exactly one object key, using the same escape rules as the checker.
pub(crate) fn editor_key(text: &str, dialect: Dialect) -> Option<Cow<'_, str>> {
    let config = Config::new(dialect).rule(Rule::InvalidCodePoint, Severity::Off);
    let mut parser = Parser::<false>::new(text, 0, &config, None, None);
    let key = parser.read_key(true).ok()??;
    if parser.pos != text.len() {
        return None;
    }
    match key {
        Cow::Borrowed(bytes) => std::str::from_utf8(bytes).ok().map(Cow::Borrowed),
        Cow::Owned(bytes) => String::from_utf8(bytes).ok().map(Cow::Owned),
    }
}

impl<'a, 's, const SCAN: bool> Parser<'a, 's, SCAN> {
    fn new(
        text: &'a str,
        pos: usize,
        config: &Config,
        sink: Option<&'s mut dyn FnMut(Event<'a>)>,
        scan: Option<&'s mut Scan>,
    ) -> Self {
        let dialect = config.dialect();
        Self {
            text,
            bytes: text.as_bytes(),
            pos,
            dialect,
            json5: dialect.json5(),
            json_lines: dialect == Dialect::JsonLines,
            duplicate_key: config.severity(Rule::DuplicateKey),
            invalid_number: config.severity(Rule::InvalidNumber),
            invalid_code_point: config.severity(Rule::InvalidCodePoint),
            lookahead_from: if config.severity(Rule::InvalidCodePoint).is_on() {
                // Read at least 1/64 of this scan before searching ahead, so a syntax error near
                // the start cannot force work on an unbounded suffix.
                pos + (text.len() - pos).div_ceil(64)
            } else {
                usize::MAX
            },
            non_ascii_stops: 0,
            scan_start: pos,
            max_depth: config.max_depth,
            problems: Vec::new(),
            stack: Vec::new(),
            depth: 0,
            events: sink,
            scan,
            endings: Endings {
                severity: config.severity(Rule::MixedLineEndings),
                first: None,
                reported: false,
            },
            cr_mask: 0,
            lf_fast: dialect != Dialect::JsonLines,
            suppressions: Vec::new(),
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    /// In JSON Lines, the length of the line ending at the current position: 1 for `\n`, 2 for
    /// `\r\n`. A CR before the LF belongs to the line ending, so positions do not depend on
    /// which one a file uses.
    fn line_end(&self) -> Option<usize> {
        self.line_end_at(self.pos)
    }

    fn line_end_at(&self, at: usize) -> Option<usize> {
        if !self.json_lines {
            return None;
        }
        match self.bytes.get(at..)? {
            [b'\n', ..] => Some(1),
            [b'\r', b'\n', ..] => Some(2),
            _ => None,
        }
    }

    fn char_at(&self, at: usize) -> char {
        self.text
            .get(at..)
            .and_then(|s| s.chars().next())
            .unwrap_or('\u{FFFD}')
    }

    fn fail(&self, kind: SyntaxKind) -> Fail {
        Fail::at(self.pos, kind)
    }

    /// The error for whatever sits at the current position when `expected` was needed.
    fn unexpected(&self, expected: &'static str) -> Fail {
        self.unexpected_at(self.pos, expected)
    }

    fn unexpected_at(&self, at: usize, expected: &'static str) -> Fail {
        if let Some(word) = self.word_at(at) {
            let word = word.to_owned();
            Fail::at(at, SyntaxKind::UnexpectedWord { word, expected })
        } else if at >= self.bytes.len() {
            Fail::at(at, SyntaxKind::UnexpectedEnd { expected })
        } else if self.line_end_at(at).is_some() {
            Fail::at(at, SyntaxKind::UnexpectedLineEnd { expected })
        } else {
            Fail::at(
                at,
                SyntaxKind::Unexpected {
                    found: self.char_at(at),
                    expected,
                },
            )
        }
    }

    /// The word starting at `at`, for a message to show whole: an ASCII letter, then ASCII
    /// letters, digits and `_`, at most 32 bytes. `None` when no letter is there, or when the
    /// run does not start and end at a token boundary, as in the `ish` of `trueish` or the
    /// `Tru` of `Trué`.
    fn word_at(&self, at: usize) -> Option<&'a str> {
        let part = |b: &u8| b.is_ascii_alphanumeric() || *b == b'_';
        let rest = self.bytes.get(at..)?;
        if !rest.first()?.is_ascii_alphabetic()
            || at.checked_sub(1).is_some_and(|i| part(&self.bytes[i]))
        {
            return None;
        }
        let len = rest.iter().take(33).take_while(|b| part(b)).count();
        // NOTE: a word over 32 bytes, or followed by a non-ASCII byte, shows as its first
        // letter only; show the whole word if users report long JSON5 identifiers shown that way.
        (len <= 32 && rest.get(len).is_none_or(u8::is_ascii)).then(|| &self.text[at..at + len])
    }

    /// Turn an end of file inside an open object or array, where the document's structure
    /// needed more, into an error that points back at the bracket still open.
    fn unclosed(&self, fail: &mut Fail) {
        let SyntaxKind::UnexpectedEnd { expected } = fail.kind else {
            return;
        };
        let structural = ["a value", "a key", "`:`", "`,` or `}`", "`,` or `]`"];
        let Some(frame) = self.top() else {
            return;
        };
        if fail.started.is_none() && structural.contains(&expected) {
            let open = match frame.container {
                Container::Object => '{',
                Container::Array => '[',
            };
            fail.kind = SyntaxKind::Unclosed { open, expected };
            fail.started = Some(frame.opened);
        }
    }

    #[cold]
    fn syntax_problem(&self, mut fail: Fail) -> Problem {
        self.unclosed(&mut fail);
        Problem {
            offset: fail.offset,
            end: self.syntax_end(&fail),
            severity: Severity::Error,
            detail: Detail::Syntax(SyntaxError {
                kind: fail.kind,
                started: fail.started,
            }),
        }
    }

    /// `hint` says whether the larger dialect really reads the syntax at `at`, so that the
    /// message may point to it. JSON Lines gets none: no larger dialect extends it, and a
    /// file checked in parts must report what one pass does.
    ///
    /// This and the hint helpers below run only on a syntax error. `#[cold]` keeps them out of
    /// the scanning loops they are called from, which they otherwise slowed by 1.4 to 3.2% in
    /// instructions on clean files.
    #[cold]
    fn not_allowed(&self, at: usize, what: Message, hint: bool) -> Fail {
        Fail::at(
            at,
            SyntaxKind::NotAllowed {
                what,
                dialect: self.dialect,
                hint: hint && !self.json_lines,
            },
        )
    }

    /// A single-quoted string at `at`, which only JSON5 allows; the hint holds only when JSON5
    /// reads the string to its closing quote.
    #[cold]
    fn single_quoted(&mut self, at: usize) -> Fail {
        let hint = self.json5_reads(at, |p| p.string(b'\'', false).map(|_| true));
        self.not_allowed(at, SINGLE_QUOTES_NOT_ALLOWED, hint)
    }

    /// Whether JSON5 reads the token at `at`: `scan` runs from there with JSON5's rules and
    /// says whether the token it read ends where it should. The parser's state is restored.
    /// Never in JSON Lines, which gets no hint.
    #[cold]
    fn json5_reads(
        &mut self,
        at: usize,
        scan: impl FnOnce(&mut Self) -> Result<bool, Fail>,
    ) -> bool {
        if self.json_lines {
            return false;
        }
        let (pos, json5, problems) = (self.pos, self.json5, self.problems.len());
        self.pos = at;
        self.json5 = true;
        let reads = scan(self).unwrap_or(false);
        self.problems.truncate(problems);
        (self.pos, self.json5) = (pos, json5);
        reads
    }

    /// A number form only JSON5 allows, starting at `start`. The hint holds only when JSON5
    /// reads the number whole: not `0x`, `+x` or `5.e`, and not `NaNx` or `0x1g`, where the
    /// token runs on into a word.
    #[cold]
    fn json5_number(&mut self, start: usize, what: Message) -> Fail {
        let hint = self.json5_reads(start, |p| {
            p.number()?;
            let c = p.char_at(p.pos);
            Ok(p.pos == p.bytes.len() || !(c == '\\' || is_identifier_part(c)))
        });
        self.not_allowed(start, what, hint)
    }

    /// A comment at the parser's position in a dialect without them. Only a block comment can
    /// fail to end, and then JSONC rejects it too. JSON Lines gets no hint, so it skips the
    /// search to the end of the text.
    #[cold]
    fn comment_not_allowed(&self) -> Fail {
        let hint = !self.json_lines
            && (self.bytes[self.pos + 1] == b'/'
                || memchr::memmem::find(&self.bytes[self.pos + 2..], b"*/").is_some());
        self.not_allowed(self.pos, COMMENTS_NOT_ALLOWED, hint)
    }

    fn emit(&mut self, offset: usize, kind: EventKind<'a>) {
        if let Some(sink) = &mut self.events {
            sink(Event { offset, kind });
        }
    }

    /// Where the text a syntax error is about ends: after the word for an unexpected word, after
    /// the character at the error for most others, and nowhere past the offset when the error
    /// is about a place between characters, such as a missing `,` or the end of a line.
    #[cold]
    fn syntax_end(&self, fail: &Fail) -> usize {
        let at = fail.offset;
        match &fail.kind {
            SyntaxKind::UnexpectedWord { word, .. } => at + word.len(),
            SyntaxKind::UnexpectedEnd { .. }
            | SyntaxKind::UnexpectedLineEnd { .. }
            | SyntaxKind::Unclosed { .. }
            | SyntaxKind::MissingComma
            | SyntaxKind::UnterminatedString
            | SyntaxKind::UnterminatedComment => at,
            _ => match self.text.get(at..).and_then(|rest| rest.chars().next()) {
                // A line break would put the end on the next line.
                Some('\n' | '\r' | '\u{2028}' | '\u{2029}') | None => at,
                Some(c) => at + c.len_utf8(),
            },
        }
    }

    fn report(&mut self, offset: usize, end: usize, severity: Severity, detail: Detail) {
        if severity.is_on() {
            self.problems.push(Problem {
                offset,
                end,
                severity,
                detail,
            });
        }
    }

    /// Take note of the line ending of kind `eol` at `at`: the first one decides what the others
    /// must match.
    #[inline]
    fn ending(&mut self, at: usize, eol: Eol) {
        // An ending that is not the one `--fix` writes is always looked at, for the fix to edit.
        let known = self.endings.first == Some(eol);
        if !known || target_ending(eol, self.dialect) != eol {
            self.ending_differs(at, eol);
        }
    }

    #[inline(never)]
    fn ending_differs(&mut self, at: usize, eol: Eol) {
        let first = if let Some(first) = self.endings.first {
            first
        } else {
            // Only an ending with a CR gets here before it is known, so an LF before it makes
            // LF the first.
            let lf_before = eol != Eol::Lf && memchr::memchr(b'\n', &self.bytes[..at]).is_some();
            let first = if lf_before { Eol::Lf } else { eol };
            self.endings.first = Some(first);
            if first != Eol::Lf {
                // Every ending is of interest from here on.
                self.cr_mask = u8::MAX;
                self.lf_fast = false;
            }
            first
        };
        if eol != first && !self.endings.reported {
            self.endings.reported = true;
            let end = at + eol.len();
            self.report(at, end, self.endings.severity, Detail::MixedLineEndings);
            if !SCAN {
                self.endings.severity = Severity::Off;
                self.cr_mask = 0;
                self.lf_fast = !self.json_lines;
            }
        }
        let target = target_ending(first, self.dialect);
        if SCAN
            && eol != target
            && let Some(scan) = self.scan.as_deref_mut()
        {
            let (mut at, mut len) = (at, eol.len());
            // When the fix writes LF, a CR before a CRLF that is no ending itself (white space in
            // JSON Lines, text in a JWCC line comment) goes too, or it would pair with that LF.
            // A CR that is an ending has an edit of its own, which `stop` keeps clear of.
            if eol == Eol::CrLf && target == Eol::Lf {
                let stop = scan.endings.last().map_or(0, |&(a, l)| a + l);
                while at > stop && self.bytes[at - 1] == b'\r' {
                    (at, len) = (at - 1, len + 1);
                }
            }
            scan.endings.push((at, len));
        }
    }

    /// The line endings in `bytes[from..to]`: a CRLF, an LF, or a CR that does not start a CRLF.
    #[inline(never)]
    fn endings_in(&mut self, from: usize, to: usize) {
        let mut i = from;
        while let Some(rest) = self.bytes.get(i..to)
            && let Some(found) = memchr::memchr2(b'\n', b'\r', rest)
        {
            let at = i + found;
            i = at + 1;
            let (at, eol) = match self.bytes[at] {
                // The LF after it takes the pair.
                b'\r' if self.bytes.get(i) == Some(&b'\n') => continue,
                b'\r' => (at, Eol::Cr),
                // The CR can be before the range: a JWCC line comment ends at its LF.
                _ if at > 0 && self.bytes[at - 1] == b'\r' => (at - 1, Eol::CrLf),
                _ => (at, Eol::Lf),
            };
            self.ending(at, eol);
        }
    }

    fn byte_order_mark(&mut self, severity: Severity) {
        if self.text.starts_with('\u{FEFF}') {
            self.report(0, '\u{FEFF}'.len_utf8(), severity, Detail::ByteOrderMark);
            self.pos = '\u{FEFF}'.len_utf8();
        }
    }

    // --- documents -------------------------------------------------------------------------

    /// One document. A document only ends with every container closed, so in JSON Lines each
    /// line starts with an empty stack.
    fn document(&mut self, resume: Option<&mut Option<Resume>>) -> Result<(), Fail> {
        let mut state = State::Value;
        loop {
            let value_end = self.pos;
            if let Err(fail) = self.trivia() {
                if let Some(resume) = resume {
                    *resume = Some(Resume {
                        state,
                        value_end,
                        token_start: None,
                    });
                }
                return Err(fail);
            }
            let token_start = self.pos;
            macro_rules! read {
                ($read:expr) => {
                    match $read {
                        Ok(value) => value,
                        Err(fail) => {
                            if let Some(resume) = resume {
                                *resume = Some(Resume {
                                    state,
                                    value_end,
                                    token_start: Some(token_start),
                                });
                            }
                            return Err(fail);
                        }
                    }
                };
            }
            state = grammar_step!(self, state, value_end, read, {
                read!(self.document_end());
                return Ok(());
            });
        }
    }

    fn document_step(&mut self, state: State, value_end: usize) -> Result<Option<State>, Fail> {
        macro_rules! read {
            ($read:expr) => {
                $read?
            };
        }
        Ok(Some(grammar_step!(
            self,
            state,
            value_end,
            read,
            return self.document_end().map(|()| None)
        )))
    }

    fn document_end(&self) -> Result<(), Fail> {
        match self.peek() {
            None => Ok(()),
            Some(_) if self.line_end().is_some() => Ok(()),
            Some(_) if self.json_lines => Err(self.unexpected("the end of the line")),
            Some(_) => Err(self.unexpected("the end of the file")),
        }
    }

    /// The innermost open container.
    fn top(&self) -> Option<&Frame<'a>> {
        self.stack.get(self.depth.wrapping_sub(1))
    }

    fn top_mut(&mut self) -> Option<&mut Frame<'a>> {
        self.stack.get_mut(self.depth.wrapping_sub(1))
    }

    /// The state after a complete value.
    fn state_after_value(&self) -> State {
        if self.depth == 0 {
            State::Done
        } else {
            State::AfterValue
        }
    }

    /// `,` or the closing bracket after a value that ended at `value_end`.
    #[expect(
        clippy::inline_always,
        reason = "sharing the grammar otherwise leaves this call in the release parser loop"
    )]
    #[inline(always)]
    fn after_value(&mut self, value_end: usize) -> Result<State, Fail> {
        let object = self.top().is_some_and(|f| f.container == Container::Object);
        match self.peek() {
            Some(b',') => {
                if SCAN && let Some(scan) = self.scan.as_deref_mut() {
                    scan.last_comma = self.pos;
                    if object && scan.keep_members {
                        let start = self.depth.checked_sub(1).and_then(|d| scan.starts.get(d));
                        scan.members.push(Member {
                            start: start.copied().unwrap_or(0),
                            end: value_end,
                            comma: self.pos,
                        });
                    }
                }
                self.pos += 1;
                if let Some(frame) = self.top_mut() {
                    frame.element_index += 1;
                }
                Ok(if object {
                    State::ObjectNext
                } else {
                    State::ArrayNext
                })
            }
            Some(b'}') if object => self.close('}', false),
            Some(b']') if !object => self.close(']', false),
            Some(b) if self.starts_item(b, object) => {
                Err(Fail::at(value_end, SyntaxKind::MissingComma))
            }
            _ => Err(self.unexpected(if object { "`,` or `}`" } else { "`,` or `]`" })),
        }
    }

    /// Whether `b`, at the current position, can start the next key in an object or the next
    /// value in an array, in any dialect: a sign that a `,` is missing before it.
    fn starts_item(&self, b: u8, object: bool) -> bool {
        if object {
            matches!(b, b'"' | b'\'') || self.identifier_start(self.pos)
        } else {
            matches!(
                b,
                b'{' | b'[' | b'"' | b'\'' | b'-' | b'+' | b'.' | b'0'
                    ..=b'9' | b't' | b'f' | b'n' | b'I' | b'N'
            )
        }
    }

    fn close(&mut self, close: char, after_comma: bool) -> Result<State, Fail> {
        if after_comma && !self.dialect.trailing_commas() {
            if SCAN && let Some(scan) = self.scan.as_deref_mut() {
                scan.commas.push((scan.last_comma, self.pos));
            } else {
                return Err(self.fail(SyntaxKind::TrailingComma {
                    close,
                    dialect: self.dialect,
                }));
            }
        }
        self.emit(self.pos, EventKind::End);
        self.pos += 1;
        if let Some(depth) = self.depth.checked_sub(1) {
            self.depth = depth;
            self.stack[depth].keys.clear();
        }
        Ok(self.state_after_value())
    }

    fn open(&mut self, container: Container) -> Result<State, Fail> {
        if self.depth >= self.max_depth {
            let limit = self.max_depth;
            return Err(Fail::at(self.pos, SyntaxKind::TooDeep { limit }));
        }
        if let Some(frame) = self.stack.get_mut(self.depth) {
            frame.container = container;
            frame.opened = self.pos;
            frame.current_key = Key::Borrowed(&[]);
            frame.element_index = 0;
        } else {
            self.stack.push(Frame {
                container,
                opened: self.pos,
                keys: Keys::default(),
                current_key: Key::Borrowed(&[]),
                element_index: 0,
            });
        }
        self.depth += 1;
        let kind = match container {
            Container::Object => EventKind::ObjectStart,
            Container::Array => EventKind::ArrayStart,
        };
        self.emit(self.pos, kind);
        self.pos += 1;
        Ok(match container {
            Container::Object => State::ObjectFirst,
            Container::Array => State::ArrayFirst,
        })
    }

    #[expect(
        clippy::inline_always,
        reason = "sharing the grammar otherwise leaves this call in the release parser loop"
    )]
    #[inline(always)]
    fn value(&mut self) -> Result<State, Fail> {
        let start = self.pos;
        let Some(b) = self.peek() else {
            return Err(self.unexpected("a value"));
        };
        let kind = match b {
            b'{' => return self.open(Container::Object),
            b'[' => return self.open(Container::Array),
            b'"' | b'\'' if b == b'"' || self.json5 => {
                // Decoded only when events are wanted; scanning is enough otherwise.
                let value = self.string(b, self.events.is_some())?;
                match value {
                    Some(value) => EventKind::String(path::text(value)),
                    None => return Ok(self.state_after_value()),
                }
            }
            b'\'' => return Err(self.single_quoted(self.pos)),
            b'-' | b'+' | b'.' | b'0'..=b'9' | b'I' | b'N' => {
                self.number()?;
                // Sliced only when events are wanted: the slice checks char boundaries.
                if self.events.is_none() {
                    return Ok(self.state_after_value());
                }
                EventKind::Number(&self.text[start..self.pos])
            }
            b't' => {
                self.literal::<4>("`true`", "a value")?;
                EventKind::Bool(true)
            }
            b'f' => {
                self.literal::<5>("`false`", "a value")?;
                EventKind::Bool(false)
            }
            b'n' => {
                self.literal::<4>("`null`", "a value")?;
                EventKind::Null
            }
            _ => return Err(self.unexpected("a value")),
        };
        self.emit(start, kind);
        Ok(self.state_after_value())
    }

    fn json_lines(&mut self, final_newline: Severity) -> Result<(), Fail> {
        let len = self.bytes.len();
        while self.pos < len {
            let line_start = self.pos;
            self.trivia()?;
            match self.peek() {
                None => return Err(Fail::at(line_start, SyntaxKind::BlankLine)),
                Some(_) if self.line_end().is_some() => {
                    return Err(Fail::at(line_start, SyntaxKind::BlankLine));
                }
                Some(_) => self.document(None)?,
            }
            if let Some(len) = self.line_end() {
                if self.endings.severity.is_on() {
                    self.ending(self.pos, if len == 1 { Eol::Lf } else { Eol::CrLf });
                }
                self.pos += len;
            } else {
                self.report(len, len, final_newline, Detail::MissingFinalNewline);
            }
        }
        Ok(())
    }

    // --- keys and duplicates ---------------------------------------------------------------

    #[expect(
        clippy::inline_always,
        reason = "sharing the grammar otherwise leaves this call in the release parser loop"
    )]
    #[inline(always)]
    fn key(&mut self) -> Result<(), Fail> {
        let start = self.pos;
        // Without the duplicate check, quoted keys are only scanned: nothing reads their value.
        let track_keys = self.duplicate_key.is_on();
        let key = self
            .read_key(track_keys || self.events.is_some())?
            .unwrap_or(Key::Borrowed(&[]));
        // Only duplicate-key paths read a key after this, so without the check it moves into
        // its event uncopied.
        if !track_keys {
            if self.events.is_some() {
                self.emit(start, EventKind::Key(key));
            }
            return Ok(());
        }
        if self.events.is_some() {
            self.emit(start, EventKind::Key(key.clone()));
        }
        self.check_duplicate(start, &key);
        if SCAN
            && let Some(scan) = self.scan.as_deref_mut()
            && let Some(top) = self.depth.checked_sub(1)
        {
            if scan.starts.len() <= top {
                scan.starts.resize(top + 1, 0);
            }
            if let Some(slot) = scan.starts.get_mut(top) {
                *slot = start;
            }
        }
        if let Some(frame) = self.top_mut() {
            frame.current_key = key;
        }
        Ok(())
    }

    /// Read the key at the current position. A quoted key comes back as `None` unless `decode`
    /// is set; an unquoted one is always decoded.
    fn read_key(&mut self, decode: bool) -> Result<Option<Key<'a>>, Fail> {
        let start = self.pos;
        match self.peek() {
            Some(b'"') => self.string(b'"', decode),
            Some(b'\'') if self.json5 => self.string(b'\'', decode),
            Some(b'\'') => Err(self.single_quoted(start)),
            Some(_) if self.identifier_start(start) => {
                if !self.json5 {
                    let hint = self.json5_reads(start, |p| p.identifier().map(|_| true));
                    return Err(self.not_allowed(start, UNQUOTED_KEYS_NOT_ALLOWED, hint));
                }
                self.identifier().map(Some)
            }
            _ => Err(self.unexpected("a key")),
        }
    }

    /// Report `key`, found at `start`, if the current object already has it; record it if not.
    #[inline]
    fn check_duplicate(&mut self, start: usize, key: &Key<'a>) {
        if let Some(frame) = self.top_mut()
            && let Some(first) = frame.keys.first_or_insert(key, start)
        {
            self.duplicate_problem(start, first, key);
        }
    }

    #[cold]
    fn duplicate_problem(&mut self, start: usize, first: usize, key: &Key<'a>) {
        // Each open container's step to its child, then the duplicate key itself.
        let stack = &self.stack[..self.depth];
        let path = path::path_of(stack.len(), |i| match stack.get(i + 1) {
            None => PathStep::Key(key),
            Some(_) => match stack[i].container {
                Container::Object => PathStep::Key(&stack[i].current_key),
                Container::Array => PathStep::Index(stack[i].element_index),
            },
        });
        self.report(
            start,
            self.pos,
            self.duplicate_key,
            Detail::DuplicateKey { first, path },
        );
    }

    fn identifier_start(&self, at: usize) -> bool {
        let c = self.char_at(at);
        c == '\\' || is_identifier_start(c)
    }

    /// A JSON5 identifier key, decoded.
    fn identifier(&mut self) -> Result<Key<'a>, Fail> {
        let start = self.pos;
        // Only a key with an escape needs its own copy; the rest borrow from the text.
        let mut decoded: Option<String> = None;
        while self.pos < self.bytes.len() {
            let escaped = self.bytes[self.pos] == b'\\';
            let (c, len) = if escaped {
                if self.bytes.get(self.pos + 1) != Some(&b'u') {
                    return Err(self.fail(SyntaxKind::InvalidEscape {
                        found: self.char_at(self.pos + 1),
                    }));
                }
                let Some(unit) = self.hex(self.pos + 2, 4) else {
                    return Err(self.fail(SyntaxKind::InvalidUnicodeEscape));
                };
                if is_high_surrogate(unit)
                    && self.bytes.get(self.pos + 6..self.pos + 8) == Some(b"\\u")
                    && let Some(low) = self.hex(self.pos + 8, 4)
                    && is_low_surrogate(low)
                {
                    let code_point = 0x10000 + ((unit - 0xD800) << 10) + (low - 0xDC00);
                    (char::from_u32(code_point).unwrap_or('\u{FFFD}'), 12)
                } else {
                    (char::from_u32(unit).unwrap_or('\u{FFFD}'), 6)
                }
            } else {
                let c = self.char_at(self.pos);
                (c, c.len_utf8())
            };
            let fits = if self.pos == start {
                is_identifier_start(c)
            } else {
                is_identifier_part(c)
            };
            if !fits {
                if self.pos == start {
                    return Err(self.unexpected("a key"));
                }
                break;
            }
            if let Some(buffer) = &mut decoded {
                buffer.push(c);
            } else if escaped {
                let mut buffer = self.text[start..self.pos].to_owned();
                buffer.push(c);
                decoded = Some(buffer);
            }
            self.pos += len;
        }
        Ok(match decoded {
            Some(buffer) => Cow::Owned(buffer.into_bytes()),
            None => Cow::Borrowed(&self.bytes[start..self.pos]),
        })
    }

    // --- strings ---------------------------------------------------------------------------

    /// Scan a string starting at its quote. With `decode`, return its value; without, `None`.
    fn string(&mut self, quote: u8, decode: bool) -> Result<Option<Key<'a>>, Fail> {
        let start = self.pos;
        self.pos += 1;
        let mut decoded: Option<Vec<u8>> = None;
        let mut run_start = self.pos;
        let mut ascii_only = self.lookahead_from != usize::MAX;
        let mut stops = string_stops(quote, self.json5, ascii_only);
        loop {
            self.pos += plain_bytes(&self.bytes[self.pos..], stops, quote, ascii_only);
            let Some(b) = self.peek() else {
                return Err(Fail::inside(
                    self.pos,
                    SyntaxKind::UnterminatedString,
                    start,
                ));
            };
            match b {
                _ if b == quote => {
                    let value = match decoded {
                        Some(mut buffer) => {
                            buffer.extend_from_slice(&self.bytes[run_start..self.pos]);
                            Some(Cow::Owned(buffer))
                        }
                        None if decode => Some(Cow::Borrowed(&self.bytes[start + 1..self.pos])),
                        None => None,
                    };
                    self.pos += 1;
                    return Ok(value);
                }
                b'\\' => {
                    let buffer = decode.then(|| {
                        let buffer = decoded.get_or_insert_with(Vec::new);
                        buffer.extend_from_slice(&self.bytes[run_start..self.pos]);
                        buffer
                    });
                    let code_point = self.escape(start)?;
                    if let (Some(buffer), Some(code_point)) = (buffer, code_point) {
                        push_wtf8(buffer, code_point);
                    }
                    run_start = self.pos;
                }
                b'\n' | b'\r' => {
                    return Err(Fail::inside(self.pos, SyntaxKind::LineBreakInString, start));
                }
                // Outside JSON5 only: string_stops lets JSON5 pass control characters.
                0..0x20 => {
                    debug_assert!(!self.json5);
                    return Err(self.fail(SyntaxKind::ControlCharacter {
                        found: char::from(b),
                    }));
                }
                // Past ASCII: string_stops stops there only with the invalid-code-point check on.
                _ => {
                    debug_assert!(b >= 0x80 && self.invalid_code_point.is_on());
                    // Past the last noncharacter found, in text dense past ASCII: find the next
                    // one. Without one, the rest of this string and every string after it pass
                    // bytes past ASCII as plain JSON does. Sparse text keeps stopping here, which
                    // costs less than a search.
                    self.non_ascii_stops += 1;
                    if self.pos >= self.lookahead_from
                        && dense_past_ascii(self.non_ascii_stops, self.pos - self.scan_start)
                    {
                        self.lookahead_from = find_noncharacter(&self.text[self.pos..])
                            .map_or(usize::MAX, |at| self.pos + at);
                        if self.lookahead_from == usize::MAX {
                            ascii_only = false;
                            stops = string_stops(quote, self.json5, false);
                        }
                    }
                    let c = self.char_at(self.pos);
                    if is_noncharacter(u32::from(c)) {
                        self.report(
                            self.pos,
                            self.pos + c.len_utf8(),
                            self.invalid_code_point,
                            Detail::InvalidCodePoint {
                                code_point: u32::from(c),
                            },
                        );
                    }
                    self.pos += c.len_utf8();
                }
            }
        }
    }

    /// Read the escape at the current backslash and return the code point it stands for (a lone
    /// surrogate included), or `None` for a line continuation.
    fn escape(&mut self, string_start: usize) -> Result<Option<u32>, Fail> {
        let at = self.pos;
        let Some(b) = self.bytes.get(at + 1).copied() else {
            return Err(Fail::inside(
                self.bytes.len(),
                SyntaxKind::UnterminatedString,
                string_start,
            ));
        };
        self.pos += 2;
        let simple = match b {
            b'"' => Some('"'),
            b'\\' => Some('\\'),
            b'/' => Some('/'),
            b'b' => Some('\u{8}'),
            b'f' => Some('\u{c}'),
            b'n' => Some('\n'),
            b'r' => Some('\r'),
            b't' => Some('\t'),
            _ => None,
        };
        if let Some(c) = simple {
            return Ok(Some(u32::from(c)));
        }
        if b == b'u' {
            return self.unicode_escape(at).map(Some);
        }
        if !self.json5 {
            return Err(Fail::at(
                at,
                SyntaxKind::InvalidEscape {
                    found: self.char_at(at + 1),
                },
            ));
        }
        match b {
            b'v' => Ok(Some(0xB)),
            // `\0` may not be followed by a digit: JSON5 has no octal escapes.
            b'0' if self.peek().is_some_and(|d| d.is_ascii_digit()) => {
                Err(Fail::at(at, SyntaxKind::InvalidEscape { found: '0' }))
            }
            b'0' => Ok(Some(0)),
            b'1'..=b'9' => Err(Fail::at(
                at,
                SyntaxKind::InvalidEscape {
                    found: char::from(b),
                },
            )),
            b'x' => {
                let Some(value) = self.hex(self.pos, 2) else {
                    return Err(Fail::at(at, SyntaxKind::InvalidHexEscape));
                };
                self.pos += 2;
                Ok(Some(value))
            }
            // Line continuations: the backslash and the line break vanish.
            b'\n' => {
                if self.cr_mask != 0 {
                    self.ending(at + 1, Eol::Lf);
                }
                Ok(None)
            }
            b'\r' => {
                let crlf = self.peek() == Some(b'\n');
                if crlf {
                    self.pos += 1;
                }
                if self.cr_mask != 0 {
                    self.ending(at + 1, if crlf { Eol::CrLf } else { Eol::Cr });
                }
                Ok(None)
            }
            // Any other character stands for itself: `\'` among them.
            _ => {
                let c = self.char_at(at + 1);
                self.pos = at + 1 + c.len_utf8();
                let code_point = u32::from(c);
                if is_noncharacter(code_point) {
                    self.report(
                        at,
                        self.pos,
                        self.invalid_code_point,
                        Detail::InvalidCodePoint { code_point },
                    );
                }
                Ok(if c == '\u{2028}' || c == '\u{2029}' {
                    None
                } else {
                    Some(code_point)
                })
            }
        }
    }

    /// The `\uXXXX` escape whose backslash is at `at`, with the current position just after
    /// the `u`. Joins a surrogate pair written as two escapes; a lone surrogate comes back as it is.
    fn unicode_escape(&mut self, at: usize) -> Result<u32, Fail> {
        let Some(unit) = self.hex(self.pos, 4) else {
            return Err(Fail::at(at, SyntaxKind::InvalidUnicodeEscape));
        };
        self.pos += 4;
        let code_point = if is_high_surrogate(unit)
            && self.bytes.get(self.pos..self.pos + 2) == Some(b"\\u")
            && let Some(low) = self.hex(self.pos + 2, 4)
            && is_low_surrogate(low)
        {
            self.pos += 6;
            0x10000 + ((unit - 0xD800) << 10) + (low - 0xDC00)
        } else {
            unit
        };
        if is_surrogate(code_point) || is_noncharacter(code_point) {
            self.report(
                at,
                self.pos,
                self.invalid_code_point,
                Detail::InvalidCodePoint { code_point },
            );
        }
        Ok(code_point)
    }

    /// The value of `digits` hex digits at `at`, if they are all there.
    fn hex(&self, at: usize, digits: usize) -> Option<u32> {
        let text = self.text.get(at..at + digits)?;
        if !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u32::from_str_radix(text, 16).ok()
    }

    // --- numbers and literals --------------------------------------------------------------

    fn number(&mut self) -> Result<(), Fail> {
        let start = self.pos;
        match self.peek() {
            Some(b'+') if !self.json5 => {
                return Err(self.json5_number(start, NUMBER_FORM_NOT_ALLOWED));
            }
            Some(b'+' | b'-') => self.pos += 1,
            _ => {}
        }
        match self.peek() {
            Some(b'I') => self.nan_or_infinity::<8>(start, "`Infinity`"),
            Some(b'N') => self.nan_or_infinity::<3>(start, "`NaN`"),
            Some(b'0') if matches!(self.bytes.get(self.pos + 1), Some(b'x' | b'X')) => {
                self.hex_number(start)
            }
            _ => self.decimal_number(start),
        }
    }

    /// The rest of a JSON5 hex number such as `-0x1F`, from its `0x`. `start` is at the sign.
    fn hex_number(&mut self, start: usize) -> Result<(), Fail> {
        if !self.json5 {
            return Err(self.json5_number(start, NUMBER_FORM_NOT_ALLOWED));
        }
        self.pos += 2;
        let hex_start = self.pos;
        while self.peek().is_some_and(|b| b.is_ascii_hexdigit()) {
            self.pos += 1;
        }
        if self.pos == hex_start {
            return Err(self.unexpected("a hex digit"));
        }
        self.check_hex(start, hex_start);
        Ok(())
    }

    /// The rest of a decimal number such as `-1.5e3`, after its sign. `start` is at the sign.
    fn decimal_number(&mut self, start: usize) -> Result<(), Fail> {
        let int_start = self.pos;
        let int_digits = if self.peek() == Some(b'0') {
            self.pos += 1;
            if self.peek().is_some_and(|b| b.is_ascii_digit()) {
                return Err(Fail::at(int_start, SyntaxKind::LeadingZero));
            }
            true
        } else {
            self.skip_digits()
        };
        let mut has_dot = false;
        if self.peek() == Some(b'.') {
            let fraction_digits = self.bytes.get(self.pos + 1).is_some_and(u8::is_ascii_digit);
            if !int_digits && !fraction_digits {
                // A point with no digit on either side, such as `-.`, is no value at all.
                return Err(self.unexpected_at(int_start, "a value"));
            }
            if !self.json5 && int_digits != fraction_digits {
                // Only JSON5 allows a point with digits on one side alone, as in `.5` and `5.`.
                return Err(self.json5_number(start, NUMBER_FORM_NOT_ALLOWED));
            }
            self.pos += 1;
            self.skip_digits();
            has_dot = true;
        } else if !int_digits {
            return Err(self.unexpected("a digit"));
        }
        let mut has_exp = false;
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !self.skip_digits() {
                return Err(self.unexpected("a digit"));
            }
            has_exp = true;
        }
        self.check_decimal(start, has_dot, has_exp);
        Ok(())
    }

    /// Skip a run of decimal digits; true if there was at least one.
    fn skip_digits(&mut self) -> bool {
        let rest = &self.bytes[self.pos..];
        let mut len = 0;
        // Eight bytes at a time while eight are left, for long runs such as canada.json's
        // `43.420273000000009`, then a byte at a time.
        while let Some(&eight) = rest.get(len..).and_then(<[u8]>::first_chunk::<8>) {
            let digits = digit_run(u64::from_le_bytes(eight));
            len += digits;
            if digits < 8 {
                self.pos += len;
                return len > 0;
            }
        }
        while len < rest.len() && rest[len].is_ascii_digit() {
            len += 1;
        }
        self.pos += len;
        len > 0
    }

    /// `NaN` or `Infinity`, which only JSON5 allows. `start` is at the sign, if there is one.
    fn nan_or_infinity<const N: usize>(
        &mut self,
        start: usize,
        word: &'static str,
    ) -> Result<(), Fail> {
        if !self.json5 {
            return Err(
                if self.text[self.pos..].starts_with(word.trim_matches('`')) {
                    self.json5_number(start, NAN_AND_INFINITY_NOT_ALLOWED)
                } else {
                    self.unexpected(self.after_sign(start))
                },
            );
        }
        self.literal::<N>(word, self.after_sign(start))
    }

    /// What a word at the current position stands in for: a value, or after a sign at `start`
    /// a digit, where no literal hint applies.
    fn after_sign(&self, start: usize) -> &'static str {
        if self.pos > start {
            "a digit"
        } else {
            "a value"
        }
    }

    /// A literal such as `null`. `word` comes in backticks, as an error message shows it; a
    /// different word whole in its place shows as found where `instead` was needed.
    /// `N` is the word's length without the backticks, so the match compares a known length
    /// inline instead of calling `memcmp`.
    #[inline]
    fn literal<const N: usize>(
        &mut self,
        word: &'static str,
        instead: &'static str,
    ) -> Result<(), Fail> {
        debug_assert_eq!(word.len(), N + 2, "{word} is not N bytes in backticks");
        if self.bytes[self.pos..].starts_with(&word.as_bytes()[1..=N]) {
            self.pos += N;
            return Ok(());
        }
        self.not_literal(word, instead)
    }

    /// The error for a [`Self::literal`] that does not match.
    // Out of line, so the match inlines without the error code: the whole function inlined into
    // `document` cost numbers.json and deep.json 2 to 4% more instructions, and a call for every
    // match cost rows.json 2% more time.
    #[cold]
    #[inline(never)]
    fn not_literal(&mut self, word: &'static str, instead: &'static str) -> Result<(), Fail> {
        let start = self.pos;
        for expected in word.trim_matches('`').bytes() {
            if self.peek() != Some(expected) {
                // A different word, such as `None` for `NaN`, shows whole; a cut-off `nul` or
                // `nul]` still says which literal it started.
                let other = self
                    .word_at(start)
                    .is_some_and(|w| start + w.len() > self.pos);
                return Err(if other {
                    self.unexpected_at(start, instead)
                } else {
                    self.unexpected(word)
                });
            }
            self.pos += 1;
        }
        Ok(())
    }

    fn check_decimal(&mut self, start: usize, has_dot: bool, has_exp: bool) {
        if !self.invalid_number.is_on() {
            return;
        }
        let text = &self.text[start..self.pos];
        if has_dot || has_exp {
            if (has_exp || text.len() > 308) && text.parse::<f64>().is_ok_and(f64::is_infinite) {
                self.report(
                    start,
                    self.pos,
                    self.invalid_number,
                    Detail::InvalidNumber { overflows: true },
                );
            }
            return;
        }
        let digits = text.trim_start_matches(['+', '-']).trim_start_matches('0');
        if digits.len() < SAFE_DECIMAL_DIGITS {
            return;
        }
        let overflows = digits.len() > 308 && text.parse::<f64>().is_ok_and(f64::is_infinite);
        let unsafe_integer = digits.len() > SAFE_DECIMAL_DIGITS
            || digits.parse::<u64>().is_ok_and(|n| n > MAX_SAFE_INTEGER);
        if overflows || unsafe_integer {
            self.report(
                start,
                self.pos,
                self.invalid_number,
                Detail::InvalidNumber { overflows },
            );
        }
    }

    fn check_hex(&mut self, start: usize, hex_start: usize) {
        if !self.invalid_number.is_on() {
            return;
        }
        let significant = self.text[hex_start..self.pos].trim_start_matches('0');
        let top = significant
            .as_bytes()
            .get(..14)
            .map(<[u8]>::to_ascii_lowercase);
        let overflows = significant.len() > DOUBLE_HEX_DIGITS
            || (significant.len() == DOUBLE_HEX_DIGITS
                && top.is_some_and(|top| top[..13].iter().all(|&b| b == b'f') && top[13] >= b'c'));
        let unsafe_integer = significant.len() > SAFE_HEX_DIGITS
            || u64::from_str_radix(significant, 16).is_ok_and(|n| n > MAX_SAFE_INTEGER);
        if overflows || unsafe_integer {
            self.report(
                start,
                self.pos,
                self.invalid_number,
                Detail::InvalidNumber { overflows },
            );
        }
    }

    // --- whitespace and comments -----------------------------------------------------------

    /// Skip white space and comments. Most calls find a token right away, so this inlined check
    /// returns at once unless the next byte is one [`Self::skip_trivia`] can act on in some
    /// dialect (see [`ends_trivia`]). It cut instructions by 21% on minified JSON.
    #[inline]
    fn trivia(&mut self) -> Result<(), Fail> {
        let Some(byte) = self.peek() else {
            return Ok(());
        };
        if ends_trivia(byte) {
            return Ok(());
        }
        // The two common runs before a token are skipped here, as the call costs more than they
        // do: one space, as after `:`, and a line break plus an indent of spaces.
        if byte == b' '
            && self
                .bytes
                .get(self.pos + 1)
                .is_some_and(|&b| ends_trivia(b))
        {
            self.pos += 1;
            return Ok(());
        }
        if byte == b'\n' && self.lf_fast {
            let rest = &self.bytes[self.pos + 1..];
            if let Some(run) = rest.iter().position(|&b| b != b' ')
                && ends_trivia(rest[run])
            {
                self.pos += 1 + run;
                return Ok(());
            }
        }
        self.skip_trivia()
    }

    #[inline(never)]
    fn skip_trivia(&mut self) -> Result<(), Fail> {
        loop {
            let Some(b) = self.peek() else { return Ok(()) };
            match b {
                b'\n' | b'\r' if self.line_end().is_some() => return Ok(()),
                b' ' | b'\t' | b'\r' | b'\n' => {
                    // The whole run at once, with one bounds check. In JSON Lines it stops
                    // before a CR or LF, which the arm above decides on.
                    let from = self.pos;
                    let rest = &self.bytes[from + 1..];
                    let mut seen = b;
                    let run = if self.json_lines {
                        rest.iter().position(|&b| !matches!(b, b' ' | b'\t'))
                    } else {
                        rest.iter().position(|&b| {
                            let white = matches!(b, b' ' | b'\t' | b'\r' | b'\n');
                            seen |= if white { b } else { 0 };
                            !white
                        })
                    };
                    let Some(run) = run else {
                        self.pos = self.bytes.len();
                        if seen & self.cr_mask != 0 {
                            self.endings_in(from, self.pos);
                        }
                        return Ok(());
                    };
                    self.pos += 1 + run;
                    if seen & self.cr_mask != 0 {
                        self.endings_in(from, self.pos);
                    }
                    if ends_trivia(rest[run]) {
                        return Ok(());
                    }
                }
                b'/' => match self.bytes.get(self.pos + 1) {
                    Some(b'/' | b'*') if !self.dialect.comments() => {
                        return Err(self.comment_not_allowed());
                    }
                    Some(b'/') => self.line_comment(),
                    Some(b'*') => self.block_comment()?,
                    _ => return Ok(()),
                },
                0x0B | 0x0C if self.json5 => self.pos += 1,
                0x80.. if self.json5 => {
                    let c = self.char_at(self.pos);
                    if !is_json5_space(c) {
                        return Ok(());
                    }
                    self.pos += c.len_utf8();
                }
                _ => return Ok(()),
            }
        }
    }

    /// Skip to the line terminator that ends a `//` comment, leaving it in place.
    fn line_comment(&mut self) {
        let start = self.pos;
        self.line_comment_end();
        self.suppression(start, self.pos, self.pos);
    }

    /// Note the comment from `start` to `end` if it is a suppression; its text ends at `body`.
    #[inline]
    fn suppression(&mut self, start: usize, body: usize, end: usize) {
        if suppress::marked(&self.bytes[start + 2..body]) {
            self.suppressions.push((start, end));
        }
    }

    fn line_comment_end(&mut self) {
        self.pos = line_comment_end(self.bytes, self.pos + 2, self.dialect);
        // The CR of a CRLF is in the comment, but the ending is the pair.
        if self.dialect.line_comment_ends_only_at_lf()
            && self.cr_mask != 0
            && self.pos < self.bytes.len()
            && self.bytes[self.pos - 1] == b'\r'
        {
            self.ending(self.pos - 1, Eol::CrLf);
        }
    }

    fn block_comment(&mut self) -> Result<(), Fail> {
        let start = self.pos;
        let mut from = self.pos + 2;
        while let Some(found) = memchr::memchr(b'*', &self.bytes[from..]) {
            let at = from + found;
            if self.bytes.get(at + 1) == Some(&b'/') {
                self.pos = at + 2;
                if self.cr_mask != 0 {
                    self.endings_in(start + 2, at);
                }
                self.suppression(start, at, self.pos);
                return Ok(());
            }
            from = at + 1;
        }
        Err(Fail::inside(
            self.bytes.len(),
            SyntaxKind::UnterminatedComment,
            start,
        ))
    }
}

/// Where a `//` comment whose text starts at `from` ends in `dialect`: at the line terminator
/// that ends it, left out, or at the end of the text. JWCC ends it at LF only, JSONC also at a
/// lone CR, and JSON5 also at U+2028 and U+2029.
#[expect(
    clippy::inline_always,
    reason = "plain inline left a call per comment: 0.9% more instructions with a comment per line"
)]
#[inline(always)]
pub(crate) fn line_comment_end(bytes: &[u8], mut from: usize, dialect: Dialect) -> usize {
    if dialect.line_comment_ends_only_at_lf() {
        return memchr::memchr(b'\n', &bytes[from..]).map_or(bytes.len(), |n| from + n);
    }
    while let Some(found) = memchr::memchr3(b'\n', b'\r', 0xE2, &bytes[from..]) {
        let at = from + found;
        if bytes[at] != 0xE2 || (dialect.json5() && line_separator_at(bytes, at)) {
            return at;
        }
        from = at + 1;
    }
    bytes.len()
}

/// Whether no white space, comment or JSON Lines line end can start at `b` in any dialect: it
/// is not ASCII white space or a control, `/`, or a byte past ASCII.
fn ends_trivia(b: u8) -> bool {
    b > b' ' && b != b'/' && b < 0x80
}

/// Byte classes for [`string_stops`]: the bits a byte has in [`STRING_CLASS`].
const DOUBLE_QUOTE: u8 = 1;
const SINGLE_QUOTE: u8 = 2;
const BACKSLASH: u8 = 4;
const LINE_BREAK: u8 = 8;
const CONTROL: u8 = 16;
const NON_ASCII: u8 = 32;

/// The class of every byte, as `serde_json`'s `ESCAPE` table: one load per byte in place of a
/// `match` with a dialect check in each arm.
#[expect(clippy::cast_possible_truncation, reason = "b stays below 256")]
static STRING_CLASS: [u8; 256] = {
    let mut table = [0; 256];
    let mut b = 0;
    while b < 256 {
        table[b] = match b as u8 {
            b'"' => DOUBLE_QUOTE,
            b'\'' => SINGLE_QUOTE,
            b'\\' => BACKSLASH,
            b'\n' | b'\r' => LINE_BREAK,
            0..0x20 => CONTROL,
            0x80.. => NON_ASCII,
            _ => 0,
        };
        b += 1;
    }
    table
};

/// The [`STRING_CLASS`] bits that stop the plain bytes of a string: its closing `quote`, a
/// backslash, a line break, a control character unless `json5` allows it, and with `ascii_only`
/// a byte past ASCII.
fn string_stops(quote: u8, json5: bool, ascii_only: bool) -> u8 {
    let quote = if quote == b'"' {
        DOUBLE_QUOTE
    } else {
        SINGLE_QUOTE
    };
    let control = if json5 { 0 } else { CONTROL };
    let high = if ascii_only { NON_ASCII } else { 0 };
    quote | BACKSLASH | LINE_BREAK | control | high
}

/// Whether `stops` bytes past ASCII in the first `scanned` bytes make a search ahead for
/// noncharacters cheaper than stopping at each one. In the I-JSON timing of the bench files, text
/// with a byte past ASCII every 3 to 20 bytes (CJK, tweets) was 10 to 57% faster with the search,
/// and text with one every 4,000 or more (an accent per paragraph) was up to 7% slower.
fn dense_past_ascii(stops: usize, scanned: usize) -> bool {
    const MIN_STOPS: usize = 64;
    const BYTES_PER_STOP: usize = 64;
    stops >= MIN_STOPS && stops.saturating_mul(BYTES_PER_STOP) >= scanned
}

/// Where the first noncharacter in `text` starts. Each one is U+FDD0 to U+FDEF (`EF B7 90` to
/// `EF B7 AF`) or ends in `BF BE` or `BF BF`, so 256-byte blocks past ASCII are first searched for
/// those byte pairs with branchless folds that compile to vector compares; a block with a pair is
/// then decoded, since other characters such as U+1FFE share the pairs.
#[cold]
#[inline(never)]
#[expect(
    clippy::needless_bitwise_bool,
    reason = "no branch per byte, so the fold compiles to vector compares"
)]
fn find_noncharacter(text: &str) -> Option<usize> {
    const BLOCK: usize = 256;
    let pair = |a: u8, b: u8| (a == 0xEF) & (b == 0xB7) | (a == 0xBF) & (b | 1 == 0xBF);
    let bytes = text.as_bytes();
    let mut at = 0;
    // The pairs that start in the block need one byte past it.
    while let Some(window) = bytes.get(at..=at + BLOCK) {
        let block = &window[..BLOCK];
        // A pair that starts with an ASCII byte is none, so mostly ASCII text skips the pairs.
        let found = block.iter().fold(0, |any, &b| any | b) >= 0x80
            && block
                .iter()
                .zip(&window[1..])
                .fold(false, |found, (&a, &b)| found | pair(a, b));
        if found && let Some(at) = decode_noncharacter(text, at, at + BLOCK) {
            return Some(at);
        }
        at += BLOCK;
    }
    decode_noncharacter(text, at, bytes.len())
}

/// Where the first noncharacter starts among the characters that start in `text[from..to]` and
/// the one running into it.
fn decode_noncharacter(text: &str, from: usize, to: usize) -> Option<usize> {
    let start = (0..=from)
        .rev()
        .find(|&i| text.is_char_boundary(i))
        .unwrap_or(0);
    text.get(start..)
        .unwrap_or_default()
        .char_indices()
        .take_while(|&(i, _)| start + i < to)
        .find(|&(_, c)| is_noncharacter(u32::from(c)))
        .map(|(i, _)| start + i)
}

/// How many bytes at the start of `bytes` a string can pass without a decision: none of them is
/// in `stops`. Byte by byte through the first 16, since most strings end sooner, then in blocks.
fn plain_bytes(bytes: &[u8], stops: u8, quote: u8, ascii_only: bool) -> usize {
    let stop = |&b: &u8| STRING_CLASS[usize::from(b)] & stops != 0;
    let head = bytes.len().min(16);
    if let Some(i) = bytes[..head].iter().position(stop) {
        return i;
    }
    let run = head + plain_run(&bytes[head..], quote, ascii_only);
    run + bytes[run..]
        .iter()
        .position(stop)
        .unwrap_or(bytes.len() - run)
}

/// How many bytes at the start of `bytes`, in whole 16-byte blocks, a string can skip: no
/// `quote`, backslash or control character, and with `ascii_only` no byte past ASCII. The byte
/// loop decides the rest. The fixed-size blocks let the compiler compare 16 bytes at once
/// (SSE2, NEON) without `unsafe`.
#[expect(
    clippy::needless_bitwise_bool,
    reason = "no branch per byte, so the block compiles to vector compares"
)]
fn plain_run(bytes: &[u8], quote: u8, ascii_only: bool) -> usize {
    let high = if ascii_only { 0x80 } else { 0 };
    bytes
        .as_chunks::<16>()
        .0
        .iter()
        .take_while(|block| {
            !block.iter().fold(false, |stop, &b| {
                stop | (b == quote) | (b == b'\\') | (b < 0x20) | (b & high != 0)
            })
        })
        .count()
        * 16
}

/// Append a code point as WTF-8 (see [`Key`]): UTF-8, or three bytes for a lone surrogate.
fn push_wtf8(buffer: &mut Vec<u8>, code_point: u32) {
    match char::from_u32(code_point) {
        Some(c) => buffer.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
        None => buffer.extend_from_slice(&[
            0xED,
            0x80 | ((code_point >> 6) & 0x3F) as u8,
            0x80 | (code_point & 0x3F) as u8,
        ]),
    }
}

#[cfg(kani)]
mod proofs {
    use super::{digit_run, plain_bytes, plain_run, string_stops};

    #[kani::proof]
    #[kani::unwind(9)]
    fn digit_run_matches_byte_scan() {
        let word: u64 = kani::any();
        let bytes = word.to_le_bytes();
        let expected = bytes
            .iter()
            .position(|byte| !byte.is_ascii_digit())
            .unwrap_or(bytes.len());
        assert_eq!(digit_run(word), expected);
    }

    #[kani::proof]
    #[kani::unwind(3)]
    fn plain_string_scan_classifies_each_byte() {
        let byte: u8 = kani::any();
        let quote = if kani::any() { b'"' } else { b'\'' };
        let json5: bool = kani::any();
        let ascii_only: bool = kani::any();
        let should_stop = byte == quote
            || matches!(byte, b'\\' | b'\n' | b'\r')
            || (!json5 && byte < b' ')
            || (ascii_only && !byte.is_ascii());

        let stops = string_stops(quote, json5, ascii_only);
        assert_eq!(
            plain_bytes(&[byte], stops, quote, ascii_only),
            usize::from(!should_stop)
        );
    }

    #[kani::proof]
    #[kani::unwind(17)]
    fn plain_string_block_skips_only_bytes_without_stops() {
        let block: [u8; 16] = kani::any();
        let quote = if kani::any() { b'"' } else { b'\'' };
        let ascii_only: bool = kani::any();
        let safe = (0..block.len()).all(|index| {
            let byte = block[index];
            byte != quote && byte != b'\\' && byte >= b' ' && (!ascii_only || byte.is_ascii())
        });

        assert_eq!(
            plain_run(&block, quote, ascii_only),
            if safe { 16 } else { 0 }
        );
    }
}

#[cfg(test)]
mod tests {
    use std::hash::RandomState;

    use super::{
        Key, Keys, LINEAR_KEYS, decode_noncharacter, dense_past_ascii, digit_run,
        find_noncharacter, plain_bytes, plain_run, short_hash, spread, string_stops, walk_scan,
    };

    #[test]
    fn digit_run_stops_at_the_first_non_digit() {
        // Every byte value at every position, after digits and before 0xFF, whose carry from
        // adding 0x76 must not reach back.
        for b in 0..=u8::MAX {
            for at in 0..8 {
                let mut word = [b'7'; 8];
                word[at] = b;
                word[at + 1..].fill(0xFF);
                let expected = if b.is_ascii_digit() {
                    (at + 1).min(8)
                } else {
                    at
                };
                assert_eq!(
                    digit_run(u64::from_le_bytes(word)),
                    expected,
                    "{b:#x} at {at}"
                );
            }
        }
        assert_eq!(digit_run(u64::from_le_bytes(*b"12345678")), 8);
    }

    #[test]
    fn noncharacter_lookahead_returns_the_first_byte_offset() {
        let ordinary = "a".repeat(520) + "é\u{1ffe}\u{fdf0}";
        assert_eq!(find_noncharacter(&ordinary), None);
        for at in [0, 1, 253, 254, 255, 256, 257, 511, 512] {
            for c in [
                '\u{fdd0}',
                '\u{fffe}',
                '\u{ffff}',
                '\u{3ffff}',
                '\u{10ffff}',
            ] {
                let text = format!("{}{c}{ordinary}\u{fdef}", "a".repeat(at));
                assert_eq!(find_noncharacter(&text), Some(at), "{c:?} at {at}");
            }
        }
        assert_eq!(
            find_noncharacter(&format!("{ordinary}\u{fdef}")),
            Some(ordinary.len())
        );
    }

    #[test]
    fn noncharacter_decoder_checks_crossing_characters_but_stops_at_the_end() {
        let text = "é\u{fdd0}\u{ffff}";
        assert_eq!(decode_noncharacter(text, 0, 2), None);
        assert_eq!(decode_noncharacter(text, 3, 5), Some(2));
        assert_eq!(decode_noncharacter(text, 5, text.len()), Some(5));
    }

    #[test]
    fn string_lookahead_caches_an_absolute_offset_and_clears_it_after_the_last_match() {
        let config = crate::Config::new(crate::Dialect::IJson);
        // 64 two-byte characters: dense enough to search from the 64th, at byte 127.
        let dense = "é".repeat(64);
        let text = format!("\"{dense}\u{fdd0}\"");
        let walked = walk_scan::<false>(&text, 0..text.len(), &config, None, None, false);
        assert_eq!(walked.lookahead_from, 129);
        assert_eq!(walked.problems.len(), 1);

        let text = format!("\"{dense}\u{fdd0}中\"");
        let walked = walk_scan::<false>(&text, 0..text.len(), &config, None, None, false);
        assert_eq!(walked.lookahead_from, usize::MAX);
        assert_eq!(walked.problems.len(), 1);
    }

    #[test]
    fn string_lookahead_offset_counts_from_where_the_search_starts() {
        let config = crate::Config::new(crate::Dialect::IJson);
        // The search starts at byte 127 and finds the noncharacter 202 bytes further on.
        let text = format!("\"{}{}\u{fdd0}\"", "é".repeat(64), "a".repeat(200));
        let walked = walk_scan::<false>(&text, 0..text.len(), &config, None, None, false);
        assert_eq!(walked.lookahead_from, 329);
        assert_eq!(walked.problems.len(), 1);
        assert_eq!(walked.problems[0].offset(), 329);
    }

    #[test]
    fn dense_prefix_does_not_send_lookahead_past_an_early_syntax_error() {
        let config = crate::Config::new(crate::Dialect::IJson);
        let dense = "漢".repeat(64);
        let suffix = "a".repeat(16_384);
        let text = format!("[\"{dense}\",?,\"{suffix}\u{10ffff}\"]");
        let walked = walk_scan::<false>(&text, 0..text.len(), &config, None, None, false);

        assert_eq!(walked.problems.len(), 1);
        assert_eq!(walked.problems[0].rule(), crate::Rule::Syntax);
        assert_eq!(walked.problems[0].offset(), dense.len() + 4);
        assert_eq!(walked.lookahead_from, text.len().div_ceil(64));
    }

    #[test]
    fn sparse_text_past_ascii_checks_each_character_without_searching() {
        let config = crate::Config::new(crate::Dialect::IJson);
        // One accent per 100 bytes: below one per 64, so no search, yet both noncharacters count.
        let row = format!("\"{}é\"", "a".repeat(97));
        let text = format!(
            "[{},\"\u{fdd0}\",{row},\"\u{ffff}\"]",
            vec![row.as_str(); 100].join(",")
        );
        let walked = walk_scan::<false>(&text, 0..text.len(), &config, None, None, false);
        assert_eq!(walked.lookahead_from, text.len().div_ceil(64));
        assert_eq!(walked.problems.len(), 2);
    }

    #[test]
    fn density_counts_only_the_bytes_this_scan_has_read() {
        let config = crate::Config::new(crate::Dialect::IJson);
        // A JSON Lines chunk starts mid-file: the 10,000 bytes before it do not dilute it.
        let pad = " ".repeat(10_000);
        let text = format!("{pad}\"{}\u{fdd0}\"", "é".repeat(64));
        let walked = walk_scan::<false>(&text, 10_000..text.len(), &config, None, None, false);
        assert_eq!(walked.lookahead_from, 10_129);

        let row = format!("\"{}é\"", "a".repeat(97));
        let text = format!("{pad}[{}]", vec![row.as_str(); 100].join(","));
        let walked = walk_scan::<false>(&text, 10_000..text.len(), &config, None, None, false);
        assert_eq!(
            walked.lookahead_from,
            10_000 + (text.len() - 10_000).div_ceil(64)
        );
    }

    #[test]
    fn a_search_pays_from_64_stops_at_one_per_64_bytes() {
        assert!(dense_past_ascii(64, 64 * 64));
        assert!(!dense_past_ascii(64, 64 * 64 + 1));
        assert!(!dense_past_ascii(63, 2));
        assert!(dense_past_ascii(usize::MAX, usize::MAX));
    }

    // A hash that lost its spread still finds every duplicate, only in quadratic time, which a
    // test cannot time reliably. These pin the spread itself.

    #[test]
    fn spread_puts_the_hash_in_both_halves() {
        assert_eq!(spread(0x1234_5678), 0x1234_5678_1234_5678);
    }

    #[test]
    fn short_hash_tells_keys_apart() {
        let state = RandomState::new();
        let hashes: std::collections::HashSet<u32> = (0..1000)
            .map(|i| short_hash(&state, format!("k{i}").as_bytes()))
            .collect();
        // This allows two collisions; even one comes about once in 10,000 runs.
        assert!(hashes.len() >= 998, "{}", hashes.len());
    }

    #[test]
    fn keys_index_only_an_object_past_the_linear_limit() {
        let mut keys = Keys::default();
        let key = |i: usize| Key::from(format!("k{i}").into_bytes());
        for i in 0..LINEAR_KEYS {
            assert_eq!(keys.first_or_insert(&key(i), i), None);
        }
        assert_eq!(keys.index.len(), 0);
        for i in LINEAR_KEYS..2 * LINEAR_KEYS {
            assert_eq!(keys.first_or_insert(&key(i), i), None);
        }
        assert_eq!(keys.index.len(), 2 * LINEAR_KEYS);
        assert_eq!(keys.first_or_insert(&key(3), 99), Some(3));
        assert_eq!(
            keys.first_or_insert(&key(LINEAR_KEYS + 3), 99),
            Some(LINEAR_KEYS + 3)
        );
    }

    #[test]
    fn a_plain_run_stops_at_the_block_holding_any_byte_that_needs_a_decision() {
        let plain = "a".repeat(40);
        assert_eq!(plain_run(plain.as_bytes(), b'"', true), 32);
        assert_eq!(plain_run(&plain.as_bytes()[..15], b'"', true), 0);
        for stop in ["\"", "\\", "\u{1f}", "\u{0}", "é"] {
            // One stop byte in the second block, and two, which must not cancel out.
            for stops in [stop.to_owned(), stop.repeat(2)] {
                let text = format!("{}{stops}{}", "a".repeat(20), "a".repeat(20));
                assert_eq!(plain_run(text.as_bytes(), b'"', true), 16, "{stops:?}");
            }
        }
        // `'` ends only a single-quoted string; past ASCII is plain unless checked.
        let text = format!("{}'é{}", "a".repeat(20), "a".repeat(20));
        assert_eq!(plain_run(text.as_bytes(), b'"', false), 32);
        assert_eq!(plain_run(text.as_bytes(), b'\'', false), 16);
        assert_eq!(plain_run(" ".repeat(16).as_bytes(), b'"', true), 16);
    }

    #[test]
    fn plain_bytes_stop_at_the_first_byte_that_needs_a_decision_in_the_dialect() {
        for &quote in b"\"'" {
            for json5 in [false, true] {
                for ascii_only in [false, true] {
                    let stops = string_stops(quote, json5, ascii_only);
                    let other = if quote == b'"' { "'" } else { "\"" };
                    let cases = [
                        (char::from(quote).to_string(), true),
                        (other.to_owned(), false),
                        ("\\".to_owned(), true),
                        ("\n".to_owned(), true),
                        ("\r".to_owned(), true),
                        ("\x01".to_owned(), !json5),
                        ("\t".to_owned(), !json5),
                        ("é".to_owned(), ascii_only),
                    ];
                    // Before, inside and after the 16-byte blocks.
                    for at in [0, 5, 15, 16, 20, 40] {
                        for (probe, stop) in &cases {
                            let text = format!("{}{probe}{}", "a".repeat(at), "a".repeat(40));
                            let want = if *stop { at } else { text.len() };
                            assert_eq!(
                                plain_bytes(text.as_bytes(), stops, quote, ascii_only),
                                want,
                                "{probe:?} at {at}, quote {quote}, json5 {json5}, ascii_only {ascii_only}"
                            );
                        }
                    }
                    let plain = "a".repeat(40);
                    assert_eq!(plain_bytes(plain.as_bytes(), stops, quote, ascii_only), 40);
                }
            }
        }
        // In JSON5 a raw tab stops a block but not the byte scan, so the scan goes on to the
        // stop whether the tab is in the head or in the block the tail then reads.
        let json5 = string_stops(b'\'', true, false);
        for text in [
            format!("a\t{}'", "a".repeat(40)),
            format!("{}\t{}\r", "a".repeat(20), "a".repeat(20)),
        ] {
            assert_eq!(
                plain_bytes(text.as_bytes(), json5, b'\'', false),
                text.len() - 1,
                "{text:?}"
            );
        }
    }

    #[test]
    fn escaped_surrogate_pair_identifier_decodes_to_exact_character() {
        use crate::{Config, Dialect, parse};
        let (report, events) = parse("{\\uD801\\uDC00: 1}", &Config::new(Dialect::Json5));
        assert!(report.passed());
        let events = events.expect("events");
        assert_eq!(
            events[1].kind,
            crate::EventKind::Key(Key::from("\u{10400}".as_bytes()))
        );
    }
}
