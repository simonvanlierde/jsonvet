//! JSON Lines and strict JSON recovery keep the first report and add only syntax errors.

use jsonvet::{
    Config, Dialect, FormatError, FormatOptions, Rule, Severity, check, format, join_lines,
    line_parts, parse, parse_lines, parse_with, try_fix,
};

#[test]
fn json_lines_recovers_only_at_the_next_lf() {
    for (text, errors) in [
        ("[\n{\"a\":0,\"a\":1}\n{\"é\":}\n", vec![1, 22]),
        ("[\r\n\r\n{\"é\":}", vec![1, 3, 11]),
        ("?\r?\n?", vec![0, 4]),
        ("?\n", vec![0]),
        ("?\n ", vec![0, 2]),
        ("?", vec![0]),
        ("1\n2", vec![]),
    ] {
        let base = Config::new(Dialect::JsonLines).rule(Rule::MissingFinalNewline, Severity::Error);
        let first = check(text, &base);
        let config = base.max_syntax_errors(100);
        let recovered = check(text, &config);
        let offsets: Vec<_> = recovered
            .problems()
            .iter()
            .filter(|p| p.rule() == Rule::Syntax)
            .map(jsonvet::Problem::offset)
            .collect();
        assert_eq!(offsets, errors, "{text:?}");
        assert_eq!(recovered.passed(), first.passed());
        assert!(
            recovered.problems().starts_with(first.problems()),
            "{text:?}"
        );
        assert!(
            recovered.problems()[first.problems().len()..]
                .iter()
                .all(|p| p.rule() == Rule::Syntax && text.is_char_boundary(p.offset()))
        );
    }
}

#[test]
fn recovery_does_not_change_fix_or_format() {
    let config = Config::new(Dialect::JsonLines).max_syntax_errors(2);
    let options = FormatOptions::default();
    let text = "[1,]\n?\n";
    assert!(try_fix(text, &config, false, None).is_err());
    assert!(format(text, &config, &options).is_err());
    assert_eq!(
        try_fix("[1,]\n", &config, false, None)
            .expect("the trailing comma is fixable")
            .text,
        "[1]\n"
    );
    assert_eq!(
        check("?\n?\n", &Config::new(Dialect::Json).max_syntax_errors(100))
            .problems()
            .len(),
        1
    );
}

#[test]
fn an_unfixable_file_keeps_its_recovered_diagnostics() {
    let text = "?\n?\n";
    for config in [
        Config::new(Dialect::JsonLines),
        Config::new(Dialect::Json).max_syntax_errors(100),
    ] {
        let known = try_fix(text, &config, false, None)
            .expect_err("no fix")
            .expect("one pass gives the complete report");
        assert_eq!(known, check(text, &config).problems());
    }
    for text in [text, "[1,]\n?\n"] {
        for cap in [1, 2, 100] {
            let config = Config::new(Dialect::JsonLines).max_syntax_errors(cap);
            let known = try_fix(text, &config, false, None).expect_err("no fix");
            let report = match known {
                Some(problems) => jsonvet::report(text, problems, &config),
                None => check(text, &config),
            };
            assert_eq!(
                report.problems(),
                check(text, &config).problems(),
                "{text:?} at cap {cap}"
            );
        }
    }
}

#[test]
fn a_recovered_string_error_points_back_into_the_original_file() {
    let text = "?\n\"é\n?";
    let config = Config::new(Dialect::JsonLines).max_syntax_errors(3);
    let report = check(text, &config);
    let [_, string, last] = report.problems() else {
        panic!("expected three syntax errors: {:?}", report.problems());
    };
    assert_eq!((string.offset(), string.end()), (5, 5));
    assert_eq!(string.related().expect("the opening quote").offset, 2);
    assert_eq!(last.offset(), 6);
}

fn assert_string_recovery(text: &str, from: &str, to: &str) {
    let (cap1, cap2) = (
        Config::new(Dialect::Json),
        Config::new(Dialect::Json).max_syntax_errors(2),
    );
    let first = check(text, &cap1);
    assert!(!first.passed());
    let repaired = text.replacen(from, to, 1);
    assert_ne!(text, repaired);
    assert_eq!(text.len(), repaired.len());
    let oracle = check(&repaired, &cap1);
    let Some(next) = oracle.problems().iter().find(|p| p.rule() == Rule::Syntax) else {
        panic!("expected a second syntax error");
    };
    for config in [cap2, cap1.clone().max_syntax_errors(100)] {
        let report = check(text, &config);
        assert_eq!(report.passed(), first.passed());
        assert_eq!(
            report.problems().strip_prefix(first.problems()),
            Some(std::slice::from_ref(next)),
            "input starts {:?}",
            text.chars().take(100).collect::<String>()
        );
    }
    let Some(original) = first.problems().iter().find(|p| p.rule() == Rule::Syntax) else {
        panic!("expected a first syntax error");
    };
    assert!(original.related().is_none());
    assert!(next.offset() > original.offset());
}

#[test]
fn strict_json_recovers_from_one_invalid_escape_in_a_key_or_value() {
    for depth in 0..24 {
        let mut opening = String::new();
        let mut closing = Vec::new();
        for level in 0..depth {
            if level % 2 == 0 {
                opening.push_str("[0,");
                closing.push(']');
            } else {
                opening.push_str(r#"{"p":null,"child":"#);
                closing.push('}');
            }
        }
        let closing: String = closing.into_iter().rev().collect();
        for broken in [
            r#"{"p":0,"p":1,"items":["café\q",{"d":0,"d":1,"bad": }]}"#,
            r#"{"items":[{"wrong\q":1,"bad": }]}"#,
            r#"["first\q\"x","second\z","third\w"]"#,
            "{\"a\": \"bad\\qline\n",
            r#"{"a":"bad\q""#,
        ] {
            assert_string_recovery(&format!("{opening}{broken}{closing}"), r"\q", r"\/");
        }
    }
    assert_string_recovery(r#"["a\é",?]"#, r"\é", r"\/ ");
    assert_string_recovery("[\"a\\\n\",?]", "\\\n", r"\/");
    assert_string_recovery(
        &format!("{{\"key\":{}\"bad\\q\",\"b\": }}", " ".repeat(4096)),
        r"\q",
        r"\/",
    );
}

#[test]
fn strict_json_recovers_from_one_unescaped_control_character() {
    let c1 = Config::new(Dialect::Json);
    let c2 = c1.clone().max_syntax_errors(2);
    for ch in ['\0', '\t', '\u{001f}'] {
        let control = ch.to_string();
        for text in [
            format!("[\"café{ch}\",?]"),
            format!("{{\"p\":[{{\"key{ch}\":0,\"missing\":}}]}}"),
            format!("{{\"key{ch}\""),
        ] {
            assert_string_recovery(&text, &control, " ");
            let first = check(&text, &c1);
            assert_eq!(
                try_fix(&text, &c1, false, None)
                    .expect_err("no changes")
                    .as_deref(),
                Some(first.problems())
            );
            assert_eq!(
                try_fix(&text, &c2, false, None).expect_err("no changes"),
                None
            );
        }
        let only = format!("[\"x{ch}\",0]");
        assert_eq!(check(&only, &c1).problems(), check(&only, &c2).problems());
    }

    for eol in ["\r", "\n", "\r\n"] {
        let text = format!("[\"a{eol}\",?]");
        assert_eq!(check(&text, &c1).problems(), check(&text, &c2).problems());
    }
}

#[test]
fn strict_json_recovery_does_not_read_past_its_scratch_limit() {
    let cap1 = Config::new(Dialect::Json);
    let cap2 = cap1.clone().max_syntax_errors(2);
    let late = format!(
        "{{\"padding\":\"{}\",\"items\":[\"bad\\q\",?]}}",
        "a".repeat(2 << 20)
    );
    assert_string_recovery(&late, r"\q", r"\/");
    let boundary = |size| format!("[\"bad\\q\",?,\"{}\"]", "a".repeat(size));
    // The restarted array and quote add two bytes to the seven fixed suffix bytes.
    assert_string_recovery(&boundary((64 << 10) - 9), r"\q", r"\/");
    for text in [
        boundary((64 << 10) - 8),
        boundary(64 << 10),
        r#"["only\q",0]"#.to_owned(),
        r"{\q:0}".to_owned(),
        r#"["incomplete\u12",?]"#.to_owned(),
    ] {
        assert_eq!(
            check(&text, &cap1).problems(),
            check(&text, &cap2).problems()
        );
    }
}

#[test]
fn strict_json_recovery_adds_no_events_or_edits() {
    let cap1 = Config::new(Dialect::Json);
    let cap2 = cap1.clone().max_syntax_errors(2);
    let text = r#"[0,"first\q",?]"#;
    let first = check(text, &cap1);
    let mut before = Vec::new();
    parse_with(text, &cap1, &mut |event| before.push(event));
    let mut after = Vec::new();
    let report = parse_with(text, &cap2, &mut |event| after.push(event));
    assert_eq!(before, after);
    assert_eq!(report.problems().len(), 2);
    assert_eq!(
        try_fix(text, &cap1, false, None)
            .expect_err("no changes")
            .as_deref(),
        Some(first.problems())
    );
    assert_eq!(
        try_fix(text, &cap2, false, None).expect_err("no changes"),
        None
    );
    let Err(FormatError::Syntax(format_report)) = format(text, &cap2, &FormatOptions::default())
    else {
        panic!("the formatter must refuse the input")
    };
    assert_eq!(format_report.problems(), first.problems());
    for dialect in Dialect::ALL.iter().copied().filter(|&d| d != Dialect::Json) {
        let config = Config::new(dialect);
        assert_eq!(
            check(text, &config).problems(),
            check(text, &config.clone().max_syntax_errors(2)).problems()
        );
    }
}

#[test]
fn strict_json_escape_recovery_keeps_the_depth_limit() {
    let text = r#"["first\q",[[[]]]]"#;
    let baseline = Config::new(Dialect::Json).max_depth(2);
    let first = check(text, &baseline);
    let repaired = text.replacen(r"\q", r"\/", 1);
    let next = check(&repaired, &baseline);
    assert_eq!(next.problems().len(), 1);
    let report = check(text, &baseline.max_syntax_errors(2));
    assert_eq!(
        report.problems().strip_prefix(first.problems()),
        Some(next.problems())
    );
}

#[test]
fn json_lines_recovery_keeps_prefix_events_and_one_cap_across_parts() {
    let text = format!("{{\"a\":0,\"a\":1}}\n[\n{}", "0\n?\n".repeat(125));
    let config = Config::new(Dialect::JsonLines);
    let mut prefix = Vec::new();
    let first = parse_with(&text, &config, &mut |event| prefix.push(event));
    assert_eq!(first.problems()[0].rule(), Rule::DuplicateKey);
    for (cap, expected) in [(0, 1), (1, 1), (2, 2), (100, 100), (u8::MAX, 100)] {
        let config = config.clone().max_syntax_errors(cap);
        let mut streamed = Vec::new();
        let whole = parse_with(&text, &config, &mut |event| streamed.push(event));
        assert_eq!(streamed, prefix);
        let (parsed, events) = parse(&text, &config);
        assert!(events.is_none());
        assert_eq!(whole.problems(), parsed.problems());
        assert!(whole.problems().starts_with(first.problems()));
        assert_eq!(whole.problems().len(), expected + 1);
        for parts in 1..=8 {
            let lines = line_parts(&text, parts)
                .into_iter()
                .map(|range| parse_lines(&text, range, &config, None))
                .collect();
            let (joined, failed) = join_lines(&text, lines);
            assert!(failed);
            assert_eq!(joined.problems(), whole.problems());
        }
    }
}
