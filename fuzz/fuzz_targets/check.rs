//! Any text, every dialect: no panic, every report keeping the promises
//! `common::report_violation` lists, and a text that passes in a narrower dialect passing in the
//! wider ones. One more run with `common::strict` reaches the number check, which is off by
//! default, and the depth limit, which 4 KB inputs cannot hit. As JSON Lines, the text checked
//! in parts and joined gives what one pass does. Strict JSON recovery agrees with a manual
//! repair, including when a known string error should produce no later diagnostic.
#![no_main]

use jsonvet::{Config, Dialect, Problem, Rule, check, join_lines, line_parts, parse, parse_lines};
use libfuzzer_sys::fuzz_target;

#[path = "../../crates/jsonvet/tests/common/mod.rs"]
mod common;

fuzz_target!(|text: &str| {
    let configs = Dialect::ALL.iter().copied().map(Config::new);
    for config in configs.chain([common::strict()]) {
        if let Err(broken) = common::report_violation(text, &config) {
            panic!("{text:?}: {broken}");
        }
    }
    let config = Config::new(Dialect::JsonLines);
    let first = check(text, &config);
    let cap = if text.len() % 2 == 0 { 2 } else { 100 };
    let config = config.max_syntax_errors(cap);
    let (whole, events) = parse(text, &config);
    assert!(whole.problems().starts_with(first.problems()));
    assert_eq!(whole.passed(), first.passed());
    let extra = &whole.problems()[first.problems().len()..];
    assert!(extra.len() < usize::from(cap));
    assert!(
        extra
            .iter()
            .all(|p| p.rule() == Rule::Syntax && text.is_char_boundary(p.offset()))
    );
    assert!(
        whole
            .problems()
            .iter()
            .filter(|p| p.rule() == Rule::Syntax)
            .map(Problem::offset)
            .is_sorted_by(|a, b| a < b)
    );
    for parts in 2..=4 {
        let mut joined = Vec::new();
        let lines = line_parts(text, parts)
            .into_iter()
            .map(|lines| parse_lines(text, lines, &config, Some(&mut |e| joined.push(e))))
            .collect();
        let (report, syntax_error) = join_lines(text, lines);
        let joined = (!syntax_error).then_some(joined);
        assert_eq!(
            report.problems(),
            whole.problems(),
            "{text:?} in {parts} parts"
        );
        assert_eq!(joined, events, "{text:?} in {parts} parts");
    }
    let broken = common::nesting_violations(text);
    assert!(broken.is_empty(), "{text:?}: {broken:?}");
    check_string_recovery(text, None);
    check_generated_string_error(text);
});

fn check_generated_string_error(text: &str) {
    let mut chars = text.chars();
    let selector = chars.next().unwrap_or_default() as usize;
    let (prefix, close) = if selector & 1 == 0 {
        (r#"{"a":["bad"#, r#""]}"#)
    } else {
        (r#"[{"bad"#, r#"":0}]"#)
    };
    let close = if selector & 2 == 0 { "" } else { close };
    let variant = selector >> 3;
    let bad = if selector & 4 == 0 {
        let invalid = ['q', '9', '\n', 'é', '🦊'];
        format!("\\{}", invalid[variant % invalid.len()])
    } else {
        let controls = ['\0', '\t', '\u{001f}'];
        controls[variant % controls.len()].to_string()
    };
    let tail = chars.as_str();
    // Keep every generated case well below the replay limit.
    let tail = &tail[..tail.floor_char_boundary(256)];
    let broken = format!("{prefix}{bad}{close}{tail}");
    check_string_recovery(&broken, Some(prefix.len()));
}

fn check_string_recovery(text: &str, known_offset: Option<usize>) {
    let config = Config::new(Dialect::Json);
    let first = check(text, &config);
    let report = check(text, &config.clone().max_syntax_errors(2));
    assert_eq!(report.passed(), first.passed());
    let extra = report
        .problems()
        .strip_prefix(first.problems())
        .expect("first pass unchanged");
    if extra.is_empty() && known_offset.is_none() {
        return;
    }
    assert!(extra.len() <= 1, "one retry: {extra:?}");
    let next = extra.first();
    let failure = first
        .problems()
        .iter()
        .find(|p| p.rule() == Rule::Syntax)
        .expect("first failure");
    let at = failure.offset();
    if let Some(expected) = known_offset {
        assert_eq!(at, expected);
    }
    assert!(next.is_none_or(|next| at < next.offset()));
    let mut repaired = text.to_owned();
    if text.as_bytes()[at] == b'\\' {
        let len = text[at + 1..]
            .chars()
            .next()
            .expect("an escaped character")
            .len_utf8();
        // Keep every byte offset after the invalid escape, including for non-ASCII escapes.
        repaired.replace_range(at..at + 1 + len, &format!("\\/{}", " ".repeat(len - 1)));
    } else {
        assert!(matches!(text.as_bytes()[at], 0..=9 | 11..=12 | 14..=31));
        repaired.replace_range(at..at + 1, " ");
    }
    let oracle = check(&repaired, &config);
    assert_eq!(
        next,
        oracle.problems().iter().find(|p| p.rule() == Rule::Syntax),
        "{text:?}"
    );
}
