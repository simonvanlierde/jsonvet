//! Recovery works on the original input and never turns a broken file into a valid one.

use jsonvet::{
    Config, Dialect, FormatError, FormatOptions, Problem, RelatedKind, Rule, Severity, check,
    format, parse, parse_with, try_fix,
};

fn after_first(text: &str, config: &Config, cap: u8) -> Vec<Problem> {
    let first = check(text, &config.clone().max_syntax_errors(1));
    let full = check(text, &config.clone().max_syntax_errors(cap));
    assert!(!first.passed(), "{text:?}");
    assert_eq!(full.passed(), first.passed(), "{text:?}");
    let mut previous = None;
    let mut original = first.problems().iter();
    let mut later = Vec::new();
    for problem in full.problems() {
        if problem.rule() != Rule::Syntax {
            assert_eq!(Some(problem), original.next(), "{text:?}");
            continue;
        }
        let Some(before) = previous.replace(problem.offset()) else {
            assert_eq!(Some(problem), original.next(), "{text:?}");
            continue;
        };
        assert_eq!(problem.severity(), Severity::Error, "{text:?}");
        assert!(before < problem.offset(), "{text:?}: {full:?}");
        assert!(problem.offset() <= problem.end(), "{text:?}");
        assert!(text.is_char_boundary(problem.offset()), "{text:?}");
        assert!(text.is_char_boundary(problem.end()), "{text:?}");
        if let Some(related) = problem.related() {
            assert!(related.offset <= problem.offset(), "{text:?}");
            assert!(text.is_char_boundary(related.offset), "{text:?}");
        }
        later.push(problem.clone());
    }
    assert_eq!(original.next(), None, "{text:?}");
    later
}

#[test]
fn recovers_at_the_next_independent_error() {
    let config = Config::new(Dialect::Json);
    for (name, text) in [
        ("bad escape in a value", r#"["bad\q", 7, ?]"#),
        ("bad escape in a key", r#"[{"bad\q": 0}, 7, ?]"#),
        ("incomplete Unicode escape", r#"["bad\u12", 7, ?]"#),
        ("control in a value", "[\"bad\u{1}\", 7, ?]"),
        ("control in a key", "[{\"bad\u{1}\": 0}, 7, ?]"),
        ("line break in a string", "[\"bad\n, 7, ?]"),
        ("stranded quote after a line break", "[\"bad\n\", 7, ?]"),
        ("new string after a line break", "[\"bad\n\"next\", 7, ?]"),
        ("leading zero", "[01, 7, ?]"),
        ("missing exponent digit", "[1e, 7, ?]"),
        ("missing fractional digit", "[1., 7, ?]"),
        ("uppercase word", "[True, 7, ?]"),
        ("other word", "[None, 7, ?]"),
        ("partial literal", "[nul, 7, ?]"),
        ("comment in strict JSON", "[/* ] } , */ 0, 7, ?]"),
        ("single quotes", "['str', 7, ?]"),
        ("bare key", "[{bare: 0}, 7, ?]"),
        ("NaN in strict JSON", "[NaN, 7, ?]"),
        ("hex in strict JSON", "[0x2a, 7, ?]"),
        ("plus sign in strict JSON", "[+1, 7, ?]"),
        ("bad value", "[!, 7, ?]"),
        ("missing value", "[1,, 7, ?]"),
        ("bad key", "[{! : 0}, 7, ?]"),
        ("missing colon", r#"[{"a" 0}, 7, ?]"#),
        ("missing colon before a nested value", r#"[{"a" [0, ?]}]"#),
        ("broken key before a nested value", "[{! : [0, ?]}]"),
        ("missing comma before an object key", r#"{"a":1 "b":?}"#),
        ("partial number before a new value", "[1e 7 ?]"),
        ("bare slash between array elements", "[1 /, 7, ?]"),
        ("missing colon and broken value", r#"[{"a" !}, 7, ?]"#),
        ("missing comma", "[1 2, 7, ?]"),
        ("trailing comma", "[[1,], 7, ?]"),
        ("closer matches an ancestor", r#"[{"a":[1}, 7, ?]"#),
        ("square closer matches an ancestor", r#"[[{"a":1], 7, ?]"#),
        ("closer matches no ancestor", "[1}, 7, ?]"),
    ] {
        let later = after_first(text, &config, 100);
        let at = text.rfind('?').expect("independent error sentinel");
        assert_eq!(
            later.iter().map(Problem::offset).collect::<Vec<_>>(),
            [at],
            "{name}: {text:?}, {later:?}"
        );
        assert_eq!(later[0].end(), at + 1, "{name}");
    }
}

#[test]
fn two_missing_separators_use_original_spans() {
    let config = Config::new(Dialect::Json);
    let text = r#"{"é" 1, "b":[2 3]}"#;
    let later = after_first(text, &config, 2);
    let at = text.find("2 3").expect("array elements") + 1;
    let [comma] = later.as_slice() else {
        panic!("expected the missing comma after the missing colon: {later:?}");
    };
    assert_eq!((comma.offset(), comma.end()), (at, at));
    assert_eq!(comma.to_string(), "missing `,`");
}

#[test]
fn a_recovered_end_points_to_the_original_quote_or_container() {
    let config = Config::new(Dialect::Json);
    for (text, open, kind) in [
        (r#"["雪\q", 7, "tail"#, '"', RelatedKind::Start),
        (r#"[?, 7, {"é":[7"#, '[', RelatedKind::Opened),
    ] {
        let later = after_first(text, &config, 2);
        let [last] = later.as_slice() else {
            panic!("expected an EOF diagnostic: {text:?} {later:?}");
        };
        assert_eq!((last.offset(), last.end()), (text.len(), text.len()));
        let related = last.related().expect("original opening delimiter");
        assert_eq!(related.offset, text.rfind(open).expect("delimiter"));
        assert_eq!(related.kind, kind);
    }
}

#[test]
fn the_syntax_cap_counts_independent_errors_not_the_prefix() {
    let config = Config::new(Dialect::Json);
    let text = format!("[0{}]", ", 7, ?".repeat(125));
    let expected: Vec<_> = text.match_indices('?').map(|(at, _)| at).collect();
    for (cap, count) in [(1, 1), (2, 2), (7, 7), (100, 100), (u8::MAX, 100)] {
        let later = after_first(&text, &config, cap);
        assert_eq!(
            later.iter().map(Problem::offset).collect::<Vec<_>>(),
            expected[1..count]
        );
    }
}

#[test]
fn the_default_cap_is_100_for_documents_and_json_lines() {
    let document = format!("[0{}]", ", 7, ?".repeat(125));
    let records = "?\n".repeat(125);
    for (dialect, text) in [(Dialect::Json, document), (Dialect::JsonLines, records)] {
        let config = Config::new(dialect);
        let report = check(&text, &config);
        assert_eq!(report.problems().len(), 100, "{dialect:?}");
        let explicit = check(&text, &config.max_syntax_errors(100));
        assert_eq!(report.problems(), explicit.problems(), "{dialect:?}");
    }
}

#[test]
fn accepted_dialect_syntax_is_not_a_repair() {
    let text = "[/* ] } , */ 0, 7, ?]";
    let question = text.rfind('?').expect("independent error");
    for (dialect, offsets) in [
        (Dialect::Json, vec![1, question]),
        (Dialect::IJson, vec![1, question]),
        (Dialect::Jsonc, vec![question]),
        (Dialect::Jwcc, vec![question]),
        (Dialect::Json5, vec![question]),
    ] {
        let config = Config::new(dialect).max_syntax_errors(100);
        let report = check(text, &config);
        assert_eq!(
            report
                .problems()
                .iter()
                .map(Problem::offset)
                .collect::<Vec<_>>(),
            offsets,
            "{dialect:?}: {report:?}"
        );
    }
}

#[test]
fn recovery_stops_at_terminal_errors() {
    for (dialect, depth, text) in [
        (Dialect::Json, 32, r#"["unterminated, 7, ?]"#),
        (Dialect::Jsonc, 32, "[/* never closed, 7, ?]"),
        (Dialect::Json, 1, "[[[0]], 7, ?]"),
        (Dialect::Json, 32, "0 1 ?"),
        (Dialect::Json, 32, r#"{! ["a":0], "b":?}"#),
    ] {
        let config = Config::new(dialect).max_depth(depth);
        assert!(after_first(text, &config, 100).is_empty(), "{text:?}");
    }
}

#[test]
fn a_virtual_empty_slot_does_not_make_its_separator_an_independent_error() {
    let config = Config::new(Dialect::Json);
    for text in [
        "[,]",
        "[,,]",
        r#"{"missing":,}"#,
        "{?,}",
        "{0,}",
        r#"{"a" !,}"#,
    ] {
        assert_eq!(
            after_first(text, &config, 100),
            [] as [Problem; 0],
            "{text}"
        );
    }
    for (text, sentinel) in [("[, 7, ?]", '?'), (r#"{?, "ok":7,}"#, '}')] {
        let later = after_first(text, &config, 100);
        assert_eq!(later.len(), 1, "{text}");
        assert_eq!(Some(later[0].offset()), text.rfind(sentinel), "{text}");
    }
}

#[test]
fn adjacent_bad_tokens_do_not_each_report_an_error() {
    let text = "[? ! !, 7, ?]";
    assert_eq!(
        after_first(text, &Config::new(Dialect::Json), 100)[0].offset(),
        text.rfind('?').expect("independent error"),
    );
}

#[test]
fn the_recovery_byte_budget_includes_its_exact_boundary() {
    let config = Config::new(Dialect::Json);
    let at_limit = format!("[?, 7, ?{}]", " ".repeat(64 * 1024 - 8));
    let later = after_first(&at_limit, &config, 100);
    assert_eq!(later.len(), 1);
    assert_eq!(Some(later[0].offset()), at_limit.rfind('?'));

    let beyond_limit = format!("{at_limit} ");
    assert_eq!(after_first(&beyond_limit, &config, 100), [] as [Problem; 0]);
}

#[test]
fn unmatched_closers_cannot_search_the_whole_stack_indefinitely() {
    let prefix = "[".repeat(1024);
    let suffix = "]".repeat(1024);
    let text = |count| format!("{prefix}0{}, 7, ?{suffix}", "}".repeat(count));
    let config = Config::new(Dialect::Json);
    let near = text(2);
    assert_eq!(
        after_first(&near, &config, 100)[0].offset(),
        near.rfind('?').expect("independent error")
    );
    assert_eq!(after_first(&text(1000), &config, 100), [] as [Problem; 0]);
}

#[test]
fn a_forbidden_comment_before_a_guessed_keys_colon_does_not_end_recovery() {
    for dialect in [Dialect::Json, Dialect::IJson] {
        for text in [
            "{\"a\": 1 /*x*/ \"b\" /*y*/ : ?}",
            "{\"a\": 1 /*x*/ \"b\" //y\n : ?}",
        ] {
            let later = after_first(text, &Config::new(dialect), 100);
            let offsets: Vec<_> = later.iter().map(Problem::offset).collect();
            assert_eq!(
                offsets,
                [text.rfind('?').expect("independent error")],
                "{dialect:?} {text:?}"
            );
        }
    }
}

#[test]
fn trivia_findings_after_a_missing_comma_are_still_from_the_first_pass() {
    let text = "{\"a\":1,\r\n\"b\":2 \n\"c\":3,\"d\":?}";
    let config = Config::new(Dialect::Json).rule(Rule::MixedLineEndings, Severity::Warning);
    let first = check(text, &config.clone().max_syntax_errors(1));
    assert_eq!(
        first
            .problems()
            .iter()
            .map(Problem::rule)
            .collect::<Vec<_>>(),
        [Rule::Syntax, Rule::MixedLineEndings]
    );
    let later = after_first(text, &config, 100);
    assert_eq!(later.len(), 1);
    assert_eq!(
        later[0].offset(),
        text.rfind('?').expect("independent error")
    );
}

#[test]
fn suppressions_are_processed_only_over_the_first_pass() {
    let text = r#"[
  // jsonvet-ignore duplicate-key
  {"a": 0, "a": 1},
  ?,
  // jsonvet-ignore duplicate-key
  {"b": 0, "b": 1},
  7,
  ?
]"#;
    let later = after_first(text, &Config::new(Dialect::Jsonc), 100);
    assert_eq!(later.len(), 1);
    assert_eq!(
        later[0].offset(),
        text.rfind('?').expect("independent error")
    );
}

#[test]
fn recovery_never_adds_findings_events_or_edits() {
    let text = r#"[{"existing":0,"existing":1}, ?, {"dup":0,"dup":1}, 1e999, "\ud800", 7, ?]"#;
    let config = Config::new(Dialect::Json)
        .rule(Rule::InvalidNumber, Severity::Error)
        .rule(Rule::InvalidCodePoint, Severity::Error);
    let first_config = config.clone().max_syntax_errors(1);
    let recovered_config = config.clone().max_syntax_errors(100);
    let later = after_first(text, &config, 100);
    let [last] = later.as_slice() else {
        panic!("only the last syntax error should be added: {later:?}");
    };
    assert_eq!(last.offset(), text.rfind('?').expect("last syntax error"));

    let mut before = Vec::new();
    parse_with(text, &first_config, &mut |event| before.push(event));
    let mut after = Vec::new();
    let walked = parse_with(text, &recovered_config, &mut |event| after.push(event));
    let checked = check(text, &recovered_config);
    assert_eq!(after, before);
    assert_eq!(walked.problems(), checked.problems());
    let (parsed, events) = parse(text, &recovered_config);
    assert_eq!(parsed.problems(), checked.problems());
    assert!(events.is_none());

    let text = "[[1,], 7, ?]";
    let known = try_fix(text, &recovered_config, true, None).expect_err("no edits");
    if let Some(known) = known {
        assert_eq!(known, check(text, &recovered_config).problems());
    }
    let Err(FormatError::Syntax(report)) =
        format(text, &recovered_config, &FormatOptions::default())
    else {
        panic!("formatter must refuse the input");
    };
    assert!(!report.passed());
    assert_eq!(report.problems(), check(text, &first_config).problems());
}

/// How recovery in `check` and editor completion read the token before a probe key.
enum Reading {
    /// Both resume at the probe key, or both treat it as part of an earlier token.
    Same,
    /// The two readers differ on purpose, for the reason given.
    Differs(&'static str),
}

const ALL: &[Dialect] = &[
    Dialect::Json,
    Dialect::IJson,
    Dialect::Jsonc,
    Dialect::Jwcc,
    Dialect::Json5,
];
const STRICT: &[Dialect] = &[Dialect::Json, Dialect::IJson];
const NOT_JSON5: &[Dialect] = &[Dialect::Json, Dialect::IJson, Dialect::Jsonc, Dialect::Jwcc];
const NOT_JWCC: &[Dialect] = &[
    Dialect::Json,
    Dialect::IJson,
    Dialect::Jsonc,
    Dialect::Json5,
];
const STRANDED: &str = "recovery takes a quote that starts the next line as the end of the \
    broken string; completion takes it as a new string and never replaces text it cannot prove";

#[test]
fn recovery_and_completion_read_broken_tokens_alike() {
    // Each text has a broken or unusual token, then a probe key `"b"` with the cursor at `|`,
    // then a missing comma. A reader that agrees on where the token ends sees the probe: check
    // reports the missing comma, and completion replaces `"b"`.
    #[rustfmt::skip]
    let rows: &[(&str, &[Dialect], &str, bool, Reading)] = &[
        ("bad escape", ALL, "{\"a\": \"x\\q\", \"b|\": 2 3}", true, Reading::Same),
        ("escaped quote", ALL, "{\"a\": \"x\\\"y\", \"b|\": 2 3}", true, Reading::Same),
        ("bad escape after multi-byte text", ALL, "{\"a\": \"é雪😀\\q\", \"b|\": 2 3}", true, Reading::Same),
        ("backslash before CRLF", ALL, "{\"a\": \"x\\\r\n\", \"b|\": 2 3}", true, Reading::Same),
        ("backslash before a lone CR", ALL, "{\"a\": \"x\\\r\", \"b|\": 2 3}", true, Reading::Same),
        ("backslash before LF", ALL, "{\"a\": \"x\\\n\", \"b|\": 2 3}", true, Reading::Same),
        ("double quote in single quotes", ALL, "{\"a\": 'x\"y', \"b|\": 2 3}", true, Reading::Same),
        ("LF in a string", ALL, "{\"a\": \"abc\n\", \"b|\": 2 3}", true, Reading::Differs(STRANDED)),
        ("CRLF in a string", ALL, "{\"a\": \"abc\r\n\", \"b|\": 2 3}", true, Reading::Differs(STRANDED)),
        ("lone CR in a string", ALL, "{\"a\": \"abc\r\", \"b|\": 2 3}", true, Reading::Differs(STRANDED)),
        ("LF in a string after multi-byte text", ALL, "{\"a\": \"é😀\n\", \"b|\": 2 3}", true, Reading::Differs(STRANDED)),
        ("line comment to LF", ALL, "{\"a\": 1 // c\n, \"b|\": 2 3}", true, Reading::Same),
        ("line comment to CRLF", ALL, "{\"a\": 1 // c\r\n, \"b|\": 2 3}", true, Reading::Same),
        ("line comment to a lone CR", NOT_JWCC, "{\"a\": 1 // c\r, \"b|\": 2 3}", true, Reading::Same),
        ("JWCC line comment past a lone CR", &[Dialect::Jwcc], "{\"a\": 1 // c\r, \"b|\": 2 3}", false, Reading::Same),
        ("JSON5 line comment to U+2028", &[Dialect::Json5], "{\"a\": 1 // c\u{2028}, \"b|\": 2 3}", true, Reading::Same),
        ("JSON5 line comment to U+2029", &[Dialect::Json5], "{\"a\": 1 // c\u{2029}, \"b|\": 2 3}", true, Reading::Same),
        ("line comment past U+2028", NOT_JSON5, "{\"a\": 1 // c\u{2028}, \"b|\": 2 3}", false, Reading::Same),
        ("line comment past U+2029", NOT_JSON5, "{\"a\": 1 // c\u{2029}, \"b|\": 2 3}", false, Reading::Same),
        ("block comment with punctuation", ALL, "{\"a\": 1 /* ] } , \" */, \"b|\": 2 3}", true, Reading::Same),
        ("unclosed block comment", ALL, "{\"a\": 1 /* c, \"b|\": 2 3}", false, Reading::Same),
        ("no-break space before a key", NOT_JSON5, "{\"a\": 1,\u{a0}\"b|\": 2 3}", true, Reading::Same),
        ("byte order mark before a key", ALL, "{\"a\": 1,\u{feff}\"b|\": 2 3}", true, Reading::Same),
        ("control character before a key", ALL, "{\"a\": 1,\u{1}\"b|\": 2 3}", true,
            Reading::Differs("completion reads a control character as a value, so the key \
                after it is a missing comma; recovery skips it as one stray character")),
        ("comments in strict JSON", STRICT, "{\"a\": 1 /* c */, \"b|\": 2 3}", true, Reading::Same),
    ];
    for (name, dialects, marked, expected, reading) in rows {
        let (before, after) = marked.split_once('|').expect("cursor");
        let text = format!("{before}{after}");
        let cursor = before.len();
        let key = text.rfind("\"b\"").expect("probe key");
        let missing_comma = text.rfind('3').expect("probe error");
        for &dialect in *dialects {
            let config = Config::new(dialect);
            let report = check(&text, &config);
            let recovered = report
                .problems()
                .iter()
                .any(|p| p.rule() == Rule::Syntax && p.offset() == missing_comma);
            let completed = jsonvet::editor_cursor(&text, &config, cursor, false)
                .is_some_and(|c| c.span == (key..key + 3));
            let label = format!("{name} ({dialect:?})");
            assert_eq!(recovered, *expected, "check: {label}: {report:?}");
            match reading {
                Reading::Same => assert_eq!(completed, recovered, "completion: {label}"),
                Reading::Differs(why) => {
                    assert_ne!(completed, recovered, "completion: {label}, expected {why}");
                }
            }
        }
    }
}

#[test]
fn a_stray_character_touching_the_next_token_is_skipped_alone() {
    // Each bad character comes before `2`, glued or spaced; `2 3` is the independent error.
    for bad in ['\u{a0}', '\u{1}', '\u{feff}'] {
        for gap in ["", " "] {
            let text = format!("[1,{bad}{gap}2 3]");
            let missing_comma = text.rfind(" 3").expect("independent error");
            for dialect in [Dialect::Json, Dialect::Jsonc, Dialect::Json5] {
                let config = Config::new(dialect);
                let report = check(&text, &config);
                let offsets: Vec<_> = report.problems().iter().map(Problem::offset).collect();
                // JSON5 reads U+00A0 and U+FEFF as white space, so only the comma is missing.
                let first = (dialect != Dialect::Json5 || bad == '\u{1}').then_some(3);
                let expected: Vec<_> = first.into_iter().chain([missing_comma]).collect();
                assert_eq!(offsets, expected, "{text:?} {dialect:?}");
            }
        }
    }
    let config = Config::new(Dialect::Jsonc);
    for (text, sentinel) in [
        ("[1, 2\u{a0}3 4]", " 4"),
        ("{\u{a0}\"a\" 1}", "1"),
        ("[1,\u{a0}2 3, 4 5]", " 3"),
    ] {
        let later = after_first(text, &config, 100);
        assert_eq!(
            later.first().map(Problem::offset),
            text.rfind(sentinel),
            "{text:?}: {later:?}"
        );
    }
}

#[test]
fn recovery_after_a_typo_matches_the_report_on_the_repaired_text() {
    // Each repair fixes only the first mistake and keeps every byte offset. Recovery may miss
    // errors, but every error it adds must be one a check of the repaired text reports, in every
    // dialect: a bare word read as a key after a virtual comma must not make the next token a
    // second error. `exact` rows must find all of them.
    #[rustfmt::skip]
    let rows = [
        (r#"{"name": John Smith, "b": ?}"#, r#"{"name": "JohnSmit", "b": ?}"#, true),
        (r#"{"name": John Smith}"#, r#"{"name": "JohnSmit"}"#, true),
        (r#"{"a": "it"s", "b": 1}"#, r#"{"a": "it's", "b": 1}"#, true),
        // The stray quote opens a string that hides the rest of the object.
        (r#"{"a": "it"s", "b": ?}"#, r#"{"a": "it's", "b": ?}"#, false),
        (r#"{"a": new Date(1), "b": ?}"#, r#"{"a": "new Date1", "b": ?}"#, true),
        (r#"{"a": True False, "b": ?}"#, r#"{"a": "TrueFals", "b": ?}"#, true),
        // Outside JSON5, a comma after two skipped words is not evidence that `z` is a new error.
        (r#"{"a": x y, z: ?}"#, r#"{"a":"xy", z: ?}"#, false),
        (r#"{"a":1 "b":?}"#, r#"{"a":1,"b":?}"#, true),
        (r#"{"a":1 "b": 2 "c":?}"#, r#"{"a":1,"b": 2 "c":?}"#, true),
        (r#"{"a" = 1, "b" = 2}"#, r#"{"a" : 1, "b" = 2}"#, true),
    ];
    for (broken, repaired, exact) in rows {
        assert_eq!(broken.len(), repaired.len(), "{broken}");
        for dialect in [Dialect::Json, Dialect::Jsonc, Dialect::Json5] {
            let config = Config::new(dialect);
            let later: Vec<_> = after_first(broken, &config, 100)
                .iter()
                .map(Problem::offset)
                .collect();
            let oracle: Vec<_> = check(repaired, &config)
                .problems()
                .iter()
                .filter(|p| p.rule() == Rule::Syntax)
                .map(Problem::offset)
                .collect();
            if exact {
                assert_eq!(later, oracle, "{dialect:?}: {broken}");
            } else {
                let added = later.iter().find(|at| !oracle.contains(at));
                assert_eq!(added, None, "{dialect:?}: {broken}: {later:?}");
            }
        }
    }
}

#[test]
fn an_error_right_after_a_trailing_comma_repair_is_reported() {
    // Dropping a trailing comma is not a guess: the closer after it is real, so the next error
    // is as independent as after any value. Each repair blanks only the first comma, keeping
    // offsets, and recovery must find every error a check of the repaired text reports.
    #[rustfmt::skip]
    let rows = [
        (r#"{"a":[1,] "b":2}"#, r#"{"a":[1 ] "b":2}"#),
        (r#"{"c":{"d":1,} "e":1}"#, r#"{"c":{"d":1 } "e":1}"#),
        ("[[1,] 2]", "[[1 ] 2]"),
        ("[[1,]}", "[[1 ]}"),
        ("[{\"a\":1,}\n?]", "[{\"a\":1 }\n?]"),
    ];
    for dialect in [Dialect::Json, Dialect::IJson] {
        let config = Config::new(dialect);
        for (broken, repaired) in rows {
            let later: Vec<_> = after_first(broken, &config, 100)
                .iter()
                .map(Problem::offset)
                .collect();
            let oracle: Vec<_> = check(repaired, &config)
                .problems()
                .iter()
                .filter(|p| p.rule() == Rule::Syntax)
                .map(Problem::offset)
                .collect();
            assert!(!oracle.is_empty(), "{repaired}");
            assert_eq!(later, oracle, "{dialect:?}: {broken}");
        }
    }
}
