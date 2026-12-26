//! The command line.

use std::ffi::OsString;
use std::path::PathBuf;

use lexopt::prelude::*;

use crate::messages;
use crate::output::Format;
use crate::settings::{DialectPattern, RulePattern, Settings, parse_rule, parse_severity};

pub(crate) const HELP: &str = "\
Check JSON, I-JSON, JSONC, JWCC (HuJSON), JSON5 and JSON Lines files for syntax errors,
duplicate keys and the rules of each dialect.

Usage: jsonvet [OPTIONS] [FILE]...
       jsonvet fmt [--check | --diff] [OPTIONS] [FILE]...
       jsonvet lsp

fmt and lsp must be the first argument: after an option they are file names. Their own --help
lists the options they take.

A FILE of - reads standard input. A directory stands for the files under it with an extension
or name jsonvet checks by default. jsonvet skips hidden files there, and the files that
.gitignore, .ignore and the exclude setting name. A file named on the command line is always
checked.

Options:
      --dialect DIALECT[:GLOB]  Check files matching GLOB (every file, without one) as DIALECT:
                                json, i-json, jsonc, jwcc, json5, jsonl, or auto. Auto uses the
                                file name and any JSONC modeline. Aliases: ijson, hujson (jwcc),
                                ndjson and json-lines (jsonl). Repeatable; the last match wins.
                                Files with any other extension are checked as json5;
                                extensions match in lower case only.
      --error RULE              Report RULE as an error. Repeatable, as are the next two.
      --warn RULE               Report RULE as a warning.
      --ignore RULE             Do not check RULE.
      --max-warnings N          Fail when there are more than N warnings.
      --fix                     Fix what has a safe fix in place, then report what is left: a
                                byte order mark, a trailing comma where the dialect forbids it,
                                a missing final newline in JSON Lines and line endings that
                                differ from the file's first one. A file with another
                                syntax error is left as it is. Standard input is fixed to
                                standard output, with the problems left on standard error.
      --unsafe-fixes            With --fix, also fix duplicate keys: keep the last of each key
                                and drop the earlier members, as JSON.parse does.
      --diff                    Print what --fix would change as a unified diff, and write
                                nothing. Exits 1 if a file would change. With fmt, the same
                                for formatting.
      --format FORMAT           Print problems as text (the default), sarif for code scanning,
                                json (one document), jsonl (JSON Lines: a record for each
                                problem and file, then a summary), or gitlab for GitLab
                                Code Quality.
      --color WHEN              Color text output: auto (the default), always or never. Auto
                                colors it on a terminal, unless NO_COLOR is set, CLICOLOR=0
                                or TERM=dumb. FORCE_COLOR or CLICOLOR_FORCE colors it
                                anywhere, FORCE_COLOR=0 or false nowhere. CLICOLOR_FORCE=0
                                does not force it. On a terminal, each problem also shows
                                the line of the file it is on; elsewhere it stays one line.
      --schema FILE             Check each file against the JSON Schema in FILE, reported
                                under the rule schema. Overrides the schemas setting and a
                                file's local $schema or $schema URL.
                                Limits: docs/usage.md in the repository.
      --schema-catalog          Enable HTTPS SchemaStore lookup by file name as a fallback.
                                Cached downloads stay fresh for seven days.
      --require-schema-files    Report a local $schema that names no file as a schema error
                                at its value. Without it, the run prints a note.
      --stdin-filename PATH     Name standard input PATH in the output, and pick its dialect
                                and settings by PATH. With no FILE, check standard input.
      --config FILE             Read settings from FILE instead of searching for one.
      --no-config               Skip project and personal settings, including remote-schemas.
                                Does not disable --schema-catalog.
      --inspect FILE            Show discovery, dialect and schema policy for FILE.
                                Does not write files or fetch schemas.
                                Use --inspect=FILE if a file is named --inspect.
      --list-rules              List the rules, with their default severities, and exit.
      --explain RULE            Explain RULE, with an example where one helps, and exit.
  -h, --help                    Print this help.
  -V, --version                 Print the version.

Rules: syntax, duplicate-key, invalid-number, invalid-code-point, byte-order-mark,
missing-final-newline, mixed-line-endings, unused-suppression, unreadable, schema. syntax,
unreadable (a file that cannot be read) and schema (a value the file's JSON Schema rejects) are
always errors: --error, --warn, --ignore and settings files do not change them.

In jsonc, jwcc and json5, a comment `jsonvet-ignore RULE[, RULE...]` turns those rules off for
the next line. unused-suppression reports one that hides nothing.

Settings come from jsonvet.toml, or [tool.jsonvet] in pyproject.toml: for each file, the nearest
one in its folder or a parent, up to the repository root (without .git, the working directory).
With none, jsonvet/jsonvet.toml in $XDG_CONFIG_HOME or ~/.config (%APPDATA% on Windows) applies.
Checks also read that file for remote-schemas when a project file applies. Only your own
settings or --config FILE may opt into $schema URL downloads. Options on the command line win.

jsonvet fmt rewrites the files in place and keeps their comments. With --check it writes
nothing, lists the files it would change and exits 1 if there are any. With --diff it shows
the changes instead of the names. Standard input goes to standard output. A file named fmt
needs ./fmt. Settings: docs/format.md in the repository.

jsonvet lsp runs a language server on standard input and output, for editors: problems as you
type, the safe fixes, formatting, and schema completion and hover. It takes settings as a check
does. docs/editors.md in the repository shows how to set up an editor.

Exit status: 0 when no file has an error, 1 when one does, 2 for a usage error, such as a
schema that cannot be read or used, or when the output cannot be written, as to a full disk.
With --fix, the problems left decide. `fmt -` with a syntax error writes nothing to standard
output, while --fix - copies the input there unchanged.

Examples:
  jsonvet .                                  Check every JSON file under the current folder.
  jsonvet --fix --format json config.json    Fix what is safe, then report the rest as JSON.
  jsonvet --schema app.schema.json app.json  Check app.json against a JSON Schema.
  jsonvet --inspect app.json                 Show how a check would treat app.json.";

/// What `jsonvet fmt --help` prints.
pub(crate) const FMT_HELP: &str = "\
Format JSON, I-JSON, JSONC, JWCC (HuJSON), JSON5 and JSON Lines files in place, and keep their
comments.

Usage: jsonvet fmt [OPTIONS] [FILE]...

fmt must be the first argument. A FILE of - reads standard input and writes to standard output.
A directory stands for the files under it that a check would pick.

Options:
      --check                   Write nothing, list the files that would change, and exit 1 if
                                there are any.
      --diff                    The same, with a unified diff of each change, not the name.
      --dialect DIALECT[:GLOB]  Read files matching GLOB (every file, without one) as DIALECT:
                                json, i-json, jsonc, jwcc, json5, jsonl, or auto. Repeatable;
                                the last match wins.
      --stdin-filename PATH     Name standard input PATH in the output, and pick its dialect
                                and settings by PATH. With no FILE, format standard input.
      --config FILE             Read settings from FILE instead of searching for one.
      --no-config               Skip project and personal settings, but not .editorconfig.
  -h, --help                    Print this help.
  -V, --version                 Print the version.

Indentation, line width and the other settings go under [format] in jsonvet.toml, or in
.editorconfig: docs/format.md in the repository.

Exit status: 0 when every file is formatted or was rewritten, 1 when a file has a syntax error,
cannot be read or written, or would change with --check or --diff, 2 for a usage error.

Examples:
  jsonvet fmt .                              Format every JSON file under the current folder.
  jsonvet fmt --check .                      List the files that are not formatted.";

/// What `jsonvet lsp --help` prints.
pub(crate) const LSP_HELP: &str = "\
Run a language server on standard input and output, for editors: problems as you type, the safe
fixes, formatting, and schema completion and hover.

Usage: jsonvet lsp [--stdio]

lsp must be the first argument. Editors start this command themselves: docs/editors.md in the
repository shows how to set one up. Settings come from the files a check reads.

Options:
      --stdio                   Use standard input and output, as the server always does. Some
                                editors pass it.
  -h, --help                    Print this help.
  -V, --version                 Print the version.";

/// The long options a help text lists, without their dashes: each starts a line, where the text
/// that explains them is indented further.
fn options(help: &'static str) -> impl Iterator<Item = &'static str> {
    help.lines()
        .filter(|line| line.starts_with("      --") || line.starts_with("  -"))
        .filter_map(|line| line.split_once("--")?.1.split(' ').next())
}

/// Where settings come from besides the command line.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ConfigSource {
    Search,
    File(PathBuf),
    None,
}

#[derive(Debug)]
#[expect(clippy::struct_excessive_bools, reason = "one field for each flag")]
pub(crate) struct Args {
    /// Set for `jsonvet fmt`: whether `--check` was given.
    pub(crate) fmt: Option<bool>,
    pub(crate) files: Vec<OsString>,
    pub(crate) settings: Settings,
    pub(crate) max_warnings: Option<usize>,
    /// `--fix`: rewrite files with the fixes that apply.
    pub(crate) fix: bool,
    /// `--unsafe-fixes`: with `fix`, also the fixes that can change what a file means.
    pub(crate) unsafe_fixes: bool,
    /// `--diff`: print what `--fix` or `jsonvet fmt` would write as a unified diff, and write
    /// nothing. It comes with `fix` set, or under `fmt` with `--check`.
    pub(crate) diff: bool,
    pub(crate) config: ConfigSource,
    pub(crate) format: Format,
    /// Whether to color text output, from `--color`: `None` for `auto`.
    pub(crate) color: Option<bool>,
    pub(crate) schema: Option<PathBuf>,
    pub(crate) schema_catalog: bool,
    /// `--require-schema-files`: a local `$schema` that names no file is an error.
    pub(crate) require_schema_files: bool,
    /// The name standard input goes by, from `--stdin-filename`.
    pub(crate) stdin_filename: Option<OsString>,
}

#[derive(Debug)]
pub(crate) enum Command {
    Check(Box<Args>),
    Inspect(OsString, Box<Args>),
    Help,
    Version,
    ListRules,
    /// Text to print: `--explain`'s for the rule, or the help of `fmt` or `lsp`.
    Explain(String),
    /// `jsonvet lsp`: the language server.
    Lsp,
}

fn parse_format(name: &str) -> Result<Format, String> {
    match name {
        "text" => Ok(Format::Text),
        "sarif" => Ok(Format::Sarif),
        "json" => Ok(Format::Json),
        "jsonl" => Ok(Format::JsonLines),
        "gitlab" => Ok(Format::GitLab),
        _ => {
            let hint = messages::did_you_mean(name, ["text", "sarif", "json", "jsonl", "gitlab"]);
            Err(messages::fill(
                "error.format",
                &[("value", &name), ("hint", &hint)],
            ))
        }
    }
}

fn parse_color(when: &str) -> Result<Option<bool>, String> {
    match when {
        "auto" => Ok(None),
        "always" => Ok(Some(true)),
        "never" => Ok(Some(false)),
        _ => {
            let hint = messages::did_you_mean(when, ["auto", "always", "never"]);
            Err(messages::fill(
                "error.color",
                &[("value", &when), ("hint", &hint)],
            ))
        }
    }
}

pub(crate) fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    // `lsp` as the first argument is the subcommand; anywhere else it is a file.
    let mut args = args.into_iter().peekable();
    if args.next_if(|arg| arg == "lsp").is_some() {
        return lsp(args);
    }
    check(args)
}

/// Where argument errors go, even if parsing stops before all options are read.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ErrorOutput {
    Text,
    /// A JSON document, or a JSON Lines summary record with `lines`, on standard output or, with
    /// `stderr`, standard error.
    Json {
        stderr: bool,
        lines: bool,
    },
}

/// Scan with the same tokenizer and file-name rules as `check`. The parser still
/// validates every argument and decides where output goes once parsing succeeds.
pub(crate) fn error_output(args: &[OsString]) -> ErrorOutput {
    let mut parser = lexopt::Parser::from_args(args.iter().cloned());
    parser.set_short_equals(false);
    // `Some(true)` for JSON Lines.
    let mut json = None;
    let (mut fix, mut stdin, mut named_stdin, mut has_file) = (false, false, false, false);
    loop {
        if raw_file(&mut parser).is_some() {
            has_file = true;
            continue;
        }
        match parser.next() {
            Ok(Some(Long("format"))) => {
                // A malformed value leaves the last valid format in effect.
                let Ok(value) = parser.value() else { continue };
                match value.to_str() {
                    Some("json") => json = Some(false),
                    Some("jsonl") => json = Some(true),
                    Some("text" | "sarif" | "gitlab") => json = None,
                    _ => {}
                }
            }
            Ok(Some(Long("fix"))) => fix |= parser.optional_value().is_none(),
            Ok(Some(Long(
                "unsafe-fixes"
                | "diff"
                | "no-config"
                | "list-rules"
                | "schema-catalog"
                | "require-schema-files",
            ))) => {
                let _ = parser.optional_value();
            }
            Ok(Some(Long("stdin-filename"))) => named_stdin |= parser.value().is_ok(),
            Ok(Some(Long(
                "dialect" | "error" | "warn" | "ignore" | "max-warnings" | "color" | "config"
                | "explain" | "schema" | "inspect",
            ))) => {
                let _ = parser.value();
            }
            Ok(Some(Value(file))) => {
                stdin |= file == STDIN;
                has_file = true;
            }
            Ok(Some(option)) => {
                let (file, separator) = option_file(option);
                has_file |= exists(with_option_rest(&mut parser, file, separator));
            }
            Ok(None) | Err(_) => break,
        }
    }
    match json {
        None => ErrorOutput::Text,
        Some(lines) => ErrorOutput::Json {
            stderr: fix && (stdin || named_stdin && !has_file),
            lines,
        },
    }
}

/// A check or `jsonvet fmt`, or what an option asks for instead.
#[expect(
    clippy::too_many_lines,
    reason = "flag parsing and conflicting modes are kept together"
)]
fn check(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    // `fmt` as the first argument is the subcommand; anywhere else it is a file.
    let mut args = args.into_iter().peekable();
    let fmt = args.next_if(|arg| arg == "fmt").is_some();
    let mut check_only = false;
    let mut parser = lexopt::Parser::from_args(args);
    // Otherwise `-x=a.json` would come back as `-x` and `a.json`, losing the `=`.
    parser.set_short_equals(false);
    let mut files = Vec::new();
    let mut settings = Settings::default();
    let mut max_warnings = None;
    let (mut fix, mut unsafe_fixes, mut diff) = (false, false, false);
    let mut config = ConfigSource::Search;
    let mut format = Format::Text;
    let (mut color, mut schema) = (None, None);
    let (mut schema_catalog, mut stdin_filename) = (false, None);
    let mut require_schema_files = false;
    // Kept until every flag is read, so `--format` can come on either side of them.
    let (mut list_rules, mut explain) = (false, None);
    let mut inspect = None;
    loop {
        // lexopt reads a non-UTF-8 argument that starts with `-` lossily. No option has such a
        // name, so it is a file, kept as given. An existing file named like `--dialect=json`
        // is a file too, as pre-commit puts file names after the options with no `--`.
        if let Some(file) = raw_file(&mut parser) {
            files.push(file);
            continue;
        }
        let Some(arg) = parser.next().map_err(|e| e.to_string())? else {
            break;
        };
        match arg {
            Long(name) if fmt && CHECK_ONLY.contains(&name) => return Err(fmt_option(name)),
            Long("dialect") => settings
                .dialects
                .push(DialectPattern::parse(&value(&mut parser)?)?),
            Long(severity @ ("error" | "warn" | "ignore")) => {
                let severity = parse_severity(severity)?;
                let rule = (parse_rule(&value(&mut parser)?)?, severity);
                settings.rules.push(RulePattern::every_file(vec![rule]));
            }
            Long("max-warnings") => {
                let n = value(&mut parser)?;
                max_warnings = Some(
                    n.parse()
                        .map_err(|_| messages::fill("error.max-warnings", &[("value", &n)]))?,
                );
            }
            Long("fix") => fix = true,
            Long("unsafe-fixes") => unsafe_fixes = true,
            Long("check") if fmt => check_only = true,
            Long("diff") => diff = true,
            Long("format") => format = parse_format(&value(&mut parser)?)?,
            Long("color") => color = parse_color(&value(&mut parser)?)?,
            Long("config") => config = ConfigSource::File(PathBuf::from(value(&mut parser)?)),
            Long("no-config") => config = ConfigSource::None,
            Long("inspect") => {
                if inspect.is_some() {
                    return Err(messages::text("error.inspect-file").to_owned());
                }
                inspect = Some(parser.value().map_err(|e| e.to_string())?);
            }
            Long("list-rules") => list_rules = true,
            Long("explain") => {
                explain = Some(crate::rules::explain(&value(&mut parser)?).map(Command::Explain));
            }
            Long("schema") => schema = Some(PathBuf::from(value(&mut parser)?)),
            Long("schema-catalog") => schema_catalog = true,
            Long("require-schema-files") => require_schema_files = true,
            Long("stdin-filename") => {
                stdin_filename = Some(parser.value().map_err(|e| e.to_string())?);
            }
            // pre-commit puts file names after the options with no `--`, so an existing file
            // named like `-x.json`, `-h.json` or `--y.json` is a file, not an option.
            Value(file) => files.push(file),
            option => {
                let (file, separator) = option_file(option);
                let file = with_option_rest(&mut parser, file, separator);
                match file.to_str() {
                    Some("-h" | "--help") if fmt => {
                        return Ok(Command::Explain(messages::text("help.fmt").to_owned()));
                    }
                    Some("-h" | "--help") => return Ok(Command::Help),
                    Some("-V" | "--version") => return Ok(Command::Version),
                    _ => {}
                }
                files.push(on_disk(file, if fmt { FMT_HELP } else { HELP })?);
            }
        }
    }
    if let Some(path) = &inspect {
        if path == STDIN || !files.is_empty() {
            return Err(messages::text("error.inspect-file").to_owned());
        }
        if fix
            || unsafe_fixes
            || diff
            || stdin_filename.is_some()
            || list_rules
            || explain.is_some()
            || format != Format::Text
            || color.is_some()
            || max_warnings.is_some()
            || !settings.rules.is_empty()
        {
            return Err(messages::text("error.inspect-options").to_owned());
        }
    }
    if list_rules || explain.is_some() {
        if format != Format::Text {
            return Err(messages::fill("error.info-format", &[]));
        }
        return match explain {
            // An unknown rule is a usage error even when `--list-rules` wins.
            Some(Err(error)) => Err(error),
            Some(command) if !list_rules => command,
            _ => Ok(Command::ListRules),
        };
    }
    if diff && (format != Format::Text || max_warnings.is_some()) {
        return Err(messages::text("error.diff-options").to_owned());
    }
    // `--diff` previews the write: `--fix` for a check, `--check` under `fmt`.
    fix |= diff && !fmt;
    check_only |= diff;
    finish_files(&mut files, stdin_filename.is_some(), fix, unsafe_fixes)?;
    let args = Box::new(Args {
        fmt: fmt.then_some(check_only),
        files,
        settings,
        max_warnings,
        fix,
        unsafe_fixes,
        diff,
        config,
        format,
        color,
        schema,
        schema_catalog,
        require_schema_files,
        stdin_filename,
    });
    Ok(match inspect {
        Some(file) => Command::Inspect(file, args),
        None => Command::Check(args),
    })
}

/// `jsonvet lsp` with the arguments after `lsp`: `--stdio`, which names the transport the
/// server always uses and some clients pass, or `--help` or `--version`, and nothing else.
fn lsp(mut args: impl Iterator<Item = OsString>) -> Result<Command, String> {
    match args.find(|arg| arg != "--stdio") {
        None => Ok(Command::Lsp),
        Some(arg) if arg == "-h" || arg == "--help" => {
            Ok(Command::Explain(messages::text("help.lsp").to_owned()))
        }
        Some(arg) if arg == "-V" || arg == "--version" => Ok(Command::Version),
        Some(arg) => Err(messages::fill(
            "error.lsp-option",
            &[("option", &arg.to_string_lossy())],
        )),
    }
}

/// The options that are for checking, and an error under `jsonvet fmt`.
const CHECK_ONLY: &[&str] = &[
    "inspect",
    "format",
    "color",
    "schema",
    "schema-catalog",
    "require-schema-files",
    "max-warnings",
    "error",
    "warn",
    "ignore",
    "fix",
    "unsafe-fixes",
];

fn fmt_option(name: &str) -> String {
    messages::fill("error.fmt-option", &[("option", &name)])
}

/// Keep option-like file paths that a check already accepts without `--`.
fn raw_file(parser: &mut lexopt::Parser) -> Option<OsString> {
    parser.try_raw_args().and_then(|mut raw| {
        raw.next_if(|arg| match arg.to_str() {
            None => true,
            Some("--inspect") => exists("--inspect"),
            Some(arg) => arg.starts_with("--") && arg.contains('=') && exists(arg),
        })
    })
}

/// The checks on the files and flags once all are read: `--unsafe-fixes` needs `--fix`,
/// standard input comes once, and `--stdin-filename` alone stands for it.
fn finish_files(
    files: &mut Vec<OsString>,
    named_stdin: bool,
    fix: bool,
    unsafe_fixes: bool,
) -> Result<(), String> {
    if unsafe_fixes && !fix {
        return Err(messages::text("error.unsafe-fixes").to_owned());
    }
    if files.iter().filter(|file| *file == STDIN).count() > 1 {
        return Err(messages::text("error.stdin-twice").to_owned());
    }
    if files.is_empty() && named_stdin {
        files.push(STDIN.into());
    }
    Ok(())
}

/// The file name that stands for standard input.
pub(crate) const STDIN: &str = "-";

fn exists(path: impl AsRef<std::path::Path>) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// An argument jsonvet has no option for: a file if one has that name, or else a mistyped
/// option, such as `--strcit` or `-q`. The error suggests the closest option in `help`.
fn on_disk(file: OsString, help: &'static str) -> Result<OsString, String> {
    if exists(&file) {
        return Ok(file);
    }
    let option = file.to_string_lossy();
    let name = option.trim_start_matches('-');
    let name = name.split_once('=').map_or(name, |(name, _)| name);
    // Compared without the dashes, which would make a short name such as `--x` close to `--fix`.
    let hint = jsonvet::closest(name, options(help))
        .map(|close| messages::fill("hint.did-you-mean", &[("name", &format!("--{close}"))]))
        .unwrap_or_default();
    Err(messages::fill(
        "error.unknown-option",
        &[("option", &option), ("hint", &hint)],
    ))
}

fn value(parser: &mut lexopt::Parser) -> Result<String, String> {
    parser
        .value()
        .map_err(|e| e.to_string())?
        .into_string()
        .map_err(|v| messages::fill("error.not-utf8", &[("value", &v.to_string_lossy())]))
}

/// Restore the original spelling of an option that might be a file name.
fn option_file(option: lexopt::Arg<'_>) -> (OsString, &'static str) {
    match option {
        Short(c) => (OsString::from(format!("-{c}")), ""),
        Long(name) => (OsString::from(format!("--{name}")), "="),
        Value(file) => (file, ""),
    }
}

fn with_option_rest(parser: &mut lexopt::Parser, mut file: OsString, separator: &str) -> OsString {
    if let Some(rest) = parser.optional_value().filter(|rest| !rest.is_empty()) {
        file.push(separator);
        file.push(rest);
    }
    file
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{
        Command, ConfigSource, FMT_HELP, Format, HELP, LSP_HELP, RulePattern, options, parse,
    };
    use jsonvet::{Dialect, Rule, Severity};

    #[test]
    fn the_format_guide_lists_every_check_only_option() {
        let guide = include_str!("../../../docs/format.md");
        for name in super::CHECK_ONLY {
            assert!(
                guide.contains(&format!("`--{name}`")),
                "docs/format.md omits --{name}"
            );
        }
    }

    #[test]
    fn help_names_every_rule_and_dialect() {
        let words: Vec<&str> = HELP
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
            .collect();
        let missing: Vec<String> = Rule::ALL
            .iter()
            .map(|rule| rule.id().to_owned())
            .chain(Dialect::ALL.iter().map(ToString::to_string))
            .filter(|name| !words.contains(&name.as_str()))
            .collect();
        assert!(missing.is_empty(), "not in the help: {missing:?}");
        let wide: Vec<&str> = HELP.lines().filter(|l| l.chars().count() > 96).collect();
        assert!(wide.is_empty(), "help lines over 96 columns: {wide:?}");
    }

    /// usage.md's option list names the options `--help` does, and the parser knows each one.
    /// Their wording differs, so only the names are compared. `--help` and `--version` need no
    /// line in usage.md.
    #[test]
    fn usage_md_lists_the_options_help_does() {
        let usage = include_str!("../../../docs/usage.md").replace("\r\n", "\n");
        let block = |text: &str, start: &str, end: &str| {
            let (_, rest) = text.split_once(start).expect(start);
            rest.split_once(end).expect(end).0.to_owned()
        };
        let options = |text: &str| -> BTreeSet<String> {
            text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
                .filter(|word| word.len() > 2 && word.starts_with("--"))
                .map(ToOwned::to_owned)
                .collect()
        };
        let mut help = options(&block(HELP, "\nOptions:\n", "\n\nRules:"));
        for option in &help {
            let error = parse([option.as_str()].iter().map(Into::into)).err();
            assert_ne!(error, Some(format!("unknown option `{option}`")));
        }
        help.retain(|option| option != "--help" && option != "--version");
        let docs = options(&block(&usage, "\n## Options\n\n", "\n\n"));
        assert_eq!(help, docs, "options in --help and in docs/usage.md");
    }

    fn check(args: &[&str]) -> super::Args {
        match parse(args.iter().map(Into::into)) {
            Ok(Command::Check(args)) => *args,
            other => panic!("expected a check, got {other:?}"),
        }
    }

    #[test]
    fn files_that_look_like_options_stay_files() {
        let args = check(&["--", "-dash.json", "--y.json", "--dialect=json", "a.json"]);
        assert_eq!(
            args.files,
            ["-dash.json", "--y.json", "--dialect=json", "a.json"]
        );
        // An unknown `-x` or `--name`, or a known `--name=value`, is a file only when it exists;
        // tests/cli.rs covers that case.
        for unknown in [
            "--strcit",
            "--x.json",
            "-q",
            "-dash.json",
            "-h.json",
            "-x=a.json",
        ] {
            assert_eq!(
                parse(["a.json", unknown].iter().map(Into::into)).err(),
                Some(format!("unknown option `{unknown}`"))
            );
        }
        assert!(matches!(
            parse(["a.json", "-h"].iter().map(Into::into)),
            Ok(Command::Help)
        ));
        assert!(matches!(
            parse(["--version"].iter().map(Into::into)),
            Ok(Command::Version)
        ));
    }

    #[test]
    fn a_mistyped_option_suggests_the_closest_one_that_applies() {
        let error = |args: &[&str]| parse(args.iter().map(Into::into)).err();
        for (args, given, meant) in [
            (&["--formt", "json"][..], "--formt", "--format"),
            (&["--dailect=json"], "--dailect=json", "--dialect"),
            (&["--fxi"], "--fxi", "--fix"),
            (&["--Fix"], "--Fix", "--fix"),
            (&["-help"], "-help", "--help"),
            (&["--help=x"], "--help=x", "--help"),
            (&["fmt", "--chekc"], "--chekc", "--check"),
            (&["fmt", "--dif"], "--dif", "--diff"),
        ] {
            assert_eq!(
                error(args),
                Some(format!(
                    "unknown option `{given}` (did you mean `{meant}`?)"
                ))
            );
        }
        // Not an option that the command would refuse.
        for args in [&["--chekc"][..], &["fmt", "--formt"], &["--x"]] {
            let option = args.last().expect("an option");
            assert_eq!(error(args), Some(format!("unknown option `{option}`")));
        }
    }

    /// `fmt --help` lists `--check` and the check's options that `fmt` does not refuse, and
    /// `lsp --help` the ones its error names.
    #[test]
    fn subcommand_help_lists_the_options_each_takes() {
        let help = |args: &[&str]| match parse(args.iter().map(Into::into)) {
            Ok(Command::Explain(text)) => text,
            other => panic!("expected help text, got {other:?}"),
        };
        for flag in ["-h", "--help"] {
            assert_eq!(help(&["fmt", flag]), FMT_HELP);
            assert_eq!(help(&["lsp", flag]), LSP_HELP);
        }
        let mut fmt: BTreeSet<&str> = options(HELP).collect();
        for name in super::CHECK_ONLY {
            assert!(fmt.remove(name), "--{name} is not in the help");
        }
        // These print the rules of a check, whatever comes before them.
        for name in ["list-rules", "explain"] {
            assert!(fmt.remove(name));
        }
        fmt.insert("check");
        assert_eq!(options(FMT_HELP).collect::<BTreeSet<_>>(), fmt);
        assert_eq!(
            options(LSP_HELP).collect::<Vec<_>>(),
            ["stdio", "help", "version"]
        );
        for text in [FMT_HELP, LSP_HELP] {
            let wide: Vec<&str> = text.lines().filter(|l| l.chars().count() > 96).collect();
            assert!(wide.is_empty(), "help lines over 96 columns: {wide:?}");
        }
    }

    #[test]
    fn lsp_takes_only_stdio() {
        let parsed = |args: &[&str]| parse(args.iter().map(Into::into));
        assert!(matches!(parsed(&["lsp"]), Ok(Command::Lsp)));
        assert!(matches!(parsed(&["lsp", "--stdio"]), Ok(Command::Lsp)));
        for version in ["-V", "--version"] {
            assert!(matches!(
                parsed(&["lsp", "--stdio", version]),
                Ok(Command::Version)
            ));
        }
        assert_eq!(
            parsed(&["lsp", "a.json"]).err(),
            Some(
                "`jsonvet lsp` takes only `--stdio`, `--help` and `--version`, not `a.json`"
                    .to_owned()
            )
        );
        // Anywhere but first, `lsp` is a file.
        assert_eq!(check(&["a.json", "lsp"]).files, ["a.json", "lsp"]);
    }

    #[test]
    fn rule_limit_and_config_flags_parse_and_bad_values_fail() {
        let args = check(&[
            "--warn=duplicate-key",
            "--max-warnings",
            "3",
            "--no-config",
            "--format=sarif",
            "x.jsonc",
        ]);
        assert_eq!(
            args.settings.rules,
            [RulePattern::every_file(vec![(
                Rule::DuplicateKey,
                Severity::Warning
            )])]
        );
        assert_eq!(args.max_warnings, Some(3));
        assert_eq!(args.config, ConfigSource::None);
        assert_eq!(args.format, Format::Sarif);
        assert_eq!(check(&["x.json"]).format, Format::Text);
        assert_eq!(check(&["--format=text", "x.json"]).format, Format::Text);
        assert_eq!(check(&["--format", "json", "x.json"]).format, Format::Json);
        assert_eq!(
            check(&["--format", "jsonl", "x.json"]).format,
            Format::JsonLines
        );
        assert!(parse(["--format", "ndjson"].iter().map(Into::into)).is_err());
        // Value names are case-sensitive, as in clap and ruff, but a wrong case gets a hint.
        assert_eq!(
            parse(["--format", "SARIF"].iter().map(Into::into)).err(),
            Some(
                "--format takes text, sarif, json, jsonl or gitlab, not `SARIF` (did you mean `sarif`?)"
                    .to_owned()
            )
        );
        assert!(parse(["--error", "nope"].iter().map(Into::into)).is_err());
        assert!(parse(["--dialect", "yaml"].iter().map(Into::into)).is_err());
        assert!(parse(["--dialect"].iter().map(Into::into)).is_err());
    }

    #[test]
    fn diff_previews_a_fix_or_a_format_check_and_rejects_report_options() {
        let args = check(&["--diff", "a.json"]);
        assert!(args.diff && args.fix && args.fmt.is_none());
        let args = check(&["fmt", "--diff", "a.json"]);
        assert!(args.diff && !args.fix && args.fmt == Some(true));
        let parsed = |args: &[&str]| parse(args.iter().map(Into::into)).err();
        let report = Some(
            "--diff prints text only, so --format and --max-warnings cannot be combined with it"
                .to_owned(),
        );
        assert_eq!(parsed(&["--diff", "--format=json", "a.json"]), report);
        assert_eq!(parsed(&["--diff", "--max-warnings=0", "a.json"]), report);
        assert_eq!(
            parsed(&["--inspect", "a.json", "--diff"]),
            Some(crate::messages::text("error.inspect-options").to_owned())
        );
    }
}
