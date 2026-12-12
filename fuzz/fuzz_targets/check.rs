//! Any text, every dialect: no panic, every report keeping the promises
//! `common::report_violation` lists, and a text that passes in a narrower dialect passing in the
//! wider ones. One more run with `common::strict` reaches the number check, which is off by
//! default, and the depth limit, which 4 KB inputs cannot hit. As JSON Lines, the text checked
//! in parts and joined gives what one pass does. Strict JSON and JSON5 recovery agree with a
//! manual repair after a malformed token. All dialects preserve the original report through the first
//! syntax error, with only increasing, original-input syntax diagnostics added.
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
        check_recovery(text, &config);
    }
    let config = Config::new(Dialect::JsonLines).max_syntax_errors(1);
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
    check_generated_repair(text);
});

fn check_recovery(text: &str, config: &Config) {
    let first = check(text, &config.clone().max_syntax_errors(1));
    let full = check(text, &config.clone().max_syntax_errors(100));
    assert_eq!(full.passed(), first.passed());
    let mut previous = None;
    let mut count = 0;
    let prefix = full.problems().iter().filter(|p| {
        if p.rule() != Rule::Syntax {
            return true;
        }
        assert!(p.offset() <= p.end());
        assert!(text.is_char_boundary(p.offset()) && text.is_char_boundary(p.end()));
        assert!(p.related().is_none_or(|r| text.is_char_boundary(r.offset)));
        assert!(previous.is_none_or(|at| at < p.offset()));
        count += 1;
        previous.replace(p.offset()).is_none()
    });
    assert!(
        prefix.eq(first.problems()),
        "first pass changed for {text:?}"
    );
    assert!(count <= 100);
}

fn check_generated_repair(text: &str) {
    let mut chars = text.chars();
    let selector = chars.next().unwrap_or_default() as usize;
    // The last two cases read a bare word after a value as a JSON5 key after a missing comma.
    let (prefix, bad, repaired, next, dialect) = match selector % 6 {
        0 => (r#"["bad"#, r"\q", r"\/", r#"",7,"#, Dialect::Json),
        1 => (r#"{"bad"#, r"\é", r"\/ ", r#"":7,"#, Dialect::Json),
        2 => (r#"["bad"#, "\u{0001}", " ", r#"",7,"#, Dialect::Json),
        3 => ("[", "Unknown", "      0", ",7,", Dialect::Json),
        4 => (r#"{"a":"#, "John Smith", r#""JohnSmit""#, r#","b":7,"#, Dialect::Json5),
        _ => (r#"{"a":"#, "new Date(1)", r#""new Date1""#, r#","b":7,"#, Dialect::Json5),
    };
    let tail = chars.as_str();
    // Keep every generated case well below the recovery budget.
    let tail = &tail[..tail.floor_char_boundary(256)];
    let text = format!("{prefix}{bad}{next}{tail}");
    let config = Config::new(dialect).max_syntax_errors(1);
    let first = check(&text, &config);
    assert_eq!(
        first
            .problems()
            .iter()
            .find(|p| p.rule() == Rule::Syntax)
            .map(Problem::offset),
        Some(prefix.len())
    );
    let recovered = check(&text, &config.clone().max_syntax_errors(2));
    let extra = recovered
        .problems()
        .strip_prefix(first.problems())
        .expect("first pass unchanged");
    let repaired = format!("{prefix}{repaired}{next}{tail}");
    let oracle = check(&repaired, &config);
    let expected = oracle.problems().iter().find(|p| p.rule() == Rule::Syntax);
    assert_eq!(
        extra,
        expected.map_or(&[] as &[Problem], std::slice::from_ref),
        "{text:?}"
    );
}
