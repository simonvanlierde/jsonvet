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
