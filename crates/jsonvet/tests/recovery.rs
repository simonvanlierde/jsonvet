//! JSON Lines recovery preserves the first pass and resumes only at physical record boundaries.

use jsonvet::{
    Config, Dialect, FormatOptions, Rule, Severity, check, format, join_lines, line_parts, parse,
    parse_lines, parse_with, try_fix,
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
