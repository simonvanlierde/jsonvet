//! `jsonvet fmt` end to end: in-place writes, `--check`, standard input, files that do not
//! parse, and where the layout settings come from.

#![allow(
    clippy::expect_used,
    reason = "a broken test setup should fail the test loudly"
)]

use std::fs;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};

mod common;

use common::{read, workdir};

/// Run jsonvet in `dir` with `input` on standard input: exit code, stdout, stderr.
fn run(dir: &Path, args: &[&str], input: &str) -> (i32, String, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_jsonvet"));
    // Settings from the machine running the tests must not apply. The user config lives in
    // `dir/.config` on every OS: through HOME elsewhere, through APPDATA on Windows.
    common::clean_env(&mut command);
    command
        .env_remove("XDG_CONFIG_HOME")
        .env("HOME", dir)
        .env("APPDATA", dir.join(".config"));
    let mut child = command
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run jsonvet");
    let mut stdin = child.stdin.take().expect("a stdin pipe");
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

const UGLY: &str = "{\"a\":[1,2], // c\n\"b\":{\"c\":null}}";
const PRETTY: &str = "{\n  \"a\": [1, 2], // c\n  \"b\": { \"c\": null }\n}\n";

#[test]
fn per_file_format_folds_matching_fields_in_order_relative_to_the_config() {
    let dir = workdir(&[(
        "project/jsonvet.toml",
        "per-file-format = [\n\
           { files = \"*.json5\", indent = 4, width = 1, normalize-json5 = true, bracket-spacing = false },\n\
           { files = \"wide.json5\", width = 100, normalize-json5 = false, bracket-spacing = true },\n\
           { files = \"compact.json5\", width = 100 },\n\
         ]\n\
         [format]\nindent = 2\nwidth = 80\n",
    )]);
    let input = "{'a':1,'b':2}";
    for (name, expected) in [
        ("project/a.json5", "{\n    a: 1,\n    b: 2,\n}\n"),
        ("project/wide.json5", "{ 'a': 1, 'b': 2 }\n"),
        ("project/compact.json5", "{a: 1, b: 2}\n"),
        ("project/plain.json", "{ 'a': 1, 'b': 2 }\n"),
        ("outside.json5", "{ 'a': 1, 'b': 2 }\n"),
    ] {
        assert_eq!(
            run(
                &dir,
                &[
                    "fmt",
                    "--config",
                    "project/jsonvet.toml",
                    "--stdin-filename",
                    name,
                    "-"
                ],
                input
            ),
            (0, expected.to_owned(), String::new()),
            "{name}"
        );
    }
    assert_eq!(
        run(
            &dir,
            &[
                "fmt",
                "--no-config",
                "--stdin-filename",
                "project/a.json5",
                "-"
            ],
            input
        ),
        (0, "{ 'a': 1, 'b': 2 }\n".to_owned(), String::new())
    );
}

#[test]
fn per_file_format_in_pyproject_applies_to_file_writes_and_check() {
    let dir = workdir(&[
        (
            "pyproject.toml",
            "[tool.jsonvet]\nper-file-format = [{ files = \"sub/*.json\", indent = \"tab\", width = 1 }]\n",
        ),
        ("sub/a.json", "{\"a\":1}"),
    ]);
    assert_eq!(
        run(&dir, &["fmt", "sub/a.json"], ""),
        (0, String::new(), String::new())
    );
    assert_eq!(read(&dir, "sub/a.json"), "{\n\t\"a\": 1\n}\n");
    assert_eq!(run(&dir, &["fmt", "--check", "sub/a.json"], "").0, 0);
}

#[test]
fn user_per_file_format_globs_use_the_working_directory_and_yield_to_editorconfig() {
    let dir = workdir(&[(
        ".config/jsonvet/jsonvet.toml",
        "per-file-format = [{ files = \"sub/*.json\", indent = 4, width = 1, bracket-spacing = false }]\n",
    )]);
    let args = ["fmt", "--stdin-filename", "sub/a.json", "-"];
    assert_eq!(run(&dir, &args, "{\"a\":1}").1, "{\n    \"a\": 1\n}\n");
    fs::write(
        dir.join(".editorconfig"),
        "root = true\n[*]\nindent_style = space\nindent_size = 3\n",
    )
    .expect("write editorconfig");
    assert_eq!(run(&dir, &args, "{\"a\":1}").1, "{\n   \"a\": 1\n}\n");
}

#[test]
fn fmt_rewrites_files_in_place_and_leaves_no_temporary_file() {
    let dir = workdir(&[
        ("a.json", UGLY),
        ("sub/b.jsonc", UGLY),
        ("done.json", PRETTY),
    ]);
    assert_eq!(
        run(&dir, &["fmt", "a.json", "sub", "done.json"], ""),
        (0, String::new(), String::new())
    );
    assert_eq!(read(&dir, "a.json"), PRETTY);
    assert_eq!(read(&dir, "sub/b.jsonc"), PRETTY);
    let mut names: Vec<String> = fs::read_dir(&dir)
        .expect("a listing")
        .chain(fs::read_dir(dir.join("sub")).expect("a listing"))
        .map(|e| {
            e.expect("an entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    assert_eq!(names, [".git", "a.json", "b.jsonc", "done.json", "sub"]);
    // A second run changes nothing.
    assert_eq!(run(&dir, &["fmt", "--check", "."], "").0, 0);
}

// docs/format.md: list files that need formatting without rewriting them.
#[test]
fn documented_fmt_check() {
    let dir = workdir(&[
        ("a.json", UGLY),
        ("done.json", PRETTY),
        ("b.jsonc", "[1,2]"),
    ]);
    let (code, out, err) = run(
        &dir,
        &["fmt", "--check", "a.json", "done.json", "b.jsonc"],
        "",
    );
    assert_eq!(
        (code, out.as_str(), err.as_str()),
        (1, "a.json\nb.jsonc\n", "")
    );
    assert_eq!(
        run(&dir, &["fmt", "--check", "done.json"], ""),
        (0, String::new(), String::new())
    );
    // A directory stands for the files under it.
    let (code, out, err) = run(&dir, &["fmt", "--check", "."], "");
    let out = out.replace(std::path::MAIN_SEPARATOR, "/");
    assert_eq!(
        (code, out.as_str(), err.as_str()),
        (1, "./a.json\n./b.jsonc\n", "")
    );
    assert_eq!(read(&dir, "a.json"), UGLY);
    assert_eq!(read(&dir, "b.jsonc"), "[1,2]");
    assert_eq!(read(&dir, "done.json"), PRETTY);
}

#[test]
fn standard_input_goes_to_standard_output() {
    let dir = workdir(&[("jsonvet.toml", "[format]\nindent = 4\n")]);
    let (code, out, err) = run(&dir, &["fmt", "-"], UGLY);
    assert_eq!((code, err.as_str()), (0, ""));
    assert_eq!(out, PRETTY.replace("  ", "    "));
    // The name picks the dialect: strict JSON refuses the comment.
    let (code, out, err) = run(&dir, &["fmt", "--dialect", "json", "-"], UGLY);
    assert_eq!((code, out.as_str()), (1, ""));
    assert!(err.starts_with("-:1:"), "{err}");
    let (code, out, _) = run(
        &dir,
        &["fmt", "--stdin-filename", "x.jsonl"],
        "{\"a\":1}\n[2]",
    );
    assert_eq!((code, out.as_str()), (0, "{\"a\": 1}\n[2]\n"));
    // With --check nothing is printed but the name, and the exit code says it would change.
    assert_eq!(
        run(
            &dir,
            &["fmt", "--check", "--stdin-filename", "x.json"],
            UGLY
        )
        .1,
        "x.json\n"
    );
    assert_eq!(
        run(
            &dir,
            &["fmt", "--check", "--stdin-filename", "x.json"],
            &PRETTY.replace("  ", "    ")
        )
        .0,
        0
    );
}

#[test]
fn a_file_that_does_not_parse_is_left_alone_and_reported() {
    let dir = workdir(&[
        ("bad.json", "{\"a\": }"),
        ("good.json", UGLY),
        ("empty.json", ""),
    ]);
    let (code, out, err) = run(
        &dir,
        &["fmt", "bad.json", "good.json", "empty.json", "gone.json"],
        "",
    );
    assert_eq!((code, out.as_str()), (1, ""));
    assert!(err.starts_with("bad.json:1:7: "), "{err}");
    assert!(err.contains("empty.json:1:1: "), "{err}");
    assert!(err.contains("gone.json: no such file"), "{err}");
    assert_eq!(read(&dir, "bad.json"), "{\"a\": }");
    assert_eq!(read(&dir, "empty.json"), "");
    assert_eq!(
        read(&dir, "good.json"),
        PRETTY,
        "the others are still formatted"
    );
}

#[test]
fn a_file_named_fmt_needs_a_path() {
    let dir = workdir(&[("fmt", UGLY)]);
    // `fmt` alone is the subcommand with no files.
    assert_eq!(run(&dir, &["fmt"], ""), (0, String::new(), String::new()));
    assert_eq!(read(&dir, "fmt"), UGLY);
    // `./fmt` is a file, checked as always (it is not a name jsonvet checks by default, so it is
    // named, and gets the default dialect).
    assert_eq!(run(&dir, &["./fmt"], ""), (0, String::new(), String::new()));
    assert_eq!(run(&dir, &["fmt", "./fmt"], "").0, 0);
    assert_eq!(read(&dir, "fmt"), PRETTY);
}

#[test]
fn layout_comes_from_defaults_then_editorconfig_then_jsonvet_toml() {
    let long = "[\"aaaaaaaaaa\", \"bbbbbbbbbb\", \"cccccccccc\"]";
    let nested = format!("{{\"k\": {long}}}");
    let flat = format!("{{ \"k\": {long} }}\n");
    let format = |dir: &Path, name: &str| {
        let (code, out, err) = run(dir, &["fmt", "--stdin-filename", name], &nested);
        assert_eq!((code, err.as_str()), (0, ""), "{name}");
        out
    };
    let dir = workdir(&[]);
    // Defaults: two spaces, 80 columns.
    assert_eq!(format(&dir, "a.json"), flat);

    let dir = workdir(&[(
        ".editorconfig",
        "root = true\n[*]\nindent_size = 4\nmax_line_length = 30\n[*.md]\nindent_size = 8\n",
    )]);
    let expected = "{\n    \"k\": [\n        \"aaaaaaaaaa\",\n        \"bbbbbbbbbb\",\n        \"cccccccccc\"\n    ]\n}\n";
    assert_eq!(format(&dir, "a.json"), expected);

    // Tabs, from the editorconfig style keys.
    let dir = workdir(&[(
        ".editorconfig",
        "[*.{json,jsonc}]\nindent_style = tab\nmax_line_length = 30\n",
    )]);
    assert_eq!(format(&dir, "a.json"), expected.replace("    ", "\t"));
    assert_eq!(format(&dir, "a.json5"), flat, "no section matches .json5");

    // jsonvet.toml wins over .editorconfig where it sets a key, and only there.
    let dir = workdir(&[
        (
            ".editorconfig",
            "[*]\nindent_size = 4\nmax_line_length = 30\n",
        ),
        ("jsonvet.toml", "[format]\nindent = 1\n"),
    ]);
    assert_eq!(format(&dir, "a.json"), expected.replace("    ", " "));
    let dir = workdir(&[
        (
            ".editorconfig",
            "[*]\nindent_size = 4\nmax_line_length = 30\n",
        ),
        ("jsonvet.toml", "[format]\nwidth = 100\n"),
    ]);
    assert_eq!(format(&dir, "a.json"), flat);

    // The nearest of each kind wins: a nearer .editorconfig overrides a farther one, and the
    // nearest jsonvet.toml replaces the farther one whole.
    let dir = workdir(&[
        (
            ".editorconfig",
            "[*]\nindent_size = 8\nmax_line_length = 30\n",
        ),
        ("sub/.editorconfig", "[*]\nindent_size = 4\n"),
        ("jsonvet.toml", "[format]\nwidth = 100\n"),
        ("sub/deep/jsonvet.toml", "[format]\nindent = 2\n"),
    ]);
    assert_eq!(format(&dir, "sub/a.json"), flat, "the root jsonvet.toml");
    assert_eq!(
        format(&dir, "sub/deep/a.json"),
        expected.replace("    ", "  "),
        "the deep jsonvet.toml replaces the root one, so the width is the editorconfig's"
    );
    let dir = workdir(&[
        (
            ".editorconfig",
            "[*]\nindent_size = 8\nmax_line_length = 30\n",
        ),
        ("sub/.editorconfig", "[*]\nindent_size = 4\n"),
    ]);
    assert_eq!(
        format(&dir, "sub/a.json"),
        expected,
        "sub/.editorconfig over the root one"
    );
    assert_eq!(format(&dir, "a.json"), expected.replace("    ", "        "));

    // root = true stops the search.
    let dir = workdir(&[
        (
            ".editorconfig",
            "[*]\nindent_size = 8\nmax_line_length = 30\n",
        ),
        ("sub/.editorconfig", "root = true\n[*]\nindent_size = 4\n"),
    ]);
    assert_eq!(format(&dir, "sub/a.json"), flat);
}

#[test]
fn normalize_json5_comes_from_the_format_table() {
    let text = "{'a': 'x', b: [1,],}";
    let dir = workdir(&[("jsonvet.toml", "[format]\nnormalize-json5 = true\n")]);
    let (_, out, _) = run(&dir, &["fmt", "--stdin-filename", "a.json5"], text);
    assert_eq!(out, "{ a: \"x\", b: [1] }\n");
    let dir = workdir(&[(
        "pyproject.toml",
        "[tool.jsonvet.format]\nnormalize-json5 = true\n",
    )]);
    let (_, out, _) = run(&dir, &["fmt", "--stdin-filename", "a.json5"], text);
    assert_eq!(out, "{ a: \"x\", b: [1] }\n");
    // Off by default: written as it was, apart from layout.
    let dir = workdir(&[]);
    let (_, out, _) = run(&dir, &["fmt", "--stdin-filename", "a.json5"], text);
    assert_eq!(out, "{ 'a': 'x', b: [1] }\n");
}

#[test]
fn a_bad_format_table_is_a_usage_error() {
    for (toml, message) in [
        (
            "per-file-format = 1",
            "`per-file-format` must be an array of tables",
        ),
        (
            "per-file-format = [1]",
            "each `per-file-format` entry must be a table",
        ),
        (
            "per-file-format = [{ indent = 4 }]",
            "each `per-file-format` entry needs a `files` string",
        ),
        (
            "per-file-format = [{ files = 1 }]",
            "each `per-file-format` entry needs a `files` string",
        ),
        (
            "per-file-format = [{ files = \"*.json\", widht = 80 }]",
            "unknown key `widht` (did you mean `width`?)",
        ),
        (
            "per-file-format = [{ files = \"*.json\", fill-number = true }]",
            "unknown key `fill-number` (did you mean `fill-numbers`?)",
        ),
        (
            "per-file-format = [{ files = \"*.json\", width = 0 }]",
            "`format.width` must be a whole number of 1 or more",
        ),
        (
            "per-file-format = [{ files = \"*.json\", indent = -1 }]",
            "`format.indent` must be",
        ),
        (
            "per-file-format = [{ files = \"*.json\", normalize-json5 = 1 }]",
            "`format.normalize-json5` must be true or false",
        ),
        (
            "per-file-format = [{ files = \"*.json\", bracket-spacing = 1 }]",
            "`format.bracket-spacing` must be true or false",
        ),
        (
            "per-file-format = [{ files = \"*.json\", fill-numbers = \"yes\" }]",
            "`format.fill-numbers` must be true or false",
        ),
        (
            "[format]\nwidth = 0\n",
            "`format.width` must be a whole number of 1 or more",
        ),
        ("[format]\nindent = \"spaces\"\n", "`format.indent` must be"),
        ("[format]\nindent = 17\n", "`format.indent` must be"),
        (
            "[format]\nnormalize-json5 = 1\n",
            "`format.normalize-json5` must be true or false",
        ),
        (
            "[format]\nwidht = 80\n",
            "unknown key `widht` (did you mean `width`?) in `format`",
        ),
        (
            "per-file-format = [{ files = \"*.json\", sort-keys = \"yes\" }]",
            "`format.sort-keys` must be true or false",
        ),
        (
            "[format]\nsort-key = true\n",
            "unknown key `sort-key` (did you mean `sort-keys`?) in `format`",
        ),
        (
            "[format]\nfill-number = true\n",
            "unknown key `fill-number` (did you mean `fill-numbers`?) in `format`",
        ),
        ("format = 1\n", "`format` must be a table"),
    ] {
        let dir = workdir(&[("jsonvet.toml", toml), ("a.json", "[1]")]);
        let (code, out, err) = run(&dir, &["fmt", "a.json"], "");
        assert_eq!((code, out.as_str()), (2, ""), "{toml}");
        assert!(err.contains(message), "{toml}: {err}");
        assert_eq!(read(&dir, "a.json"), "[1]");
    }
}

#[test]
fn the_option_check_belongs_to_fmt() {
    let dir = workdir(&[("a.json", "[1]")]);
    let (code, _, err) = run(&dir, &["--check", "a.json"], "");
    assert_eq!(code, 2);
    assert!(err.contains("unknown option `--check`"), "{err}");
}

#[test]
fn the_deepest_allowed_nesting_formats_without_overflowing_the_stack() {
    let dir = workdir(&[("jsonvet.toml", "[format]\nindent = 0\n")]);
    let depth = 9_000;
    let text = format!("{}1{}", "[".repeat(depth), "]".repeat(depth));
    let (code, out, err) = run(&dir, &["fmt", "--stdin-filename", "deep.json"], &text);
    assert_eq!((code, err.as_str()), (0, ""));
    // The innermost 39 levels fit in 80 columns, so they share a line.
    assert_eq!(out.lines().count(), 2 * (depth - 39) + 1);
}

/// A file the user may not write is refused: one no one may write (0444), and one only its
/// group and others may write (0464), which the rename would otherwise replace.
#[cfg(unix)]
#[test]
fn a_file_the_user_cannot_write_is_refused_and_left_alone() {
    use std::os::unix::fs::PermissionsExt;
    for mode in [0o444, 0o464] {
        let dir = workdir(&[("a.json", UGLY)]);
        let path = dir.join("a.json");
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).expect("chmod");
        // Root may write any file, so only 0444 stops it.
        if mode != 0o444 && fs::OpenOptions::new().write(true).open(&path).is_ok() {
            continue;
        }
        let (code, out, err) = run(&dir, &["fmt", "a.json"], "");
        assert_eq!((code, out.as_str()), (1, ""), "{mode:o}");
        assert!(
            err.contains("a.json: the file is read-only"),
            "{mode:o}: {err}"
        );
        assert_eq!(read(&dir, "a.json"), UGLY, "{mode:o}");
        // --check writes nothing, so it still works.
        assert_eq!(
            run(&dir, &["fmt", "--check", "a.json"], "").0,
            1,
            "{mode:o}"
        );
    }
}

/// A bad config anywhere stops the run before any file is written, whether the files are named
/// one by one or found in a folder.
#[test]
fn a_bad_config_anywhere_leaves_every_file_alone() {
    for args in [&["fmt", "b/x.json", "a/x.json"][..], &["fmt", "."]] {
        let dir = workdir(&[
            ("a/jsonvet.toml", "bogus-key = 1\n"),
            ("a/x.json", UGLY),
            ("b/x.json", UGLY),
        ]);
        let (code, out, err) = run(&dir, args, "");
        assert_eq!((code, out.as_str()), (2, ""), "{args:?}: {err}");
        assert!(err.contains("unknown key `bogus-key`"), "{args:?}: {err}");
        assert_eq!(read(&dir, "b/x.json"), UGLY, "{args:?}");
    }
}

#[test]
fn the_user_config_is_below_editorconfig_and_the_project_config_is_above_it() {
    let nested = "{\"k\": [\"aaaaaaaaaa\", \"bbbbbbbbbb\", \"cccccccccc\"]}";
    let user = ".config/jsonvet/jsonvet.toml";
    let eight = "{\n        \"k\": [\n                \"aaaaaaaaaa\",\n                \"bbbbbbbbbb\",\n                \"cccccccccc\"\n        ]\n}\n";
    let four = eight.replace("        ", "    ");
    let editorconfig = ".editorconfig";
    // The user's config alone applies.
    let dir = workdir(&[(user, "[format]\nindent = 8\nwidth = 30\n")]);
    let (_, out, _) = run(&dir, &["fmt", "--stdin-filename", "a.json"], nested);
    assert_eq!(out, eight);
    // The repository's .editorconfig beats it, key by key: the width stays the user's.
    let dir = workdir(&[
        (user, "[format]\nindent = 8\nwidth = 30\n"),
        (editorconfig, "[*]\nindent_size = 4\n"),
    ]);
    let (_, out, _) = run(&dir, &["fmt", "--stdin-filename", "a.json"], nested);
    assert_eq!(out, four);
    // A project jsonvet.toml beats the .editorconfig; the user's config is not read at all.
    let dir = workdir(&[
        (user, "[format]\nindent = 8\nwidth = 30\n"),
        (editorconfig, "[*]\nindent_size = 4\nmax_line_length = 30\n"),
        ("jsonvet.toml", "[format]\nindent = 2\n"),
    ]);
    let (_, out, _) = run(&dir, &["fmt", "--stdin-filename", "a.json"], nested);
    assert_eq!(out, four.replace("    ", "  "));
}

#[test]
fn a_lone_cr_line_ending_is_kept() {
    let dir = workdir(&[]);
    let (code, out, _) = run(
        &dir,
        &["fmt", "--stdin-filename", "a.jsonc"],
        "{\r// c\r\"a\": 1\r}\r",
    );
    assert_eq!(code, 0);
    assert_eq!(out, "{\r  // c\r  \"a\": 1\r}\r");
}

#[test]
fn options_for_checking_are_a_usage_error_under_fmt() {
    let dir = workdir(&[("a.json", "[1]")]);
    for option in [
        "--format=json",
        "--max-warnings=1",
        "--schema=s.json",
        "--color=never",
        "--error=syntax",
        "--warn=syntax",
        "--ignore=syntax",
        "--fix",
        "--unsafe-fixes",
    ] {
        let (code, out, err) = run(&dir, &["fmt", option, "a.json"], "");
        assert_eq!((code, out.as_str()), (2, ""), "{option}");
        assert!(
            err.contains("does not apply to `jsonvet fmt`"),
            "{option}: {err}"
        );
    }
}

#[test]
fn fmt_with_no_paths_does_what_a_bare_jsonvet_does() {
    let dir = workdir(&[("bad.json", "{")]);
    assert_eq!(run(&dir, &["fmt"], ""), run(&dir, &[], ""));
    assert_eq!(run(&dir, &["fmt", "--check"], ""), run(&dir, &[], ""));
}

#[test]
fn objects_are_padded_with_spaces_unless_bracket_spacing_is_off() {
    let text = "{\"a\":1,\"b\":{\"c\":[1,{\"d\":2}],\"e\":{}}}";
    let dir = workdir(&[]);
    let (_, out, _) = run(&dir, &["fmt", "--stdin-filename", "a.json"], text);
    assert_eq!(
        out,
        "{ \"a\": 1, \"b\": { \"c\": [1, { \"d\": 2 }], \"e\": {} } }\n"
    );
    let (_, out, _) = run(&dir, &["fmt", "--stdin-filename", "a.jsonl"], text);
    assert_eq!(
        out,
        "{\"a\": 1, \"b\": {\"c\": [1, {\"d\": 2}], \"e\": {}}}\n"
    );
    let dir = workdir(&[("jsonvet.toml", "[format]\nbracket-spacing = false\n")]);
    let (_, out, err) = run(&dir, &["fmt", "--stdin-filename", "a.json"], text);
    assert_eq!(err, "");
    assert_eq!(
        out,
        "{\"a\": 1, \"b\": {\"c\": [1, {\"d\": 2}], \"e\": {}}}\n"
    );
}

#[test]
fn number_arrays_fill_their_lines_where_fill_numbers_is_on() {
    let text = "{\"a\":[1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26]}";
    let filled = "{\n  \"a\": [\n    1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21,\n    22, 23, 24, 25, 26\n  ]\n}\n";
    let dir = workdir(&[(
        "jsonvet.toml",
        "per-file-format = [{ files = \"off.json\", fill-numbers = false }]\n\
         [format]\nfill-numbers = true\n",
    )]);
    let (_, out, err) = run(&dir, &["fmt", "--stdin-filename", "a.json"], text);
    assert_eq!((out.as_str(), err.as_str()), (filled, ""));
    let (_, out, _) = run(&dir, &["fmt", "--stdin-filename", "off.json"], text);
    assert!(out.contains("\n    1,\n    2,\n"), "{out}");

    // A per-file entry turns it on over the default, and so does the pyproject.toml table.
    for (name, toml) in [
        (
            "jsonvet.toml",
            "per-file-format = [{ files = \"on.json\", fill-numbers = true }]\n",
        ),
        (
            "pyproject.toml",
            "[tool.jsonvet]\nper-file-format = [{ files = \"on.json\", fill-numbers = true }]\n",
        ),
        (
            "pyproject.toml",
            "[tool.jsonvet.format]\nfill-numbers = true\n",
        ),
    ] {
        let dir = workdir(&[(name, toml)]);
        let (_, out, _) = run(&dir, &["fmt", "--stdin-filename", "on.json"], text);
        assert_eq!(out, filled, "{toml}");
    }
    let dir = workdir(&[(
        "jsonvet.toml",
        "per-file-format = [{ files = \"on.json\", fill-numbers = true }]\n",
    )]);
    let (_, out, _) = run(&dir, &["fmt", "--stdin-filename", "other.json"], text);
    assert!(out.contains("\n    1,\n    2,\n"), "{out}");
}

#[test]
fn the_padding_counts_toward_the_width() {
    let dir = workdir(&[]);
    let object = |n: usize| format!("{{\"k\": \"{}\"}}", "x".repeat(n));
    // `{ "k": "` is 8 columns and `" }` is 3.
    let (_, out, _) = run(&dir, &["fmt", "--stdin-filename", "a.json"], &object(69));
    assert_eq!(out.len(), 81);
    assert!(out.starts_with("{ \"k\""), "{out}");
    let (_, out, _) = run(&dir, &["fmt", "--stdin-filename", "a.json"], &object(70));
    assert!(out.starts_with("{\n  \"k\""), "{out}");
}

#[test]
fn an_output_that_would_be_huge_is_refused_and_the_file_left_alone() {
    let depth = 9_000;
    let text = format!("{}1{}", "[".repeat(depth), "]".repeat(depth));
    let dir = workdir(&[("deep.json", &text)]);
    let (code, out, err) = run(&dir, &["fmt", "deep.json"], "");
    assert_eq!((code, out.as_str()), (1, ""));
    assert!(
        err.contains("deep.json: not formatted: the output would be 1"),
        "{err}"
    );
    assert_eq!(
        err.lines().next(),
        Some("deep.json: not formatted: the output would be 162.0 MB")
    );
    assert_eq!(read(&dir, "deep.json"), text);
    let (code, out, _) = run(&dir, &["fmt", "-"], &text);
    assert_eq!((code, out.as_str()), (1, ""));
}

#[test]
fn an_output_over_a_gigabyte_is_refused_with_its_size_in_gigabytes() {
    let depth = 9_000;
    let text = format!("{}1{}", "[".repeat(depth), "]".repeat(depth));
    let dir = workdir(&[("jsonvet.toml", "[format]\nindent = 16\n")]);
    let (code, out, err) = run(&dir, &["fmt", "--stdin-filename", "deep.json"], &text);
    assert_eq!((code, out.as_str()), (1, ""));
    assert!(err.ends_with("the output would be 1.3 GB\n"), "{err}");
}

#[test]
fn an_editorconfig_stops_the_search_only_with_root_set_to_true() {
    let nested = "{\"k\": [\"aaaaaaaaaa\", \"bbbbbbbbbb\", \"cccccccccc\"]}";
    let nested_flat = "{ \"k\": [\"aaaaaaaaaa\", \"bbbbbbbbbb\", \"cccccccccc\"] }";
    let four = "{\n    \"k\": [\n        \"aaaaaaaaaa\",\n        \"bbbbbbbbbb\",\n        \"cccccccccc\"\n    ]\n}\n";
    // These do not stop it, so the one above still applies.
    for inner in ["root = false\n", "other = true\n", "[*]\nroot = true\n"] {
        let dir = workdir(&[
            (
                ".editorconfig",
                "[*]\nindent_size = 4\nmax_line_length = 30\n",
            ),
            ("sub/.editorconfig", inner),
        ]);
        let (code, out, _) = run(&dir, &["fmt", "--stdin-filename", "sub/a.json"], nested);
        assert_eq!((code, out.as_str()), (0, four), "{inner:?}");
    }
    let dir = workdir(&[
        (
            ".editorconfig",
            "[*]\nindent_size = 4\nmax_line_length = 30\n",
        ),
        ("sub/.editorconfig", "# first\nroot = true\n"),
    ]);
    let (_, out, _) = run(&dir, &["fmt", "--stdin-filename", "sub/a.json"], nested);
    // Root: the parent's width and indent do not apply, so it fits on one line.
    assert_eq!(out, format!("{nested_flat}\n"));
}

#[test]
fn an_editorconfig_section_with_a_path_applies_below_that_path_only() {
    // A narrow width shows the indent.
    let dir = workdir(&[(
        ".editorconfig",
        "root = true\n[*]\nindent_size = 2\nmax_line_length = 5\n\
         [src/**.json]\nindent_size = 4\n",
    )]);
    let format = |name: &str| {
        let (code, out, err) = run(&dir, &["fmt", "--stdin-filename", name], "{\"a\":[1]}");
        assert_eq!((code, err.as_str()), (0, ""), "{name}");
        out
    };
    assert_eq!(
        format("src/deep/a.json"),
        "{\n    \"a\": [\n        1\n    ]\n}\n"
    );
    assert_eq!(format("lib/a.json"), "{\n  \"a\": [\n    1\n  ]\n}\n");
}

#[test]
fn an_editorconfig_section_with_braces_the_wrong_way_round_is_one_glob() {
    let dir = workdir(&[(".editorconfig", "[}x{]\nindent_size = 8\n")]);
    let (code, out, err) = run(&dir, &["fmt", "--stdin-filename", "a.json"], "{\"a\":1}");
    assert_eq!(
        (code, out.as_str(), err.as_str()),
        (0, "{ \"a\": 1 }\n", "")
    );
}

#[test]
fn indent_tab_in_the_format_table_indents_with_tabs() {
    let dir = workdir(&[("jsonvet.toml", "[format]\nindent = \"tab\"\nwidth = 10\n")]);
    let (code, out, _) = run(
        &dir,
        &["fmt", "--stdin-filename", "a.json"],
        "{\"a\": [1, 2]}",
    );
    assert_eq!(
        (code, out.as_str()),
        (0, "{\n\t\"a\": [\n\t\t1,\n\t\t2\n\t]\n}\n")
    );
}

#[cfg(unix)]
#[test]
fn a_folder_that_takes_no_new_file_is_reported_and_the_file_left_alone() {
    use std::os::unix::fs::PermissionsExt;
    let dir = workdir(&[("sub/a.json", UGLY)]);
    let sub = dir.join("sub");
    fs::set_permissions(&sub, fs::Permissions::from_mode(0o555)).expect("chmod");
    let (code, out, err) = run(&dir, &["fmt", "sub/a.json"], "");
    fs::set_permissions(&sub, fs::Permissions::from_mode(0o755)).expect("chmod");
    // A user that can write anywhere, such as root, is not refused.
    if code == 1 {
        assert_eq!(out, "");
        assert!(err.contains("sub/a.json: "), "{err}");
        assert_eq!(read(&dir, "sub/a.json"), UGLY);
    }
}

#[test]
fn fmt_check_passes_on_what_fix_wrote() {
    // The CR in the comment is comment text, so the first ending is the CRLF for both tools.
    let dir = workdir(&[("a.jwcc", "// a\rb\r\n[1, 2]\n")]);
    assert_eq!(run(&dir, &["--fix", "a.jwcc"], "").0, 0);
    assert_eq!(read(&dir, "a.jwcc"), "// a\rb\r\n[1, 2]\r\n");
    assert_eq!(run(&dir, &["fmt", "--check", "a.jwcc"], "").0, 0);
    assert_eq!(read(&dir, "a.jwcc"), "// a\rb\r\n[1, 2]\r\n");
}

#[test]
fn sort_keys_comes_from_the_format_table_and_check_agrees_with_fmt() {
    let text = "{\"b\": 1,\n// about a\n\"a\": {\"d\": 2, \"c\": 3}}\n";
    let sorted = "{\n  // about a\n  \"a\": { \"c\": 3, \"d\": 2 },\n  \"b\": 1\n}\n";
    let dir = workdir(&[
        (
            "jsonvet.toml",
            "per-file-format = [{ files = \"off.jsonc\", sort-keys = false }]\n\
             [format]\nsort-keys = true\n",
        ),
        ("a.jsonc", text),
        ("off.jsonc", text),
    ]);
    let (code, out, _) = run(&dir, &["fmt", "--check", "a.jsonc", "off.jsonc"], "");
    assert_eq!((code, out.as_str()), (1, "a.jsonc\noff.jsonc\n"));
    assert_eq!(run(&dir, &["fmt", "a.jsonc", "off.jsonc"], "").0, 0);
    assert_eq!(read(&dir, "a.jsonc"), sorted);
    assert!(read(&dir, "off.jsonc").starts_with("{\n  \"b\": 1,"));
    assert_eq!(
        run(&dir, &["fmt", "--check", "a.jsonc", "off.jsonc"], ""),
        (0, String::new(), String::new())
    );
    // A per-file entry turns it on over the default.
    let dir = workdir(&[(
        "jsonvet.toml",
        "per-file-format = [{ files = \"on.jsonc\", sort-keys = true }]\n",
    )]);
    let (_, out, _) = run(&dir, &["fmt", "--stdin-filename", "on.jsonc"], text);
    assert_eq!(out, sorted);
    let (_, out, _) = run(&dir, &["fmt", "--stdin-filename", "other.jsonc"], text);
    assert!(out.starts_with("{\n  \"b\": 1,"), "{out}");
}

#[test]
fn sort_keys_says_which_object_keeps_its_order() {
    let text = "{\"z\": 1, \"p\": {\n// jsonvet-ignore invalid-number\n\"b\": 1e999,\n\"a\": 1}}\n";
    let dir = workdir(&[
        (
            "jsonvet.toml",
            "[rules]\ninvalid-number = \"warning\"\n[format]\nsort-keys = true\n",
        ),
        ("a.json5", text),
    ]);
    let (code, _, err) = run(&dir, &["fmt", "a.json5"], "");
    assert_eq!(
        (code, err.as_str()),
        (
            0,
            "a.json5:1:15: keys left in their order: sorting this object would change which \
             problems an inline suppression hides\n"
        )
    );
    assert_eq!(
        read(&dir, "a.json5"),
        "{\n  \"p\": {\n    // jsonvet-ignore invalid-number\n    \"b\": 1e999,\n    \"a\": 1\n  },\n  \"z\": 1\n}\n"
    );
    assert_eq!(run(&dir, &["fmt", "--check", "a.json5"], "").0, 0);
}

#[test]
fn fix_does_not_sort_keys() {
    let dir = workdir(&[
        (
            "jsonvet.toml",
            "dialects = [{ files = \"*.json\", dialect = \"json\" }]\n[format]\nsort-keys = true\n",
        ),
        ("a.json", "{\"b\": 1, \"a\": 2,}\n"),
    ]);
    assert_eq!(run(&dir, &["--fix", "a.json"], "").0, 0);
    assert_eq!(read(&dir, "a.json"), "{\"b\": 1, \"a\": 2}\n");
}

/// What `fmt --diff` previews: files to reflow, one already formatted, no final newline, mixed and
/// lone-CR line endings, a byte order mark, and a file that does not parse.
#[cfg(unix)]
const PREVIEWED: &[(&str, &str)] = &[
    ("ugly.json", UGLY),
    ("done.json", PRETTY),
    ("short one.jsonc", "[1,2]"),
    ("mixed.jsonc", "{\r\n\"a\":1,\n\"b\":2}\r\n"),
    ("cr.jsonc", "{\r// c\r\"a\": 1\r}"),
    ("bom.json", "\u{feff}[1,2]\n"),
    ("bad.json", "{"),
];

/// Applying the diff gives the bytes `jsonvet fmt` writes, and the preview writes nothing.
#[cfg(unix)]
#[test]
fn fmt_diff_applies_to_the_bytes_fmt_writes() {
    for flags in [
        &["fmt", "--diff", "."][..],
        &["fmt", "--check", "--diff", "."],
    ] {
        let previewed = workdir(PREVIEWED);
        let before = common::tree(&previewed);
        let (code, diff, err) = run(&previewed, flags, "");
        assert_eq!(common::tree(&previewed), before, "--diff wrote");
        assert_eq!(code, 1, "{err}");
        assert!(
            !diff.contains("done.json") && !diff.contains("bad.json"),
            "{diff}"
        );
        assert!(err.contains("./bad.json:1:2: "), "{err}");
        assert!(err.ends_with("would reformat 5 files\n"), "{err}");
        let formatted = workdir(PREVIEWED);
        run(&formatted, &["fmt", "."], "");
        common::patch(&previewed, &diff);
        assert_eq!(common::tree(&previewed), common::tree(&formatted), "{diff}");
    }
}

#[test]
fn fmt_diff_prints_nothing_for_formatted_files_and_diffs_standard_input() {
    let dir = workdir(&[("done.json", PRETTY)]);
    assert_eq!(
        run(&dir, &["fmt", "--diff", "done.json"], ""),
        (0, String::new(), String::new())
    );
    let (code, out, err) = run(&dir, &["fmt", "--diff", "-"], "[1,2]\n");
    assert_eq!(
        (code, out.as_str(), err.as_str()),
        (
            1,
            "--- -\t\n+++ -\t\n@@ -1 +1 @@\n-[1,2]\n+[1, 2]\n",
            "would reformat 1 file\n"
        )
    );
    assert_eq!(read(&dir, "done.json"), PRETTY);
}
