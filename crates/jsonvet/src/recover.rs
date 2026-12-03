use crate::parse;
use crate::{Config, Dialect, Problem, Rule, Severity};

#[inline]
pub(crate) fn enabled(config: &Config) -> bool {
    config.max_syntax_errors > 1 && config.dialect() == Dialect::JsonLines
}

#[inline]
pub(crate) fn json_lines(text: &str, config: &Config, problems: &mut Vec<Problem>) {
    if enabled(config)
        && let Some(first) = problems.last().filter(|p| p.rule() == Rule::Syntax)
    {
        after_error(text, config, problems, first.offset());
    }
}

#[cold]
fn after_error(text: &str, config: &Config, problems: &mut Vec<Problem>, mut offset: usize) {
    let syntax_only = syntax_only(config);
    for _ in 1..config.max_syntax_errors {
        // A lone CR is whitespace, not a JSON Lines record boundary.
        let Some(lf) = memchr::memchr(b'\n', &text.as_bytes()[offset..]) else {
            break;
        };
        let start = offset + lf + 1;
        let Some(next) = parse::walk(text, start..text.len(), &syntax_only, None).pop() else {
            break;
        };
        offset = next.offset();
        problems.push(next);
    }
}

pub(crate) fn syntax_only(config: &Config) -> Config {
    Rule::ALL
        .iter()
        .copied()
        .fold(config.clone(), |config, rule| {
            config.rule(rule, Severity::Off)
        })
}
