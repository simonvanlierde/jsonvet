use crate::parse::{self, Container};
use crate::problem::{Detail, SyntaxError, SyntaxKind};
use crate::{Config, Dialect, Problem, Rule, Severity};

const MAX_STRING_REPLAY_BYTES: usize = 64 * 1024;

#[inline]
pub(crate) fn enabled(config: &Config) -> bool {
    config.max_syntax_errors > 1 && config.dialect() == Dialect::JsonLines
}

pub(crate) fn needs_recheck(config: &Config, last: Option<&Problem>) -> bool {
    enabled(config)
        || (config.max_syntax_errors > 1
            && config.dialect() == Dialect::Json
            && last.is_some_and(|p| {
                matches!(
                    p.detail,
                    Detail::Syntax(SyntaxError {
                        kind: SyntaxKind::InvalidEscape { .. }
                            | SyntaxKind::ControlCharacter { .. },
                        ..
                    })
                )
            }))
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

#[cold]
pub(crate) fn string(
    text: &str,
    config: &Config,
    frames: impl Iterator<Item = (Container, usize)>,
    quote: usize,
    start: usize,
    key: bool,
) -> Option<Problem> {
    let tail = text.get(start..)?;
    let budget = MAX_STRING_REPLAY_BYTES.checked_sub(tail.len() + 1)?;
    let mut shadow = String::new();
    let mut openings = Vec::new();
    let mut frames = frames.peekable();
    while let Some((container, opened)) = frames.next() {
        let token = match container {
            Container::Array => "[",
            Container::Object if frames.peek().is_some() || !key => r#"{"k":"#,
            Container::Object => "{",
        };
        if shadow.len() + token.len() > budget {
            return None;
        }
        openings.push((shadow.len(), opened));
        shadow.push_str(token);
    }
    openings.push((shadow.len(), quote));
    shadow.push('"');
    let prefix = shadow.len();
    shadow.push_str(tail);
    // Rebuild only the open containers and the interrupted string, never the input prefix.
    let mut next = parse::walk(
        &shadow,
        0..shadow.len(),
        &syntax_only(config).max_syntax_errors(1),
        None,
    )
    .pop()?;
    let original = |at: usize| Some(start + at.checked_sub(prefix)?);
    next.offset = original(next.offset)?;
    next.end = original(next.end)?;
    if let Detail::Syntax(error) = &mut next.detail
        && let Some(opened) = error.started
    {
        error.started = Some(original(opened).or_else(|| {
            openings
                .iter()
                .find_map(|&(fake, real)| (fake == opened).then_some(real))
        })?);
    }
    Some(next)
}

fn syntax_only(config: &Config) -> Config {
    Rule::ALL
        .iter()
        .copied()
        .fold(config.clone(), |config, rule| {
            config.rule(rule, Severity::Off)
        })
}
