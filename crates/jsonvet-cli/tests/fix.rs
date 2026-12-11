//! `--fix` and `--unsafe-fixes` end to end: files rewritten in place, standard input, exit codes
//! and the ways a write can go wrong.

#![allow(
    clippy::expect_used,
    reason = "a broken test setup should fail the test loudly"
)]

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;

mod common;

use common::read;

/// A [`common::workdir`] whose plain `.json` files are checked as JSON, not the JSON5 default.
fn workdir(files: &[(&str, &str)]) -> PathBuf {
    let dir = common::workdir(files);
    fs::write(
        dir.join("jsonvet.toml"),
        "dialects = [{ dialect = \"json\", files = \"*.json\" }]\n",
    )
    .expect("write config");
    dir
}

/// Exit code, stdout and stderr.
fn run(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let out = common::jsonvet_command()
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run jsonvet");
    (
        out.status.code().expect("an exit code"),
        String::from_utf8(out.stdout).expect("UTF-8 output"),
        String::from_utf8(out.stderr).expect("UTF-8 errors"),
    )
}

fn run_stdin(dir: &Path, args: &[&str], input: &str) -> (i32, String, String) {
    let mut child = common::jsonvet_command()
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run jsonvet");
    let mut stdin = child.stdin.take().expect("a stdin pipe");
    stdin.write_all(input.as_bytes()).expect("write stdin");
    drop(stdin);
    let out = child.wait_with_output().expect("wait for jsonvet");
    (
        out.status.code().expect("an exit code"),
        String::from_utf8(out.stdout).expect("UTF-8 output"),
        String::from_utf8(out.stderr).expect("UTF-8 errors"),
    )
}

#[test]
fn fixes_in_place_and_reports_what_is_left() {
    let dir = workdir(&[("a.json", "{\n  \"a\": 1,\n  \"a\": 2,\n}\n")]);
    let (code, out, err) = run(&dir, &["--fix", "a.json"]);
    assert_eq!(read(&dir, "a.json"), "{\n  \"a\": 1,\n  \"a\": 2\n}\n");
    assert_eq!(code, 1);
    assert_eq!(
        out,
        "a.json:3:3: error[duplicate-key] duplicate key $.a (first at 2:3)\n"
    );
    assert_eq!(err, "fixed 1 problem in 1 file\n");
}

/// Two names for one file would have two workers rewrite it at once.
#[test]
fn a_file_named_twice_is_fixed_once() {
    let dir = workdir(&[("a.json", "[1, 2,]")]);
    let (code, out, err) = run(&dir, &["--fix", "a.json", "./a.json", "."]);
    assert_eq!((code, out.as_str()), (0, ""), "{err}");
    assert_eq!(err, "fixed 1 problem in 1 file\n");
    assert_eq!(read(&dir, "a.json"), "[1, 2]");
}

#[test]
fn exit_code_is_zero_when_nothing_is_left() {
    let dir = workdir(&[
        ("a.json", "\u{FEFF}[1, 2,]"),
        ("b.jsonc", "{\"a\": [1,], // c\n}\n"),
        ("c.jsonl", "[1,]\n[2]"),
        ("d.json5", "[1,]"),
    ]);
    let (code, out, err) = run(&dir, &["--fix", "a.json", "b.jsonc", "c.jsonl", "d.json5"]);
    assert_eq!((code, out.as_str()), (0, ""), "{err}");
    assert_eq!(err, "fixed 6 problems in 3 files\n");
    assert_eq!(read(&dir, "a.json"), "[1, 2]");
    assert_eq!(read(&dir, "b.jsonc"), "{\"a\": [1] // c\n}\n");
    assert_eq!(read(&dir, "c.jsonl"), "[1]\n[2]\n");
    // JSON5 allows the comma.
    assert_eq!(read(&dir, "d.json5"), "[1,]");
    assert_eq!(run(&dir, &["a.json", "b.jsonc", "c.jsonl", "d.json5"]).0, 0);
}

#[test]
fn a_clean_run_changes_nothing_and_says_nothing() {
    let dir = workdir(&[("a.json", "[1]\n")]);
    let before = fs::metadata(dir.join("a.json"))
        .and_then(|m| m.modified())
        .expect("mtime");
    assert_eq!(
        run(&dir, &["--fix", "a.json"]),
        (0, String::new(), String::new())
    );
    let after = fs::metadata(dir.join("a.json"))
        .and_then(|m| m.modified())
        .expect("mtime");
    assert_eq!(before, after);
}

#[test]
fn unsafe_fixes_drop_duplicate_keys() {
    let dir = workdir(&[("a.json", "{\"a\": 1, \"a\": 2}")]);
    let (code, out, err) = run(&dir, &["--fix", "--unsafe-fixes", "a.json"]);
    assert_eq!((code, out.as_str()), (0, ""), "{err}");
    assert_eq!(read(&dir, "a.json"), "{\"a\": 2}");
}

#[test]
fn unsafe_fixes_need_fix() {
    let dir = workdir(&[("a.json", "{\"a\": 1, \"a\": 2}")]);
    let (code, out, err) = run(&dir, &["--unsafe-fixes", "a.json"]);
    assert_eq!((code, out.as_str()), (2, ""));
    assert!(
        err.starts_with("jsonvet: --unsafe-fixes needs --fix"),
        "{err}"
    );
    assert_eq!(read(&dir, "a.json"), "{\"a\": 1, \"a\": 2}");
}

#[test]
fn a_file_with_another_syntax_error_is_left_alone() {
    let dir = workdir(&[("a.json", "[1,] x")]);
    let (code, out, err) = run(&dir, &["--fix", "a.json"]);
    assert_eq!(read(&dir, "a.json"), "[1,] x");
    assert_eq!(code, 1);
    assert!(out.starts_with("a.json:1:"), "{out}");
    assert_eq!(err, "");
}

// docs/usage.md, Standard input: pipe fixed text onward without mixing in diagnostics.
#[test]
fn documented_fix_stdin() {
    let dir = common::workdir(&[]);
    let args = ["--fix", "-"];
    let (code, out, err) = run_stdin(&dir, &args, "{\n  \"a\": 1\r\n}\n");
    assert_eq!(
        (code, out.as_str(), err.as_str()),
        (0, "{\n  \"a\": 1\n}\n", "fixed 1 problem in 1 file\n")
    );

    let (code, out, err) = run_stdin(&dir, &args, "{\n  \"a\": 1,\r\n  \"a\": 2\n}\n");
    assert_eq!(
        (code, out.as_str(), err.as_str()),
        (
            1,
            "{\n  \"a\": 1,\n  \"a\": 2\n}\n",
            "-:3:3: error[duplicate-key] duplicate key $.a (first at 2:3)\nfixed 1 problem in 1 file\n"
        )
    );
}

#[test]
fn standard_input_is_fixed_to_standard_output() {
    let dir = workdir(&[]);
    let (code, out, err) = run_stdin(&dir, &["--fix", "--stdin-filename", "x.json"], "[1,]\n");
    assert_eq!((code, out.as_str()), (0, "[1]\n"), "{err}");
    assert_eq!(err, "fixed 1 problem in 1 file\n");

    // Problems left go to standard error, so standard output stays the document.
    let input = "{\"a\": 1, \"a\": 2,}\n";
    let (code, out, err) = run_stdin(&dir, &["--fix", "-", "--stdin-filename", "x.json"], input);
    assert_eq!(code, 1);
    assert_eq!(out, "{\"a\": 1, \"a\": 2}\n");
    assert!(err.contains("x.json:1:"), "{err}");

    // Nothing to fix: the text comes back as it was.
    let (code, out, _) = run_stdin(&dir, &["--fix", "--stdin-filename", "x.json"], "[ 1 ]");
    assert_eq!((code, out.as_str()), (0, "[ 1 ]"));
    // A syntax error: unchanged too, with the problem on standard error.
    let (code, out, err) = run_stdin(&dir, &["--fix", "--stdin-filename", "x.json"], "[1,] x");
    assert_eq!((code, out.as_str()), (1, "[1,] x"));
    assert!(err.contains("error[syntax]"), "{err}");
}

#[test]
fn json_output_stays_a_document() {
    let dir = workdir(&[("a.json", "[1,]")]);
    let (code, out, err) = run(&dir, &["--fix", "--format", "json", "a.json"]);
    assert_eq!(code, 0);
    serde_json::from_str::<serde_json::Value>(&out).expect("JSON output");
    // Standard error is free, so the count still goes there.
    assert_eq!(err, "fixed 1 problem in 1 file\n");
    assert_eq!(read(&dir, "a.json"), "[1]");
}

#[test]
fn json_output_of_standard_input_stays_a_document() {
    // The fixed text takes standard output, so the report is all of standard error.
    let dir = workdir(&[]);
    for format in ["json", "sarif"] {
        let args = ["--fix", "--format", format, "--stdin-filename", "x.json"];
        let (code, out, err) = run_stdin(&dir, &args, "[1,]\n");
        assert_eq!((code, out.as_str()), (0, "[1]\n"), "{err}");
        serde_json::from_str::<serde_json::Value>(&err).expect("JSON on standard error");
    }
}

/// A file the user may not write is refused: one no one may write (0444), and one only its
/// group and others may write (0464), which the rename would otherwise replace.
#[cfg(unix)]
#[test]
fn a_file_the_user_cannot_write_is_left_alone_and_fails_the_run() {
    use std::os::unix::fs::PermissionsExt as _;
    for mode in [0o444, 0o464] {
        let dir = workdir(&[("a.json", "[1,]"), ("b.json", "[2,]")]);
        let path = dir.join("a.json");
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).expect("chmod");
        // Root may write any file, so only 0444 stops it.
        if mode != 0o444 && fs::OpenOptions::new().write(true).open(&path).is_ok() {
            continue;
        }
        let (code, out, _) = run(&dir, &["--fix", "a.json", "b.json"]);
        assert_eq!(code, 1, "{mode:o}");
        assert!(
            out.starts_with("a.json: error: the file is read-only"),
            "{mode:o}: {out}"
        );
        assert_eq!(read(&dir, "a.json"), "[1,]", "{mode:o}");
        // The other file is still fixed.
        assert_eq!(read(&dir, "b.json"), "[2]", "{mode:o}");
    }
}

/// A bad config anywhere stops the run before any file is fixed, whether the files are named
/// one by one or found in a folder.
#[test]
fn a_bad_config_anywhere_leaves_every_file_alone() {
    for args in [&["--fix", "b/x.json", "a/x.json"][..], &["--fix", "."]] {
        let dir = workdir(&[
            ("a/jsonvet.toml", "bogus-key = 1\n"),
            ("a/x.json", "[1,]"),
            ("b/x.json", "[2,]"),
        ]);
        let (code, out, err) = run(&dir, args);
        assert_eq!((code, out.as_str()), (2, ""), "{args:?}: {err}");
        assert!(err.contains("unknown key `bogus-key`"), "{args:?}: {err}");
        assert_eq!(read(&dir, "b/x.json"), "[2,]", "{args:?}");
    }
}

#[cfg(unix)]
#[test]
fn a_write_keeps_the_mode_leaves_no_temp_file_and_follows_a_symlink() {
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    let dir = workdir(&[("a.json", "[1,]"), ("real.json", "[2,]")]);
    fs::set_permissions(dir.join("a.json"), fs::Permissions::from_mode(0o640)).expect("chmod");
    symlink("real.json", dir.join("link.json")).expect("symlink");
    assert_eq!(run(&dir, &["--fix", "a.json", "link.json"]).0, 0);
    let mode = fs::metadata(dir.join("a.json"))
        .expect("metadata")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o640);
    assert_eq!(read(&dir, "real.json"), "[2]");
    assert!(
        fs::symlink_metadata(dir.join("link.json"))
            .expect("link")
            .is_symlink()
    );
    let mut names: Vec<String> = fs::read_dir(&dir)
        .expect("list")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [".git", "a.json", "jsonvet.toml", "link.json", "real.json"]
    );
}

/// A file another process left under the name the temp file would take is not ours to touch.
#[cfg(unix)]
#[test]
fn a_temp_name_taken_by_another_file_is_left_alone() {
    let dir = workdir(&[("c.json", "[1,]")]);
    // The shell's pid is the child's after `exec`, and the first name it tries ends in `-0`.
    let out = std::process::Command::new("sh")
        .args([
            "-c",
            "echo keep > .c.json.jsonvet-$$-0; exec \"$0\" --fix c.json",
            env!("CARGO_BIN_EXE_jsonvet"),
        ])
        .current_dir(&dir)
        .output()
        .expect("run jsonvet");
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(read(&dir, "c.json"), "[1]");
    let decoys: Vec<_> = fs::read_dir(&dir)
        .expect("list")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".c.json.jsonvet-"))
        .collect();
    assert_eq!(decoys.len(), 1, "{decoys:?}");
    assert_eq!(read(&dir, &decoys[0]), "keep\n");
}

/// When `--fix` changes nothing, the problems it leaves are those a plain run prints, in every
/// output format: a clean file, one with a duplicate key, and one a trailing comma and a later
/// syntax error share, where the fix scan and the check read different problems.
#[test]
fn a_run_that_fixes_nothing_prints_what_a_run_without_fix_prints() {
    let dir = workdir(&[
        ("clean.json", "{\"a\": [1, 2]}\n"),
        ("dup.json", "{\"a\": 1,\n \"a\": 2}\n"),
        ("late.json", "[1,] x\n"),
        ("jsonc.jsonc", "{\"a\": 1} // c"),
        ("lines.jsonl", "{\"a\": 1}\n{\"a\": 2}\n"),
        ("odd.json", "\u{FEFF}[01]\n"),
    ]);
    let files = [
        "clean.json",
        "dup.json",
        "late.json",
        "jsonc.jsonc",
        "lines.jsonl",
        "odd.json",
    ];
    for (format, github) in [
        ("text", false),
        ("json", false),
        ("sarif", false),
        ("text", true),
    ] {
        let go = |fix: bool| {
            let mut command = common::jsonvet_command();
            command.arg(format!("--format={format}")).args(files);
            if fix {
                command.arg("--fix");
            }
            if github {
                command.env("GITHUB_ACTIONS", "true");
            }
            let out = command.current_dir(&dir).output().expect("run jsonvet");
            (out.status.code(), out.stdout)
        };
        let plain = go(false);
        let fixed = go(true);
        assert_eq!(fixed, plain, "{format} github={github}");
    }
    assert_eq!(read(&dir, "late.json"), "[1,] x\n");
}

/// A stderr that cannot be written (`/dev/full`) ends the run with exit 2, not an abort, and the
/// fixed text still reaches standard output.
#[cfg(target_os = "linux")] // macOS has no /dev/full
#[test]
fn a_stderr_that_cannot_be_written_exits_2_with_the_fixed_text() {
    let dir = workdir(&[]);
    for (args, input, start) in [
        (&["--fix", "-"][..], "{\"a\":1,\n\"a\":2,}", "{\"a\":1,"),
        (
            &["--fix", "--format", "json", "-"][..],
            "{\"a\":1,\n\"a\":2,}",
            "{\"a\":1,",
        ),
        (&["fmt", "-"][..], "[1,", ""),
    ] {
        let full = std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .expect("open /dev/full");
        let mut child = common::jsonvet_command()
            .args(args)
            .current_dir(&dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(full))
            .spawn()
            .expect("run jsonvet");
        let mut stdin = child.stdin.take().expect("a stdin pipe");
        stdin.write_all(input.as_bytes()).expect("write stdin");
        drop(stdin);
        let out = child.wait_with_output().expect("wait");
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let text = String::from_utf8(out.stdout).expect("UTF-8 output");
        assert!(text.starts_with(start), "{args:?}: {text}");
    }
    let _ = fs::remove_dir_all(&dir);
}

/// What `--diff` previews: a clean file, one with only problems no fix removes, a safe fix, an
/// unsafe one, a suppressed duplicate, a syntax error that only recovery reads past, a byte order
/// mark and mixed line endings.
#[cfg(unix)]
const PREVIEWED: &[(&str, &str)] = &[
    ("clean.json", "{\"a\": 1}\n"),
    ("unfixable.json", "{\"a\": 1, \"a\": 2, \"n\": 01}\n"),
    ("a comma.json", "[\n  1,\n  2,\n]\n"),
    ("dup.json", "{\"a\": 1, \"b\": 2, \"a\": 3}\n"),
    (
        "suppressed.jsonc",
        "{\n  \"a\": 1,\n  // jsonvet-ignore duplicate-key\n  \"a\": 2,\n  \"b\": 3,\n  \"b\": 4\n}\n",
    ),
    ("recovery.json", "[1,, 2,]\n"),
    ("bom.json", "\u{feff}[1]\n"),
    ("crlf.json", "[\r\n  1,\n  2\r\n]"),
];

/// Applying the diff gives the bytes `--fix` writes, file for file, and the preview writes
/// nothing itself.
#[cfg(unix)]
#[test]
fn diff_applies_to_the_bytes_fix_writes() {
    for unsafe_fixes in [false, true] {
        let flags: &[&str] = if unsafe_fixes {
            &["--unsafe-fixes"]
        } else {
            &[]
        };
        let previewed = workdir(PREVIEWED);
        let before = common::tree(&previewed);
        let (code, diff, err) = run(&previewed, &[&["--diff", "."], flags].concat());
        assert_eq!(common::tree(&previewed), before, "--diff wrote");
        assert_eq!(code, 1, "{err}");
        for quiet in ["clean.json", "unfixable.json", "recovery.json"] {
            assert!(!diff.contains(quiet), "{quiet}: {diff}");
        }
        let fixed = workdir(PREVIEWED);
        run(&fixed, &[&["--fix", "."], flags].concat());
        common::patch(&previewed, &diff);
        assert_eq!(common::tree(&previewed), common::tree(&fixed), "{diff}");
        let (problems, files) = if unsafe_fixes { (5, 5) } else { (3, 3) };
        assert!(
            err.ends_with(&format!("would fix {problems} problems in {files} files\n")),
            "{err}"
        );
        assert!(
            err.contains("./bom.json: the diff removes a byte order mark")
                && err.contains("./crlf.json: the diff changes line endings"),
            "{err}"
        );
        // The suppressed copy of `a` stays; `b`'s earlier copy goes only with --unsafe-fixes.
        assert_eq!(diff.contains("-  \"b\": 3,"), unsafe_fixes, "{diff}");
        assert!(!diff.contains("-  \"a\": 1,"), "{diff}");
    }
}

#[test]
fn diff_shows_a_change_with_file_headers_and_context() {
    let dir = workdir(&[("a.json", "[\n  1,\n  2,\n]\n")]);
    assert_eq!(
        run(&dir, &["--diff", "a.json"]),
        (
            1,
            "--- a.json\t\n+++ a.json\t\n@@ -1,4 +1,4 @@\n [\n   1,\n-  2,\n+  2\n ]\n".to_owned(),
            "would fix 1 problem in 1 file\n".to_owned()
        )
    );
}

#[test]
fn diff_of_nothing_to_fix_prints_nothing_and_exits_0() {
    let dir = workdir(&[("a.json", "[1]\n"), ("b.json", "{\"a\": 1, \"a\": 2}\n")]);
    assert_eq!(
        run(&dir, &["--diff", "a.json", "b.json"]),
        (0, String::new(), String::new())
    );
}

#[test]
fn diff_of_an_unreadable_file_says_why_and_exits_1() {
    let dir = workdir(&[("a.json", "[1]\n")]);
    let (code, out, err) = run(&dir, &["--diff", "a.json", "missing.json"]);
    assert_eq!((code, out.as_str()), (1, ""));
    assert!(err.starts_with("missing.json: "), "{err}");
    assert_eq!(err.lines().count(), 1, "{err}");
}

/// With `-`, the diff takes the place of the fixed text, and applies to the file it came from.
#[cfg(unix)]
#[test]
fn diff_of_standard_input_replaces_the_fixed_text() {
    let input = "{\"a\": 1, \"a\": 2,}";
    let dir = workdir(&[("x.json", input)]);
    let args = ["--unsafe-fixes", "-", "--stdin-filename", "x.json"];
    let (code, fixed, _) = run_stdin(&dir, &[&["--fix"], &args[..]].concat(), input);
    assert_eq!(code, 0);
    let (code, diff, err) = run_stdin(&dir, &[&["--diff"], &args[..]].concat(), input);
    assert_eq!(code, 1, "{err}");
    assert!(diff.starts_with("--- x.json\t\n+++ x.json\t\n"), "{diff}");
    common::patch(&dir, &diff);
    assert_eq!(read(&dir, "x.json"), fixed);
}

#[test]
fn diff_with_a_report_format_max_warnings_or_inspect_is_a_usage_error() {
    let dir = workdir(&[("a.json", "[1,]")]);
    for extra in [
        &["--format", "sarif"][..],
        &["--format", "jsonl"],
        &["--max-warnings", "0"],
        &["--inspect", "a.json"],
    ] {
        let (code, _, err) = run(&dir, &[&["--diff", "a.json"], extra].concat());
        assert_eq!(code, 2, "{extra:?}: {err}");
    }
    assert_eq!(read(&dir, "a.json"), "[1,]");
    // `--format text` is the default, and fine.
    assert_eq!(run(&dir, &["--diff", "--format", "text", "a.json"]).0, 1);
}
