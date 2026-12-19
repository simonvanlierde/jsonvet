//! The jsonvet binary end to end: output, exit codes, the 1.x options and config discovery.

#![allow(
    clippy::expect_used,
    reason = "a broken test setup should fail the test loudly"
)]

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

mod common;

use common::{clean_command as command, workdir};

/// Fail if a run that started at `start` took 10 s or more. This only guards against a hang,
/// with room for a debug build on a slow runner; tests/scaling.rs checks how fast runs are.
fn no_hang(start: std::time::Instant) {
    assert!(start.elapsed().as_secs() < 10, "took {:?}", start.elapsed());
}

#[test]
fn formatting_refuses_changed_hidden_problems_without_writing() {
    let text = "{\"a\":1,\n// jsonvet-ignore duplicate-key\n\"a\":2,\"b\":1,\"b\":2}\n";
    let dir = workdir(&[("s.jsonc", text)]);
    let (code, _, out) = jsonvet_stderr(&dir, &["fmt", "s.jsonc"]);
    assert_eq!(code, 1, "{out}");
    assert!(
        out.contains("formatting would change which problems an inline suppression hides"),
        "{out}"
    );
    assert_eq!(
        fs::read_to_string(dir.join("s.jsonc")).expect("read input"),
        text
    );
}

#[test]
fn runtime_notes_follow_report_destination_and_format() {
    let dir = workdir(&[]);
    let input = "{\"$schema\":\"missing.json\"}\n";
    for format in ["text", "json", "sarif"] {
        for fix in [false, true] {
            let mut args = vec!["--format", format, "-"];
            if fix {
                args.insert(0, "--fix");
            }
            let (code, out, err) = jsonvet_stdin(&dir, &args, input);
            assert_eq!(code, 0, "{format} fix={fix}: {err}");
            if fix {
                assert_eq!(out, input);
            }
            if format == "text" || !fix {
                assert!(err.contains("missing.json"), "{format} fix={fix}: {err:?}");
            }
            if format == "text" {
                continue;
            }
            let report: serde_json::Value =
                serde_json::from_str(if fix { &err } else { &out }).expect("one structured report");
            let notes = if format == "json" {
                &report["notes"]
            } else {
                &report["runs"][0]["invocations"][0]["toolExecutionNotifications"]
            };
            assert_eq!(
                notes.as_array().map(Vec::len),
                Some(1),
                "{format} fix={fix}: {notes}"
            );
            let note = if format == "json" {
                &notes[0]
            } else {
                &notes[0]["message"]["text"]
            };
            assert!(
                note.as_str()
                    .expect("runtime note")
                    .contains("missing.json"),
                "{report}"
            );
        }
    }
}

/// Run jsonvet in `dir`; return its exit code and standard output.
fn jsonvet(dir: &Path, args: &[&str]) -> (i32, String) {
    let (code, out, _) = jsonvet_stderr(dir, args);
    (code, out)
}

// README.md, Quick start: check the JSON-like files under this directory.
#[test]
fn documented_default_check() {
    let file = "records.jsonl";
    for (input, expected) in [
        ("[1]\n", (0, "", "")),
        (
            "[1,]\n",
            (
                1,
                "./records.jsonl:1:4: error[syntax] trailing comma before `]` is not allowed in jsonl\n",
                "",
            ),
        ),
    ] {
        let dir = workdir(&[(file, input)]);
        let (code, out, err) = jsonvet_stderr(&dir, &["."]);
        let out = out.replace(std::path::MAIN_SEPARATOR, "/");
        assert_eq!((code, out.as_str(), err.as_str()), expected);
        assert_eq!(common::read(&dir, file), input);
    }
}

#[test]
fn reports_and_exit_codes() {
    let dir = workdir(&[
        ("ok.json", "{\"a\": 1, // c\n}"),
        ("dup.json", "{\n  \"a\": 1,\n  \"a\": 2\n}"),
        ("bom.json", "\u{FEFF}{}"),
    ]);
    let run = |args: &[&str]| jsonvet(&dir, args);
    assert_eq!(run(&["ok.json"]), (0, String::new()));
    assert_eq!(jsonvet_stderr(&dir, &[]), (0, String::new(), String::new()));
    assert_eq!(
        run(&["ok.json", "dup.json", "gone.json"]),
        (
            1,
            "dup.json:3:3: error[duplicate-key] duplicate key $.a (first at 2:3)\ngone.json: error: no such file\n"
                .to_owned()
        )
    );
    let (code, out) = run(&["--dialect=json:*.json", "bom.json"]);
    assert_eq!(
        (code, out.as_str()),
        (
            0,
            "bom.json:1:1: warning[byte-order-mark] byte order mark at the start of the file\n"
        )
    );
    assert_eq!(
        run(&["--dialect=json:*.json", "--max-warnings", "0", "bom.json"]).0,
        1
    );
    assert_eq!(
        run(&["--dialect=json:*.json", "--max-warnings", "1", "bom.json"]).0,
        0
    );
    assert_eq!(
        run(&[
            "--dialect=json:*.json",
            "--ignore",
            "byte-order-mark",
            "bom.json"
        ]),
        (0, String::new())
    );
}

#[test]
fn a_point_problem_has_no_end_column_in_annotations_or_sarif() {
    let dir = workdir(&[
        ("comma.json", "[1 2]"),
        // A JSON5 line continuation puts the second `ab` key on two lines.
        ("wrap.json5", "{\"ab\":1,\"a\\\nb\":2}"),
    ]);
    let (_, out, _) = run_jsonvet(&dir, &["comma.json"], true);
    assert!(
        out.contains("::error file=comma.json,line=1,col=3,title=jsonvet (syntax)"),
        "{out}"
    );
    let (_, out, _) = run_jsonvet(&dir, &["--format", "sarif", "comma.json"], false);
    let sarif: serde_json::Value = serde_json::from_str(&out).expect("JSON output");
    let region = &sarif["runs"][0]["results"][0]["locations"][0]["physicalLocation"]["region"];
    assert_eq!(
        *region,
        serde_json::json!({"startLine": 1, "startColumn": 3})
    );

    let (_, out, _) = run_jsonvet(&dir, &["--format", "sarif", "wrap.json5"], false);
    let sarif: serde_json::Value = serde_json::from_str(&out).expect("JSON output");
    let region = &sarif["runs"][0]["results"][0]["locations"][0]["physicalLocation"]["region"];
    assert_eq!(region["startColumn"], 9, "{region}");
    assert_eq!(region["endLine"], 2, "{region}");
}

#[test]
fn github_annotations_follow_each_problem() {
    let dir = workdir(&[
        ("bom.json", "\u{FEFF}{}"),
        ("dup.json", "{\"a\":1,\"a\":2}"),
    ]);
    let run = |actions: &str| {
        let out = command(env!("CARGO_BIN_EXE_jsonvet"))
            .args(["--dialect=json:*.json", "bom.json", "dup.json"])
            .current_dir(&dir)
            .env("GITHUB_ACTIONS", actions)
            .output()
            .expect("run jsonvet");
        String::from_utf8(out.stdout).expect("UTF-8 output")
    };
    assert_eq!(
        run("true"),
        "bom.json:1:1: warning[byte-order-mark] byte order mark at the start of the file\n\
         ::warning file=bom.json,line=1,col=1,endColumn=1,title=jsonvet (byte-order-mark)::byte order mark at the start of the file\n\
         dup.json:1:8: error[duplicate-key] duplicate key $.a (first at 1:2)\n\
         ::error file=dup.json,line=1,col=8,endColumn=10,title=jsonvet (duplicate-key)::duplicate key $.a (first at 1:2)\n\
         ::notice title=jsonvet::1 error and 1 warning in 2 of 2 files\n"
    );
    assert_eq!(
        run("false"),
        "bom.json:1:1: warning[byte-order-mark] byte order mark at the start of the file\n\
         dup.json:1:8: error[duplicate-key] duplicate key $.a (first at 1:2)\n"
    );
    // No problems, no summary notice.
    fs::write(dir.join("ok.json"), "{}").expect("write");
    assert_eq!(
        run_jsonvet(&dir, &["ok.json"], true),
        (0, String::new(), String::new())
    );
}

/// A file name or a key in a message reaches every output path escaped: a control character,
/// bidi control or newline as a code point, a `##[` with its `[` escaped, a name starting with
/// `::` after `./`, and `%`, `:` and `,` percent-encoded where an annotation needs it.
/// `src/output.rs` tests the escaping itself; this checks each path uses it.
#[test]
fn each_output_path_escapes_names_and_messages() {
    let key = "\u{202a}##[k:%,";
    let doubled = format!("{{\"{key}\": 1, \"{key}\": 2}}");
    let dir = workdir(&[
        ("##[\u{2069}a.json", "[1,"),
        ("m.json", &doubled),
        #[cfg(unix)]
        ("::a\n\u{1b}[2J,.json", "[1,"),
    ]);
    let end =
        "error[syntax] unclosed `[`: expected a value, found the end of the file (opened at 1:1)";
    let message = "duplicate key $[\"\\u202a##\\u005bk:%,\"] (first at 1:2)";
    let text = format!("m.json:1:17: error[duplicate-key] {message}\n");
    let cases = [
        // A file name in text.
        (
            "##[\u{2069}a.json",
            false,
            format!("##\\u005b\\u2069a.json:1:4: {end}\n"),
        ),
        // A message in text.
        ("m.json", false, text.clone()),
        // A file name in an annotation. Unix only: Windows refuses `:` and control characters
        // in a file name.
        #[cfg(unix)]
        (
            "::a\n\u{1b}[2J,.json",
            true,
            format!(
                "./::a\\n\\u001b[2J,.json:1:4: {end}\n\
                 ::error file=%3A%3Aa\\n\\u001b[2J%2C.json,line=1,col=4,title=jsonvet (syntax)::unclosed `[`: expected a value, found the end of the file (opened at 1:1)\n\
                 ::notice title=jsonvet::1 error in 1 of 1 file\n"
            ),
        ),
        // A message in an annotation.
        (
            "m.json",
            true,
            format!(
                "{text}::error file=m.json,line=1,col=17,endColumn=26,title=jsonvet (duplicate-key)::{}\n\
                 ::notice title=jsonvet::1 error in 1 of 1 file\n",
                message.replace('%', "%25")
            ),
        ),
        // A file that cannot be read.
        #[cfg(unix)]
        (
            "::gone\u{1b}[2J.json",
            true,
            "./::gone\\u001b[2J.json: error: no such file\n\
             ::error file=%3A%3Agone\\u001b[2J.json,title=jsonvet::no such file\n\
             ::notice title=jsonvet::1 error in 1 of 1 file\n"
                .to_owned(),
        ),
    ];
    for (name, annotate, expected) in cases {
        let (_, out, _) = run_jsonvet(&dir, &[name], annotate);
        assert_eq!(out, expected, "{name:?}");
    }

    // SARIF escapes the `[` of `##[` in JSON strings, which keeps the value.
    let args = ["--format", "sarif", "##[\u{2069}a.json", "m.json"];
    let (_, sarif, _) = run_jsonvet(&dir, &args, true);
    assert!(!sarif.contains("##["), "{sarif}");
    let sarif: serde_json::Value = serde_json::from_str(&sarif).expect("JSON output");
    assert_eq!(
        sarif["runs"][0]["results"][1]["message"]["text"],
        "duplicate key $[\"\\u202a##[k:%,\"] (first at 1:2)"
    );
}

/// A reader that stops early, as `| head -1` does, ends the run quietly with the verdict so far.
#[test]
fn a_closed_pipe_keeps_the_verdict() {
    let dir = workdir(&[("bad.json", "[1,")]);
    // About 216 KB of output, far more than a pipe holds, so jsonvet blocks writing until the
    // reader closes. The command line stays near 27,000 characters, under Windows' 32,767.
    let files = vec!["bad.json"; 3000];
    let mut child = command(env!("CARGO_BIN_EXE_jsonvet"))
        .args(&files)
        .current_dir(&dir)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("run jsonvet");
    drop(child.stdout.take());
    let out = child.wait_with_output().expect("wait for jsonvet");
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
    assert_eq!(out.status.code(), Some(1));
}

/// `--help` and `--version` into a pipe nobody reads still succeed.
#[cfg(unix)]
#[test]
fn help_into_a_closed_pipe_succeeds() {
    for flag in ["--help", "--version"] {
        let (reader, writer) = std::io::pipe().expect("a pipe");
        drop(reader);
        let out = command(env!("CARGO_BIN_EXE_jsonvet"))
            .arg(flag)
            .stdout(writer)
            .output()
            .expect("run jsonvet");
        assert_eq!(String::from_utf8_lossy(&out.stderr), "", "{flag}");
        assert_eq!(out.status.code(), Some(0), "{flag}");
    }
}

#[test]
fn help_and_version() {
    let dir = workdir(&[]);
    let run = |args: &[&str]| jsonvet(&dir, args);
    let version = format!("jsonvet {}\n", env!("CARGO_PKG_VERSION"));
    assert_eq!(run(&["-V"]), (0, version.clone()));
    assert_eq!(run(&["--version"]), (0, version));
    for flag in ["-h", "--help"] {
        let (code, out) = run(&[flag]);
        assert_eq!(code, 0);
        assert!(out.starts_with("Check JSON, I-JSON,"), "{flag}");
        assert!(!out.contains("--strict"), "{flag}");
        for text in [
            "schemas setting",
            "local $schema or $schema URL",
            "Skip project and personal settings, including remote-schemas.",
            "Does not disable --schema-catalog.",
        ] {
            assert!(out.contains(text), "{flag}: {text}");
        }
    }
    fs::create_dir(dir.join("folder.json")).expect("create a folder");
    assert_eq!(
        run(&["folder.json"]),
        (0, String::new()),
        "a folder is walked, and this one is empty"
    );
}

/// A device or a FIFO is reported, not read: `/dev/zero` would fill memory and a FIFO with no
/// writer would wait for ever. A symlink to a regular file is followed.
#[cfg(unix)]
#[test]
fn only_regular_files_are_read() {
    use std::os::unix::fs::symlink;
    use std::time::{Duration, Instant};
    let dir = workdir(&[("real.json", "[1,")]);
    symlink("/dev/zero", dir.join("zero.json")).expect("symlink");
    symlink("real.json", dir.join("link.json")).expect("symlink");
    let fifo = std::process::Command::new("mkfifo")
        .arg(dir.join("fifo.json"))
        .status()
        .expect("run mkfifo");
    assert!(fifo.success());
    let mut child = command(env!("CARGO_BIN_EXE_jsonvet"))
        .args(["zero.json", "fifo.json", "link.json"])
        .current_dir(&dir)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("run jsonvet");
    let start = Instant::now();
    while child.try_wait().expect("wait").is_none() {
        if start.elapsed() > Duration::from_secs(10) {
            let _ = child.kill();
            panic!("jsonvet still running after 10 seconds");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = child.wait_with_output().expect("output");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(out.stdout).expect("UTF-8 output"),
        "zero.json: error: not a regular file\n\
         fifo.json: error: not a regular file\n\
         link.json:1:4: error[syntax] unclosed `[`: expected a value, found the end of the file (opened at 1:1)\n"
    );
}

#[test]
fn dialect_globs_can_restore_automatic_detection() {
    let dir = workdir(&[
        ("package.json", "{// c\n}"),
        ("a/package.json", "{// c\n}"),
        ("tsconfig.json", "{// c\n}"),
        (".vscode/s.json", "{// c\n}"),
    ]);
    let (code, out) = jsonvet(
        &dir,
        &[
            "--dialect",
            "json:*.json",
            "--dialect",
            "auto:tsconfig*.json",
            "--dialect",
            "auto:.vscode/*",
            "package.json",
            "a/package.json",
            "tsconfig.json",
            ".vscode/s.json",
        ],
    );
    assert_eq!(
        (code, out.as_str()),
        (
            1,
            "package.json:1:2: error[syntax] comments are not allowed in json; the jsonc dialect allows this\na/package.json:1:2: error[syntax] comments are not allowed in json; the jsonc dialect allows this\n"
        )
    );
}

#[test]
fn an_unknown_option_is_a_usage_error_unless_it_is_a_file() {
    let dir = workdir(&[("bad.json", "[1,"), ("--x.json", "[1,")]);
    let run = |args: &[&str]| jsonvet_stderr(&dir, args);
    let (code, out, err) = run(&["--strict", "*.json", "bad.json"]);
    assert_eq!((code, out.as_str()), (2, ""));
    assert!(
        err.starts_with("jsonvet: unknown option `--strict`\n"),
        "{err}"
    );
    let (code, out, err) = run(&["--strict", "--format", "json"]);
    assert_eq!((code, err.as_str()), (2, ""));
    let report: serde_json::Value = serde_json::from_str(&out).expect("JSON usage error");
    assert_eq!(report["errors"][0]["message"], "unknown option `--strict`");
    let found = "--x.json:1:4: error[syntax] unclosed `[`: expected a value, found the end of the file (opened at 1:1)\n";
    assert_eq!(run(&["--x.json"]), (1, found.to_owned(), String::new()));
    assert_eq!(
        run(&["--", "--x.json"]),
        (1, found.to_owned(), String::new())
    );
    // Short options follow the same rule.
    let (code, out, err) = run(&["-q", "bad.json"]);
    assert_eq!((code, out.as_str()), (2, ""));
    assert!(err.starts_with("jsonvet: unknown option `-q`\n"), "{err}");
    fs::write(dir.join("-q"), "[1,").expect("write file");
    let found = "-q:1:4: error[syntax] unclosed `[`: expected a value, found the end of the file (opened at 1:1)\n";
    assert_eq!(run(&["-q"]), (1, found.to_owned(), String::new()));
}

#[test]
fn a_file_named_like_an_option_with_a_value_is_a_file() {
    // Read as an option, the name would check a.json as strict JSON and fail its comment.
    let dir = workdir(&[
        ("a.json", "{\"a\": 1 // c\n}\n"),
        ("--dialect=json:*.json", "{}"),
    ]);
    assert_eq!(
        jsonvet(&dir, &["--dialect=json:*.json", "a.json"]),
        (0, String::new())
    );
    fs::remove_file(dir.join("--dialect=json:*.json")).expect("remove file");
    assert_eq!(jsonvet(&dir, &["--dialect=json:*.json", "a.json"]).0, 1);
}

#[test]
fn help_and_version_letters_in_a_file_name_are_a_file() {
    let dir = workdir(&[("bad.json", "[1,"), ("-h.json", "{}"), ("-V.json", "{}")]);
    let (code, out) = jsonvet(&dir, &["bad.json", "-h.json", "-V.json"]);
    assert_eq!(
        (code, out.as_str()),
        (
            1,
            "bad.json:1:4: error[syntax] unclosed `[`: expected a value, found the end of the file (opened at 1:1)\n"
        )
    );
}

// Linux only: macOS file systems refuse names that are not UTF-8.
#[cfg(target_os = "linux")]
#[test]
fn a_file_name_that_is_not_utf8_is_opened_as_given() {
    use std::os::unix::ffi::OsStrExt;
    let dir = workdir(&[]);
    // The names that look like options are files too, not read lossily as options.
    let names = [b"caf\xe9.json".as_slice(), b"--\xff.json", b"-x\xff.json"].map(OsStr::from_bytes);
    for name in names {
        fs::write(dir.join(name), "[1,]").expect("write file");
    }
    let args = [[OsStr::new("--dialect=json:*")].as_slice(), &names].concat();
    let (_, out, _) = run_jsonvet(&dir, &args, false);
    let found = ".json:1:4: error[syntax] trailing comma before `]` is not allowed in json; the jwcc and json5 dialects allow this\n";
    assert_eq!(
        out,
        format!("caf\u{FFFD}{found}--\u{FFFD}{found}-x\u{FFFD}{found}")
    );
}

#[test]
fn config_file_and_its_search() {
    let dir = workdir(&[
        (
            "jsonvet.toml",
            "rules = { duplicate-key = \"warning\" }\ndialects = [{ files = \"*.data\", dialect = \"jsonl\" }]\n",
        ),
        ("sub/x.data", "{\"a\": 1, \"a\": 2}\n\n"),
    ]);
    let (code, out) = jsonvet(&dir.join("sub"), &["x.data"]);
    assert_eq!(code, 1);
    assert_eq!(
        out,
        "x.data:1:10: warning[duplicate-key] duplicate key $.a (first at 1:2)\nx.data:2:1: error[syntax] blank line; JSON Lines needs a value on every line\n"
    );
    // The command line wins over the file, and --no-config skips it.
    assert_eq!(
        jsonvet(
            &dir.join("sub"),
            &["--error", "duplicate-key", "--dialect", "json5", "x.data"]
        )
        .1
        .lines()
        .next(),
        Some("x.data:1:10: error[duplicate-key] duplicate key $.a (first at 1:2)")
    );
    assert_eq!(jsonvet(&dir.join("sub"), &["--no-config", "x.data"]).0, 1);
}

#[test]
fn config_severities_take_the_warn_and_off_aliases() {
    let dir = workdir(&[
        (
            "jsonvet.toml",
            "dialects = [{ files = \"*.json\", dialect = \"json\" }]\nrules = { duplicate-key = \"warn\", byte-order-mark = \"off\" }\n",
        ),
        ("x.json", "\u{FEFF}{\"a\": 1, \"a\": 2}"),
    ]);
    assert_eq!(
        jsonvet(&dir, &["x.json"]),
        (
            0,
            "x.json:1:11: warning[duplicate-key] duplicate key $.a (first at 1:3)\n".to_owned()
        )
    );
}

#[test]
fn per_file_rules_set_severities_for_the_files_they_match() {
    let dup = "{\"a\": 1, \"a\": 2}\n";
    let dir = workdir(&[
        // `per-file-rules` comes first in the file, yet the top-level `rules` apply first.
        (
            "jsonvet.toml",
            "per-file-rules = [\n  { files = \"legacy/*.json\", duplicate-key = \"ignore\" },\n  { files = \"legacy/b.json\", duplicate-key = \"warning\" },\n  { files = \"*.jsonl\", duplicate-key = \"off\" },\n]\nrules = { duplicate-key = \"error\" }\n",
        ),
        ("legacy/a.json", dup),
        ("legacy/b.json", dup),
        ("new/c.json", dup),
        ("logs/d.jsonl", dup),
    ]);
    let files = [
        "legacy/a.json",
        "legacy/b.json",
        "new/c.json",
        "logs/d.jsonl",
    ];
    assert_eq!(
        jsonvet(&dir, &files),
        (
            1,
            "legacy/b.json:1:10: warning[duplicate-key] duplicate key $.a (first at 1:2)\nnew/c.json:1:10: error[duplicate-key] duplicate key $.a (first at 1:2)\n".to_owned()
        )
    );
    // Its globs are relative to the config file, wherever jsonvet runs.
    assert_eq!(
        jsonvet(&dir.join("legacy"), &["a.json"]),
        (0, String::new())
    );
    // The command line wins over every entry.
    let (code, out) = jsonvet(&dir, &["--error", "duplicate-key", "legacy/a.json"]);
    assert_eq!(code, 1, "{out}");
}

#[test]
fn a_bad_per_file_rules_entry_is_a_config_error() {
    let dir = workdir(&[
        ("per-file.toml", "per-file-rules = 1\n"),
        (
            "per-file-rule.toml",
            "[[per-file-rules]]\nfiles = \"*.json\"\nduplicate-keys = \"ignore\"\n",
        ),
        (
            "per-file-severity.toml",
            "per-file-rules = [{ files = \"*.json\", duplicate-key = \"of\" }]\n",
        ),
        (
            "per-file-files.toml",
            "per-file-rules = [{ syntax = \"off\" }]\n",
        ),
        (
            "per-file-file.toml",
            "per-file-rules = [{ file = \"*.json\", syntax = \"off\" }]\n",
        ),
        (
            "per-file-level.toml",
            "[[per-file-rules]]\nfiles = \"*.json\"\nduplicate-key = 1\n",
        ),
        ("per-file-entry.toml", "per-file-rules = [1]\n"),
        ("per-file-glob.toml", "per-file-rules = [{ files = 1 }]\n"),
        // The top-level table names itself the same way.
        ("rule-level.toml", "rules = { duplicate-key = 1 }\n"),
        ("d.json", "{}"),
    ]);
    for (config, message) in [
        (
            "per-file.toml:1:18",
            "`per-file-rules` must be an array of tables",
        ),
        (
            "per-file-rule.toml:3:1",
            "unknown rule `duplicate-keys` (did you mean `duplicate-key`?); expected one of \
             syntax, duplicate-key, invalid-number, invalid-code-point, byte-order-mark, \
             missing-final-newline, mixed-line-endings, unused-suppression",
        ),
        (
            "per-file-severity.toml:1:55",
            "unknown severity `of` (did you mean `off`?); expected error, warning or ignore",
        ),
        (
            "per-file-files.toml:1:19",
            "each `per-file-rules` entry needs a `files` string",
        ),
        (
            "per-file-file.toml:1:21",
            "unknown key `file` (did you mean `files`?) in a `per-file-rules` entry; expected \
             files and rule ids",
        ),
        (
            "per-file-level.toml:3:17",
            "`per-file-rules.duplicate-key` must be a string",
        ),
        (
            "rule-level.toml:1:27",
            "`rules.duplicate-key` must be a string",
        ),
        (
            "per-file-glob.toml:1:29",
            "each `per-file-rules` entry needs a `files` string",
        ),
        (
            "per-file-entry.toml:1:19",
            "each `per-file-rules` entry must be a table",
        ),
    ] {
        let file = config.split(':').next().unwrap_or_default();
        let (code, _, err) = jsonvet_stderr(&dir, &["--config", file, "d.json"]);
        assert_eq!(code, 2);
        assert_eq!(err, format!("jsonvet: {config}: {message}\n"));
    }
}

#[test]
fn config_globs_are_relative_to_the_config_file() {
    let toml = "dialects = [{ files = \"data/*.json\", dialect = \"json\" }]\n";
    let pyproject = format!("[tool.jsonvet]\n{toml}");
    let unquoted = "data/x.json:1:2: error[syntax] unquoted keys are not allowed in json; the json5 dialect allows this\n";
    for config in [
        ("jsonvet.toml", toml),
        ("pyproject.toml", pyproject.as_str()),
    ] {
        let dir = workdir(&[
            config,
            ("data/x.json", "{a: 1}"),
            ("outside/x.json", "{a: 1}"),
            (
                "outside/c.toml",
                "dialects = [{ files = \"*.json\", dialect = \"json\" }]\n",
            ),
        ]);
        assert_eq!(jsonvet(&dir, &["data/x.json"]), (1, unquoted.to_owned()));
        let absolute = dir.join("data/x.json");
        let absolute = absolute.to_str().expect("a UTF-8 path");
        assert_eq!(jsonvet(&dir, &[absolute]).0, 1, "{absolute}");
        assert_eq!(jsonvet(&dir.join("data"), &["x.json"]).0, 1);
        assert_eq!(jsonvet(&dir.join("outside"), &["../data/x.json"]).0, 1);
        // The command line still matches the path as given.
        let cli = ["--no-config", "--dialect", "json:data/*.json", "x.json"];
        assert_eq!(jsonvet(&dir.join("data"), &cli), (0, String::new()));
        // A file outside the config file's directory matches none of its patterns.
        let other = ["--config", "outside/c.toml", "data/x.json"];
        assert_eq!(jsonvet(&dir, &other), (0, String::new()));
    }
}

#[test]
fn each_file_takes_the_nearest_config_file() {
    let dup = "{\"a\": 1, \"a\": 2}\n";
    let dir = workdir(&[
        ("jsonvet.toml", "rules = { duplicate-key = \"ignore\" }\n"),
        ("d.json", dup),
        (
            "packages/a/jsonvet.toml",
            "dialects = [{ files = \"*.json\", dialect = \"json\" }]\n",
        ),
        ("packages/a/x.json", dup),
        ("packages/a/y.json", "{a: 1}\n"),
        ("packages/b/d.json", dup),
    ]);
    // The nearer file replaces the root's, so duplicate keys are errors again under it.
    let nested = "packages/a/x.json:1:10: error[duplicate-key] duplicate key $.a (first at 1:2)\npackages/a/y.json:1:2: error[syntax] unquoted keys are not allowed in json; the json5 dialect allows this\n";
    let files = [
        "d.json",
        "packages/a/x.json",
        "packages/a/y.json",
        "packages/b/d.json",
    ];
    assert_eq!(jsonvet(&dir, &files), (1, nested.to_owned()));
    // From a folder with no config file of its own, and through `..`.
    let up = ["d.json", "../a/x.json", "../a/y.json", "../b/../../d.json"];
    assert_eq!(
        jsonvet(&dir.join("packages/b"), &up),
        (1, nested.replace("packages/a", "../a"))
    );
    // The search climbs from packages/b, not back into packages/a.
    assert_eq!(
        jsonvet(&dir, &["packages/a/../b/d.json"]),
        (0, String::new())
    );
    // Standard input takes the settings for its --stdin-filename.
    let (code, out, _) = jsonvet_stdin(&dir, &["--stdin-filename", "packages/a/x.json"], dup);
    assert_eq!((code, out.lines().next()), (1, nested.lines().next()));
    // --config applies one file to all, and --no-config none.
    let all = [
        "--config",
        "jsonvet.toml",
        "packages/a/x.json",
        "packages/a/y.json",
    ];
    assert_eq!(jsonvet(&dir, &all), (0, String::new()));
    assert_eq!(jsonvet(&dir, &["--no-config", "d.json"]).0, 1);
}

#[test]
fn a_bad_nested_config_file_stops_the_run() {
    let dir = workdir(&[
        ("ok.json", "{}"),
        ("sub/jsonvet.toml", "rules = { nope = \"error\" }\n"),
        ("sub/x.json", "{}"),
    ]);
    assert_eq!(jsonvet(&dir, &["ok.json"]), (0, String::new()));
    let (code, out, err) = jsonvet_stderr(&dir, &["ok.json", "sub/x.json"]);
    assert_eq!((code, out.as_str()), (2, ""));
    // The path is absolute, with the platform's separator.
    let config = Path::new("sub").join("jsonvet.toml");
    let message = format!("{}:1:11: unknown rule `nope`", config.display());
    assert!(err.contains(&message), "{err}");
    assert_eq!(jsonvet_stderr(&dir, &["."]).0, 2);
}

#[test]
fn config_search_stops_at_the_repository_root() {
    let outer = workdir(&[("jsonvet.toml", "rules = { duplicate-key = \"ignore\" }\n")]);
    let repo = outer.join("repo");
    fs::create_dir_all(repo.join(".git")).expect("inner repository");
    fs::write(repo.join("d.json"), "{\"a\": 1, \"a\": 2}").expect("write");
    assert_eq!(
        jsonvet(&repo, &["d.json"]).0,
        1,
        "the outer jsonvet.toml must not apply"
    );
}

#[test]
fn pyproject_tool_table_and_bad_configs() {
    let dir = workdir(&[
        (
            "pyproject.toml",
            "[project]\nname = \"x\"\n\n[tool.jsonvet]\nrules = { duplicate-key = \"ignore\" }\n",
        ),
        ("d.json", "{\"a\": 1, \"a\": 2}"),
        ("bad.toml", "rules = { nope = \"error\" }\n"),
        (
            "bad-entry.toml",
            "dialects = [{ files = \"*\", dialect = \"json\", dialekt = \"json5\" }]\n",
        ),
    ]);
    assert_eq!(jsonvet(&dir, &["d.json"]), (0, String::new()));
    assert_eq!(jsonvet(&dir, &["--config", "bad.toml", "d.json"]).0, 2);
    assert_eq!(
        jsonvet(&dir, &["--config", "bad-entry.toml", "d.json"]).0,
        2
    );

    let typo = workdir(&[
        (
            "pyproject.toml",
            "[tool.jsonvet]\nrule = { duplicate-key = \"ignore\" }\n",
        ),
        ("d.json", "{}"),
    ]);
    assert_eq!(jsonvet(&typo, &["d.json"]).0, 2);

    // A pyproject.toml without the table is no config file.
    let plain = workdir(&[
        ("pyproject.toml", "[project]\nname = \"x\"\n"),
        ("d.json", "{\"a\": 1, \"a\": 2}"),
    ]);
    assert_eq!(jsonvet(&plain, &["d.json"]).0, 1);

    let wrong_types = workdir(&[
        ("rules.toml", "rules = 1\n"),
        ("dialects.toml", "dialects = 1\n"),
        ("forged.toml", "\"\\n::error::x\" = \"error\"\n"),
        ("typo.toml", "[rules]\nduplicate-keys = \"error\"\n"),
        ("key.toml", "# x\n  rule = {}\n"),
        ("severity.toml", "[rules]\nduplicate-key = \"eror\"\n"),
        (
            "dialect.toml",
            "[[dialects]]\nfiles = \"*.json\"\ndialect = \"jsno\"\n",
        ),
        ("entry.toml", "[[dialects]]\nfile = \"*.json\"\n"),
        ("syntax.toml", "[rules\n"),
        ("d.json", "{}"),
    ]);
    for (config, message) in [
        ("rules.toml:1:9", "`rules` must be a table"),
        (
            "dialects.toml:1:12",
            "`dialects` must be an array of tables",
        ),
        // A key holding a newline stays on the line, so it cannot forge a workflow command.
        (
            "forged.toml:1:1",
            "unknown key `\\n::error::x`; expected one of rules, per-file-rules, per-file-format, dialects, exclude, schemas, format, remote-schemas",
        ),
        // A typo gets its line and column, and the name it is closest to.
        (
            "typo.toml:2:1",
            "unknown rule `duplicate-keys` (did you mean `duplicate-key`?); expected one of \
             syntax, duplicate-key, invalid-number, invalid-code-point, byte-order-mark, \
             missing-final-newline, mixed-line-endings, unused-suppression",
        ),
        (
            "key.toml:2:3",
            "unknown key `rule` (did you mean `rules`?); expected one of rules, per-file-rules, per-file-format, dialects, exclude, schemas, format, remote-schemas",
        ),
        (
            "severity.toml:2:17",
            "unknown severity `eror` (did you mean `error`?); expected error, warning or ignore",
        ),
        (
            "dialect.toml:3:11",
            "unknown dialect `jsno` (did you mean `json`?); expected one of json, i-json, \
             jsonc, jwcc, json5, jsonl, ijson, hujson, ndjson, json-lines, or auto",
        ),
        (
            "entry.toml:2:1",
            "unknown key `file` (did you mean `files`?) in a `dialects` entry; expected files \
             and dialect",
        ),
        ("syntax.toml:1:7", "unclosed table, expected `]`"),
    ] {
        let file = config.split(':').next().unwrap_or_default();
        let (code, _, err) = jsonvet_stderr(&wrong_types, &["--config", file, "d.json"]);
        assert_eq!(code, 2);
        assert_eq!(err, format!("jsonvet: {config}: {message}\n"));
    }
}

/// Fails unless `report` is valid against the schema in `tests/fixtures/` (see its README).
fn assert_matches_schema(schema: &str, report: &serde_json::Value) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(schema);
    let schema: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(path).expect("the schema file")).expect("JSON");
    let validator = jsonschema::validator_for(&schema).expect("a valid schema");
    let errors: Vec<String> = validator
        .iter_errors(report)
        .map(|e| format!("{} at {}", e, e.instance_path()))
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
}

#[test]
fn sarif_holds_every_problem_and_keeps_the_exit_codes() {
    let dir = workdir(&[
        ("dup.json", "{\n  \"a\": 1,\n  \"a\": 2\n}"),
        ("bom.json", "\u{FEFF}{}"),
        ("ok.json", "{}"),
        ("open.json", "[1, /* x"),
        ("unclosed.json", "{\"a\": [1"),
    ]);
    let run = |args: &[&str]| {
        // SARIF replaces the workflow annotations, even in GitHub Actions. With no results
        // dropped, nothing goes to stderr.
        let (code, out, err) = run_jsonvet(&dir, args, true);
        assert_eq!(err, "", "{args:?}");
        let sarif: serde_json::Value = serde_json::from_str(&out).expect("JSON output");
        assert_matches_schema("sarif-2.1.0.json", &sarif);
        (code, sarif)
    };

    let (code, mut sarif) = run(&["--format", "sarif", "dup.json", "gone.json", "ok.json"]);
    assert_eq!(code, 1);
    // The whole document, rules and their help included, with the version kept out of it.
    let version = &mut sarif["runs"][0]["tool"]["driver"]["version"];
    assert_eq!(*version, env!("CARGO_PKG_VERSION"));
    *version = "[version]".into();
    insta::assert_snapshot!(serde_json::to_string_pretty(&sarif).expect("JSON"));

    // A warning passes unless --max-warnings says otherwise, as with text output.
    let (code, sarif) = run(&["--format=sarif", "--dialect=json:*.json", "bom.json"]);
    assert_eq!(code, 0);
    assert_eq!(sarif["runs"][0]["results"][0]["level"], "warning");
    let args = [
        "--format=sarif",
        "--dialect=json:*.json",
        "--max-warnings",
        "0",
        "bom.json",
    ];
    assert_eq!(run(&args).0, 1);
    let (code, sarif) = run(&["--format", "sarif", "ok.json"]);
    assert_eq!(code, 0);
    assert_eq!(sarif["runs"][0]["results"], serde_json::json!([]));

    // A syntax error's related location is where the unterminated comment starts.
    let (_, sarif) = run(&["--format", "sarif", "open.json"]);
    let open = &sarif["runs"][0]["results"][0];
    assert_eq!(
        open["message"]["text"],
        "unterminated block comment (started at 1:5)"
    );
    let start = &open["relatedLocations"][0];
    assert_eq!(start["message"]["text"], "starts here");
    assert_eq!(start["physicalLocation"]["region"]["startColumn"], 5);

    // An array still open at the end points back at its `[`.
    let (_, sarif) = run(&["--format", "sarif", "unclosed.json"]);
    let unclosed = &sarif["runs"][0]["results"][0];
    assert_eq!(
        unclosed["message"]["text"],
        "unclosed `[`: expected `,` or `]`, found the end of the file (opened at 1:7)"
    );
    let opened = &unclosed["relatedLocations"][0];
    assert_eq!(opened["message"]["text"], "opened here");
    assert_eq!(opened["physicalLocation"]["region"]["startColumn"], 7);
}

/// Off a terminal, text output stays one line per problem whatever the color, so tools that read
/// `file:line:col` still can. `--color always` or `FORCE_COLOR` color the severity and rule in
/// each line; `--color never`, `NO_COLOR` or no option leave them plain. `NO_COLOR` wins over
/// `FORCE_COLOR`, and the option over both. The code frames a terminal gets are tested in
/// `output.rs`, since a test cannot hand jsonvet a terminal.
#[test]
fn color_forced_off_a_terminal_keeps_one_line_per_problem() {
    let dir = workdir(&[
        ("dup.json", "{\n  \"a\": 1,\n  \"a\": 2\n}\n"),
        ("open.json", "{\"a\": [1, True"),
        ("ok.json", "{}"),
    ]);
    let run = |args: &[&str], vars: &[(&str, &str)]| {
        let mut command = command(env!("CARGO_BIN_EXE_jsonvet"));
        command
            .args(args)
            .args(["dup.json", "open.json", "ok.json", "gone.json"])
            .current_dir(&dir)
            .envs(vars.iter().copied());
        let out = command.output().expect("run jsonvet");
        assert_eq!(out.status.code(), Some(1), "{args:?} {vars:?}");
        String::from_utf8(out.stdout).expect("UTF-8 output")
    };
    let plain = "dup.json:3:3: error[duplicate-key] duplicate key $.a (first at 2:3)\n\
                 open.json:1:11: error[syntax] expected a value, found `True`; did you mean `true`?\n\
                 gone.json: error: no such file\n";
    let colored = "dup.json:3:3: \u{1b}[1m\u{1b}[91merror[duplicate-key]\u{1b}[0m duplicate key $.a (first at 2:3)\n\
                   open.json:1:11: \u{1b}[1m\u{1b}[91merror[syntax]\u{1b}[0m expected a value, found `True`; did you mean `true`?\n\
                   gone.json: \u{1b}[1m\u{1b}[91merror\u{1b}[0m: no such file\n";
    assert_eq!(run(&["--color", "always"], &[]), colored);
    assert_eq!(run(&[], &[]), plain);
    assert_eq!(run(&["--color", "never"], &[]), plain);
    assert_eq!(run(&["--color=auto"], &[("NO_COLOR", "1")]), plain);
    assert_eq!(run(&[], &[("FORCE_COLOR", "1")]), colored);
    // Set to the empty string, either counts as unset.
    assert_eq!(run(&[], &[("FORCE_COLOR", "")]), plain);
    // `0` and `false` ask for no color, as Node and chalk read them; any other value for color.
    assert_eq!(run(&[], &[("FORCE_COLOR", "0")]), plain);
    assert_eq!(run(&[], &[("FORCE_COLOR", "false")]), plain);
    assert_eq!(run(&[], &[("FORCE_COLOR", "true")]), colored);
    assert_eq!(
        run(&["--color", "always"], &[("FORCE_COLOR", "0")]),
        colored
    );
    assert_eq!(run(&[], &[("FORCE_COLOR", "1"), ("NO_COLOR", "1")]), plain);
    assert_eq!(run(&[], &[("FORCE_COLOR", "1"), ("NO_COLOR", "")]), colored);
    assert_eq!(run(&["--color", "never"], &[("FORCE_COLOR", "1")]), plain);
    assert_eq!(run(&["--color", "always"], &[("NO_COLOR", "1")]), colored);
    // CLICOLOR_FORCE is FORCE_COLOR's twin; CLICOLOR=0 and TERM=dumb only turn auto off.
    assert_eq!(run(&[], &[("CLICOLOR_FORCE", "1")]), colored);
    assert_eq!(run(&[], &[("CLICOLOR_FORCE", "0")]), plain);
    assert_eq!(run(&[], &[("CLICOLOR_FORCE", "")]), plain);
    assert_eq!(run(&[], &[("CLICOLOR", "0")]), plain);
    assert_eq!(run(&[], &[("TERM", "dumb")]), plain);
    assert_eq!(
        run(&[], &[("CLICOLOR_FORCE", "1"), ("CLICOLOR", "0")]),
        colored
    );
    assert_eq!(
        run(&[], &[("CLICOLOR_FORCE", "1"), ("TERM", "dumb")]),
        colored
    );
    assert_eq!(
        run(&[], &[("CLICOLOR_FORCE", "1"), ("NO_COLOR", "1")]),
        plain
    );
    assert_eq!(
        run(&[], &[("CLICOLOR_FORCE", "1"), ("FORCE_COLOR", "0")]),
        plain
    );
    assert_eq!(
        run(&[], &[("CLICOLOR_FORCE", "0"), ("FORCE_COLOR", "1")]),
        colored
    );
    assert_eq!(run(&["--color", "always"], &[("CLICOLOR", "0")]), colored);
    assert_eq!(run(&["--color", "always"], &[("TERM", "dumb")]), colored);
    assert_eq!(
        run(&["--color", "never"], &[("CLICOLOR_FORCE", "1")]),
        plain
    );

    // SARIF and JSON stay as they are.
    for format in ["sarif", "json"] {
        let out = run(&["--color", "always", "--format", format], &[]);
        assert!(!out.contains('\u{1b}'), "{out}");
        assert!(
            serde_json::from_str::<serde_json::Value>(&out).is_ok(),
            "{out}"
        );
    }
    let (code, _, err) = jsonvet_stderr(&dir, &["--color", "yes", "ok.json"]);
    assert_eq!(code, 2);
    assert!(
        err.starts_with("jsonvet: --color takes auto, always or never, not `yes`\n"),
        "{err}"
    );
}

#[test]
fn a_utf16_or_utf32_file_names_its_encoding() {
    let dir = workdir(&[]);
    let files = [
        ("le16.json", &b"\xFF\xFE[\x00]\x00"[..], "UTF-16 (LE)"),
        ("be16.json", b"\xFE\xFF\x00[\x00]", "UTF-16 (BE)"),
        ("le32.json", b"\xFF\xFE\x00\x00[\x00\x00\x00", "UTF-32 (LE)"),
        ("be32.json", b"\x00\x00\xFE\xFF\x00\x00\x00[", "UTF-32 (BE)"),
    ];
    for (name, bytes, encoding) in files {
        fs::write(dir.join(name), bytes).expect("write file");
        assert_eq!(
            jsonvet(&dir, &[name]),
            (
                1,
                format!("{name}: error: file is {encoding}; jsonvet reads UTF-8\n")
            )
        );
    }
}

#[test]
fn a_utf16_or_utf32_file_without_a_mark_names_its_encoding() {
    let dir = workdir(&[]);
    let run = |args: &[&str]| jsonvet(&dir, args);
    let files = [
        ("le16.json", &b"{\x00}\x00"[..], "UTF-16 (LE)"),
        ("be16.json", b"\x00[\x00]", "UTF-16 (BE)"),
        ("le32.json", b"[\x00\x00\x00]\x00\x00\x00", "UTF-32 (LE)"),
        ("be32.json", b"\x00\x00\x00[\x00\x00\x00]", "UTF-32 (BE)"),
    ];
    for (name, bytes, encoding) in files {
        fs::write(dir.join(name), bytes).expect("write file");
        assert_eq!(
            run(&[name]),
            (
                1,
                format!("{name}: error: file is {encoding}; jsonvet reads UTF-8\n")
            )
        );
    }
    // UTF-8 with U+0000 raw inside a JSON5 string, which looks like UTF-16 (LE), still passes.
    fs::write(dir.join("nul.json5"), b"'\x00a\x00'").expect("write file");
    assert_eq!(run(&["nul.json5"]), (0, String::new()));
    fs::write(dir.join("nul32.json5"), b"\"\x00\x00\x00\"").expect("write file");
    assert_eq!(run(&["nul32.json5"]), (0, String::new()));
    // Zero bytes in no encoding's pattern stay a syntax error.
    for (name, bytes) in [
        ("zeros.json", &b"\x00\x00\x00\x00"[..]),
        ("odd.json", b"\x00[\x00\x00"),
    ] {
        fs::write(dir.join(name), bytes).expect("write file");
        let (code, out) = run(&[name]);
        assert_eq!(code, 1);
        assert!(out.contains("error[syntax]"), "{name}: {out}");
    }
    fs::write(dir.join("plain.json"), b"[1]").expect("write file");
    assert_eq!(run(&["plain.json"]), (0, String::new()));
}

#[test]
fn sarif_columns_count_code_points() {
    // CRLF ends line 1; the emoji is one code point but two UTF-16 code units.
    let dir = workdir(&[("e.jsonc", "{\r\n\"\u{1F600}\": x}\r\n")]);
    let (code, out) = jsonvet(&dir, &["--format", "sarif", "e.jsonc"]);
    assert_eq!(code, 1);
    let sarif: serde_json::Value = serde_json::from_str(&out).expect("JSON output");
    let run = &sarif["runs"][0];
    assert_eq!(run["columnKind"], "unicodeCodePoints");
    let result = &run["results"][0];
    assert_eq!(result["ruleId"], "syntax");
    let region = &result["locations"][0]["physicalLocation"]["region"];
    assert_eq!(
        (&region["startLine"], &region["startColumn"]),
        (&2.into(), &6.into())
    );
}

#[test]
fn recovered_syntax_preserves_the_first_machine_diagnostic_and_exit_code() {
    let dir = workdir(&[]);
    for (format, list, rule) in [
        ("json", "/diagnostics", "rule"),
        ("sarif", "/runs/0/results", "ruleId"),
    ] {
        let run = |input| {
            let args = ["--format", format, "--stdin-filename", "a.json", "-"];
            let (code, out, err) = jsonvet_stdin(&dir, &args, input);
            assert_eq!((code, err.as_str()), (1, ""), "{format}");
            let report: serde_json::Value = serde_json::from_str(&out).expect("JSON output");
            report
                .pointer(list)
                .and_then(serde_json::Value::as_array)
                .expect("diagnostics")
                .clone()
        };

        let first = run(r#"["😀", ?, 7, 0]"#);
        let full = run(r#"["😀", ?, 7, ?]"#);
        assert_eq!(first.len(), 1, "{format}: {first:?}");
        assert_eq!(full.len(), 2, "{format}: {full:?}");
        assert_eq!(full[0], first[0], "{format}");
        assert_eq!(full[1][rule], "syntax", "{format}");
    }
}

/// `--format json` holds every problem, schema errors and unreadable files included, one
/// diagnostic per line, in the order text output prints them, with its exit codes.
#[test]
fn json_holds_every_problem_and_keeps_the_exit_codes() {
    let dir = workdir(&[
        ("schema.json", r#"{"type": "object"}"#),
        ("bad.json", "[1,"),
        ("dup.json", "{\n  \"a\": 1,\n  \"a\": 2\n}"),
        ("bom.json", "\u{FEFF}{}"),
        ("arr.json", "[]"),
    ]);
    let args = [
        "--format",
        "json",
        "--schema",
        "schema.json",
        "--dialect=json:*.json",
        "bad.json",
        "dup.json",
        "bom.json",
        "arr.json",
        "gone.json",
    ];
    // JSON replaces the workflow annotations, even in GitHub Actions, and adds no summary.
    let (code, out, err) = run_jsonvet(&dir, &args, true);
    assert_eq!((code, err.as_str()), (1, ""));
    let expected = r#"{"schema_version":2,"diagnostics":[
{"file":"bad.json","rule":"syntax","url":"https://simonvanlierde.com/jsonvet/docs/usage.html#syntax","severity":"error","message":"unclosed `[`: expected a value, found the end of the file (opened at 1:1)","line":1,"column":4,"offset":3,"related":[{"message":"opened here","line":1,"column":1,"offset":0}]},
{"file":"dup.json","rule":"duplicate-key","url":"https://simonvanlierde.com/jsonvet/docs/usage.html#duplicate-key","severity":"error","message":"duplicate key $.a (first at 2:3)","line":3,"column":3,"offset":14,"related":[{"message":"first copy","line":2,"column":3,"offset":4}]},
{"file":"bom.json","rule":"byte-order-mark","url":"https://simonvanlierde.com/jsonvet/docs/usage.html#byte-order-mark","severity":"warning","message":"byte order mark at the start of the file","line":1,"column":1,"offset":0,"related":[]},
{"file":"arr.json","rule":"schema","url":"https://simonvanlierde.com/jsonvet/docs/usage.html#schema","severity":"error","message":"[] is not of type \"object\" (at $)","line":1,"column":1,"offset":0,"related":[],"path":"$"},
{"file":"gone.json","rule":"unreadable","url":"https://simonvanlierde.com/jsonvet/docs/usage.html#unreadable","severity":"error","message":"no such file","line":null,"column":null,"offset":null,"related":[]}
]}
"#;
    assert_eq!(out, expected);
    let json: serde_json::Value = serde_json::from_str(&out).expect("JSON output");
    assert_eq!(json["diagnostics"].as_array().map(Vec::len), Some(5));

    // A warning passes unless --max-warnings says otherwise; no problems is an empty list.
    let (code, out, _) = jsonvet_stderr(&dir, &["--format=json", "--dialect=json:*", "bom.json"]);
    assert_eq!(code, 0);
    assert!(out.contains(r#""severity":"warning""#), "{out}");
    let args = [
        "--format=json",
        "--dialect=json:*",
        "--max-warnings=0",
        "bom.json",
    ];
    assert_eq!(jsonvet_stderr(&dir, &args).0, 1);
    for args in [&["--format", "json", "arr.json"][..], &["--format", "json"]] {
        assert_eq!(
            jsonvet_stderr(&dir, args),
            (
                0,
                "{\"schema_version\":2,\"diagnostics\":[\n]}\n".to_owned(),
                String::new()
            )
        );
    }
}

/// `docs/json-output.schema.json` with every object closed, so a field jsonvet prints that the
/// schema does not list fails the test. The published file stays open: readers ignore new fields.
fn closed_output_schema() -> serde_json::Value {
    fn close(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Object(map) => {
                if map.get("type").is_some_and(|ty| ty == "object") {
                    map.insert("unevaluatedProperties".to_owned(), false.into());
                }
                map.values_mut().for_each(close);
            }
            serde_json::Value::Array(items) => items.iter_mut().for_each(close),
            _ => {}
        }
    }
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/json-output.schema.json");
    let mut schema =
        serde_json::from_str(&fs::read_to_string(path).expect("the schema file")).expect("JSON");
    close(&mut schema);
    schema
}

/// `--format jsonl` gives each problem the JSON diagnostic's fields, a record for each file, the
/// clean ones included, and a last summary with the exit code, each line JSON that the published
/// schema accepts. A usage error is a summary record.
#[test]
fn json_lines_stream_records_and_end_with_a_summary() {
    let mut schema = closed_output_schema();
    // A diagnostic record adds `type` and `schema_version` to a diagnostic, so it is closed there.
    schema["$defs"]["diagnostic"]
        .as_object_mut()
        .expect("an object")
        .remove("unevaluatedProperties");
    schema["$defs"]["record"]["oneOf"][0]["unevaluatedProperties"] = false.into();
    schema["$ref"] = "#/$defs/record".into();
    schema
        .as_object_mut()
        .expect("an object")
        .remove("required");
    let validator = jsonschema::validator_for(&schema).expect("a valid schema");
    let parse = |out: &str| -> Vec<serde_json::Value> {
        assert!(out.ends_with('\n'), "{out}");
        out.lines()
            .map(|line| {
                let record = serde_json::from_str(line).expect("one JSON object per line");
                assert!(validator.is_valid(&record), "{line}");
                record
            })
            .collect()
    };
    let dir = workdir(&[
        ("dup.json", "{\n  \"a\": 1,\n  \"a\": 2\n}"),
        ("ok.json", "{}"),
        ("bom.json", "\u{FEFF}{}"),
    ]);
    let files = [
        "--dialect=json:*",
        "dup.json",
        "ok.json",
        "gone.json",
        "bom.json",
    ];
    let (code, out, err) = jsonvet_stderr(&dir, &[&["--format", "jsonl"][..], &files].concat());
    assert_eq!((code, err.as_str()), (1, ""));
    let records = parse(&out);
    let kinds: Vec<_> = records
        .iter()
        .map(|r| (r["type"].as_str(), r["file"].as_str()))
        .collect();
    assert_eq!(
        kinds,
        [
            (Some("diagnostic"), Some("dup.json")),
            (Some("file"), Some("dup.json")),
            (Some("file"), Some("ok.json")),
            (Some("diagnostic"), Some("gone.json")),
            (Some("file"), Some("gone.json")),
            (Some("diagnostic"), Some("bom.json")),
            (Some("file"), Some("bom.json")),
            (Some("summary"), None),
        ]
    );
    assert!(records.iter().all(|r| r["schema_version"] == 2));
    // The diagnostics are the JSON report's, with `type` and `schema_version` in front.
    let (_, json, _) = jsonvet_stderr(&dir, &[&["--format", "json"][..], &files].concat());
    let json: serde_json::Value = serde_json::from_str(&json).expect("JSON output");
    let mut diagnostics: Vec<_> = records
        .iter()
        .filter(|r| r["type"] == "diagnostic")
        .cloned()
        .collect();
    for d in &mut diagnostics {
        let d = d.as_object_mut().expect("an object");
        d.remove("type");
        d.remove("schema_version");
    }
    assert_eq!(serde_json::Value::from(diagnostics), json["diagnostics"]);
    assert_eq!(records[2]["error_count"], 0);
    assert_eq!(records[4]["error_count"], 1);
    assert_eq!(records[6]["warning_count"], 1);
    assert_eq!(
        records[7],
        serde_json::json!({"type":"summary","schema_version":2,"files":4,"files_with_problems":3,
            "error_count":2,"warning_count":1,"exit_code":1})
    );
    // The summary's exit code is the process's, with --max-warnings too.
    for (args, want) in [
        (&["--dialect=json:*", "bom.json"][..], 0),
        (&["--dialect=json:*", "--max-warnings=0", "bom.json"], 1),
        (&["ok.json"], 0),
    ] {
        let (code, out, _) = jsonvet_stderr(&dir, &[&["--format=jsonl"][..], args].concat());
        assert_eq!(code, want, "{args:?}");
        let last = parse(&out).pop().expect("a summary");
        assert_eq!(last["exit_code"], want, "{args:?}");
    }
    // A usage error or a bad schema is a summary record with `errors` and exit code 2.
    for args in [
        &["--format", "jsonl", "--frmat"][..],
        &["--format=jsonl", "--schema", "gone.json", "ok.json"],
    ] {
        let (code, out, err) = jsonvet_stderr(&dir, args);
        assert_eq!((code, err.as_str()), (2, ""), "{args:?}");
        let records = parse(&out);
        assert_eq!(records.len(), 1, "{out}");
        assert_eq!(records[0]["exit_code"], 2);
        assert!(records[0]["errors"][0]["help"].is_string(), "{out}");
        assert!(records[0].get("files").is_none(), "{out}");
    }
}

/// A runtime note, here a local `$schema` that is missing, is in the JSON Lines summary's `notes`.
#[test]
fn a_json_lines_summary_carries_the_notes() {
    let dir = workdir(&[("noted.json", "{\"$schema\":\"missing.json\"}")]);
    let (code, out, _) = jsonvet_stderr(&dir, &["--format=jsonl", "noted.json"]);
    assert_eq!(code, 0, "{out}");
    let summary: serde_json::Value =
        serde_json::from_str(out.lines().last().expect("a summary")).expect("JSON");
    assert_eq!(summary["type"], "summary", "{out}");
    let notes = summary["notes"].as_array().expect("notes");
    assert_eq!(notes.len(), 1, "{out}");
    assert!(
        notes[0]
            .as_str()
            .is_some_and(|n| n.contains("missing.json")),
        "{out}"
    );
}

/// A file name or message in JSON is a valid JSON string whatever it holds, escaped as SARIF
/// escapes it: control characters, bidi controls and the `[` of `##[` as `\uXXXX`.
#[test]
fn json_strings_stay_valid_whatever_the_names_hold() {
    let dir = workdir(&[]);
    let name = "q\"b\\s\n::error::\u{1b}[2J\u{202e}##[x.json";
    let key = "\u{7}\u{202a}##[k";
    let args = ["--format", "json", "--stdin-filename", name];
    let (code, out, _) = jsonvet_stdin(&dir, &args, &format!("{{\"{key}\":1,\"{key}\":2}}"));
    assert_eq!(code, 1);
    assert!(out.starts_with(
        "{\"schema_version\":2,\"diagnostics\":[\n{\"file\":\"q\\\"b\\\\s\\u000a::error::\\u001b[2J\\u202e##\\u005bx.json\""
    ), "{out}");
    assert!(
        out.lines()
            .all(|line| !line.contains("##[") && !line.starts_with("::")),
        "{out}"
    );
    let json: serde_json::Value = serde_json::from_str(&out).expect("JSON output");
    let diagnostic = &json["diagnostics"][0];
    assert_eq!(diagnostic["file"], name);
    // The message shows the key's control characters as `\u0007`, as text output does, and
    // JSON escapes that backslash once more.
    assert_eq!(
        diagnostic["message"],
        "duplicate key $[\"\\u0007\\u202a##[k\"] (first at 1:2)"
    );
}

/// A name that is not UTF-8 shows as text output shows it, with U+FFFD for the bad bytes.
#[cfg(target_os = "linux")]
#[test]
fn json_shows_a_name_that_is_not_utf8_lossily() {
    use std::os::unix::ffi::OsStrExt;
    let dir = workdir(&[]);
    let name = OsStr::from_bytes(b"\xed\xa0\x80\xff.json");
    let args = [OsStr::new("--format"), OsStr::new("json"), name];
    let (_, out, _) = run_jsonvet(&dir, &args, false);
    let json: serde_json::Value = serde_json::from_str(&out).expect("JSON output");
    assert_eq!(
        json["diagnostics"][0]["file"],
        "\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}.json"
    );
    assert_eq!(json["diagnostics"][0]["rule"], "unreadable");
}

#[test]
fn the_last_matching_dialect_wins_and_auto_means_the_extension() {
    let dir = workdir(&[
        ("x.cfg", "{'a': 1}"),
        ("y.cfg", "{'a': 1}"),
        ("c.jsonc", "{// c\n}"),
    ]);
    let run = |args: &[&str]| jsonvet(&dir, args);
    let jsonc = |name: &str| {
        format!(
            "{name}:1:2: error[syntax] single-quoted strings are not allowed in jsonc; the json5 dialect allows this\n"
        )
    };
    let args = [
        "--dialect",
        "jsonc:*.cfg",
        "--dialect",
        "auto:x.cfg",
        "x.cfg",
        "y.cfg",
    ];
    assert_eq!(run(&args), (1, jsonc("y.cfg")));
    let args = [
        "--dialect",
        "auto:x.cfg",
        "--dialect",
        "jsonc:*.cfg",
        "x.cfg",
        "y.cfg",
    ];
    assert_eq!(run(&args), (1, jsonc("x.cfg") + &jsonc("y.cfg")));
    // `auto` without a pattern undoes an earlier `json` for every file.
    let args = ["--dialect", "json", "--dialect", "auto", "c.jsonc"];
    assert_eq!(run(&args), (0, String::new()));
    assert_eq!(run(&["--dialect", "json", "c.jsonc"]).0, 1);
}

#[test]
fn jsonc_modelines_only_apply_to_automatic_json_dialect_selection() {
    let dir = workdir(&[
        ("short.json", "// -*- jsonc -*-\n{a: 1}"),
        ("long.json", "\u{feff}  // -*- mode: jsonc -*- \t\r{a: 1}"),
        ("other.json5", "// -*- jsonc -*-\n{a: 1}"),
        ("later.json", "\n// -*- jsonc -*-\n{a: 1}"),
        ("suffix.json", "// -*- jsonc -*- example\n{a: 1}"),
        (
            "jsonvet.toml",
            r#"dialects = [{ files = "short.json", dialect = "auto" }]"#,
        ),
    ]);
    for name in ["short.json", "long.json"] {
        let (code, output) = jsonvet(&dir, &[name]);
        assert_eq!(code, 1, "{name}: {output}");
        assert!(
            output.contains("unquoted keys are not allowed in jsonc"),
            "{output}"
        );
        assert_eq!(jsonvet(&dir, &["--dialect", "json5", name]).0, 0);
        assert_eq!(
            jsonvet(&dir, &["--dialect", "json5", "--dialect", "auto", name]).0,
            1
        );
    }
    for name in ["other.json5", "later.json", "suffix.json"] {
        assert_eq!(jsonvet(&dir, &[name]).0, 0, "{name}");
    }
    assert_eq!(
        jsonvet_stdin(
            &dir,
            &["--stdin-filename", "stdin.json"],
            "// -*- jsonc -*-\r\n{a: 1}"
        )
        .0,
        1
    );
}

#[test]
fn jsonc_modelines_apply_to_fixes_and_formatting() {
    let input = "// -*- mode: jsonc -*-\n[1,]\n";
    let dir = workdir(&[("config.json", input)]);
    assert_eq!(jsonvet(&dir, &["fmt", "config.json"]).0, 1);
    assert_eq!(
        std::fs::read_to_string(dir.join("config.json")).expect("input"),
        input
    );
    assert_eq!(jsonvet(&dir, &["--fix", "config.json"]).0, 0);
    assert_eq!(
        std::fs::read_to_string(dir.join("config.json")).expect("fixed file"),
        "// -*- mode: jsonc -*-\n[1]\n"
    );
    assert_eq!(jsonvet(&dir, &["fmt", "--check", "config.json"]).0, 0);
}

#[test]
fn formatting_does_not_move_a_later_modeline_to_the_first_line() {
    let modeline = "\u{feff}\r\n// -*- jsonc -*-\r\n{a:1}\r\n";
    let dir = workdir(&[("config.json", modeline), ("config.json5", modeline)]);
    assert_eq!(jsonvet(&dir, &["fmt", "config.json", "config.json5"]).0, 0);
    assert_eq!(
        std::fs::read_to_string(dir.join("config.json")).expect("formatted file"),
        "\u{feff}\r\n// -*- jsonc -*-\r\n{ a: 1 }\r\n"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("config.json5")).expect("formatted file"),
        "\u{feff}// -*- jsonc -*-\r\n{ a: 1 }\r\n"
    );
    assert_eq!(jsonvet(&dir, &["fmt", "--check", "config.json"]).0, 0);
    assert_eq!(jsonvet(&dir, &["config.json"]).0, 0);
}

#[test]
fn jsonc_modelines_apply_when_reading_schema_files() {
    let dir = workdir(&[
        ("schema.json", "// -*- jsonc -*-\n{type: \"integer\"}\n"),
        ("config.json", "1"),
    ]);
    assert_eq!(
        jsonvet(&dir, &["--schema", "schema.json", "config.json"]).0,
        2
    );
    assert_eq!(
        jsonvet(
            &dir,
            &[
                "--dialect",
                "json5",
                "--schema",
                "schema.json",
                "config.json"
            ]
        )
        .0,
        0
    );
}

#[test]
fn gitlab_reports_checkout_paths_and_stable_fingerprints() {
    let dir = workdir(&[("sub/a #1.json", "{a: 1, a: 2}\n")]);
    let report = |cwd: &Path, file: &str| {
        let (code, out, err) = jsonvet_stderr(cwd, &["--format", "gitlab", file]);
        assert_eq!(code, 1, "{err}");
        assert!(err.is_empty(), "{err}");
        assert!(out.starts_with('['));
        let report = serde_json::from_str(&out).expect("Code Quality JSON");
        assert_matches_schema("gitlab-code-quality.schema.json", &report);
        report
    };
    let first = report(&dir, "./sub/a #1.json");
    assert_eq!(first.as_array().map(Vec::len), Some(1));
    let entry = &first[0];
    assert_eq!(entry["check_name"], "duplicate-key");
    assert_eq!(entry["severity"], "major");
    assert_eq!(entry["location"]["path"], "sub/a #1.json");
    assert_eq!(entry["location"]["lines"]["begin"], 1);
    assert!(
        entry["description"]
            .as_str()
            .is_some_and(|s| s.contains("duplicate key"))
    );
    let fingerprint = entry["fingerprint"].as_str().expect("fingerprint");
    assert_eq!(fingerprint, "252c5d06144eb416ffea9f48e94a7e2b");
    assert_eq!(report(&dir.join("sub"), "a #1.json"), first);

    let full = dir.join("sub/a #1.json");
    fs::write(&full, "\n\n{a: 1, a: 2}\n").expect("file changed");
    let mut second = report(&dir, &full.to_string_lossy());
    assert_eq!(second[0]["location"]["lines"]["begin"], 3);
    assert_eq!(second[0]["fingerprint"], fingerprint);
    assert_ne!(second[0]["description"], entry["description"]);
    second[0]["description"] = entry["description"].clone();
    second[0]["location"]["lines"]["begin"] = serde_json::json!(1);
    assert_eq!(first, second);
}

#[test]
fn the_last_format_controls_malformed_gitlab_or_json_invocations() {
    let dir = workdir(&[]);
    let (code, out, err) = jsonvet_stderr(&dir, &["--format=json", "--format=gitlab", "--bad"]);
    assert_eq!(code, 2);
    assert!(out.is_empty(), "{out}");
    assert!(err.contains("unknown option"), "{err}");

    let (code, out, err) = jsonvet_stderr(&dir, &["--format=gitlab", "--format=json", "--bad"]);
    assert_eq!(code, 2);
    assert!(err.is_empty(), "{err}");
    let report: serde_json::Value = serde_json::from_str(&out).expect("JSON usage error");
    assert_eq!(report["schema_version"], 2);
}

#[test]
fn gitlab_separates_findings_usage_errors_and_fixed_standard_input() {
    let dir = workdir(&[("good.json", "{}\n"), ("sub/placeholder", "")]);
    assert_eq!(
        jsonvet_stderr(&dir, &["--format=gitlab", "good.json"]),
        (0, "[]\n".into(), String::new())
    );
    let (code, out, err) = jsonvet_stderr(
        &dir,
        &[
            "--format",
            "gitlab",
            "--schema",
            "missing.json",
            "good.json",
        ],
    );
    assert_eq!(code, 2);
    assert!(out.is_empty(), "{out}");
    assert!(err.contains("missing.json"), "{err}");
    let (code, out, err) = jsonvet_stdin(
        &dir,
        &[
            "--format=gitlab",
            "--fix",
            "--stdin-filename",
            "sub/data.jsonc",
        ],
        "// data\n[1,]\n",
    );
    assert_eq!(
        (code, out.as_str(), err.as_str()),
        (0, "// data\n[1]\n", "[]\n")
    );

    let (code, out, err) = jsonvet_stdin(
        &dir,
        &[
            "--format=gitlab",
            "--fix",
            "--stdin-filename",
            "sub/data.json",
        ],
        "{a:1,a:2}\n",
    );
    assert_eq!(code, 1);
    assert_eq!(out, "{a:1,a:2}\n");
    let report: serde_json::Value =
        serde_json::from_str(&err).expect("Code Quality JSON on stderr");
    assert_eq!(report[0]["location"]["path"], "sub/data.json");
    assert_eq!(report[0]["check_name"], "duplicate-key");
}

#[test]
fn gitlab_keeps_repeat_findings_and_exits_on_too_many_warnings() {
    let dir = workdir(&[("records.jsonl", "{\"a\":1,\"a\":2}\n{\"a\":1,\"a\":3}\n")]);
    for (limit, exit_code) in [("2", 0), ("1", 1)] {
        let args = [
            "--format",
            "gitlab",
            "--warn",
            "duplicate-key",
            "--max-warnings",
            limit,
            "records.jsonl",
            "missing.json",
        ];
        let (code, output, err) = jsonvet_stderr(&dir, &args[..args.len() - 1]);
        assert_eq!(code, exit_code);
        assert!(err.is_empty(), "{err}");
        let report: serde_json::Value = serde_json::from_str(&output).expect("report");
        assert_matches_schema("gitlab-code-quality.schema.json", &report);
        assert_eq!(report.as_array().map(Vec::len), Some(2));
        for (index, row) in report.as_array().expect("findings").iter().enumerate() {
            assert_eq!(row["severity"], "minor");
            assert_eq!(row["location"]["lines"]["begin"], index + 1);
        }
        assert_ne!(report[0]["fingerprint"], report[1]["fingerprint"]);
        let (code, output, err) = jsonvet_stderr(&dir, &args);
        assert_eq!(code, 1);
        assert!(err.is_empty(), "{err}");
        let report: serde_json::Value = serde_json::from_str(&output).expect("unreadable finding");
        assert_matches_schema("gitlab-code-quality.schema.json", &report);
        assert_eq!(report.as_array().map(Vec::len), Some(3));
        assert_eq!(report[2]["check_name"], "unreadable");
        assert_eq!(report[2]["location"]["lines"]["begin"], 1);
    }
}

#[test]
fn gitlab_refuses_a_path_outside_the_checkout_before_changing_files() {
    let dir = workdir(&[("data.jsonc", "[1,]\n")]);
    let (code, out, err) = jsonvet_stderr(
        &dir,
        &[
            "--format",
            "gitlab",
            "--fix",
            "data.jsonc",
            "../outside.json",
        ],
    );
    assert_eq!(code, 2);
    assert!(out.is_empty(), "{out}");
    assert!(
        err.contains("inside the checkout: `../outside.json`"),
        "{err}"
    );
    assert_eq!(
        fs::read_to_string(dir.join("data.jsonc")).expect("file"),
        "[1,]\n"
    );
}

#[test]
fn gitlab_refuses_unnamed_standard_input() {
    let dir = workdir(&[]);
    let (code, out, err) = jsonvet_stdin(&dir, &["--format=gitlab", "-"], "{a:1,a:2}\n");
    assert_eq!(code, 2);
    assert!(out.is_empty(), "{out}");
    assert!(err.contains("inside the checkout: `-`"), "{err}");
}

#[test]
fn sarif_names_a_stdin_file_outside_the_working_directory_by_absolute_uri() {
    let dir = workdir(&[]);
    let args = ["--format=sarif", "--stdin-filename", "../x.json", "-"];
    let (code, out, _) = jsonvet_stdin(&dir, &args, "{a:1,a:2}\n");
    assert_eq!(code, 1);
    let sarif: serde_json::Value = serde_json::from_str(&out).expect("SARIF");
    let location =
        &sarif["runs"][0]["results"][0]["locations"][0]["physicalLocation"]["artifactLocation"];
    let uri = location["uri"].as_str().expect("uri");
    assert!(
        uri.starts_with("file:///") && uri.ends_with("/x.json"),
        "{uri}"
    );
    assert!(location.get("uriBaseId").is_none(), "{location}");
}

#[test]
fn gitlab_gives_the_same_finding_on_disk_and_standard_input_the_same_fingerprint() {
    let text = "{a:1,a:2}\n";
    let dir = workdir(&[("data.json", text)]);
    let (code, output, err) = jsonvet_stdin(
        &dir,
        &[
            "--format=gitlab",
            "--stdin-filename",
            "data.json",
            "-",
            "data.json",
        ],
        text,
    );
    assert_eq!(code, 1);
    assert!(err.is_empty(), "{err}");
    let report: serde_json::Value = serde_json::from_str(&output).expect("report");
    assert_eq!(report.as_array().map(Vec::len), Some(2));
    assert_eq!(report[0], report[1]);
}

#[cfg(unix)]
#[test]
fn gitlab_resolves_parent_paths_on_disk_and_keeps_stdin_names() {
    use std::os::unix::fs::symlink;

    let input = "{a:1,a:2}\n";
    let dir = workdir(&[
        ("a.json", "{}\n"),
        ("nested/a.json", input),
        ("nested/sub/a.json", input),
    ]);
    symlink("nested/sub", dir.join("alias")).expect("directory alias");
    let check = |name: &str| jsonvet_stderr(&dir, &["--format=gitlab", name]);
    assert_eq!(check("alias/../a.json"), check("nested/a.json"));
    assert_eq!(check("alias/../absent.json"), check("nested/absent.json"));
    let (_, out, _) = check("alias/a.json");
    let report: serde_json::Value = serde_json::from_str(&out).expect("report");
    assert_eq!(report[0]["location"]["path"], "alias/a.json");

    let (code, out, err) = jsonvet_stdin(
        &dir,
        &["--format=gitlab", "--stdin-filename", "alias/../a.json"],
        input,
    );
    assert_eq!(code, 1);
    assert!(err.is_empty(), "{err}");
    let report: serde_json::Value = serde_json::from_str(&out).expect("report");
    assert_eq!(report[0]["location"]["path"], "a.json");
}

#[cfg(windows)]
#[test]
fn a_backslash_path_matches_a_slash_pattern() {
    let dir = workdir(&[("sub/a.json", "{a: 1}")]);
    let (code, out) = jsonvet(&dir, &["--dialect", "json:sub/*.json", "sub\\a.json"]);
    assert_eq!(
        (code, out.as_str()),
        (
            1,
            "sub\\a.json:1:2: error[syntax] unquoted keys are not allowed in json; the json5 dialect allows this\n"
        )
    );
}

/// One file per dialect: `cases.rs` checks every extension and file name the library maps, and
/// `file_lists.rs` the lists the hooks, the Action and the README give.
#[test]
fn each_extension_has_its_dialect() {
    let single = "{'a': 1}";
    let dir = workdir(&[
        ("a.jsonc", single),
        ("a.hujson", single),
        ("a.json", single),
        // An unknown extension falls back to JSON5.
        ("a.cfg", single),
        (".babelrc", single),
        // Two values on two lines: JSON Lines, not one JSON5 document.
        ("a.jsonl", "{}\n{}\n"),
    ]);
    for (name, dialect) in [("a.jsonc", "jsonc"), ("a.hujson", "jwcc")] {
        assert_eq!(
            jsonvet(&dir, &[name]),
            (
                1,
                format!(
                    "{name}:1:2: error[syntax] single-quoted strings are not allowed in {dialect}; the json5 dialect allows this\n"
                )
            )
        );
    }
    for name in ["a.json", "a.cfg", ".babelrc", "a.jsonl"] {
        assert_eq!(jsonvet(&dir, &[name]), (0, String::new()), "{name}");
    }
    assert_eq!(jsonvet(&dir, &["--dialect", "json5", "a.jsonl"]).0, 1);
}

/// A write error other than a closed pipe, such as a full disk, is a failure of the run (exit 2),
/// for problems and for `--version` alike.
#[cfg(target_os = "linux")]
#[test]
fn a_failed_write_is_an_error() {
    let dir = workdir(&[("bad.json", "[1,")]);
    for args in [&["bad.json"][..], &["--version"]] {
        let full = fs::File::create("/dev/full").expect("open /dev/full");
        let out = command(env!("CARGO_BIN_EXE_jsonvet"))
            .args(args)
            .current_dir(&dir)
            .stdout(full)
            .output()
            .expect("run jsonvet");
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.starts_with("jsonvet: cannot write output:"),
            "{stderr}"
        );
    }
}

/// Only a missing file is "no such file"; any other failure to open it gives the system's reason.
#[cfg(unix)]
#[test]
fn a_file_that_cannot_be_read_says_why() {
    let dir = workdir(&[("a.json", "{}")]);
    let (code, out) = jsonvet(&dir, &["a.json/b.json", "gone.json"]);
    assert_eq!(code, 1);
    let lines: Vec<&str> = out.lines().collect();
    assert!(
        lines[0].starts_with("a.json/b.json: error: cannot read: "),
        "{out}"
    );
    assert_eq!(lines[1], "gone.json: error: no such file");
}

/// Each file the arguments reach more than once is checked once, under its first spelling.
fn checked_once(args: &[&str], name: &str) {
    let dir = workdir(&[
        ("a.json", "{\"a\":1,\"a\":2}\n"),
        ("sub/b.json", "{\"b\":1,\"b\":2}\n"),
    ]);
    #[cfg(unix)]
    std::os::unix::fs::symlink("a.json", dir.join("link.json")).expect("symlink");
    let (code, out) = jsonvet(&dir, args);
    assert_eq!(code, 1, "{out}");
    assert_eq!(out.lines().filter(|l| l.contains(name)).count(), 1, "{out}");
}

#[test]
fn the_same_argument_twice_is_checked_once() {
    checked_once(&["a.json", "a.json"], "a.json:");
}

#[test]
fn a_dot_slash_spelling_is_the_same_file() {
    checked_once(&["a.json", "./a.json"], "a.json:");
}

#[test]
fn a_folder_and_a_file_in_it_are_checked_once() {
    checked_once(&["sub", "sub/b.json"], "b.json:");
}

#[cfg(unix)]
#[test]
fn a_symlink_is_the_same_file() {
    checked_once(&["a.json", "link.json"], "duplicate");
}

// Bound the child's address space so Linux's overcommit policy cannot let the read fill RAM.
// A sparse file takes no disk space here.
#[cfg(target_os = "linux")]
#[test]
fn a_file_too_big_for_memory_fails_alone() {
    let dir = workdir(&[("ok.json", "{}")]);
    fs::File::create(dir.join("huge.json"))
        .and_then(|file| file.set_len(1 << 40))
        .expect("create a sparse 1 TiB file");
    let output = command("sh")
        .args([
            "-c",
            "ulimit -v 67108864 2>/dev/null || [ \"$(ulimit -v)\" -le 67108864 ] || exit 2; exec \"$@\"",
            "jsonvet-memory-test",
        ])
        .arg(env!("CARGO_BIN_EXE_jsonvet"))
        .args(["huge.json", "ok.json"])
        .current_dir(&dir)
        .output()
        .expect("run with a 64 GiB address-space limit");
    let out = String::from_utf8(output.stdout).expect("UTF-8 output");
    assert_eq!(output.status.code(), Some(1), "{out}");
    assert!(out.contains("huge.json: error: cannot read"), "{out}");
}

#[test]
fn a_missing_file_given_twice_is_reported_once() {
    checked_once(&["a.json", "gone.json", "gone.json"], "gone.json:");
}

/// Run jsonvet in `dir` with `input` on its standard input; return its exit code, stdout and
/// stderr.
fn jsonvet_stdin(dir: &Path, args: &[&str], input: &str) -> (i32, String, String) {
    use std::io::Write as _;
    use std::process::Stdio;
    let mut child = command(env!("CARGO_BIN_EXE_jsonvet"))
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run jsonvet");
    let mut stdin = child.stdin.take().expect("a stdin pipe");
    // A run that never reads standard input may exit before the write, which then fails with a
    // broken pipe; the exit code and output still say what happened.
    if let Err(e) = stdin.write_all(input.as_bytes()) {
        assert_eq!(e.kind(), std::io::ErrorKind::BrokenPipe, "write stdin: {e}");
    }
    drop(stdin);
    let out = child.wait_with_output().expect("wait for jsonvet");
    (
        out.status.code().expect("an exit code"),
        String::from_utf8(out.stdout).expect("UTF-8 output"),
        String::from_utf8(out.stderr).expect("UTF-8 errors"),
    )
}

#[test]
fn a_dash_reads_standard_input() {
    let dir = workdir(&[(
        "jsonvet.toml",
        "dialects = [{ dialect = \"json\", files = \"*.cfg\" }]\n",
    )]);
    let run = |args: &[&str], input: &str| jsonvet_stdin(&dir, args, input);
    let dup = "{\"a\":1,\"a\":2}\n";
    assert_eq!(
        run(&["-"], dup),
        (
            1,
            "-:1:8: error[duplicate-key] duplicate key $.a (first at 1:2)\n".to_owned(),
            String::new()
        )
    );
    // Standard input with no name is checked as json5, the default for an unknown extension.
    let single = "{'a': 1}\n";
    assert_eq!(run(&["-"], single).0, 0);
    let (code, out, _) = run(&["--stdin-filename", "x.jsonc", "-"], single);
    assert_eq!(code, 1);
    assert!(out.starts_with("x.jsonc:1:2: error[syntax]"), "{out}");
    // With no file, --stdin-filename reads standard input; config globs match its name.
    let (code, out, _) = run(&["--stdin-filename=sub/a.cfg"], "{,}");
    assert_eq!(code, 1);
    assert!(out.starts_with("sub/a.cfg:1:2: error[syntax]"), "{out}");
    // Empty input is an empty file: a syntax error, not a pass.
    assert_eq!(
        run(&["-"], ""),
        (
            1,
            "-:1:1: error[syntax] expected a value, found the end of the file\n".to_owned(),
            String::new()
        )
    );
    assert_eq!(run(&["-", "-"], "{}").0, 2);
}

#[test]
fn list_rules_and_explain() {
    let dir = workdir(&[]);
    let (code, out) = jsonvet(&dir, &["--list-rules"]);
    assert_eq!(code, 0);
    assert!(
        out.starts_with("syntax (error)\n    up to 100 syntax errors"),
        "{out}"
    );
    let (code, out) = jsonvet(&dir, &["--list-rules", "--format", "text"]);
    assert_eq!(code, 0);
    assert!(out.starts_with("syntax (error)"), "{out}");
    let rejected: [&[&str]; 4] = [
        &["--format", "json", "--list-rules"],
        &["--list-rules", "--format", "json"],
        &["--explain=syntax", "--format=json"],
        &["--format=sarif", "--explain=syntax"],
    ];
    for args in rejected {
        let (code, out, err) = jsonvet_stderr(&dir, args);
        // The usage error comes in the format asked for, so it may be on standard output.
        assert_eq!(code, 2, "{args:?}");
        assert!(
            format!("{out}{err}").contains("print text only"),
            "{args:?} {out} {err}"
        );
        assert!(!out.contains("syntax (error)"), "{args:?} {out}");
    }
    let (code, out) = jsonvet(&dir, &["--explain", "duplicate-key"]);
    assert_eq!(code, 0);
    assert!(
        out.contains("Bad:  {\"port\": 80, \"port\": 8080}"),
        "{out}"
    );
    let (code, out) = jsonvet(&dir, &["--explain", "duplicate-key", "--list-rules"]);
    assert_eq!(code, 0);
    assert!(out.starts_with("syntax (error)"), "{out}");
    let unknown: [&[&str]; 3] = [
        &["--explain=duplicat-key"],
        &["--explain=duplicat-key", "--list-rules"],
        &["--list-rules", "--explain=duplicat-key"],
    ];
    for args in unknown {
        let (code, out, err) = jsonvet_stderr(&dir, args);
        assert_eq!((code, out.as_str()), (2, ""), "{args:?}");
        assert!(
            err.starts_with("jsonvet: unknown rule `duplicat-key` (did you mean `duplicate-key`?)"),
            "{args:?} {err}"
        );
    }
}

#[test]
fn piped_input_with_no_file_is_not_read() {
    // CI often leaves standard input as a pipe or file with nothing in it, so a run with no
    // files says nothing, whatever standard input is.
    let dir = workdir(&[]);
    assert_eq!(
        jsonvet_stdin(&dir, &[], "{\"a\":1,\"a\":2}"),
        (0, String::new(), String::new())
    );
}

/// SARIF strings escape a `[` only where it follows `##`.
#[test]
fn sarif_keeps_other_brackets() {
    let dir = workdir(&[("a.json", "[{\"a\": 1, \"a\": 2}]")]);
    let (code, out) = jsonvet(&dir, &["--format", "sarif", "a.json"]);
    assert_eq!(code, 1);
    assert!(out.contains("duplicate key $[0].a"), "{out}");
}

#[test]
fn sarif_keeps_25000_results_and_counts_the_rest() {
    let dir = workdir(&[("a.jsonl", &"{\"a\": 1, \"a\": 2}\n".repeat(25_002))]);
    let (code, out, err) = jsonvet_stderr(&dir, &["--format", "sarif", "a.jsonl"]);
    assert_eq!(code, 1);
    let sarif: serde_json::Value = serde_json::from_str(&out).expect("JSON output");
    let run = &sarif["runs"][0];
    assert_eq!(run["results"].as_array().expect("results").len(), 25_000);
    let text = "2 more results not listed: SARIF output keeps the first 25000";
    let note = &run["invocations"][0]["toolExecutionNotifications"][0];
    assert_eq!(note["message"]["text"], text);
    assert_eq!(err, format!("jsonvet: {text}\n"));
}

/// Assert that `err` is a usage error with no raw newline before `::`, which GitHub Actions reads
/// as a workflow command, and no escape character.
fn assert_escaped(err: &str) {
    assert!(err.starts_with("jsonvet: "), "{err}");
    assert!(!err.contains("\n::") && !err.contains('\u{1b}'), "{err:?}");
}

#[test]
fn usage_errors_show_control_characters_escaped() {
    let dir = workdir(&[("ok.json", "{}")]);
    for arg in [
        "--format=\n::error title=pwn::x.json",
        "--dialect=\n::error::x",
        "--dialect=\u{1b}[31m",
        "--error=\n::error::x",
        "--max-warnings=\u{1b}]0;x",
        "--strcit\n::error::x",
        "-q\n::error::x",
    ] {
        let (code, out, err) = jsonvet_stderr(&dir, &[arg, "ok.json"]);
        assert_eq!((code, out.as_str()), (2, ""), "{arg:?}");
        assert_escaped(&err);
    }
}

/// Run jsonvet in `dir` with GitHub annotations off; return its exit code, stdout and stderr.
fn jsonvet_stderr(dir: &Path, args: &[&str]) -> (i32, String, String) {
    run_jsonvet(dir, args, false)
}

/// Run jsonvet in `dir`, as in GitHub Actions when `annotate` is set; return its exit code,
/// stdout and stderr.
fn run_jsonvet(dir: &Path, args: &[impl AsRef<OsStr>], annotate: bool) -> (i32, String, String) {
    let mut command = command(env!("CARGO_BIN_EXE_jsonvet"));
    command.args(args).current_dir(dir);
    if annotate {
        command.env("GITHUB_ACTIONS", "true");
    }
    let out = command.output().expect("run jsonvet");
    (
        out.status.code().expect("an exit code"),
        String::from_utf8(out.stdout).expect("UTF-8 output"),
        String::from_utf8(out.stderr).expect("UTF-8 errors"),
    )
}

/// `--schema`.
mod schema {
    use std::fmt::Write as _;

    use super::*;

    /// A schema in JSON5, so the schema file itself may use any dialect's syntax.
    const SCHEMA: &str = r#"{
  // Every file below breaks it the same three ways.
  type: "object",
  properties: {
    name: { type: "string" },
    port: { type: "integer" },
    tags: { type: "array", items: { type: "string" } },
  },
  required: ["name"],
  additionalProperties: false,
}
"#;

    #[test]
    fn schema_errors_point_at_the_value_in_every_dialect() {
        let dir = workdir(&[
            ("schema.json", SCHEMA),
            (
                "strict.json",
                "{\"name\": \"é\", \"port\": \"80\",\n \"tags\": [\"a\", 1], \"x\": 0}",
            ),
            (
                "i.json",
                "{\"name\": \"é\", \"port\": \"80\",\n \"tags\": [\"a\", 1], \"x\": 0}",
            ),
            (
                "c.jsonc",
                "{\"name\": /* é */ \"n\", \"port\": \"80\", // c\n \"tags\": [\"a\", 1], \"x\": 0}",
            ),
            (
                "w.hujson",
                "{\"name\": \"n\", \"port\": \"80\",\n \"tags\": [\"a\", 1,], \"x\": 0,}",
            ),
            (
                "f.json5",
                "{name: 'n', 'po\\u0072t': '80',\n tags: ['a', +0x1], x: 0,}",
            ),
            (
                "l.jsonl",
                "{\"name\": \"n\", \"port\": 80}\n{\"port\": \"80\", \"tags\": [\"a\", 1], \"x\": 0}\n",
            ),
        ]);
        let (code, out, _) = jsonvet_stderr(
            &dir,
            &[
                "--schema",
                "schema.json",
                "--dialect",
                "json:strict.json",
                "--dialect",
                "i-json:i.json",
                "strict.json",
                "i.json",
                "c.jsonc",
                "w.hujson",
                "f.json5",
                "l.jsonl",
            ],
        );
        assert_eq!(code, 1);
        let expected = "\
strict.json:1:23: error[schema] \"80\" is not of type \"integer\" (at $.port)
strict.json:2:16: error[schema] 1 is not of type \"string\" (at $.tags[1])
strict.json:2:20: error[schema] Additional properties are not allowed ('x' was unexpected) (at $.x)
i.json:1:23: error[schema] \"80\" is not of type \"integer\" (at $.port)
i.json:2:16: error[schema] 1 is not of type \"string\" (at $.tags[1])
i.json:2:20: error[schema] Additional properties are not allowed ('x' was unexpected) (at $.x)
c.jsonc:1:31: error[schema] \"80\" is not of type \"integer\" (at $.port)
c.jsonc:2:16: error[schema] 1 is not of type \"string\" (at $.tags[1])
c.jsonc:2:20: error[schema] Additional properties are not allowed ('x' was unexpected) (at $.x)
w.hujson:1:23: error[schema] \"80\" is not of type \"integer\" (at $.port)
w.hujson:2:16: error[schema] 1 is not of type \"string\" (at $.tags[1])
w.hujson:2:21: error[schema] Additional properties are not allowed ('x' was unexpected) (at $.x)
f.json5:1:26: error[schema] \"80\" is not of type \"integer\" (at $.port)
f.json5:2:14: error[schema] 1 is not of type \"string\" (at $.tags[1])
f.json5:2:21: error[schema] Additional properties are not allowed ('x' was unexpected) (at $.x)
l.jsonl:2:1: error[schema] \"name\" is a required property (at $)
l.jsonl:2:10: error[schema] \"80\" is not of type \"integer\" (at $.port)
l.jsonl:2:30: error[schema] 1 is not of type \"string\" (at $.tags[1])
l.jsonl:2:34: error[schema] Additional properties are not allowed ('x' was unexpected) (at $.x)
";
        assert_eq!(out, expected);

        // The same errors as GitHub annotations and as SARIF results.
        let (_, annotated, _) = run_jsonvet(&dir, &["--schema", "schema.json", "f.json5"], true);
        assert!(annotated.contains(
            "::error file=f.json5,line=1,col=26,title=jsonvet (schema)::\"80\" is not of type"
        ));
        let (_, out, _) = jsonvet_stderr(
            &dir,
            &["--format", "sarif", "--schema", "schema.json", "f.json5"],
        );
        let sarif: serde_json::Value = serde_json::from_str(&out).expect("JSON output");
        let result = &sarif["runs"][0]["results"][0];
        assert_eq!(result["ruleId"], "schema");
        let region = &result["locations"][0]["physicalLocation"]["region"];
        assert_eq!(
            (&region["startLine"], &region["startColumn"]),
            (&1.into(), &26.into())
        );
    }

    #[test]
    fn a_file_with_a_syntax_error_gets_no_schema_errors() {
        let dir = workdir(&[
            ("schema.json", SCHEMA),
            ("bad.json", "{\"port\": \"80\", \"x\": [1,"),
            ("dup.json", "{\"name\": \"n\", \"name\": \"m\"}"),
        ]);
        let (code, out, _) =
            jsonvet_stderr(&dir, &["--schema", "schema.json", "bad.json", "dup.json"]);
        assert_eq!(code, 1);
        assert_eq!(
            out,
            "bad.json:1:24: error[syntax] unclosed `[`: expected a value, found the end of the file (opened at 1:21)\n\
             dup.json:1:15: error[duplicate-key] duplicate key $.name (first at 1:2)\n"
        );
    }

    #[test]
    fn a_config_schemas_entry_and_a_local_dollar_schema_check_like_the_schema_option() {
        let dir = workdir(&[
            ("schema.json", SCHEMA),
            (
                "jsonvet.toml",
                "schemas = [{ files = \"conf/*.json\", schema = \"schema.json\" }]\n",
            ),
            ("conf/a.json", "{\"port\": \"80\", \"x\": 0}"),
            (
                "own/b.json",
                "{\"$schema\": \"../schema.json\", \"port\": \"80\"}",
            ),
            ("plain.json", "{\"port\": \"80\", \"x\": 0}"),
            (
                "remote.json",
                "{\"$schema\": \"https://example.com/s.json\", \"port\": \"80\"}",
            ),
            ("nested.json", "{\"a\": {\"$schema\": \"schema.json\"}}"),
        ]);
        for file in ["conf/a.json", "own/b.json"] {
            let given = jsonvet(&dir, &["--schema", "schema.json", file]);
            assert_eq!(given.0, 1, "{file}");
            assert!(given.1.contains("error[schema]"), "{file}: {}", given.1);
            // The same errors at the same places, but a found config's or a `$schema`'s
            // quote nothing from the schema.
            let at = |(code, out): &(i32, String)| {
                let lines = out
                    .lines()
                    .map(|l| l.split(" error").next().map(str::to_owned));
                (*code, lines.collect::<Vec<_>>())
            };
            let own = jsonvet(&dir, &[file]);
            assert_eq!(at(&own), at(&given), "{file}");
            assert!(
                own.1.contains("value fails \"required\""),
                "{file}: {}",
                own.1
            );
        }
        // Neither a `schemas` entry nor a local `$schema`: syntax only, and nothing is fetched.
        assert_eq!(
            jsonvet(&dir, &["plain.json", "remote.json", "nested.json"]),
            (0, String::new())
        );
        // A folder walk finds each file's schema too.
        let (code, out) = jsonvet(&dir, &["."]);
        assert_eq!(code, 1);
        // A walk joins paths with the platform's separator.
        let out = out.replace(std::path::MAIN_SEPARATOR, "/");
        assert_eq!(
            out.lines().map(|l| l.split(':').next()).collect::<Vec<_>>(),
            [
                Some("./conf/a.json"),
                Some("./conf/a.json"),
                Some("./conf/a.json"),
                Some("./own/b.json"),
                Some("./own/b.json"),
                Some("./own/b.json"),
            ],
            "{out}"
        );
    }

    #[test]
    fn require_schema_files_makes_a_missing_own_schema_an_error_at_its_value() {
        let dir = workdir(&[
            ("gone.json", "{\n  \"$schema\": \"missing.json\"\n}"),
            ("ok.json", "{}"),
        ]);
        let (code, out, err) = jsonvet_stderr(&dir, &["gone.json", "ok.json"]);
        assert_eq!((code, out.as_str()), (0, ""), "{err}");
        assert!(err.contains("note:"), "{err}");
        let (code, out, err) =
            jsonvet_stderr(&dir, &["--require-schema-files", "gone.json", "ok.json"]);
        assert_eq!(code, 1, "{err}");
        assert_eq!(
            out,
            "gone.json:2:14: error[schema] the schema missing.json that `$schema` names does not exist\n"
        );
        assert_eq!(err, "");
        let args = ["--require-schema-files", "--format", "jsonl", "gone.json"];
        let (code, out, _) = jsonvet_stderr(&dir, &args);
        assert_eq!(code, 1);
        assert!(
            out.contains("\"line\":2") && out.contains("\"column\":14"),
            "{out}"
        );
        // A file with no `$schema` is not affected.
        let (code, _, _) = jsonvet_stderr(&dir, &["--require-schema-files", "ok.json"]);
        assert_eq!(code, 0);
        let (code, _, err) = jsonvet_stderr(&dir, &["fmt", "--require-schema-files", "ok.json"]);
        assert_eq!(code, 2, "{err}");
    }

    #[test]
    fn a_schema_that_cannot_be_used_is_reported_unless_a_file_names_a_missing_one() {
        let dir = workdir(&[
            ("gone.json", "{\"$schema\": \"missing.json\", \"a\": 1}"),
            ("broken.json", "{\"type\": "),
            ("uses-broken.json", "{\n  \"$schema\": \"broken.json\"\n}"),
            ("ok.json", "{}"),
            (
                "bad.toml",
                "schemas = [{ files = \"*.json\", schema = \"broken.json\" }]\n",
            ),
            (
                "typo.toml",
                "schemas = [{ files = \"*.json\", schemas = \"broken.json\" }]\n",
            ),
        ]);
        // A file's own `$schema` that does not exist is skipped, like a URL: tools put one in
        // `./node_modules/...` and CI may not have installed it. A note on stderr says so, once
        // per missing schema however many files name it, and the exit code stays.
        let (code, out, err) = jsonvet_stderr(&dir, &["gone.json", "ok.json", "gone.json"]);
        assert_eq!((code, out.as_str()), (0, ""), "{err}");
        assert_eq!(
            err,
            "jsonvet: note: the schema missing.json that a `$schema` names does not exist, so the \
             files that name it are checked without it\n"
        );
        // One that exists but cannot be used is an error in that file, which names the place
        // and quotes nothing from it.
        let (code, out, err) = jsonvet_stderr(&dir, &["gone.json", "uses-broken.json", "ok.json"]);
        assert_eq!(code, 1, "{err}");
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 1, "{out}");
        assert_eq!(
            lines[0],
            "uses-broken.json:2:14: error[schema] the schema broken.json:1:10 cannot be used"
        );
        // A config file's is a usage error, as `--schema` is.
        let (code, out, err) = jsonvet_stderr(&dir, &["--config", "bad.toml", "ok.json"]);
        assert_eq!((code, out.as_str()), (2, ""));
        assert!(err.contains("broken.json:1:10: unclosed `{`"), "{err}");
        let (code, _, err) = jsonvet_stderr(&dir, &["--config", "typo.toml", "ok.json"]);
        assert_eq!(code, 2);
        assert!(
            err.ends_with(
                "typo.toml:1:32: unknown key `schemas` (did you mean `schema`?) in a `schemas` \
                 entry; expected files and schema\n"
            ),
            "{err}"
        );
    }

    #[test]
    fn a_missing_schema_note_carries_no_stderr_label_in_json_or_sarif() {
        let dir = workdir(&[("gone.json", "{\"$schema\": \"./nope.json\"}")]);
        let (code, out, _) = jsonvet_stderr(&dir, &["--format", "json", "gone.json"]);
        assert_eq!(code, 0, "{out}");
        assert!(
            out.contains(r#""notes":["the schema "#) && out.contains("nope.json that"),
            "{out}"
        );
        let (code, out, _) = jsonvet_stderr(&dir, &["--format", "sarif", "gone.json"]);
        assert_eq!(code, 0, "{out}");
        assert!(
            out.contains(r#""text":"the schema "#) && out.contains("nope.json that"),
            "{out}"
        );
        assert!(!out.contains("note:"), "{out}");
    }

    /// Three schemas that each demand a different key, so an error names the schema used. A
    /// schema the project picked is not quoted, so each puts its `required` at another column.
    fn picked_by(dir: &Path, args: &[&str]) -> String {
        let (code, out, err) = jsonvet_stderr(dir, args);
        assert_eq!(code, 1, "{out}{err}");
        [
            ("ka", ".json:1:14)"),
            ("kb", ".json:1:15)"),
            ("kc", ".json:1:16)"),
        ]
        .into_iter()
        .filter(|(key, at)| out.contains(key) || out.contains(at))
        .map(|(key, _)| key)
        .collect()
    }

    const SB: &str = "{ \"required\": [\"kb\"]}";

    fn keyed_schemas() -> Vec<(&'static str, &'static str)> {
        vec![
            ("sa.json", "{\"required\": [\"ka\"]}"),
            ("sb.json", SB),
            ("sc.json", "{  \"required\": [\"kc\"]}"),
        ]
    }

    #[test]
    fn schema_option_beats_config_beats_a_files_own_dollar_schema() {
        let mut files = keyed_schemas();
        files.push((
            "jsonvet.toml",
            "schemas = [{ files = \"d/*.json\", schema = \"sb.json\" }]\n",
        ));
        files.push(("d/f.json", "{\"$schema\": \"../sc.json\"}"));
        let dir = workdir(&files);
        assert_eq!(picked_by(&dir, &["--schema", "sa.json", "d/f.json"]), "ka");
        assert_eq!(picked_by(&dir, &["d/f.json"]), "kb");
        assert_eq!(picked_by(&dir, &["--no-config", "d/f.json"]), "kc");
    }

    #[test]
    fn the_last_matching_schemas_entry_wins() {
        let mut files = keyed_schemas();
        files.push((
            "jsonvet.toml",
            "schemas = [{ files = \"d/*.json\", schema = \"sa.json\" }, \
             { files = \"d/f.json\", schema = \"sb.json\" }]\n",
        ));
        files.push((
            "other.toml",
            "schemas = [{ files = \"d/f.json\", schema = \"sb.json\" }, \
             { files = \"d/*.json\", schema = \"sa.json\" }]\n",
        ));
        files.push(("d/f.json", "{}"));
        let dir = workdir(&files);
        assert_eq!(picked_by(&dir, &["d/f.json"]), "kb");
        assert_eq!(
            picked_by(&dir, &["--config", "other.toml", "d/f.json"]),
            "ka"
        );
    }

    #[test]
    fn a_nested_config_file_takes_its_own_schemas_and_replaces_the_roots() {
        let mut files = keyed_schemas();
        files.push((
            "jsonvet.toml",
            "schemas = [{ files = \"*.json\", schema = \"sa.json\" }]\n",
        ));
        files.push(("top.json", "{}"));
        files.push(("sub/sb.json", SB));
        files.push((
            "sub/jsonvet.toml",
            "schemas = [{ files = \"*.json\", schema = \"sb.json\" }]\n",
        ));
        files.push(("sub/f.json", "{}"));
        files.push(("bare/jsonvet.toml", "exclude = [\"nothing\"]\n"));
        files.push(("bare/f.json", "{}"));
        let dir = workdir(&files);
        assert_eq!(picked_by(&dir, &["top.json"]), "ka");
        assert_eq!(picked_by(&dir, &["sub/f.json"]), "kb");
        // The nearer config file has no `schemas`, and the root's does not carry down.
        assert_eq!(jsonvet(&dir, &["bare/f.json"]), (0, String::new()));
    }

    #[test]
    fn an_unquoted_json5_dollar_schema_key_is_found() {
        let mut files = keyed_schemas();
        files.push(("f.json5", "{$schema: 'sc.json'}"));
        let dir = workdir(&files);
        assert_eq!(picked_by(&dir, &["f.json5"]), "kc");
    }

    #[test]
    fn a_dollar_schema_may_end_in_an_empty_fragment() {
        let mut files = keyed_schemas();
        files.push(("f.json", "{\"$schema\": \"sc.json#\"}"));
        let dir = workdir(&files);
        assert_eq!(picked_by(&dir, &["f.json"]), "kc");
    }

    #[test]
    fn a_dollar_schema_key_written_with_an_escape_is_found() {
        let mut files = keyed_schemas();
        files.push(("f.json", r#"{"\u0024schema": "sc.json"}"#));
        files.push(("g.json", r#"{"$sch\u0065ma": "sc.json"}"#));
        // JSON5 reads an escaped character that has no escape of its own as itself.
        files.push(("h.json5", r#"{"$schem\a": "sc.json"}"#));
        let dir = workdir(&files);
        assert_eq!(picked_by(&dir, &["f.json"]), "kc");
        assert_eq!(picked_by(&dir, &["g.json"]), "kc");
        assert_eq!(picked_by(&dir, &["h.json5"]), "kc");
    }

    #[test]
    fn a_config_schema_path_is_relative_to_the_config_file_not_the_working_directory() {
        let mut files = keyed_schemas();
        // A decoy of the same name at the root, where the run starts.
        files.push(("sub/sa.json", SB));
        files.push((
            "sub/jsonvet.toml",
            "schemas = [{ files = \"deep/*.json\", schema = \"sa.json\" }]\n",
        ));
        files.push(("sub/deep/f.json", "{}"));
        let dir = workdir(&files);
        assert_eq!(picked_by(&dir, &["sub/deep/f.json"]), "kb");
        assert_eq!(
            picked_by(&dir, &["--config", "sub/jsonvet.toml", "sub/deep/f.json"]),
            "kb"
        );
    }

    #[test]
    fn only_a_top_level_string_dollar_schema_names_a_schema() {
        let dir = workdir(&[
            // Every value fails it.
            ("fail.json", "{\"not\": {}}"),
            ("key.json", "{\"x\": \"fail.json\"}"),
            ("number.json", "{\"$schema\": 5}"),
            ("empty.json", "{\"$schema\": \"\"}"),
            ("fragment.json", "{\"$schema\": \"#\"}"),
            ("array.json", "[{\"$schema\": \"fail.json\"}]"),
            ("nested.json", "{\"a\": {\"$schema\": \"fail.json\"}}"),
            ("lines.jsonl", "{\"$schema\": \"fail.json\"}\n"),
        ]);
        for file in [
            "key.json",
            "number.json",
            "empty.json",
            "fragment.json",
            "array.json",
            "nested.json",
            "lines.jsonl",
        ] {
            assert_eq!(jsonvet(&dir, &[file]), (0, String::new()), "{file}");
        }
        let dir = workdir(&[
            ("fail.json", "{\"not\": {}}"),
            (
                "late.json",
                "{\"a\": {\"$schema\": 1, \"b\": [{}]}, \"c\": [[]], \"$schema\": \"fail.json\"}",
            ),
        ]);
        let (code, out) = jsonvet(&dir, &["late.json"]);
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("error[schema]"), "{out}");
    }

    #[test]
    fn a_file_with_a_local_dollar_schema_nested_past_512_levels_has_a_syntax_error() {
        let text = format!(
            "{{\"$schema\": \"schema.json\", \"a\": {}0{}}}",
            "[".repeat(600),
            "]".repeat(600)
        );
        let dir = workdir(&[("schema.json", "{}"), ("deep.json", &text)]);
        let (code, out) = jsonvet(&dir, &["deep.json"]);
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("nested deeper than 512 levels"), "{out}");
    }

    #[test]
    fn a_config_file_outside_the_project_named_by_config_may_name_a_schema_beside_it() {
        let dir = workdir(&[]);
        let shared = outside(&dir, "s.json", "{\"required\": [\"kx\"]}");
        let shared = shared.parent().expect("the outside folder");
        fs::write(
            shared.join("shared.toml"),
            "schemas = [{ files = \"*.json\", schema = \"s.json\" }]\n",
        )
        .expect("write config");
        fs::write(shared.join("f.json"), "{}").expect("write file");
        let config = shared.join("shared.toml");
        let file = shared.join("f.json");
        let (code, out, err) = jsonvet_stderr(
            &dir,
            &[
                "--config",
                &config.to_string_lossy(),
                &file.to_string_lossy(),
            ],
        );
        assert_eq!(code, 1, "{out}{err}");
        assert!(out.contains("kx"), "{out}");
    }

    /// A path through a file is not a missing schema, so it is reported, not skipped.
    #[cfg(unix)]
    #[test]
    fn a_dollar_schema_that_cannot_be_looked_up_is_an_error() {
        let dir = workdir(&[("f.json", "{\"$schema\": \"f.json/s.json\"}")]);
        let (code, out) = jsonvet(&dir, &["f.json"]);
        assert_eq!(code, 1, "{out}");
        assert!(
            out.starts_with("f.json:1:13: error[schema] cannot read the schema f.json/s.json: "),
            "{out}"
        );
    }

    /// A rooted `$schema` is an error even when nothing is there, and so is a drive or UNC path
    /// on every OS, as on Windows; a missing path inside the project is no schema check.
    #[test]
    fn a_rooted_dollar_schema_is_an_error_and_a_missing_one_is_not() {
        // As written in JSON, where a backslash is doubled.
        for (schema, expected) in [
            ("/schemas/v1.json", 1),
            ("//host/x.json", 1),
            ("C:/x.json", 1),
            ("C:x.json", 1),
            (r"\\\\host\\share\\x.json", 1),
            ("missing.json", 0),
        ] {
            let dir = workdir(&[("f.json", &format!("{{\"$schema\": \"{schema}\"}}"))]);
            let (code, out) = jsonvet(&dir, &["f.json"]);
            assert_eq!(code, expected, "{schema}: {out}");
            if expected == 1 {
                assert!(out.contains("is outside the project"), "{schema}: {out}");
            }
        }
    }

    /// A config file's schema is named in errors by its path from the working directory, as a
    /// `$schema` is, so the output is the same on every machine.
    #[test]
    fn a_config_schema_is_named_from_the_working_directory() {
        let config =
            |schema| format!("schemas = [{{ files = \"*.json\", schema = \"{schema}\" }}]\n");
        let dir = workdir(&[
            ("jsonvet.toml", &config("s.json")),
            ("s.json", "{\"enum\": [1]}"),
            ("a.json", "2"),
            ("sub/jsonvet.toml", &config("../s.json")),
            ("sub/b.json", "2"),
        ]);
        let sub = format!("sub{}../s.json", std::path::MAIN_SEPARATOR);
        for (file, name) in [("a.json", "s.json"), ("sub/b.json", sub.as_str())] {
            let (code, out) = jsonvet(&dir, &[file]);
            assert_eq!(code, 1, "{out}");
            assert_eq!(
                out,
                format!(
                    "{file}:1:1: error[schema] value fails \"enum\" (the schema {name}:1:10) (at $)\n"
                )
            );
        }
    }

    /// Where a `$schema` leads is looked up once per folder and path, so files in one folder
    /// share the answer, and the same path from another folder gets its own.
    #[test]
    fn one_dollar_schema_from_two_folders_gets_two_verdicts() {
        let own = "{\"$schema\": \"../s.json\", \"a\": 1}";
        // Enough files in `sub` that the answer for it is known before `h.json` is checked.
        let names: Vec<String> = (0..40).map(|i| format!("sub/f{i}.json")).collect();
        let mut files = vec![("s.json", "{\"required\": [\"b\"]}"), ("h.json", own)];
        files.extend(names.iter().map(|name| (name.as_str(), own)));
        let dir = workdir(&files);
        let mut args: Vec<&str> = names.iter().map(String::as_str).collect();
        args.push("h.json");
        let (code, out) = jsonvet(&dir, &args);
        assert_eq!(code, 1, "{out}");
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 41, "{out}");
        for (line, name) in lines.iter().zip(&names) {
            let fails = format!("{name}:1:1: error[schema] value fails \"required\"");
            assert!(line.starts_with(&fails), "{out}");
        }
        assert!(
            lines[40].starts_with("h.json:1:13: error[schema] the schema ../s.json is outside"),
            "{out}"
        );
    }

    /// A file outside the test's project, holding `TOPSECRET` where an error would quote it.
    fn outside(dir: &Path, name: &str, text: &str) -> PathBuf {
        let folder = dir.with_extension("outside");
        fs::create_dir_all(&folder).expect("create the outside folder");
        let path = folder.join(name);
        fs::write(&path, text).expect("write the outside file");
        path
    }

    #[test]
    fn a_schema_outside_the_project_is_refused_and_never_quoted() {
        let dir = workdir(&[("ok.json", "{}"), ("sub/ok.json", "{}")]);
        let folder = dir
            .file_name()
            .expect("a name")
            .to_string_lossy()
            .into_owned();
        // An error in the first would quote `TOPSECRET`, one in the second its value.
        let text = outside(&dir, "secret.json", "TOPSECRET:x:0:0\n");
        let values = outside(&dir, "values.json", "{\"type\": \"TOPSECRET\"}");
        let escaped = |path: &Path| path.to_string_lossy().replace('\\', "\\\\");
        let mut cases = vec![
            ("absolute.json", escaped(&text)),
            ("values.json", escaped(&values)),
            ("up.json", format!("../{folder}.outside/secret.json")),
            ("up-values.json", format!("../{folder}.outside/values.json")),
            // Refused the same whether or not it exists, so nothing outside is probed.
            (
                "up-missing.json",
                format!("../{folder}.outside/missing.json"),
            ),
        ];
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&text, dir.join("link.json")).expect("symlink");
            std::os::unix::fs::symlink(&values, dir.join("link-values.json")).expect("symlink");
            cases.push(("linked.json", "link.json".to_owned()));
            cases.push(("linked-values.json", "link-values.json".to_owned()));
            // A symlink, or a symlinked folder, that leads out to nothing is refused too, so
            // it cannot tell whether a file outside exists.
            let folder = text.parent().expect("the outside folder");
            for (link, target) in [
                ("dangling.json", folder.join("missing.json")),
                ("out-dir", folder.to_owned()),
                ("dead-dir", folder.join("missing")),
            ] {
                std::os::unix::fs::symlink(target, dir.join(link)).expect("symlink");
            }
            cases.push(("to-dangling.json", "dangling.json".to_owned()));
            cases.push(("through-dir.json", "out-dir/missing.json".to_owned()));
            cases.push(("through-dead-dir.json", "dead-dir/s.json".to_owned()));
        }
        // Backslashes separate folders only on Windows, but a path that leads out there is
        // refused on every OS. As written in JSON, where a backslash is doubled.
        cases.push(("back.json", format!(r"..\\{folder}.outside\\secret.json")));
        cases.push((
            "back-sub.json",
            format!(r"sub\\..\\..\\{folder}.outside\\x.json"),
        ));
        for (file, schema) in &cases {
            fs::write(dir.join(file), format!("{{\"$schema\": \"{schema}\"}}"))
                .expect("write file");
            for format in ["text", "json", "sarif"] {
                let (code, out, err) = jsonvet_stderr(&dir, &["--format", format, file]);
                assert_eq!(code, 1, "{file} {format}: {out}{err}");
                assert!(!out.contains("TOPSECRET"), "{file} {format}: {out}");
                assert!(
                    out.contains("outside the project"),
                    "{file} {format}: {out}"
                );
            }
            // A config file the search finds is confined; it sits one folder down.
            let schema = if Path::new(schema).is_absolute() {
                schema.clone()
            } else {
                format!("../{schema}")
            };
            fs::write(
                dir.join("sub/jsonvet.toml"),
                format!("schemas = [{{ files = \"*.json\", schema = \"{schema}\" }}]\n"),
            )
            .expect("write config");
            let (code, out, err) = jsonvet_stderr(&dir, &["sub/ok.json"]);
            assert_eq!((code, out.as_str()), (2, ""), "{file}: {err}");
            assert!(!err.contains("TOPSECRET"), "{file}: {err}");
            assert!(err.contains("jsonvet.toml:1:"), "{file}: {err}");
            assert!(err.contains("outside the project"), "{file}: {err}");
        }
        // A symlink inside that leads to nothing inside is skipped like any missing schema.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.join("nothing.json"), dir.join("dead.json"))
                .expect("symlink");
            fs::write(dir.join("inside.json"), "{\"$schema\": \"dead.json\"}").expect("write");
            assert_eq!(jsonvet(&dir, &["inside.json"]), (0, String::new()));
        }
        // `--schema` is the user's own choice, so it may name any file.
        let (code, out) = jsonvet(&dir, &["--schema", &values.to_string_lossy(), "ok.json"]);
        assert_eq!(code, 2, "{out}");
    }

    /// The schema paths of a file's project are confined to that project, not to the one
    /// jsonvet runs in: from a config file in one repository, and a `$schema` in another.
    #[test]
    fn a_file_in_another_repository_takes_schemas_from_its_own_project() {
        let a = workdir(&[]);
        let config = "schemas = [{ files = \"x.json\", schema = \"s.json\" }]\n";
        for (repo, file, text) in [
            ("configured", "x.json", "{}"),
            ("own", "y.json", "{\"$schema\": \"s.json\"}"),
        ] {
            let b = a.with_extension(repo);
            fs::create_dir_all(b.join(".git")).expect("the other repository");
            fs::write(b.join("s.json"), "{\"type\": \"array\"}").expect("write schema");
            fs::write(b.join(file), text).expect("write file");
            if repo == "configured" {
                fs::write(b.join("jsonvet.toml"), config).expect("write config");
            }
            let name = b
                .file_name()
                .expect("a name")
                .to_string_lossy()
                .into_owned();
            let path = format!("../{name}/{file}");
            let (code, out, err) = jsonvet_stderr(&a, &[&path]);
            assert_eq!(code, 1, "{file}: {out}{err}");
            assert!(out.contains("error[schema]"), "{file}: {out}");
            assert!(!out.contains("outside"), "{file}: {out}");
        }
    }

    #[test]
    fn a_broken_schema_named_by_the_file_or_a_config_shows_no_text_from_it() {
        let dir = workdir(&[
            ("ok.json", "{}"),
            ("text.json", "TOPSECRET\n"),
            ("values.json", "{\n  \"type\": \"TOPSECRET\"\n}"),
            ("a.json", "{\"$schema\": \"text.json\"}"),
            ("b.json", "{\"$schema\": \"values.json\"}"),
            (
                "c.toml",
                "schemas = [{ files = \"*.json\", schema = \"values.json\" }]\n",
            ),
            (
                "sub/jsonvet.toml",
                "schemas = [{ files = \"*.json\", schema = \"../values.json\" }]\n",
            ),
            ("sub/ok.json", "{}"),
        ]);
        for format in ["text", "json", "sarif"] {
            let (code, out, err) = jsonvet_stderr(&dir, &["--format", format, "a.json", "b.json"]);
            assert_eq!(code, 1, "{format}: {err}");
            assert!(!out.contains("TOPSECRET"), "{format}: {out}");
        }
        let (_, out) = jsonvet(&dir, &["a.json", "b.json"]);
        assert_eq!(
            out,
            "a.json:1:13: error[schema] the schema text.json:1:1 cannot be used\n\
             b.json:1:13: error[schema] the schema values.json:2:11 cannot be used\n"
        );
        let (code, _, err) = jsonvet_stderr(&dir, &["sub/ok.json"]);
        assert_eq!(code, 2);
        assert!(!err.contains("TOPSECRET"), "{err}");
        assert!(err.contains("values.json:2:11 cannot be used"), "{err}");
        // `--config` is the user's own choice, as `--schema` is, so its errors quote the schema.
        let (code, _, err) = jsonvet_stderr(&dir, &["--config", "c.toml", "ok.json"]);
        assert_eq!(code, 2);
        assert!(err.contains("TOPSECRET"), "{err}");
    }

    #[test]
    fn a_ref_outside_a_schema_named_by_the_file_is_not_quoted() {
        let dir = workdir(&[
            (
                "remote.json",
                r#"{"$ref": "https://topsecret.example/a.json"}"#,
            ),
            ("a.json", r#"{"$schema": "remote.json"}"#),
        ]);
        let (code, out) = jsonvet(&dir, &["a.json"]);
        assert_eq!(code, 1, "{out}");
        assert!(!out.contains("topsecret"), "{out}");
        assert!(
            out.contains("the schema remote.json has a `$ref` outside the file"),
            "{out}"
        );
    }

    #[test]
    fn a_schema_named_by_the_file_or_a_config_quotes_nothing_from_it_in_its_errors() {
        let secret = r#"{
  "enum": ["SECRET-ENUM-VALUE"],
  "const": "SECRET-CONST",
  "pattern": "^SECRET-PATTERN$",
  "required": ["SECRET_KEY_NAME"],
  "properties": {
    "p": {"pattern": "^SECRET-P$"},
    "d": {"not": {"type": "string", "description": "SECRET-NOT"}},
    "k": {"maxLength": 1, "minimum": 2},
    "c": {"pattern": "^(a|a)*\\1SECRET"}
  },
  "patternProperties": {"^(a|a)*\\1SECRET": {"type": "string"}},
  "dependentRequired": {"p": ["SECRET_DEP"]},
  "propertyNames": {"pattern": "^([$a-z]+|SECRET-NAMES)$"}
}"#;
        // Each member fails a keyword, and the last key and `c` take too long to match.
        let costly = "a".repeat(30) + "!";
        let members = format!(
            "\"p\": \"x\", \"d\": \"y\", \"k\": \"zz\", \"c\": \"{costly}\", \"Q\": 1, \"{costly}\": 1}}"
        );
        let a = format!("{{\"$schema\": \"./secret.json\", {members}");
        let b = format!("{{{members}");
        let dir = workdir(&[
            ("secret.json", secret),
            ("a.json", &a),
            (
                "sub/jsonvet.toml",
                "[[schemas]]\nfiles = \"*.json\"\nschema = \"../secret.json\"\n",
            ),
            ("sub/b.json", &b),
        ]);
        for file in ["a.json", "sub/b.json"] {
            for format in ["text", "json", "sarif"] {
                let (code, out, err) = jsonvet_stderr(&dir, &["--format", format, file]);
                assert_eq!(code, 1, "{file} {format}: {err}");
                assert!(!out.contains("SECRET"), "{file} {format}: {out}");
                assert!(
                    out.contains("fails \\\"enum\\\"") || out.contains("fails \"enum\""),
                    "{out}"
                );
            }
        }
        let (_, out) = jsonvet(&dir, &["a.json"]);
        for line in [
            "a.json:1:1: error[schema] value fails \"required\" (the schema ./secret.json:5:15) (at $)\n",
            "error[schema] this string could not be checked against a pattern: matching it takes more than 5000 backtracking steps (at $.c)\n",
            "error[schema] this key could not be checked against a pattern: matching it",
        ] {
            assert!(out.contains(line), "{out}");
        }
        // `--schema` is the user's own choice, so its errors quote the schema.
        let (_, out) = jsonvet(&dir, &["--schema", "secret.json", "sub/b.json"]);
        assert!(out.contains("\"SECRET-CONST\" was expected"), "{out}");
        assert!(out.contains("the pattern \"^(a|a)*\\1SECRET\""), "{out}");
    }

    #[test]
    fn a_quiet_schema_error_under_an_embedded_id_does_not_point_at_the_root() {
        let schema = r#"{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "type": "object",
  "maxProperties": 9,
  "properties": { "a": { "$ref": "https://ex.com/sub" } },
  "$defs": { "s": { "$id": "https://ex.com/sub", "maxProperties": 1 } }
}"#;
        let dir = workdir(&[
            ("s.json", schema),
            ("a.json", r#"{"$schema":"./s.json","a":{"x":1,"y":2}}"#),
            (
                "b.json",
                r#"{"$schema":"./s.json","b":1,"c":1,"d":1,"e":1,"f":1,"g":1,"h":1,"i":1,"j":1}"#,
            ),
        ]);
        // The root's `maxProperties` is at 4:20, and `$.a` meets its limit.
        let (code, out) = jsonvet(&dir, &["a.json"]);
        assert_eq!(code, 1, "{out}");
        assert!(!out.contains("s.json:4:20"), "{out}");
        assert!(
            out.contains("value fails \"maxProperties\" (the schema ./s.json) (at $.a)"),
            "{out}"
        );
        let (code, out) = jsonvet(&dir, &["b.json"]);
        assert_eq!(code, 1, "{out}");
        assert!(
            out.contains("value fails \"maxProperties\" (the schema ./s.json:4:20) (at $)"),
            "{out}"
        );
    }

    #[test]
    fn a_quiet_schema_error_under_the_roots_own_id_points_at_the_root() {
        let schema = r#"{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "$id": "https://ex.com/root",
  "maxProperties": 1
}"#;
        let dir = workdir(&[
            ("s.json", schema),
            ("a.json", r#"{"$schema":"./s.json","a":1}"#),
        ]);
        let (code, out) = jsonvet(&dir, &["a.json"]);
        assert_eq!(code, 1, "{out}");
        assert!(
            out.contains("value fails \"maxProperties\" (the schema ./s.json:4:20) (at $)"),
            "{out}"
        );
    }

    #[test]
    fn a_quiet_schema_property_named_like_a_keyword_still_has_places() {
        let schema = "{\"properties\":{\"e\":{\"properties\":{\"enum\":{\"minimum\":7}}}}}";
        let dir = workdir(&[
            ("s.json", schema),
            ("a.json", r#"{"$schema":"./s.json","e":{"enum":1}}"#),
        ]);
        let (code, out) = jsonvet(&dir, &["a.json"]);
        assert_eq!(code, 1, "{out}");
        assert!(
            out.contains("value fails \"minimum\" (the schema ./s.json:1:53)"),
            "{out}"
        );
    }

    #[test]
    fn a_configured_schema_that_no_file_matches_is_still_read() {
        let dir = workdir(&[
            ("ok.json", "{}"),
            ("broken.json", "{\"type\": "),
            (
                "gone.toml",
                "schemas = [{ files = \"nothing/*.json\", schema = \"missing.json\" }]\n",
            ),
            (
                "broken.toml",
                "schemas = [{ files = \"nothing/*.json\", schema = \"broken.json\" }]\n",
            ),
        ]);
        let (code, out, err) = jsonvet_stderr(&dir, &["--config", "gone.toml", "ok.json"]);
        assert_eq!((code, out.as_str()), (2, ""), "{err}");
        assert!(err.contains("missing.json"), "{err}");
        let (code, _, err) = jsonvet_stderr(&dir, &["--config", "broken.toml", "ok.json"]);
        assert_eq!(code, 2, "{err}");
        assert!(err.contains("broken.json:1:10: unclosed `{`"), "{err}");
        // `--schema` replaces the configured schemas, so it does not read them.
        let (code, _, err) = jsonvet_stderr(
            &dir,
            &["--config", "gone.toml", "--schema", "ok.json", "ok.json"],
        );
        assert_eq!(code, 0, "{err}");
    }

    #[test]
    fn a_schema_that_cannot_be_used_is_a_usage_error() {
        let dir = workdir(&[
            ("ok.json", "{}"),
            ("type.json", "{\n  \"type\": 5\n}"),
            ("broken.json", "{\"type\": "),
            (
                "remote.json",
                "{\"properties\": {\"a\": {\"$ref\": \"https://example.com/a.json\"}}}",
            ),
            ("relative.json", "{\"$ref\": \"other.json\"}"),
            (
                "local.json",
                "{\"$defs\": {\"s\": {\"type\": \"string\"}}, \"$ref\": \"#/$defs/s\"}",
            ),
        ]);
        let cases = [
            (
                "type.json",
                "jsonvet: the schema type.json:2:11: 5 is not valid under any of the schemas listed in the 'anyOf' keyword\n",
            ),
            (
                "broken.json",
                "jsonvet: the schema broken.json:1:10: unclosed `{`: expected a value, found the end of the file\n",
            ),
            (
                "remote.json",
                "jsonvet: the schema remote.json has a `$ref` to https://example.com/a.json, outside the file; external references are not fetched\n",
            ),
            (
                "relative.json",
                "jsonvet: the schema relative.json has a `$ref` to other.json, outside the file; external references are not fetched\n",
            ),
            ("gone.json", "jsonvet: cannot read the schema gone.json: "),
        ];
        for (schema, message) in cases {
            let (code, out, err) = jsonvet_stderr(&dir, &["--schema", schema, "ok.json"]);
            assert_eq!((code, out.as_str()), (2, ""), "{schema}");
            assert!(err.starts_with(message), "{schema}: {err}");
        }
        // A `$ref` inside the schema file resolves.
        let (code, out, _) = jsonvet_stderr(&dir, &["--schema", "local.json", "ok.json"]);
        assert_eq!(
            (code, out.as_str()),
            (
                1,
                "ok.json:1:1: error[schema] {} is not of type \"string\" (at $)\n"
            )
        );
    }

    /// A schema with the `$id` `https://example.com/x.json` whose `$defs` chain `hops` times
    /// through `$ref`s written as `base#/$defs/dN`, one per line, to `last`.
    fn chain(hops: usize, base: &str, last: &str) -> String {
        let mut text = "{\n\"$id\": \"https://example.com/x.json\",\n\"$defs\": {\n".to_owned();
        for i in 0..hops {
            let _ = writeln!(
                text,
                "\"d{i}\": {{\"$ref\": \"{base}#/$defs/d{}\"}},",
                i + 1
            );
        }
        let _ = write!(
            text,
            "\"d{hops}\": {last}\n}},\n\"$ref\": \"#/$defs/d0\"\n}}"
        );
        text
    }

    #[test]
    fn each_json_lines_document_places_its_own_errors() {
        let strings = format!("[{}]", vec!["\"s\""; 101].join(","));
        let text = format!("[]\n\"a\"\n{strings}\n");
        let dir = workdir(&[
            (
                "schema.json",
                "{\"type\": \"array\", \"items\": {\"type\": \"integer\"}}",
            ),
            ("l.jsonl", &text),
        ]);
        let (code, out, _) = jsonvet_stderr(&dir, &["--schema", "schema.json", "l.jsonl"]);
        assert_eq!(code, 1);
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 102, "{out}");
        assert_eq!(
            lines[0],
            "l.jsonl:2:1: error[schema] \"a\" is not of type \"array\" (at $)"
        );
        assert_eq!(
            lines[101],
            "l.jsonl:3:1: error[schema] ... and more schema errors in this document"
        );
    }

    #[test]
    fn schema_load_errors_show_control_characters_escaped() {
        let dir = workdir(&[
            ("ok.json", "{}"),
            ("nl.json", r#"{"$ref": "urn:\n::error title=pwned::x"}"#),
            (
                "esc.json",
                r#"{"$ref": "x:\u001b]0;TITLE\u0007\u001b[31mRED"}"#,
            ),
        ]);
        let mut schemas = vec!["nl.json", "esc.json", "gone\u{1b}[31m.json"];
        // Windows refuses a file name with a newline or `:`.
        if cfg!(unix) {
            fs::write(dir.join("two\n::error::x.json"), "{} {}").expect("write file");
            schemas.push("two\n::error::x.json");
        }
        for schema in schemas {
            let (code, out, err) = jsonvet_stderr(&dir, &["--schema", schema, "ok.json"]);
            assert_eq!((code, out.as_str()), (2, ""), "{schema:?}");
            assert_escaped(&err);
        }
    }

    #[test]
    fn a_long_ref_chain_is_a_usage_error() {
        let dir = workdir(&[
            ("ok.json", "[[[1]]]"),
            ("local.json", &chain(1_000, "", "{}")),
            (
                "by-id.json",
                &chain(1_000, "https://example.com/x.json", "{}"),
            ),
            // Recursion back to the root is fine, however deep the file it checks.
            (
                "cycle.json",
                &chain(100, "", "{\"items\": {\"$ref\": \"#\"}}"),
            ),
        ]);
        for schema in ["local.json", "by-id.json"] {
            let start = std::time::Instant::now();
            let (code, out, err) = jsonvet_stderr(&dir, &["--schema", schema, "ok.json"]);
            no_hang(start);
            assert_eq!((code, out.as_str()), (2, ""), "{schema}");
            // `$defs` and `d0` are levels 2 and 3, so the `$ref` in `d125` leads to level 129.
            assert_eq!(
                err,
                format!(
                    "jsonvet: the schema {schema}:129:10: this `$ref` leads more than 128 levels \
                     deep, counting each `$ref` followed as a level\n"
                ),
            );
        }
        let (code, out, _) = jsonvet_stderr(&dir, &["--schema", "cycle.json", "ok.json"]);
        assert_eq!((code, out.as_str()), (0, ""));
    }

    #[test]
    fn a_schema_whose_refs_double_at_each_level_is_a_usage_error() {
        // 24 levels of `anyOf` with two `$ref`s to the next level: 2^24 paths to the string.
        let defs: Vec<String> = (0..24)
            .map(|i| {
                let next = format!("{{\"$ref\": \"#/$defs/d{}\"}}", i + 1);
                format!("\"d{i}\": {{\"anyOf\": [{next}, {next}]}}")
            })
            .collect();
        let schema = format!(
            "{{\"$ref\": \"#/$defs/d0\", \"$defs\": {{{}, \"d24\": {{\"type\": \"string\"}}}}}}",
            defs.join(", ")
        );
        let dir = workdir(&[("ok.json", "{}"), ("fan.json", &schema)]);
        let start = std::time::Instant::now();
        let (code, out, err) = jsonvet_stderr(&dir, &["--schema", "fan.json", "ok.json"]);
        no_hang(start);
        assert_eq!((code, out.as_str()), (2, ""));
        assert!(
            err.ends_with(
                "this `$ref` takes the schema past 5000000 objects and arrays, counting what each \
                 `$ref` points at every time it is followed\n"
            ),
            "{err}"
        );
    }

    #[test]
    fn a_schema_whose_regexes_cost_too_much_to_compile_is_a_usage_error() {
        // One regex of 100,000 letters takes about 7 MB compiled, and 200 such took 11 s and
        // 2.8 GB before the cap.
        let costly = r#"{"properties": {"a": {"pattern": "(?:[a-z]{1000}){100}N"}}}"#;
        let many = |n: usize| {
            let regexes: Vec<String> = (0..n)
                .map(|i| format!("\"p{i}\": {{\"pattern\": \"^k{i}$\"}}"))
                .collect();
            format!("{{\"properties\": {{{}}}}}", regexes.join(", "))
        };
        let dir = workdir(&[
            ("ok.json", "{}"),
            ("costly.json", costly),
            ("1000.json", &many(1000)),
            ("1001.json", &many(1001)),
        ]);
        let start = std::time::Instant::now();
        let (code, out, err) = jsonvet_stderr(&dir, &["--schema", "costly.json", "ok.json"]);
        assert!(
            start.elapsed().as_secs_f64() < 1.0,
            "took {:?}",
            start.elapsed()
        );
        assert_eq!((code, out.as_str()), (2, ""));
        assert_eq!(
            err,
            "jsonvet: the schema costly.json:1:34: \"(?:[a-z]{1000}){100}N\" is not a \"regex\", \
             or it takes more than 2 MB compiled\n"
        );
        let (code, out, _) = jsonvet_stderr(&dir, &["--schema", "1000.json", "ok.json"]);
        assert_eq!((code, out.as_str()), (0, ""));
        let (code, out, err) = jsonvet_stderr(&dir, &["--schema", "1001.json", "ok.json"]);
        assert_eq!((code, out.as_str()), (2, ""));
        // At the 1,001st regex, with members taken in key order: the `pattern` key in `p999`.
        let column = many(1001).find("\"p999\"").expect("p999") + "\"p999\": {".len() + 1;
        assert_eq!(
            err,
            format!(
                "jsonvet: the schema 1001.json:1:{column}: this regex takes the schema past 1000 \
                 distinct regexes, each allowed 2 MB once compiled\n"
            )
        );
    }

    #[test]
    fn schemas_whose_regexes_together_cost_too_much_are_a_usage_error() {
        // Every schema read stays in memory, so three of 1,000 near-cap regexes took 7.9 GB.
        let many = |name: &str| {
            let regexes: Vec<String> = (0..400).map(|i| format!("\"^{name}{i}$\": {{}}")).collect();
            format!("{{\"patternProperties\": {{{}}}}}", regexes.join(", "))
        };
        let dir = workdir(&[
            ("a.json", &many("a")),
            ("b.json", &many("b")),
            ("c.json", &many("c")),
            ("use-a.json", "{\"$schema\": \"a.json\"}"),
            ("use-b.json", "{\"$schema\": \"b.json\"}"),
            ("use-c.json", "{\"$schema\": \"c.json\"}"),
        ]);
        assert_eq!(
            jsonvet(&dir, &["use-a.json", "use-b.json"]),
            (0, String::new())
        );
        // Which schema goes past the limit depends on which file a thread reads first, so the
        // run stops, whichever it was.
        let (code, out, err) = jsonvet_stderr(&dir, &["use-a.json", "use-b.json", "use-c.json"]);
        assert_eq!((code, out.as_str()), (2, ""), "{err}");
        assert!(
            err.ends_with(
                ".json takes the schemas this run reads past 1000 regexes between them, each \
                 allowed 2 MB once compiled\n"
            ),
            "{err}"
        );
        // So does a config file's.
        fs::write(
            dir.join("jsonvet.toml"),
            "schemas = [\n  { files = \"a*.json\", schema = \"a.json\" },\n  \
             { files = \"b*.json\", schema = \"b.json\" },\n  \
             { files = \"c*.json\", schema = \"c.json\" },\n]\n",
        )
        .expect("write config");
        let (code, out, err) = jsonvet_stderr(&dir, &["use-a.json"]);
        assert_eq!((code, out.as_str()), (2, ""), "{err}");
        assert!(err.starts_with("jsonvet: the schema c.json takes"), "{err}");
    }

    #[test]
    fn schema_errors_in_a_large_file() {
        // 100,000 records, every 10,000th with a string port: about 3 MB.
        let mut text = String::from("[\n");
        for i in 0..100_000 {
            let port = if i % 10_000 == 0 {
                "\"80\"".to_owned()
            } else {
                i.to_string()
            };
            let _ = writeln!(text, "  {{\"name\": \"n{i}\", \"port\": {port}}},");
        }
        text.push_str("  {\"name\": \"last\"}\n]\n");
        let schema = "{\"items\": {\"properties\": {\"port\": {\"type\": \"integer\"}}}}";
        let dir = workdir(&[
            ("schema.json", schema),
            ("object.json", "{\"type\": \"object\"}"),
            ("big.json", &text),
        ]);
        let (code, out, _) = jsonvet_stderr(&dir, &["--schema", "schema.json", "big.json"]);
        assert_eq!(code, 1);
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 10);
        assert_eq!(
            lines[0],
            "big.json:2:26: error[schema] \"80\" is not of type \"integer\" (at $[0].port)"
        );
        assert_eq!(
            lines[9],
            "big.json:90002:30: error[schema] \"80\" is not of type \"integer\" (at $[90000].port)"
        );
        // The message names a large value instead of quoting all of it.
        assert_eq!(
            jsonvet_stderr(&dir, &["--schema", "object.json", "big.json"]).1,
            "big.json:1:1: error[schema] value is not of type \"object\" (at $)\n"
        );
    }

    /// Each level through two `allOf`s to a `$ref` back to the root: in a debug build,
    /// validating 512 levels takes about 2 MB of stack, more than the 1 MB main thread Windows
    /// gives, so this fails there unless `--schema` runs on its own thread.
    const RECURSIVE: &str = r##"{
        "allOf": [{"$ref": "#/$defs/a"}],
        "$defs": {
            "a": {"allOf": [{"$ref": "#/$defs/o"}]},
            "o": {"additionalProperties": {"$ref": "#"}, "type": "object"}
        }
    }"##;

    #[test]
    fn a_deep_file_with_long_keys_is_placed_quickly() {
        // 512 levels with 100-byte keys and an error at the bottom.
        let key = "k".repeat(100);
        let mut text = String::new();
        for i in 0..512 {
            let _ = write!(text, "{{\"{key}{i}\":");
        }
        text.push('0');
        text.push_str(&"}".repeat(512));
        let dir = workdir(&[("schema.json", RECURSIVE), ("deep.json", &text)]);
        let start = std::time::Instant::now();
        let (code, out, _) = jsonvet_stderr(&dir, &["--schema", "schema.json", "deep.json"]);
        no_hang(start);
        assert_eq!(code, 1);
        let column = text.len() - 512;
        assert!(
            out.starts_with(&format!(
                "deep.json:1:{column}: error[schema] 0 is not of type \"object\" (at $.{key}0…"
            )),
            "{out}"
        );
        // The path is shortened as duplicate-key paths are, then the message is cut.
        assert!(out.ends_with("...\n"), "{out}");
        assert_eq!(out.lines().count(), 1);
    }

    #[test]
    fn a_file_nested_past_512_levels_has_a_syntax_error_under_schema_only() {
        let text = format!("{}0{}", "{\"a\":".repeat(9_990), "}".repeat(9_990));
        let dir = workdir(&[("schema.json", RECURSIVE), ("deep.json", &text)]);
        let (code, out, _) = jsonvet_stderr(&dir, &["--schema", "schema.json", "deep.json"]);
        assert_eq!(
            (code, out.as_str()),
            (
                1,
                "deep.json:1:2561: error[syntax] nested deeper than 512 levels\n"
            )
        );
        assert_eq!(jsonvet(&dir, &["deep.json"]), (0, String::new()));
    }

    #[test]
    fn a_deep_schema_is_a_usage_error() {
        let schema = format!("{}{{}}{}", "{\"not\":".repeat(5_000), "}".repeat(5_000));
        let dir = workdir(&[("schema.json", &schema), ("ok.json", "{}")]);
        let (code, out, err) = jsonvet_stderr(&dir, &["--schema", "schema.json", "ok.json"]);
        assert_eq!((code, out.as_str()), (2, ""));
        assert_eq!(
            err,
            "jsonvet: the schema schema.json:1:897: nested deeper than 128 levels\n"
        );
    }

    #[test]
    fn a_backtracking_pattern_is_cut_short_and_reported() {
        let strings: Vec<String> = (0..500)
            .map(|i| format!("\"{}!{i}\"", "a".repeat(30)))
            .collect();
        let dir = workdir(&[
            ("schema.json", r#"{"items": {"pattern": "^(a|a)*\\1b"}}"#),
            ("r.json", &format!("[{}]", strings.join(", "))),
        ]);
        let start = std::time::Instant::now();
        let (code, out, _) = jsonvet_stderr(&dir, &["--schema", "schema.json", "r.json"]);
        no_hang(start);
        assert_eq!(code, 1);
        // At most 100 errors per document, then a count of the rest.
        assert_eq!(out.lines().count(), 101);
        assert!(
            out.ends_with(
                "r.json:1:1: error[schema] ... and more schema errors in this document\n"
            )
        );
        assert!(out.starts_with(
            "r.json:1:2: error[schema] this string could not be checked against the pattern \"^(a|a)*\\1b\": matching it takes more than 5000 backtracking steps (at $[0])\n"
        ), "{out}");
    }

    #[test]
    fn a_key_too_costly_to_match_against_pattern_properties_fails_the_file() {
        let key = format!("{}!", "a".repeat(30));
        let dir = workdir(&[
            // jsonschema counts a match past the backtrack limit as no match, and the `|!`
            // branch makes the true answer a match.
            (
                "slow.json",
                r#"{"patternProperties": {"^(a|a)*\\1b|!": false}}"#,
            ),
            // No back-reference or lookaround: fancy-regex hands it to the linear regex crate.
            (
                "linear.json",
                r#"{"patternProperties": {"^(a+)+$": false}}"#,
            ),
            (
                "normal.json",
                r#"{"patternProperties": {"^a": {"type": "integer"}, "^x": {"type": "string"}}}"#,
            ),
            // Under `not`, jsonschema's own check of a key name fails open too.
            (
                "names.json",
                r#"{"propertyNames": {"not": {"pattern": "^(a|a)*\\1b|!"}}}"#,
            ),
            ("k.json", &format!("{{\"x\": \"s\", \"{key}\": 1}}")),
        ]);
        for schema in ["slow.json", "names.json"] {
            let start = std::time::Instant::now();
            let (code, out, _) = jsonvet_stderr(&dir, &["--schema", schema, "k.json"]);
            no_hang(start);
            assert_eq!(code, 1, "{schema}");
            assert_eq!(
                out,
                format!(
                    "k.json:1:12: error[schema] this key could not be checked against the pattern \
                     \"^(a|a)*\\1b|!\": matching it takes more than 5000 backtracking steps \
                     (at $[\"{key}\"])\n"
                ),
                "{schema}"
            );
        }
        for schema in ["linear.json", "normal.json"] {
            let (code, out, _) = jsonvet_stderr(&dir, &["--schema", schema, "k.json"]);
            assert_eq!((code, out.as_str()), (0, ""), "{schema}");
        }
    }

    #[test]
    fn costly_patterns_are_found_in_arrays_and_tried_on_keys_only_under_property_names() {
        let slow = format!("{}!", "a".repeat(30));
        let pattern = r#""^(a|a)*\\1b|!""#;
        let dir = workdir(&[
            (
                "names.json",
                &format!("{{\"propertyNames\": {{\"pattern\": {pattern}}}}}"),
            ),
            (
                "all.json",
                &format!("{{\"allOf\": [{{\"pattern\": {pattern}}}]}}"),
            ),
            (
                "items.json",
                &format!("{{\"items\": {{\"pattern\": {pattern}}}}}"),
            ),
            ("k.json", &format!("{{\"{slow}\": 1}}")),
            ("s.json", &format!("\"{slow}\"")),
        ]);
        let message = |what: &str, at: &str| {
            format!(
                "error[schema] this {what} could not be checked against the pattern \
                 \"^(a|a)*\\1b|!\": matching it takes more than 5000 backtracking steps (at {at})\n"
            )
        };
        // jsonschema's own error for the key, which says the same, is dropped.
        let (code, out, _) = jsonvet_stderr(&dir, &["--schema", "names.json", "k.json"]);
        assert_eq!(code, 1);
        assert_eq!(
            out,
            format!("k.json:1:2: {}", message("key", &format!("$[\"{slow}\"]")))
        );
        let (code, out, _) = jsonvet_stderr(&dir, &["--schema", "all.json", "s.json"]);
        assert_eq!(code, 1);
        assert_eq!(out, format!("s.json:1:1: {}", message("string", "$")));
        let (code, out, _) = jsonvet_stderr(&dir, &["--schema", "items.json", "k.json"]);
        assert_eq!((code, out.as_str()), (0, ""));
    }

    #[test]
    fn a_costly_pattern_error_takes_one_of_the_100_places() {
        let numbers: Vec<String> = (0..150).map(|i| i.to_string()).collect();
        let dir = workdir(&[
            (
                "schema.json",
                r#"{"items": {"type": "string", "pattern": "^(a|a)*\\1b"}}"#,
            ),
            (
                "n.json",
                &format!("[\"{}!\", {}]", "a".repeat(30), numbers.join(",")),
            ),
        ]);
        let (code, out, _) = jsonvet_stderr(&dir, &["--schema", "schema.json", "n.json"]);
        assert_eq!(code, 1);
        assert_eq!(out.lines().count(), 101);
        assert!(
            out.ends_with(
                "n.json:1:1: error[schema] ... and more schema errors in this document\n"
            ),
            "{out}"
        );
    }

    #[test]
    fn past_100_errors_text_says_there_are_more_and_sarif_and_json_leave_that_out() {
        let numbers: Vec<String> = (0..101).map(|i| i.to_string()).collect();
        let dir = workdir(&[
            ("schema.json", r#"{"items": {"type": "string"}}"#),
            ("n.json", &format!("[{}]", numbers.join(","))),
        ]);
        let (code, out, _) = jsonvet_stderr(&dir, &["--schema", "schema.json", "n.json"]);
        assert_eq!(code, 1);
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 101);
        assert_eq!(
            lines[99],
            "n.json:1:289: error[schema] 99 is not of type \"string\" (at $[99])"
        );
        assert_eq!(
            lines[100],
            "n.json:1:1: error[schema] ... and more schema errors in this document"
        );
        let (code, out, _) = jsonvet_stderr(
            &dir,
            &["--format", "sarif", "--schema", "schema.json", "n.json"],
        );
        assert_eq!(code, 1);
        let sarif: serde_json::Value = serde_json::from_str(&out).expect("JSON output");
        let results = sarif["runs"][0]["results"].as_array().expect("results");
        assert_eq!(results.len(), 100);
        let (code, out, _) = jsonvet_stderr(
            &dir,
            &["--format", "json", "--schema", "schema.json", "n.json"],
        );
        assert_eq!(code, 1);
        let json: serde_json::Value = serde_json::from_str(&out).expect("JSON output");
        let diagnostics = json["diagnostics"].as_array().expect("diagnostics");
        assert_eq!(diagnostics.len(), 100);
        assert_eq!(diagnostics[99]["offset"], 288);
    }

    #[test]
    fn a_long_key_in_the_path_is_cut_with_the_message() {
        let key = "\u{e9}".repeat(100_000);
        let ones = vec!["1"; 150].join(",");
        let dir = workdir(&[
            (
                "schema.json",
                r#"{"additionalProperties": {"items": {"type": "string"}}}"#,
            ),
            ("k.json", &format!("{{\"{key}\": [{ones}]}}")),
        ]);
        let (code, out, _) = jsonvet_stderr(&dir, &["--schema", "schema.json", "k.json"]);
        assert_eq!(code, 1);
        assert_eq!(out.lines().count(), 101);
        for line in out.lines() {
            assert!(line.len() < 300, "{line}");
        }
    }

    #[test]
    fn a_json_lines_dialect_for_every_file_leaves_the_schema_one_value() {
        let dir = workdir(&[
            ("schema.json", "{\n  \"type\": \"object\"\n}\n"),
            ("d.jsonl", "{}\n[]\n"),
        ]);
        let (code, out, _) = jsonvet_stderr(
            &dir,
            &["--dialect", "jsonl", "--schema", "schema.json", "d.jsonl"],
        );
        assert_eq!(code, 1);
        assert_eq!(
            out,
            "d.jsonl:2:1: error[schema] [] is not of type \"object\" (at $)\n"
        );
    }

    #[test]
    fn a_schema_value_json_schema_cannot_hold_is_a_usage_error() {
        let dir = workdir(&[
            ("nan.json5", "{enum: [NaN, 1]}"),
            (
                "keys.json",
                r#"{"properties": {"\ud800": true, "\ud801": false}}"#,
            ),
            ("null.json", "null"),
        ]);
        let cases = [
            (
                "nan.json5",
                "jsonvet: the schema nan.json5:1:9: NaN, Infinity and numbers beyond a double's range have no JSON Schema value\n",
            ),
            (
                "keys.json",
                "jsonvet: the schema keys.json:1:33: this key and an earlier one in the object are the same once lone surrogates become U+FFFD\n",
            ),
        ];
        for (schema, message) in cases {
            let (code, out, err) = jsonvet_stderr(&dir, &["--schema", schema, "null.json"]);
            assert_eq!((code, out.as_str(), err.as_str()), (2, "", message));
        }
    }

    #[test]
    fn keys_that_differ_only_in_lone_surrogates_skip_the_document() {
        let dir = workdir(&[
            (
                "schema.json",
                r#"{"additionalProperties": {"type": "string"}}"#,
            ),
            ("s.json", r#"{"\ud800": 1, "\ud801": "s"}"#),
        ]);
        let (code, out, _) = jsonvet_stderr(&dir, &["--schema", "schema.json", "s.json"]);
        assert_eq!(code, 1);
        assert_eq!(
            out,
            "s.json:1:15: error[schema] this key and an earlier one in the object are the same once \
             lone surrogates become U+FFFD, so this document is not checked against the schema\n"
        );
    }

    #[test]
    fn many_keys_with_lone_surrogates_take_linear_time() {
        let keys: Vec<String> = (0..20_000)
            .map(|i| format!("\"\\ud800{i}\": {i}"))
            .collect();
        let dir = workdir(&[
            ("schema.json", r#"{"type": "object"}"#),
            ("k.json", &format!("{{{}}}", keys.join(","))),
        ]);
        let start = std::time::Instant::now();
        let (code, out, _) = jsonvet_stderr(&dir, &["--schema", "schema.json", "k.json"]);
        no_hang(start);
        assert_eq!((code, out.as_str()), (0, ""));
    }

    #[test]
    fn a_lone_surrogate_key_has_one_path_in_schema_and_duplicate_key_errors() {
        let dir = workdir(&[
            (
                "schema.json",
                r#"{"properties": {"\ud800": {"type": "string"}}}"#,
            ),
            ("one.json", r#"{"\ud800": 1}"#),
            ("two.json", r#"{"\ud800":1,"\ud800":2}"#),
        ]);
        let (code, out, _) =
            jsonvet_stderr(&dir, &["--schema", "schema.json", "one.json", "two.json"]);
        assert_eq!(code, 1);
        // The same key twice is the duplicate-key rule's, not a pair the schema cannot tell apart.
        assert_eq!(
            out,
            "one.json:1:12: error[schema] 1 is not of type \"string\" (at $[\"\\ud800\"])\n\
             two.json:1:13: error[duplicate-key] duplicate key $[\"\\ud800\"] (first at 1:2)\n\
             two.json:1:22: error[schema] 2 is not of type \"string\" (at $[\"\\ud800\"])\n"
        );
    }

    #[test]
    fn each_unexpected_key_is_one_error_up_to_the_cap() {
        let members: Vec<String> = (0..1_000).map(|i| format!("\"k{i}\": {i}")).collect();
        let file = format!("{{{}}}", members.join(", "));
        for schema in [
            r#"{"properties": {"a": true}, "additionalProperties": false}"#,
            r#"{"additionalProperties": false}"#,
        ] {
            let dir = workdir(&[("schema.json", schema), ("many.json", &file)]);
            let (code, out, _) = jsonvet_stderr(&dir, &["--schema", "schema.json", "many.json"]);
            assert_eq!(code, 1);
            let lines: Vec<&str> = out.lines().collect();
            assert_eq!(lines.len(), 101, "{schema}");
            assert_eq!(
                lines[0],
                "many.json:1:2: error[schema] Additional properties are not allowed ('k0' was unexpected) (at $.k0)"
            );
            assert_eq!(
                lines[100],
                "many.json:1:1: error[schema] ... and more schema errors in this document"
            );
        }
    }

    #[test]
    fn control_characters_in_keys_are_escaped_in_the_output() {
        let dir = workdir(&[
            (
                "schema.json",
                r#"{"additionalProperties": {"type": "string"}}"#,
            ),
            ("k.json", r#"{"x\u001b]0;t\u0007\r\n::error::y": 1}"#),
        ]);
        let (code, out, _) = jsonvet_stderr(&dir, &["--schema", "schema.json", "k.json"]);
        assert_eq!(code, 1);
        assert_eq!(
            out,
            "k.json:1:37: error[schema] 1 is not of type \"string\" (at $[\"x\\u001b]0;t\\u0007\\r\\n::error::y\"])\n"
        );
    }

    #[test]
    fn schema_paths_are_written_as_duplicate_key_paths_are() {
        let key = "a/b~c.d\\\"\u{e9}";
        // `~1` is the pointer segment `~01`, which decodes to `~1`, not `/`.
        let schema = format!(
            r#"{{"required": ["z"], "properties": {{"": {{"type": "string"}}, "~1": {{"type": "string"}}, "{key}": {{"items": {{"type": "integer"}}}}}}}}"#
        );
        let file = format!(r#"{{"": 1, "": 2, "{key}": [0], "{key}": [0, "x"], "~1": 3}}"#);
        let dir = workdir(&[("schema.json", &schema), ("e.json", &file)]);
        let (code, out, _) = jsonvet_stderr(&dir, &["--schema", "schema.json", "e.json"]);
        assert_eq!(code, 1);
        let quoted = "[\"a/b~c.d\\\"é\"]";
        assert_eq!(
            out,
            format!(
                "e.json:1:9: error[duplicate-key] duplicate key $[\"\"] (first at 1:2)\n\
                 e.json:1:35: error[duplicate-key] duplicate key ${quoted} (first at 1:16)\n\
                 e.json:1:1: error[schema] \"z\" is a required property (at $)\n\
                 e.json:1:13: error[schema] 2 is not of type \"string\" (at $[\"\"])\n\
                 e.json:1:53: error[schema] \"x\" is not of type \"integer\" (at ${quoted}[1])\n\
                 e.json:1:65: error[schema] 3 is not of type \"string\" (at $[\"~1\"])\n"
            )
        );
    }

    #[test]
    fn file_and_schema_errors_cannot_be_reconfigured() {
        let dir = workdir(&[("schema.json", "{}"), ("ok.json", "{}")]);
        for rule in ["schema", "unreadable", "syntax"] {
            fs::write(
                dir.join("jsonvet.toml"),
                format!("[rules]\n{rule} = \"warn\"\n"),
            )
            .expect("config");
            let message = format!("the `{rule}` rule is always an error and cannot be set\n");
            for flag in ["--error", "--warn", "--ignore"] {
                let (code, out, err) =
                    jsonvet_stderr(&dir, &[flag, rule, "--schema", "schema.json", "ok.json"]);
                assert_eq!((code, out.as_str()), (2, ""), "{flag}");
                assert!(
                    err.starts_with(&format!("jsonvet: {message}")),
                    "{flag}: {err}"
                );
            }
            let (code, _, err) = jsonvet_stderr(&dir, &["--schema", "schema.json", "ok.json"]);
            assert_eq!(code, 2);
            assert!(
                err.contains(&format!("jsonvet.toml:2:1: {message}")),
                "{err}"
            );
        }
    }

    #[test]
    fn a_document_with_nan_is_reported_at_the_first_one() {
        let dir = workdir(&[
            ("schema.json", r#"{"items": {"type": "string"}}"#),
            ("n.json5", "[1,\n NaN, Infinity]"),
        ]);
        let (code, out, _) = jsonvet_stderr(&dir, &["--schema", "schema.json", "n.json5"]);
        assert_eq!(code, 1);
        assert_eq!(
            out,
            "n.json5:2:2: error[schema] NaN, Infinity and numbers beyond a double's range have no \
             JSON Schema value, so this document is not checked against the schema\n"
        );
    }

    #[test]
    fn unexpected_and_named_keys_point_at_the_key() {
        let dir = workdir(&[
            (
                "additional.json",
                r#"{"properties": {"a": true}, "additionalProperties": false}"#,
            ),
            (
                "unevaluated.json",
                r#"{"properties": {"a": true}, "unevaluatedProperties": false}"#,
            ),
            ("names.json", r#"{"propertyNames": {"maxLength": 1}}"#),
            // jsonschema reports this once, as a false schema at the first value.
            ("closed.json", r#"{"additionalProperties": false}"#),
            (
                "patterns.json",
                r#"{"patternProperties": {"^[ab]$": true}, "additionalProperties": false}"#,
            ),
            // jsonschema lists unexpected keys sorted, so `b` comes first there.
            ("o.json", "{\"z\": 1,\n \"a\": 0, \"b\": 2}"),
            ("n.json", "{\"a\": 0,\n \"long\": 1}"),
        ]);
        let cases = [
            (
                "additional.json",
                "o.json",
                "o.json:1:2: error[schema] Additional properties are not allowed ('z' was unexpected) (at $.z)\n\
                 o.json:2:10: error[schema] Additional properties are not allowed ('b' was unexpected) (at $.b)\n",
            ),
            (
                "closed.json",
                "o.json",
                "o.json:1:2: error[schema] Additional properties are not allowed ('z' was unexpected) (at $.z)\n\
                 o.json:2:2: error[schema] Additional properties are not allowed ('a' was unexpected) (at $.a)\n\
                 o.json:2:10: error[schema] Additional properties are not allowed ('b' was unexpected) (at $.b)\n",
            ),
            (
                "patterns.json",
                "o.json",
                "o.json:1:2: error[schema] Additional properties are not allowed ('z' was unexpected) (at $.z)\n",
            ),
            (
                "unevaluated.json",
                "o.json",
                "o.json:1:2: error[schema] Unevaluated properties are not allowed ('b', 'z' were unexpected) (at $)\n",
            ),
            (
                "names.json",
                "n.json",
                "n.json:2:2: error[schema] \"long\" is longer than 1 character (at $)\n",
            ),
        ];
        for (schema, file, expected) in cases {
            let (code, out, _) = jsonvet_stderr(&dir, &["--schema", schema, file]);
            assert_eq!((code, out.as_str()), (1, expected), "{schema}");
        }
    }

    #[test]
    fn ignored_duplicate_keys_still_place_schema_errors() {
        let schema = r#"{"properties": {"a": {"properties": {"b": {"type": "integer"}}, "additionalProperties": false}}}"#;
        let dir = workdir(&[
            ("schema.json", schema),
            (
                "d.json",
                "{\"a\": {\"b\": 1},\n \"a\": {\"b\": \"x\", \"c\": 0}}",
            ),
        ]);
        let (code, out, _) = jsonvet_stderr(
            &dir,
            &[
                "--ignore",
                "duplicate-key",
                "--schema",
                "schema.json",
                "d.json",
            ],
        );
        assert_eq!(code, 1);
        // The later copy of `a` is the one checked, as most parsers keep it.
        assert_eq!(
            out,
            "d.json:2:13: error[schema] \"x\" is not of type \"integer\" (at $.a.b)\n\
             d.json:2:18: error[schema] Additional properties are not allowed ('c' was unexpected) (at $.a.c)\n"
        );
        // An unexpected key repeated in one object is placed at its first copy.
        let dir = workdir(&[
            (
                "schema.json",
                r#"{"properties": {}, "additionalProperties": false}"#,
            ),
            ("d.json", r#"{"b":1,"a":1,"b":2}"#),
        ]);
        let args = [
            "--ignore",
            "duplicate-key",
            "--schema",
            "schema.json",
            "d.json",
        ];
        assert_eq!(
            jsonvet(&dir, &args),
            (
                1,
                "d.json:1:2: error[schema] Additional properties are not allowed ('b' was unexpected) (at $.b)\n\
                 d.json:1:8: error[schema] Additional properties are not allowed ('a' was unexpected) (at $.a)\n"
                    .to_owned()
            )
        );
    }

    #[test]
    fn a_schema_file_with_more_than_one_value_is_a_usage_error() {
        let dir = workdir(&[("schema.jsonl", "{}\n{}\n"), ("ok.json", "{}")]);
        let (code, out, err) = jsonvet_stderr(&dir, &["--schema", "schema.jsonl", "ok.json"]);
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (
                2,
                "",
                "jsonvet: the schema schema.jsonl must hold one value\n"
            )
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_deep_file_is_checked_against_a_recursive_schema_on_a_small_main_stack() {
        // Validating 512 levels against a recursive schema takes about 1 MB of stack in a debug
        // build, so it overflows a 256 KB main thread.
        let text = format!("{}0{}", "[".repeat(512), "]".repeat(512));
        let dir = workdir(&[
            (
                "schema.json",
                r##"{"items": {"$ref": "#"}, "type": "array"}"##,
            ),
            ("deep.json", &text),
        ]);
        let out = command("sh")
            .arg("-c")
            .arg("ulimit -s 256 && exec \"$0\" --schema schema.json deep.json")
            .arg(env!("CARGO_BIN_EXE_jsonvet"))
            .current_dir(&dir)
            .output()
            .expect("run jsonvet");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert_eq!(out.status.code(), Some(1), "{stdout}");
        assert!(
            stdout.starts_with("deep.json:1:513: error[schema] 0 is not of type \"array\""),
            "{stdout}"
        );
    }

    /// `ulimit -v` caps the address space on Linux only; macOS accepts it and ignores it.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_array_failing_everywhere_is_checked_in_bounded_memory() {
        // 1,000,000 errors: in one jsonschema pass they took 420 MB, more than this cap,
        // and one element at a time the run fits in under 200 MB.
        let text = format!("[{}]", vec!["0"; 1_000_000].join(","));
        let dir = workdir(&[
            ("schema.json", r#"{"items": {"type": "string"}}"#),
            ("many.json", &text),
        ]);
        let out = command("sh")
            .arg("-c")
            .arg("ulimit -v 300000 && exec \"$0\" --schema schema.json many.json")
            .arg(env!("CARGO_BIN_EXE_jsonvet"))
            .current_dir(&dir)
            .output()
            .expect("run jsonvet");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert_eq!(
            out.status.code(),
            Some(1),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            stdout.ends_with(
                "many.json:1:1: error[schema] ... and more schema errors in this document\n"
            ),
            "{stdout}"
        );
    }

    /// `$defs` `l0` to `l{levels}`, each an `anyOf` of two `$ref`s to the next, ending in
    /// `last`: jsonschema checks `last` 2^levels times for one value.
    fn doubling(levels: usize, last: &str) -> String {
        let defs: Vec<String> = (0..levels)
            .map(|i| {
                let next = format!("{{\"$ref\": \"#/$defs/l{}\"}}", i + 1);
                format!("\"l{i}\": {{\"anyOf\": [{next}, {next}]}}")
            })
            .collect();
        format!("{}, \"l{levels}\": {last}", defs.join(", "))
    }

    /// Run jsonvet under `ulimit -v` (in KB) on `file` with `--schema schema.json`.
    #[cfg(target_os = "linux")]
    fn capped(dir: &Path, kilobytes: usize, file: &str) -> (Option<i32>, String) {
        let out = command("sh")
            .arg("-c")
            .arg(format!(
                "ulimit -v {kilobytes} && exec \"$0\" --schema schema.json {file}"
            ))
            .arg(env!("CARGO_BIN_EXE_jsonvet"))
            .current_dir(dir)
            .output()
            .expect("run jsonvet");
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        )
    }

    /// `ulimit -v` caps the address space on Linux only; macOS accepts it and ignores it.
    #[cfg(target_os = "linux")]
    #[test]
    fn errors_that_hold_much_of_the_schema_are_dropped_as_they_come() {
        // Each `anyOf` error holds every branch's errors, 16,384 here, and each `enum` error
        // held 20,000 numbers: before jsonschema 0.60 shared them, 40 such errors took 760 MB, and
        // 2,000 took 1.3 GB.
        let enum_ = (1..=20_000).map(|n| n.to_string()).collect::<Vec<_>>();
        let members: Vec<String> = (0..2_000).map(|i| format!("\"k{i}\": 0")).collect();
        let cases = [
            (
                format!(
                    "{{\"$defs\": {{{}}}, \"items\": {{\"$ref\": \"#/$defs/l0\"}}}}",
                    doubling(14, "{\"type\": \"string\"}")
                ),
                format!("[{}]", vec!["0"; 40].join(",")),
                40,
            ),
            (
                format!(
                    "{{\"additionalProperties\": {{\"enum\": [{}]}}}}",
                    enum_.join(",")
                ),
                format!("{{{}}}", members.join(",")),
                101,
            ),
        ];
        for (schema, text, lines) in cases {
            let dir = workdir(&[("schema.json", &schema), ("many.json", &text)]);
            let (code, out) = capped(&dir, 300_000, "many.json");
            assert_eq!(code, Some(1), "{out}");
            assert_eq!(out.lines().count(), lines, "{out}");
        }
    }

    #[test]
    fn errors_past_the_first_100_are_not_looked_for() {
        // jsonschema built every error of the 5,000 elements only to count them: 56.7 s with 14
        // levels.
        let schema = format!(
            "{{\"$defs\": {{{}}}, \"items\": {{\"$ref\": \"#/$defs/l0\"}}}}",
            doubling(10, "{\"type\": \"string\"}")
        );
        let text = format!("[{}]", vec!["0"; 5_000].join(","));
        let dir = workdir(&[("schema.json", &schema), ("many.json", &text)]);
        let (code, out, _) = jsonvet_stderr(&dir, &["--schema", "schema.json", "many.json"]);
        assert_eq!(code, 1);
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 101);
        assert_eq!(
            lines[100],
            "many.json:1:1: error[schema] ... and more schema errors in this document"
        );
    }

    #[test]
    fn each_costly_key_is_reported_once_and_a_match_that_decides_nothing_not_at_all() {
        let slow = format!("{}!", "a".repeat(30));
        let dir = workdir(&[
            (
                "false.json",
                r#"{"patternProperties": {"^(a|a)*\\1b|!": false, "^(a|a)*\\1c|!": false}}"#,
            ),
            // Matching or not, `true` accepts the member, so the outcome changes nothing.
            (
                "true.json",
                r#"{"patternProperties": {"^(a|a)*\\1b|!": true}, "anyOf": [{"pattern": "^(a|a)*\\1b|!"}, {"type": "object"}]}"#,
            ),
            ("k.json", &format!("{{\"{slow}\": 1, \"{slow}{slow}\": 2}}")),
        ]);
        let (code, out, _) = jsonvet_stderr(&dir, &["--schema", "false.json", "k.json"]);
        assert_eq!(code, 1);
        assert_eq!(out.lines().count(), 2, "{out}");
        assert!(
            out.lines()
                .all(|line| line.contains("this key could not be checked against the pattern")),
            "{out}"
        );
        let (code, out, _) = jsonvet_stderr(&dir, &["--schema", "true.json", "k.json"]);
        assert_eq!((code, out.as_str()), (0, ""));
    }

    #[test]
    fn a_costly_key_is_reported_only_for_the_pattern_jsonschema_names() {
        // Under `allOf`, the object is checked in one pass. Its `c` key is too costly for the
        // second pattern too, but that one accepts any member, so only the `a` key is an error.
        let dir = workdir(&[
            (
                "schema.json",
                r#"{"allOf": [{"patternProperties": {"^(a|a)*\\1b": false, "^(c|c)*\\1d": true}}]}"#,
            ),
            (
                "k.json",
                &format!("{{\"{}!\": 1, \"{}!\": 2}}", "a".repeat(30), "c".repeat(30)),
            ),
        ]);
        let (code, out, _) = jsonvet_stderr(&dir, &["--schema", "schema.json", "k.json"]);
        assert_eq!(code, 1);
        assert_eq!(
            out,
            format!(
                "k.json:1:2: error[schema] this key could not be checked against the pattern \
                 \"^(a|a)*\\1b\": matching it takes more than 5000 backtracking steps \
                 (at $[\"{}!\"])\n",
                "a".repeat(30)
            )
        );
    }

    #[test]
    fn a_costly_string_is_named_with_the_pattern_the_schema_applies_there() {
        // Both patterns are too costly for the string, and the unused one sorts first.
        let dir = workdir(&[
            (
                "schema.json",
                r#"{"$defs": {"unused": {"pattern": "^(a|a)*\\1b"}}, "properties": {"x": {"pattern": "^(a|a)*\\1c"}}}"#,
            ),
            ("x.json", &format!("{{\"x\": \"{}!\"}}", "a".repeat(30))),
        ]);
        let (code, out, _) = jsonvet_stderr(&dir, &["--schema", "schema.json", "x.json"]);
        assert_eq!(code, 1);
        assert_eq!(
            out,
            "x.json:1:7: error[schema] this string could not be checked against the pattern \
             \"^(a|a)*\\1c\": matching it takes more than 5000 backtracking steps (at $.x)\n"
        );
    }

    #[test]
    fn costly_keys_in_one_pass_stop_at_the_error_cap() {
        // Under `allOf`, jsonschema reports the object once; jsonvet finds each costly key in it.
        let slow = format!("{}!", "a".repeat(30));
        let keys: Vec<String> = (0..101).map(|i| format!("\"{slow}{i}\": {i}")).collect();
        let dir = workdir(&[
            (
                "schema.json",
                r#"{"allOf": [{"patternProperties": {"^(a|a)*\\1b|!": false}}]}"#,
            ),
            ("k.json", &format!("{{{}}}", keys.join(", "))),
        ]);
        let (code, out, _) = jsonvet_stderr(&dir, &["--schema", "schema.json", "k.json"]);
        assert_eq!(code, 1);
        assert_eq!(out.lines().count(), 101, "{out}");
        assert!(
            out.ends_with("... and more schema errors in this document\n"),
            "{out}"
        );
    }

    #[test]
    fn a_costly_string_the_schema_does_not_match_on_is_not_an_error() {
        // A pattern on `code` only: `bio`, which is too costly for it, is never matched on.
        let dir = workdir(&[
            (
                "schema.json",
                r#"{"properties": {"code": {"type": "string", "pattern": "(\\w)\\1"}, "age": {"type": "integer"}}}"#,
            ),
            (
                "d.json",
                &format!("{{\"bio\": \"{}\", \"age\": \"old\"}}", "ab-".repeat(7_000)),
            ),
        ]);
        let (code, out, _) = jsonvet_stderr(&dir, &["--schema", "schema.json", "d.json"]);
        assert_eq!(code, 1);
        assert_eq!(
            out,
            "d.json:1:21020: error[schema] \"old\" is not of type \"integer\" (at $.age)\n"
        );
    }

    #[test]
    fn a_costly_pattern_behind_a_ref_to_its_own_id_is_still_named() {
        let dir = workdir(&[
            (
                "schema.json",
                r#"{"$id": "https://example.com/root", "$defs": {"s": {"$id": "s", "pattern": "^(a|a)*\\1b"}}, "properties": {"x": {"$ref": "s"}}}"#,
            ),
            ("x.json", &format!("{{\"x\": \"{}!\"}}", "a".repeat(30))),
        ]);
        let (code, out, _) = jsonvet_stderr(&dir, &["--schema", "schema.json", "x.json"]);
        assert_eq!(code, 1);
        assert_eq!(
            out,
            "x.json:1:7: error[schema] this string could not be checked against the pattern \
             \"^(a|a)*\\1b\": matching it takes more than 5000 backtracking steps (at $.x)\n"
        );
    }

    #[test]
    fn a_costly_match_beside_an_error_every_outcome_shares_is_left_out() {
        // Under `allOf`, the object is checked in one pass: the error at `y` holds whether or
        // not `x` matches, so jsonschema reports only that one.
        let dir = workdir(&[
            (
                "schema.json",
                r#"{"allOf": [{"properties": {"x": {"pattern": "^(a|a)*\\1b"}, "y": {"type": "integer"}}}]}"#,
            ),
            (
                "d.json",
                &format!("{{\"x\": \"{}!\", \"y\": \"s\"}}", "a".repeat(30)),
            ),
        ]);
        let (code, out, _) = jsonvet_stderr(&dir, &["--schema", "schema.json", "d.json"]);
        assert_eq!(code, 1);
        assert_eq!(
            out,
            "d.json:1:47: error[schema] \"s\" is not of type \"integer\" (at $.y)\n"
        );
    }

    #[test]
    fn keys_too_costly_for_a_pattern_stop_at_the_error_cap() {
        let slow = format!("{}!", "a".repeat(30));
        let keys: Vec<String> = (0..150).map(|i| format!("\"{slow}{i}\": {i}")).collect();
        let dir = workdir(&[
            (
                "schema.json",
                r#"{"patternProperties": {"^(a|a)*\\1b|!": false}}"#,
            ),
            ("k.json", &format!("{{{}}}", keys.join(", "))),
        ]);
        let (code, out, _) = jsonvet_stderr(&dir, &["--schema", "schema.json", "k.json"]);
        assert_eq!(code, 1);
        assert_eq!(out.lines().count(), 101, "{out}");
        assert!(out.ends_with("... and more schema errors in this document\n"));
    }

    #[test]
    fn an_id_that_is_not_a_uri_is_a_usage_error() {
        let dir = workdir(&[
            (
                "schema.json",
                r#"{"$defs": {"a": {"$id": "http://[", "type": "string"}}}"#,
            ),
            ("x.json", "{}"),
        ]);
        let (code, out, err) = jsonvet_stderr(&dir, &["--schema", "schema.json", "x.json"]);
        assert_eq!((code, out.as_str()), (2, ""), "{err}");
        // jsonschema refuses it while building its registry, before jsonvet walks the schema.
        assert!(err.contains("Invalid URI reference 'http://['"), "{err}");
    }

    #[test]
    fn nested_unevaluated_properties_are_a_usage_error() {
        // Each level checks the one below it twice: 27 levels took 22.6 s on `{"c": 1}`.
        let mut level = "{\"properties\": {\"a\": true}}".to_owned();
        for _ in 0..22 {
            level = format!(
                "{{\"anyOf\": [{level}, {{\"properties\": {{\"b\": true}}}}], \"unevaluatedProperties\": false}}"
            );
        }
        let schema = format!(
            "{{\"$schema\": \"https://json-schema.org/draft/2020-12/schema\", \"allOf\": [{level}]}}"
        );
        let dir = workdir(&[("schema.json", &schema), ("c.json", "{\"c\": 1}")]);
        let (code, out, err) = jsonvet_stderr(&dir, &["--schema", "schema.json", "c.json"]);
        assert_eq!((code, out.as_str()), (2, ""));
        assert!(
            err.ends_with(
                "this `unevaluatedProperties` takes the schema past 5000000 objects and arrays, \
                 counting the schemas beside it twice, as jsonschema checks them again for it\n"
            ),
            "{err}"
        );
        // A `$ref` from `properties` is checked once, so a chain of them is fine.
        let defs: Vec<String> = (0..40)
            .map(|i| {
                format!(
                    "\"d{i}\": {{\"properties\": {{\"a\": {{\"$ref\": \"#/$defs/d{}\"}}}}, \"unevaluatedProperties\": false}}",
                    i + 1
                )
            })
            .collect();
        let schema = format!(
            "{{\"$defs\": {{{}, \"d40\": {{}}}}, \"$ref\": \"#/$defs/d0\"}}",
            defs.join(", ")
        );
        let dir = workdir(&[("schema.json", &schema), ("c.json", "{\"c\": 1}")]);
        let (code, _, err) = jsonvet_stderr(&dir, &["--schema", "schema.json", "c.json"]);
        assert_eq!(code, 1, "{err}");
    }

    #[test]
    fn a_ref_resolves_against_its_own_base_not_a_like_named_id_elsewhere() {
        // `b/l{i}` doubles at each level; `a/l{i}`, with the same relative `$id`s, is small.
        let (levels, decoys, chain) = (21, &mut Vec::new(), &mut Vec::new());
        for i in 0..=levels {
            decoys.push(format!(
                "\"t{i}\": {{\"$id\": \"l{i}\", \"type\": \"string\"}}"
            ));
            chain.push(if i == levels {
                format!("\"c{i}\": {{\"$id\": \"l{i}\", \"type\": \"string\"}}")
            } else {
                let next = format!("{{\"$ref\": \"l{}\"}}", i + 1);
                format!("\"c{i}\": {{\"$id\": \"l{i}\", \"anyOf\": [{next}, {next}]}}")
            });
        }
        let schema = format!(
            "{{\"$id\": \"https://x.example/root\", \"$defs\": {{\n\
             \"A\": {{\"$id\": \"https://x.example/a/\", \"$defs\": {{{}}}}},\n\
             \"B\": {{\"$id\": \"https://x.example/b/\", \"$defs\": {{{}}}}}}},\n\
             \"items\": {{\"$ref\": \"https://x.example/b/l0\"}}}}",
            decoys.join(", "),
            chain.join(", ")
        );
        let dir = workdir(&[
            ("schema.json", &schema),
            ("one.json", "[0]"),
            (
                "unresolved.json",
                "{\n  \"$defs\": {\"a\": {\"$ref\": \"#/$defs/none\"}}\n}",
            ),
        ]);
        let (code, out, err) = jsonvet_stderr(&dir, &["--schema", "schema.json", "one.json"]);
        assert_eq!((code, out.as_str()), (2, ""));
        assert!(
            err.starts_with("jsonvet: the schema schema.json:3:"),
            "{err}"
        );
        assert!(err.contains("takes the schema past 5000000"), "{err}");
        // A `$ref` that points at nothing is an error at that `$ref`, even where nothing uses it.
        let (code, out, err) = jsonvet_stderr(&dir, &["--schema", "unresolved.json", "one.json"]);
        assert_eq!((code, out.as_str()), (2, ""));
        assert_eq!(
            err,
            "jsonvet: the schema unresolved.json:2:19: this `$ref` cannot be resolved: Pointer \
             '/$defs/none' does not exist\n"
        );
    }
}

/// Directory arguments: walked like ripgrep walks them, with the `exclude` setting.
mod directories {
    use std::fs;

    use super::{jsonvet, jsonvet_stderr, workdir};

    const DUP: &str = "{\"a\": 1, \"a\": 2}";

    fn dup(path: &str) -> String {
        format!("{path}:1:10: error[duplicate-key] duplicate key $.a (first at 1:2)\n")
    }

    /// `dup` for a path the walk found, which joins folder and file with the platform's separator.
    fn walked(path: &str) -> String {
        dup(&path.replace('/', std::path::MAIN_SEPARATOR_STR))
    }

    #[test]
    fn a_directory_is_walked_in_sorted_order_for_known_file_types_only() {
        let dir = workdir(&[
            ("b.json", DUP),
            ("a/z.jsonc", DUP),
            ("a/y.json5", DUP),
            ("notes.txt", "not json"),
            ("README.md", "# not json"),
            ("Makefile", "all:"),
        ]);
        assert_eq!(
            jsonvet(&dir, &["."]),
            (
                1,
                [
                    walked("./a/y.json5"),
                    walked("./a/z.jsonc"),
                    walked("./b.json")
                ]
                .concat()
            )
        );
        assert_eq!(
            jsonvet(&dir, &["a"]),
            (1, [walked("a/y.json5"), walked("a/z.jsonc")].concat())
        );
    }

    #[test]
    fn a_walk_takes_each_folders_nearest_exclude() {
        let dir = workdir(&[
            ("jsonvet.toml", "exclude = [\"gen\"]\n"),
            ("gen/d.json", DUP),
            ("fixtures/d.json", DUP),
            ("packages/a/jsonvet.toml", "exclude = [\"fixtures\"]\n"),
            ("packages/a/fixtures/d.json", DUP),
            ("packages/a/gen/d.json", DUP),
        ]);
        // Under packages/a only its own file applies, so its gen folder is walked.
        assert_eq!(
            jsonvet(&dir, &["."]),
            (
                1,
                [
                    walked("./fixtures/d.json"),
                    walked("./packages/a/gen/d.json")
                ]
                .concat()
            )
        );
    }

    #[test]
    fn a_walk_skips_ignored_and_hidden_files_but_a_named_file_is_checked() {
        let dir = workdir(&[
            (".gitignore", "build/\nskip.json\n"),
            (".ignore", "also-skip.json\n"),
            ("build/out.json", DUP),
            ("skip.json", DUP),
            ("also-skip.json", DUP),
            (".hidden/x.json", DUP),
            (".babelrc", DUP),
            ("kept.json", DUP),
        ]);
        assert_eq!(jsonvet(&dir, &["."]), (1, walked("./kept.json")));
        assert_eq!(
            jsonvet(&dir, &["skip.json", "build/out.json", ".babelrc"]),
            (
                1,
                [dup("skip.json"), dup("build/out.json"), dup(".babelrc")].concat()
            )
        );
    }

    /// Ignore files apply as git applies them: the repository's own folders and those above the
    /// walk, `info/exclude` of a repository and of a worktree's common folder, the user's global
    /// file, and no `.gitignore` or `info/exclude` across a nested repository's root.
    #[test]
    fn ignore_files_apply_as_git_applies_them() {
        let dir = workdir(&[
            (".gitignore", "/pkg/gen/\n!.keep.json\n"),
            (".git/info/exclude", "excluded.json\n"),
            (".ignore", "ignored.json\n"),
            (".user/git/ignore", "global.json\n"),
            (".keep.json", DUP),
            ("global.json", DUP),
            ("pkg/gen/a.json", DUP),
            ("pkg/excluded.json", DUP),
            ("pkg/kept.json", DUP),
            ("pkg/bad.json", DUP),
            ("nested/.git/HEAD", ""),
            ("nested/excluded.json", DUP),
            ("nested/ignored.json", DUP),
            ("gitdirs/wt/commondir", "../../common\n"),
            ("common/info/exclude", "wt-excluded.json\n"),
            ("wt/wt-excluded.json", DUP),
            ("wt/kept.json", DUP),
            ("modules/sub/HEAD", ""),
            ("sub/kept.json", DUP),
        ]);
        let gitdir = dir.join("gitdirs/wt");
        fs::write(
            dir.join("wt/.git"),
            format!("gitdir: {}\n", gitdir.display()),
        )
        .expect("write");
        // Reading stops at a line that is not UTF-8, as the `ignore` crate's reader did.
        fs::write(dir.join("pkg/.ignore"), b"bad.json\n\xff\nkept.json\n").expect("write");
        // A submodule's git folder has no `commondir`, so it adds no `info/exclude`.
        fs::write(dir.join("sub/.git"), "gitdir: ../modules/sub\n").expect("write");
        let user = dir.join(".user");
        let run = |cwd: &std::path::Path, arg: &str| {
            let out = super::command(env!("CARGO_BIN_EXE_jsonvet"))
                .arg(arg)
                .current_dir(cwd)
                .env("HOME", &user)
                .env("XDG_CONFIG_HOME", &user)
                .output()
                .expect("run jsonvet");
            (
                out.status.code().expect("an exit code"),
                String::from_utf8(out.stdout).expect("UTF-8 output"),
            )
        };
        assert_eq!(
            run(&dir, "."),
            (
                1,
                [
                    walked("./.keep.json"),
                    walked("./nested/excluded.json"),
                    walked("./pkg/kept.json"),
                    walked("./sub/kept.json"),
                    walked("./wt/kept.json"),
                ]
                .concat()
            )
        );
        // The rules of the folders above the walk match as from those folders.
        assert_eq!(run(&dir, "pkg"), (1, walked("pkg/kept.json")));
        assert_eq!(run(&dir.join("pkg"), "."), (1, walked("./kept.json")));
    }

    #[test]
    fn exclude_applies_to_walked_files_not_named_ones() {
        let dir = workdir(&[
            (
                "jsonvet.toml",
                "exclude = [\"vendor\", \"data/*.jsonl\", \"gen-*.json\"]\n",
            ),
            ("vendor/x.json", DUP),
            ("sub/vendor/x.json", DUP),
            ("data/a.jsonl", "{\"a\": 1, \"a\": 2}\n"),
            ("data/a.json", DUP),
            ("sub/gen-1.json", DUP),
            ("sub/kept.json", DUP),
        ]);
        assert_eq!(
            jsonvet(&dir, &["."]),
            (
                1,
                [walked("./data/a.json"), walked("./sub/kept.json")].concat()
            )
        );
        // Patterns are relative to the config file, wherever the run starts.
        assert_eq!(
            jsonvet(&dir.join("sub"), &["."]),
            (1, walked("./kept.json"))
        );
        assert_eq!(jsonvet(&dir, &["vendor/x.json"]), (1, dup("vendor/x.json")));
        // A directory named on the command line is walked even when excluded.
        assert_eq!(jsonvet(&dir, &["vendor"]), (1, walked("vendor/x.json")));
    }

    #[test]
    fn exclude_must_be_a_list_of_strings() {
        let dir = workdir(&[
            ("a.toml", "exclude = \"vendor\"\n"),
            ("b.toml", "exclude = [1]\n"),
        ]);
        let (code, out, err) = jsonvet_stderr(&dir, &["--config", "a.toml", "."]);
        assert_eq!((code, out.as_str()), (2, ""));
        assert_eq!(
            err,
            "jsonvet: a.toml:1:11: `exclude` must be an array of strings\n"
        );
        let (code, _, err) = jsonvet_stderr(&dir, &["--config", "b.toml", "."]);
        assert_eq!(code, 2);
        assert_eq!(
            err,
            "jsonvet: b.toml:1:12: `exclude` must be an array of strings\n"
        );
    }

    #[test]
    fn files_and_directories_mix_in_the_order_given() {
        let dir = workdir(&[
            ("d/a.json", DUP),
            ("d/b.json", DUP),
            ("top.json", DUP),
            ("end.json", DUP),
        ]);
        assert_eq!(
            jsonvet(&dir, &["top.json", "d", "end.json"]),
            (
                1,
                [
                    dup("top.json"),
                    walked("d/a.json"),
                    walked("d/b.json"),
                    dup("end.json")
                ]
                .concat()
            )
        );
    }

    #[test]
    fn an_empty_directory_checks_nothing_and_a_missing_path_is_reported() {
        let dir = workdir(&[]);
        fs::create_dir(dir.join("empty")).expect("create a folder");
        assert_eq!(
            jsonvet_stderr(&dir, &["empty"]),
            (0, String::new(), String::new())
        );
        assert_eq!(
            jsonvet(&dir, &["empty", "gone"]),
            (1, "gone: error: no such file\n".to_owned())
        );
    }
}

/// Config, schema and ignore files: what is read, how far up, and what an error shows.
mod file_reads {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    use super::{command, workdir};

    /// Run jsonvet in `dir` with `XDG_CONFIG_HOME` and `APPDATA` set to `user`, and kill it
    /// after 10 seconds; return its exit code, stdout and stderr.
    fn run(dir: &Path, user: &Path, args: &[&str]) -> (i32, String, String) {
        run_for(dir, user, args, 10)
    }

    /// [`run`], killed after `secs` seconds.
    fn run_for(dir: &Path, user: &Path, args: &[&str], secs: u64) -> (i32, String, String) {
        let mut child = command(env!("CARGO_BIN_EXE_jsonvet"))
            .args(args)
            .current_dir(dir)
            .env("XDG_CONFIG_HOME", user)
            .env("APPDATA", user)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("run jsonvet");
        let start = Instant::now();
        while child.try_wait().expect("wait").is_none() {
            if start.elapsed() > Duration::from_secs(secs) {
                let _ = child.kill();
                panic!("jsonvet {args:?} still running after {secs} seconds");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let out = child.wait_with_output().expect("output");
        (
            out.status.code().expect("an exit code"),
            String::from_utf8(out.stdout).expect("UTF-8 output"),
            String::from_utf8(out.stderr).expect("UTF-8 errors"),
        )
    }

    /// A folder for one test outside any repository, as a CI job without `.git` has.
    fn bare(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("jsonvet-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for (file, text) in files {
            let path = dir.join(file);
            fs::create_dir_all(path.parent().expect("a parent")).expect("create dirs");
            fs::write(path, text).expect("write file");
        }
        assert!(
            !dir.ancestors().any(|d| d.join(".git").exists()),
            "{} is in a repository",
            dir.display()
        );
        dir
    }

    #[cfg(unix)]
    fn fifo(path: &Path) {
        let made = std::process::Command::new("mkfifo")
            .arg(path)
            .status()
            .expect("run mkfifo");
        assert!(made.success());
    }

    const DUP: &str = "{\"a\": 1, \"a\": 2}";
    #[cfg(unix)]
    const DUP_ERROR: &str = "x.json:1:10: error[duplicate-key] duplicate key $.a (first at 1:2)\n";

    #[cfg(unix)]
    #[test]
    fn config_schema_and_ignore_files_that_are_not_regular_files_are_not_read() {
        let dir = workdir(&[("a/x.json", DUP), ("b/x.json", DUP), ("c/x.json", DUP)]);
        let user = dir.join("no-user");
        // A FIFO stands for any file that is not a regular file: it hangs a read, as
        // `/dev/zero` fills memory.
        fifo(&dir.join("a/pyproject.toml"));
        // Skipped as a missing file is, so the search goes on up.
        assert_eq!(
            run(&dir.join("a"), &user, &["x.json"]),
            (1, DUP_ERROR.to_owned(), String::new())
        );
        fifo(&dir.join("schema.json"));
        let (code, _, err) = run(&dir, &user, &["--schema", "schema.json", "a/x.json"]);
        assert_eq!(
            (code, err.as_str()),
            (
                2,
                "jsonvet: cannot read the schema schema.json: not a regular file\n"
            )
        );
        fifo(&dir.join("b/.gitignore"));
        let (code, _, err) = run(&dir, &user, &["."]);
        assert_eq!(
            (code, err.as_str()),
            (
                2,
                "jsonvet: cannot walk: ./b/.gitignore: not a regular file\n"
            )
        );
        // The walk's own folder and those above it are read before any filter runs.
        let (code, _, err) = run(&dir, &user, &["b"]);
        assert_eq!(code, 2);
        assert_eq!(
            err,
            "jsonvet: cannot walk: b/.gitignore: not a regular file\n"
        );
        fifo(&dir.join("c/.ignore"));
        let (code, _, err) = run(&dir.join("c"), &user, &["."]);
        assert_eq!(code, 2);
        assert_eq!(err, "jsonvet: cannot walk: ./.ignore: not a regular file\n");
        // A pyproject.toml that is not UTF-8 has no jsonvet table, so it is skipped too.
        fs::write(dir.join("a/pyproject.toml.tmp"), b"\xff[tool.jsonvet]\n").expect("write");
        fs::remove_file(dir.join("a/pyproject.toml")).expect("remove the FIFO");
        fs::rename(
            dir.join("a/pyproject.toml.tmp"),
            dir.join("a/pyproject.toml"),
        )
        .expect("move");
        assert_eq!(run(&dir.join("a"), &user, &["x.json"]).0, 1);
        // One byte past 16 MB is too large; the unit tests in lib.rs check exactly 16 MB, which
        // a debug build takes seconds to parse. Sparse files, so the test writes nothing.
        let big = dir.join("big");
        fs::create_dir_all(&big).expect("create dir");
        let sized = |name: &str, len: u64| {
            fs::File::create(big.join(name))
                .and_then(|file| file.set_len(len))
                .expect("a large file");
        };
        fs::write(big.join("x.json"), "{}").expect("write");
        sized(".gitignore", (16 << 20) + 1);
        let (code, _, err) = run(&big, &user, &["."]);
        assert_eq!(
            (code, err.as_str()),
            (2, "jsonvet: cannot walk: ./.gitignore: larger than 16 MB\n")
        );
        sized("pyproject.toml", (16 << 20) + 1);
        let (code, _, err) = run(&big, &user, &["x.json"]);
        assert_eq!(code, 2);
        assert!(
            err.ends_with("pyproject.toml: larger than 16 MB\n"),
            "{err}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// A nested repository's `info/exclude`, and a worktree's through its `.git` file, are read
    /// with the same checks as `.gitignore`: a FIFO there hung the walk and a link to
    /// `/dev/zero` aborted it.
    #[cfg(unix)]
    #[test]
    fn info_exclude_files_that_are_not_regular_files_are_not_read() {
        let dir = workdir(&[
            ("sub/x.json", DUP),
            ("sub/.git/info/HEAD", ""),
            ("wt/x.json", DUP),
            ("gitdirs/wt/commondir", "../../common\n"),
            ("common/info/HEAD", ""),
        ]);
        let user = dir.join("no-user");
        fifo(&dir.join("sub/.git/info/exclude"));
        let (code, _, err) = run_for(&dir, &user, &["."], 5);
        assert_eq!(
            (code, err.as_str()),
            (
                2,
                "jsonvet: cannot walk: ./sub/.git/info/exclude: not a regular file\n"
            )
        );
        fs::remove_file(dir.join("sub/.git/info/exclude")).expect("remove the FIFO");
        std::os::unix::fs::symlink("/dev/zero", dir.join("sub/.git/info/exclude")).expect("link");
        let (code, _, err) = run_for(&dir, &user, &["sub"], 5);
        assert_eq!(
            (code, err.as_str()),
            (
                2,
                "jsonvet: cannot walk: sub/.git/info/exclude: not a regular file\n"
            )
        );
        fs::remove_file(dir.join("sub/.git/info/exclude")).expect("remove the link");
        let gitdir = dir.join("gitdirs/wt");
        fs::write(
            dir.join("wt/.git"),
            format!("gitdir: {}\n", gitdir.display()),
        )
        .expect("write");
        fifo(&dir.join("common/info/exclude"));
        let (code, _, err) = run_for(&dir.join("wt"), &user, &["."], 5);
        assert_eq!(code, 2);
        assert!(
            err.ends_with("common/info/exclude: not a regular file\n"),
            "{err}"
        );
        fs::remove_file(dir.join("common/info/exclude")).expect("remove the FIFO");
        fs::remove_file(dir.join("gitdirs/wt/commondir")).expect("remove commondir");
        fifo(&dir.join("gitdirs/wt/commondir"));
        let (code, _, err) = run_for(&dir.join("wt"), &user, &["."], 5);
        assert_eq!(code, 2);
        assert!(err.ends_with("wt/commondir: not a regular file\n"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn an_error_in_a_symlinked_config_file_shows_no_value_from_it() {
        let dir = workdir(&[
            (
                "secret.toml",
                "[rules]\nduplicate-key = \"ghp_SECRETTOKEN123\"\n",
            ),
            ("r/x.json", "{}"),
        ]);
        let user = dir.join("no-user");
        std::os::unix::fs::symlink("../secret.toml", dir.join("r/jsonvet.toml")).expect("link");
        let (code, _, err) = run(&dir.join("r"), &user, &["x.json"]);
        assert_eq!(code, 2);
        assert!(
            err.ends_with(
                "/r/jsonvet.toml:2:17: invalid setting, not shown because the file is a symlink\n"
            ),
            "{err}"
        );
        // The same file, not linked, says what is wrong.
        let (_, _, err) = run(&dir, &user, &["--config", "secret.toml", "r/x.json"]);
        assert!(err.contains("ghp_SECRETTOKEN123"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// Without a `.git`, schema paths are confined to where the config search stops: here the
    /// file's own folder, as it lies outside the working directory.
    #[test]
    fn without_git_schemas_are_confined_to_where_the_search_stops() {
        let dir = bare(
            "no-git-schema",
            &[
                ("s.json", "{\"type\": \"array\"}"),
                (
                    "jsonvet.toml",
                    "schemas = [{ files = \"x.json\", schema = \"s.json\" }]\n",
                ),
                ("x.json", "{}"),
                ("y.json", "{\"$schema\": \"s.json\"}"),
                ("sub/ok.json", "{}"),
            ],
        );
        let user = dir.join("no-user");
        for file in ["../y.json", "../x.json"] {
            let (code, out, err) = run(&dir.join("sub"), &user, &[file]);
            assert_eq!(code, 1, "{file}: {out}{err}");
            assert!(out.contains("error[schema]"), "{file}: {out}");
            assert!(!out.contains("outside"), "{file}: {out}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn without_git_the_search_stops_at_the_working_directory() {
        let off = "[rules]\nduplicate-key = \"off\"\n";
        let dir = bare(
            "no-git",
            &[
                ("jsonvet.toml", off),
                ("job/x.json", DUP),
                ("job/sub/x.json", DUP),
                ("other/x.json", DUP),
                ("other/sub/x.json", DUP),
                ("own/jsonvet.toml", off),
                ("own/x.json", DUP),
            ],
        );
        let user = dir.join("no-user");
        // A config file above the working directory never applies.
        assert_eq!(run(&dir.join("job"), &user, &["x.json"]).0, 1);
        assert_eq!(run(&dir.join("job"), &user, &["sub/x.json"]).0, 1);
        // One in the working directory still does.
        assert_eq!(run(&dir, &user, &["job/sub/x.json"]).0, 0);
        // A file outside the working directory takes only its own folder's.
        let job = dir.join("job");
        assert_eq!(run(&job, &user, &["../other/x.json"]).0, 1);
        assert_eq!(run(&job, &user, &["../other/sub/x.json"]).0, 1);
        assert_eq!(run(&job, &user, &["../own/x.json"]).0, 0);
        // With a `.git` above it, it climbs to that folder as before.
        fs::create_dir_all(dir.join("other/.git")).expect("mark a repository");
        fs::write(dir.join("other/jsonvet.toml"), off).expect("write");
        assert_eq!(run(&job, &user, &["../other/sub/x.json"]).0, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_user_config_applies_only_without_a_project_config() {
        let dir = workdir(&[
            (
                "user/jsonvet/jsonvet.toml",
                "[rules]\nduplicate-key = \"warning\"\n\n[[dialects]]\nfiles = \"data/*.txt\"\ndialect = \"jsonl\"\n\n[[per-file-rules]]\nfiles = \"data/*.json\"\nduplicate-key = \"ignore\"\n",
            ),
            ("p/x.json", DUP),
            ("p/data/x.json", DUP),
            ("p/data/x.txt", "{}\n{}\n"),
            ("q/jsonvet.toml", ""),
            ("q/x.json", DUP),
        ]);
        let user = dir.join("user");
        let warning = "x.json:1:10: warning[duplicate-key] duplicate key $.a (first at 1:2)\n";
        let p = dir.join("p");
        assert_eq!(
            run(&p, &user, &["x.json"]),
            (0, warning.to_owned(), String::new())
        );
        // Its globs are relative to the working directory.
        assert_eq!(run(&p, &user, &["data/x.txt"]).0, 0);
        assert_eq!(run(&p.join("data"), &user, &["x.txt"]).0, 1);
        assert_eq!(
            run(&p, &user, &["data/x.json"]),
            (0, String::new(), String::new())
        );
        assert_eq!(
            run(&p.join("data"), &user, &["x.json"]),
            (0, warning.to_owned(), String::new())
        );
        // A project config file replaces it, and the options skip it.
        let q = dir.join("q");
        assert_eq!(run(&q, &user, &["x.json"]).0, 1);
        assert_eq!(run(&p, &user, &["--no-config", "x.json"]).0, 1);
        assert_eq!(
            run(&p, &user, &["--config", "../q/jsonvet.toml", "x.json"]).0,
            1
        );
        // A relative XDG_CONFIG_HOME is ignored, as the XDG spec says.
        #[cfg(not(windows))]
        assert_eq!(run(&dir, Path::new("user"), &["p/x.json"]).0, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_user_configs_exclude_is_relative_to_the_working_directory() {
        let dir = workdir(&[
            ("user/jsonvet/jsonvet.toml", "exclude = [\"skip\"]\n"),
            ("p/x.json", DUP),
            ("p/skip/x.json", DUP),
            ("p/sub/x.json", DUP),
        ]);
        let user = dir.join("user");
        let (code, out, _) = run(&dir.join("p"), &user, &["."]);
        assert_eq!(code, 1);
        let walked: Vec<&str> = out
            .lines()
            .map(|l| l.split(':').next().unwrap_or(l))
            .collect();
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(
            walked,
            [format!(".{sep}sub{sep}x.json"), format!(".{sep}x.json")],
            "{out}"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}

/// A panic prints its message and where to report it, and exits 101 as an unwinding panic does,
/// rather than aborting with a signal as the release build's `panic = "abort"` would.
#[test]
fn a_panic_names_the_issue_tracker_and_exits_101() {
    let out = command(env!("CARGO_BIN_EXE_jsonvet"))
        .env("JSONVET_TEST_PANIC", "1")
        .output()
        .expect("run jsonvet");
    let err = String::from_utf8(out.stderr).expect("UTF-8 errors");
    assert_eq!(out.status.code(), Some(101));
    assert_eq!(out.stdout, Vec::<u8>::new());
    assert!(err.contains("test panic"), "{err}");
    assert!(
        err.contains("https://github.com/simonvanlierde/jsonvet/issues"),
        "{err}"
    );
}

/// The JSON Schema in `docs/json-output.schema.json` accepts what `--format json` prints, for
/// every kind of diagnostic, and rejects a document that breaks the layout.
#[test]
fn json_output_matches_its_published_schema() {
    let schema = closed_output_schema();
    let validator = jsonschema::validator_for(&schema).expect("a valid schema");
    let dir = workdir(&[
        ("schema.json", r#"{"type": "object"}"#),
        ("bad.json", "[1,"),
        ("dup.json", "{\n  \"a\": 1,\n  \"a\": 2\n}"),
        ("bom.json", "\u{FEFF}{}"),
        ("arr.json", "[]"),
    ]);
    // Problems with and without a related place or a position, and the empty list.
    let full = [
        "--format",
        "json",
        "--schema",
        "schema.json",
        "--dialect=json:*.json",
        "bad.json",
        "dup.json",
        "bom.json",
        "arr.json",
        "gone.json",
    ];
    for args in [&full[..], &["--format", "json"]] {
        let (_, out, _) = jsonvet_stderr(&dir, args);
        let json: serde_json::Value = serde_json::from_str(&out).expect("JSON output");
        let errors: Vec<String> = validator
            .iter_errors(&json)
            .map(|error| error.to_string())
            .collect();
        assert!(errors.is_empty(), "{errors:?}\n{out}");
    }
    // A report with `notes`, from a `$schema` that is not there.
    let (_, out, _) = jsonvet_stdin(
        &dir,
        &["--format", "json", "-"],
        "{\"$schema\":\"missing.json\"}",
    );
    let json: serde_json::Value = serde_json::from_str(&out).expect("JSON output");
    assert_eq!(json["notes"].as_array().map(Vec::len), Some(1), "{out}");
    assert!(validator.is_valid(&json), "{out}");
    let (_, out, _) = jsonvet_stderr(&dir, &full);
    let mut json: serde_json::Value = serde_json::from_str(&out).expect("JSON output");
    json["diagnostics"][0]["severity"] = "fatal".into();
    assert!(!validator.is_valid(&json));
    json["diagnostics"][0]["severity"] = "error".into();
    json["diagnostics"][0]
        .as_object_mut()
        .expect("an object")
        .remove("url");
    assert!(!validator.is_valid(&json));
}

#[test]
fn json_error_format_ignores_option_values_and_existing_files() {
    let dir = workdir(&[("--format=json", "{}"), ("--format=text", "{}")]);
    for args in [
        &[
            "--format",
            "json",
            "--stdin-filename",
            "--format=text",
            "--frmat",
        ][..],
        &["--format", "json", "--format=text", "--frmat"],
    ] {
        let (code, out, err) = jsonvet_stderr(&dir, args);
        assert_eq!(code, 2);
        assert_eq!(err, "", "{args:?}: {err}");
        let json: serde_json::Value = serde_json::from_str(&out).expect("JSON error");
        assert_eq!(json["errors"].as_array().map(Vec::len), Some(1));
    }
    for args in [
        &["--stdin-filename", "--format=json", "--frmat"][..],
        &["--format=json", "--frmat"],
    ] {
        let (code, out, err) = jsonvet_stderr(&dir, args);
        assert_eq!((code, out.as_str()), (2, ""), "{args:?}");
        assert!(err.contains("unknown option"), "{args:?}: {err}");
    }
}

#[test]
fn json_config_errors_leave_fixed_stdin_stdout_empty() {
    let dir = workdir(&[]);
    for stdin in [&["-"][..], &["--stdin-filename", "input.json"]] {
        let mut args = vec!["--fix", "--format", "json", "--config", "gone.toml"];
        args.extend_from_slice(stdin);
        let (code, out, err) = jsonvet_stdin(&dir, &args, "{}");
        assert_eq!((code, out.as_str()), (2, ""), "{args:?}: {out}{err}");
        let json: serde_json::Value = serde_json::from_str(&err).expect("JSON error on stderr");
        assert_eq!(json["errors"].as_array().map(Vec::len), Some(1));
    }
}

#[test]
fn json_argument_errors_leave_fixed_stdin_stdout_empty() {
    let dir = workdir(&[
        ("-existing", "{}"),
        ("--exists", "{}"),
        ("--no-config", "{}"),
    ]);
    for args in [
        &["--fix", "--format", "json", "-", "--unknown"][..],
        &["--unknown", "--fix", "--format", "json", "-"],
        &[
            "--fix",
            "--format",
            "json",
            "--stdin-filename",
            "input.json",
            "--unknown",
        ],
        &["--unknown", "--fix", "--format", "json", "--", "-"],
        &["--fix=typo", "--fix", "--format=json", "-"],
        &["--fix", "--format=json", "--format=bogus", "-"],
        &[
            "--fix",
            "--format=json",
            "--stdin-filename",
            "-",
            "--no-config",
            "--unknown",
        ],
    ] {
        let (code, out, err) = jsonvet_stdin(&dir, args, "{}");
        assert_eq!((code, out.as_str()), (2, ""), "{args:?}: {out}{err}");
        let json: serde_json::Value = serde_json::from_str(&err).expect("JSON error on stderr");
        assert_eq!(json["errors"].as_array().map(Vec::len), Some(1));
    }
    for args in [
        &["--fix", "--format", "json", "--config", "-", "--unknown"][..],
        &[
            "--fix",
            "--format",
            "json",
            "--stdin-filename",
            "-",
            "--exists",
            "--unknown",
        ],
        &[
            "--fix",
            "--format",
            "json",
            "--stdin-filename",
            "-",
            "-existing",
            "--unknown",
        ],
        &["--unknown", "--format", "json", "--", "--fix", "-"],
        &["--fix=typo", "--format=json", "-"],
        &["--format=json", "--fix=typo", "-"],
    ] {
        let (code, out, err) = jsonvet_stdin(&dir, args, "{}");
        assert_eq!((code, err.as_str()), (2, ""), "{args:?}: {out}{err}");
        let json: serde_json::Value = serde_json::from_str(&out).expect("JSON error on stdout");
        assert_eq!(json["errors"].as_array().map(Vec::len), Some(1));
    }
    for format in ["--format=text", "--format=sarif"] {
        let args = ["--unknown", "--format=json", format];
        let (code, out, err) = jsonvet_stderr(&dir, &args);
        assert_eq!((code, out.as_str()), (2, ""), "{args:?}: {out}{err}");
        assert!(err.contains("unknown option"), "{args:?}: {err}");
    }
}

/// With `--format json`, a usage error or a bad schema is a JSON document with `errors` on
/// standard output, still with exit 2, and the published schema accepts it.
#[test]
fn json_usage_and_schema_errors_are_documents() {
    let schema = closed_output_schema();
    let validator = jsonschema::validator_for(&schema).expect("a valid schema");
    let dir = workdir(&[("a.json", "{}")]);
    let cases: [(&[&str], &str); 2] = [
        (&["--format", "json", "--frmat"], "unknown option `--frmat`"),
        (
            &["--format=json", "--schema", "gone.json", "a.json"],
            "gone.json",
        ),
    ];
    for (args, needle) in cases {
        let (code, out, err) = jsonvet_stderr(&dir, args);
        assert_eq!(code, 2, "{args:?}: {out}{err}");
        assert_eq!(err, "", "{args:?}");
        let json: serde_json::Value = serde_json::from_str(&out).expect("JSON output");
        assert_eq!(json["schema_version"], 2);
        assert_eq!(json["diagnostics"], serde_json::json!([]));
        let message = json["errors"][0]["message"].as_str().expect("a message");
        assert!(message.contains(needle), "{args:?}: {out}");
        assert!(
            json["errors"][0]["help"]
                .as_str()
                .is_some_and(|h| !h.is_empty())
        );
        assert!(validator.is_valid(&json), "{out}");
    }
    // The usage help is in `help`, not in `message`.
    let (_, out, _) = jsonvet_stderr(&dir, &["--format", "json", "--frmat"]);
    assert!(!out.contains("for usage.\",\"help"), "{out}");
    // The last `--format` decides: text keeps the message on standard error.
    let args = ["--format=json", "--format=text", "--frmat"];
    let (code, out, err) = jsonvet_stderr(&dir, &args);
    assert_eq!((code, out.as_str()), (2, ""));
    assert!(err.contains("jsonvet: "), "{err}");
    // With `--fix` on standard input, standard output is the fixed text's: the document goes to
    // standard error.
    let (code, out, err) = jsonvet_stdin(
        &dir,
        &["--fix", "--format", "json", "--schema", "gone.json", "-"],
        "{}",
    );
    assert_eq!((code, out.as_str()), (2, ""));
    let json: serde_json::Value = serde_json::from_str(&err).expect("JSON on standard error");
    assert!(validator.is_valid(&json), "{err}");
    assert_eq!(json["errors"].as_array().map(Vec::len), Some(1), "{err}");
    // `--fix` on files, or standard input without `--fix`, leaves standard output to the document.
    for args in [
        &[
            "--fix",
            "--format",
            "json",
            "--schema",
            "gone.json",
            "a.json",
        ][..],
        &["--format", "json", "--schema", "gone.json", "-"],
    ] {
        let (code, out, err) = jsonvet_stdin(&dir, args, "{}");
        assert_eq!((code, err.as_str()), (2, ""), "{args:?}");
        assert!(
            serde_json::from_str::<serde_json::Value>(&out).is_ok(),
            "{out}"
        );
    }
}

/// With `--format jsonl`, a write that fails after the checks, of the fixed text or of the fix
/// count, still leaves exactly one summary, last, whose `exit_code` is the process's.
#[cfg(target_os = "linux")] // macOS has no /dev/full
#[test]
fn a_json_lines_run_with_a_failed_write_has_one_true_summary() {
    use std::io::Write as _;
    use std::process::Stdio;
    let dir = workdir(&[("dup.json", "{\"a\":1,\"a\":2}\n")]);
    let summaries = |report: &[u8], code: Option<i32>| {
        let report = String::from_utf8_lossy(report);
        let lines: Vec<serde_json::Value> = report
            .lines()
            .map(|line| serde_json::from_str(line).expect("one JSON object per line"))
            .collect();
        let found: Vec<_> = lines.iter().filter(|r| r["type"] == "summary").collect();
        assert_eq!(found.len(), 1, "{report}");
        assert_eq!(lines.last(), Some(found[0]), "{report}");
        assert_eq!(
            found[0]["exit_code"].as_i64(),
            code.map(i64::from),
            "{report}"
        );
    };
    // The fixed text on standard output cannot be written; the report is on standard error.
    let full = fs::File::create("/dev/full").expect("open /dev/full");
    let mut child = command(env!("CARGO_BIN_EXE_jsonvet"))
        .args(["--format", "jsonl", "--fix", "-"])
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(full)
        .stderr(Stdio::piped())
        .spawn()
        .expect("run jsonvet");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(b"{\"a\":1,}")
        .expect("write stdin");
    let out = child.wait_with_output().expect("run jsonvet");
    assert_eq!(out.status.code(), Some(2));
    summaries(&out.stderr, out.status.code());
    // The fix count on standard error cannot be written; the report is on standard output.
    let full = fs::File::create("/dev/full").expect("open /dev/full");
    let out = command(env!("CARGO_BIN_EXE_jsonvet"))
        .args(["--format", "jsonl", "--unsafe-fixes", "--fix", "dup.json"])
        .current_dir(&dir)
        .stderr(full)
        .output()
        .expect("run jsonvet");
    assert_eq!(out.status.code(), Some(2));
    summaries(&out.stdout, out.status.code());
}

/// A JSON error document that cannot be written is a failed write (exit 2 and a message), not a
/// silent success.
#[cfg(target_os = "linux")] // macOS has no /dev/full
#[test]
fn a_json_error_that_cannot_be_written_is_a_failed_write() {
    let dir = workdir(&[]);
    let full = fs::File::create("/dev/full").expect("open /dev/full");
    let out = command(env!("CARGO_BIN_EXE_jsonvet"))
        .args(["--format", "json", "--frmat"])
        .current_dir(&dir)
        .stdout(full)
        .output()
        .expect("run jsonvet");
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("cannot write output"), "{stderr}");
}

#[cfg(unix)]
#[test]
fn a_folder_reached_through_a_symlink_is_checked_once() {
    let dir = workdir(&[("sub/b.json", "{\"b\":1,\"b\":2}\n")]);
    std::os::unix::fs::symlink("sub", dir.join("alias")).expect("symlink");
    let (code, out) = jsonvet(&dir, &["sub", "alias"]);
    assert_eq!(code, 1, "{out}");
    assert_eq!(
        out.lines().filter(|l| l.contains("duplicate-key")).count(),
        1,
        "{out}"
    );
}

#[test]
fn a_folder_inside_another_is_checked_once_whichever_comes_first() {
    let dir = workdir(&[
        ("top/a.json", "{\"a\":1,\"a\":2}\n"),
        ("top/sub/b.json", "{\"b\":1,\"b\":2}\n"),
    ]);
    for args in [["top", "top/sub"], ["top/sub", "top"]] {
        let (code, out) = jsonvet(&dir, &args);
        assert_eq!(code, 1, "{out}");
        assert_eq!(
            out.lines().filter(|l| l.contains("b.json:")).count(),
            1,
            "{out}"
        );
    }
}

/// One message of the language server protocol, framed as it goes over a pipe.
fn lsp_message(body: &serde_json::Value) -> Vec<u8> {
    let body = body.to_string();
    format!("Content-Length: {}\r\n\r\n{body}", body.len()).into_bytes()
}

#[test]
fn lsp_checks_a_document_over_stdio_and_exits_0_after_shutdown() {
    use serde_json::json;
    use std::io::{BufRead, BufReader, Read, Write};
    let dir = workdir(&[
        ("jsonvet.toml", ""),
        (
            "s.json",
            r#"{"properties":{"a":{"title":"Level","enum":[1,2]}}}"#,
        ),
    ]);
    let path = dir.join("a.json").to_string_lossy().replace('\\', "/");
    let uri = format!("file:///{}", path.trim_start_matches('/'));
    let mut child = command(env!("CARGO_BIN_EXE_jsonvet"))
        .arg("lsp")
        .current_dir(&dir)
        .env("XDG_CONFIG_HOME", dir.join("no-user"))
        .env("APPDATA", dir.join("no-user"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("run jsonvet lsp");
    let mut input = child.stdin.take().expect("stdin");
    let text = r#"{"$schema":"s.json", "a": 1, "a": 2}"#;
    let key = text.find(r#""a""#).expect("a key") + 1;
    let value = text.find(": 1").expect("a value") + 2;
    let at = |character| json!({"textDocument": {"uri": uri}, "position": {"line": 0, "character": character}});
    let messages = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"capabilities": {}}}),
        json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}),
        json!({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {"textDocument": {
            "uri": uri, "languageId": "json", "version": 1, "text": text,
        }}}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "textDocument/completion", "params": at(value)}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "textDocument/hover", "params": at(key)}),
        json!({"jsonrpc": "2.0", "id": 4, "method": "shutdown"}),
        json!({"jsonrpc": "2.0", "method": "exit"}),
    ];
    for message in &messages {
        input.write_all(&lsp_message(message)).expect("written");
    }
    let start = std::time::Instant::now();
    let mut output = BufReader::new(child.stdout.take().expect("stdout"));
    // Read on a thread, so a server that never answers fails the test instead of hanging it.
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        loop {
            let mut length = 0;
            loop {
                let mut line = String::new();
                if output.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                match line.trim_end().split_once(": ") {
                    Some(("Content-Length", n)) => length = n.parse().expect("a length"),
                    None if line.trim_end().is_empty() => break,
                    _ => {}
                }
            }
            let mut body = vec![0; length];
            output.read_exact(&mut body).expect("a body");
            let message: serde_json::Value = serde_json::from_slice(&body).expect("JSON");
            if sender.send(message).is_err() {
                return;
            }
        }
    });
    let mut read = || match receiver.recv_timeout(std::time::Duration::from_secs(10)) {
        Ok(message) => message,
        Err(e) => {
            let _ = child.kill();
            panic!("no message from jsonvet lsp: {e}");
        }
    };
    assert_eq!(read()["result"]["serverInfo"]["name"], "jsonvet");
    let published = read();
    assert_eq!(published["method"], "textDocument/publishDiagnostics");
    let diagnostic = &published["params"]["diagnostics"][0];
    assert_eq!(diagnostic["code"], "duplicate-key");
    assert_eq!(read()["result"][0]["textEdit"]["newText"], "1");
    assert_eq!(read()["result"]["contents"]["value"], "Level");
    assert_eq!(read()["id"], 4);
    drop(input);
    assert_eq!(child.wait().expect("an exit").code(), Some(0));
    no_hang(start);
}

#[test]
fn lsp_compiles_a_kept_schema_again_when_the_user_config_changes_unwatched() {
    use serde_json::json;
    use std::io::{BufRead, BufReader, Read, Write};
    let dir = workdir(&[
        ("s.json", r#"{"type":"string","type":"object"}"#),
        (
            "user/jsonvet/jsonvet.toml",
            "rules = { duplicate-key = \"ignore\" }\n",
        ),
    ]);
    let path = dir.join("a.json").to_string_lossy().replace('\\', "/");
    let uri = format!("file:///{}", path.trim_start_matches('/'));
    let mut child = command(env!("CARGO_BIN_EXE_jsonvet"))
        .arg("lsp")
        .current_dir(&dir)
        .env("XDG_CONFIG_HOME", dir.join("user"))
        .env("APPDATA", dir.join("user"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("run jsonvet lsp");
    let mut input = child.stdin.take().expect("stdin");
    let mut output = BufReader::new(child.stdout.take().expect("stdout"));
    let mut read = || {
        let mut length = 0;
        loop {
            let mut line = String::new();
            assert_ne!(
                output.read_line(&mut line).expect("a line"),
                0,
                "server closed"
            );
            match line.trim_end().split_once(": ") {
                Some(("Content-Length", n)) => length = n.parse().expect("a length"),
                None if line.trim_end().is_empty() => break,
                _ => {}
            }
        }
        let mut body = vec![0; length];
        output.read_exact(&mut body).expect("a body");
        serde_json::from_slice::<serde_json::Value>(&body).expect("JSON")
    };
    let text = r#"{"$schema":"s.json"}"#;
    // The client cannot watch files, so no watch event says the user config changed.
    for message in [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"capabilities": {}}}),
        json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}),
        json!({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {"textDocument": {
            "uri": uri, "languageId": "json", "version": 1, "text": text,
        }}}),
    ] {
        input.write_all(&lsp_message(&message)).expect("written");
    }
    assert_eq!(read()["id"], 1);
    let opened = read();
    assert!(!opened.to_string().contains("cannot be used"), "{opened}");
    // Without the rule's override, the schema's duplicate key makes it unusable.
    fs::write(dir.join("user/jsonvet/jsonvet.toml"), "").expect("user config");
    let change = json!({"jsonrpc": "2.0", "method": "textDocument/didChange", "params": {
        "textDocument": {"uri": uri, "version": 2}, "contentChanges": [{"text": text}],
    }});
    input.write_all(&lsp_message(&change)).expect("written");
    let changed = read();
    assert!(changed.to_string().contains("cannot be used"), "{changed}");
    drop(input);
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn lsp_exits_after_exit_while_the_client_keeps_its_pipe_open() {
    use serde_json::json;
    use std::io::Write;
    let dir = workdir(&[("jsonvet.toml", "")]);
    let mut child = command(env!("CARGO_BIN_EXE_jsonvet"))
        .arg("lsp")
        .current_dir(&dir)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .expect("run jsonvet lsp");
    let mut input = child.stdin.take().expect("stdin");
    for message in [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"capabilities": {}}}),
        json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "shutdown"}),
        json!({"jsonrpc": "2.0", "method": "exit"}),
    ] {
        input.write_all(&lsp_message(&message)).expect("written");
    }
    input.flush().expect("flushed");
    // `input` stays open until the end of the test, as an editor's pipe can.
    let start = std::time::Instant::now();
    let code = loop {
        if let Some(status) = child.try_wait().expect("a status") {
            break status.code();
        }
        if start.elapsed() > std::time::Duration::from_secs(10) {
            let _ = child.kill();
            panic!("jsonvet lsp still running 10 s after exit");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert_eq!(code, Some(0));
    drop(input);
}

#[test]
fn an_inline_suppression_hides_a_rule_on_the_next_line() {
    let text = "{\n  // jsonvet-ignore duplicate-key\n  \"a\": 1, \"a\": 2,\n  \"b\": 1,\n  /* jsonvet-ignore duplicate-key, mixed-line-endings */\n\n  // a note\n  \"b\": 2,\n  // jsonvet-ignore duplicate-keys\n  \"c\": 1,\n  // jsonvet-ignore syntax\n  \"d\": 1,\n  // jsonvet-ignore duplicate-key\n  \"e\": 1,\n  //jsonvet-ignore\n  \"f\": 1\n}\n";
    let dir = workdir(&[
        (
            "jsonvet.toml",
            "per-file-rules = [{ files = \"quiet/*.jsonc\", unused-suppression = \"off\" }]\n",
        ),
        ("s.jsonc", text),
        ("quiet/s.jsonc", text),
        // JSON has no comments, so the comment is a syntax error and hides nothing.
        (
            "j.json",
            "// jsonvet-ignore duplicate-key\n{\"a\": 1, \"a\": 2}\n",
        ),
    ]);
    assert_eq!(
        jsonvet(&dir, &["s.jsonc", "quiet/s.jsonc"]),
        (
            0,
            "s.jsonc:5:36: warning[unused-suppression] `mixed-line-endings` is about the whole file: turn it off with `per-file-rules`\n\
             s.jsonc:9:21: warning[unused-suppression] unknown rule `duplicate-keys` in a suppression; did you mean `duplicate-key`?\n\
             s.jsonc:11:21: warning[unused-suppression] the `syntax` rule is always an error and cannot be suppressed\n\
             s.jsonc:13:21: warning[unused-suppression] nothing to suppress: no `duplicate-key` problem on the next line\n\
             s.jsonc:15:5: warning[unused-suppression] a suppression needs a rule, such as `jsonvet-ignore duplicate-key`\n"
                .to_owned()
        )
    );
    // The command line sets the new rule like any other.
    assert_eq!(
        jsonvet(&dir, &["--ignore", "unused-suppression", "s.jsonc"]),
        (0, String::new())
    );
    // A name whose rule is off has nothing to hide and is not reported.
    let (code, out) = jsonvet(&dir, &["--ignore", "duplicate-key", "s.jsonc"]);
    assert_eq!(code, 0);
    assert!(!out.contains("no `duplicate-key` problem"), "{out}");
    assert_eq!(
        jsonvet(&dir, &["--dialect", "json:j.json", "j.json"]),
        (
            1,
            "j.json:1:1: error[syntax] comments are not allowed in json; the jsonc dialect allows this\n"
                .to_owned()
        )
    );
}
