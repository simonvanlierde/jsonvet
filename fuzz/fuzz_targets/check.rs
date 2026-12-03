//! Any text, every dialect: no panic, every report keeping the promises
//! `common::report_violation` lists, and a text that passes in a narrower dialect passing in the
//! wider ones. One more run with `common::strict` reaches the number check, which is off by
//! default, and the depth limit, which 4 KB inputs cannot hit. As JSON Lines, the text checked
//! in parts and joined gives what one pass does.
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
});
