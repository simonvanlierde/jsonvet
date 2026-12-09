//! File policy as printed by inspection and as applied by a real check.
#![allow(clippy::expect_used, reason = "a broken test setup should fail loudly")]

mod common;

use common::{jsonvet_command, workdir};
use std::path::Path;

fn run(dir: &Path, args: &[&str], code: i32) -> (String, String) {
    let output = jsonvet_command()
        .current_dir(dir)
        .env("XDG_CACHE_HOME", dir.join("cache"))
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("APPDATA", dir.join("config"))
        .args(args)
        .output()
        .expect("run jsonvet");
    let stdout = String::from_utf8(output.stdout).expect("stdout is UTF-8");
    let stderr = String::from_utf8(output.stderr).expect("stderr is UTF-8");
    assert_eq!(
        output.status.code(),
        Some(code),
        "{args:?}\n{stdout}{stderr}"
    );
    (stdout, stderr)
}

#[test]
fn discovery_and_an_explicit_file_have_the_same_policy_as_checks() {
    let dir = workdir(&[
        ("visible.json", r#"{"k":1,"k":2}"#),
        ("ignored/child.json", r#"{"k":1,"k":2}"#),
        ("generated/child.json", r#"{"k":1,"k":2}"#),
        (".hidden.json", r#"{"k":1,"k":2}"#),
        ("payload.data", r#"{"k":1,"k":2}"#),
        (".gitignore", "ignored/\n"),
        ("jsonvet.toml", "exclude = [\"generated\"]\n"),
    ]);
    let (checked, _) = run(&dir, &["."], 1);
    assert!(checked.contains("visible.json"));
    for (file, reason) in [
        ("visible.json", "Discovery: included"),
        ("ignored/child.json", "an ignore rule"),
        ("generated/child.json", "the exclude setting"),
        (".hidden.json", "hidden"),
        ("payload.data", "not a supported file name"),
    ] {
        let (policy, _) = run(&dir, &["--inspect", file], 0);
        assert!(policy.contains(reason), "{policy}");
        assert_eq!(checked.contains(file), file == "visible.json", "{checked}");
        assert!(policy.contains("Explicit path: included"), "{policy}");
        assert_eq!(
            policy.contains("bypasses discovery"),
            file != "visible.json",
            "{policy}"
        );
        assert!(policy.contains("Schema: none"), "{policy}");
        assert!(run(&dir, &[file], 1).0.contains("duplicate-key"));
    }
}

#[test]
fn dialect_overrides_and_schema_sources_match_checks() {
    let dir = workdir(&[
        (
            "config.json",
            r#"{$schema: "own.schema.json", cli: 0, config: 0, own: 0,}"#,
        ),
        ("own.json", r#"{"$schema": "own.schema.json", "own": 0}"#),
        (
            "cli.schema.json",
            r#"{"properties":{"cli":{"type":"string"}}}"#,
        ),
        (
            "config.schema.json",
            r#"{"properties":{"config":{"type":"string"}}}"#,
        ),
        (
            "own.schema.json",
            r#"{"properties":{"own":{"type":"string"}}}"#,
        ),
        (
            "jsonvet.toml",
            r#"
dialects = [{files = "config.json", dialect = "json"}, {files = "config.json", dialect = "json5"}]
schemas = [{files = "config.json", schema = "own.schema.json"}, {files = "config.json", schema = "config.schema.json"}]
"#,
        ),
    ]);
    for (file, flags, source, field) in [
        (
            "config.json",
            &[][..],
            "config.schema.json (config)",
            "config",
        ),
        (
            "config.json",
            &["--schema", "cli.schema.json"][..],
            "cli.schema.json (--schema)",
            "cli",
        ),
        ("own.json", &[][..], "own.schema.json ($schema)", "own"),
    ] {
        let mut args = flags.to_vec();
        args.extend(["--inspect", file]);
        let (policy, _) = run(&dir, &args, 0);
        assert!(policy.contains(source), "{policy}");
        if file == "config.json" {
            assert!(policy.contains("Dialect: json5 (config)"), "{policy}");
        }
        let mut args = flags.to_vec();
        args.push(file);
        let (checked, _) = run(&dir, &args, 1);
        assert!(checked.contains(&format!("at $.{field}")), "{checked}");
        assert!(!checked.contains("[syntax]"), "{checked}");
    }
    let (policy, _) = run(&dir, &["--dialect", "json", "--inspect", "config.json"], 0);
    assert!(policy.contains("Dialect: json (--dialect)"), "{policy}");
    assert!(
        run(&dir, &["--dialect", "json", "config.json"], 1)
            .0
            .contains("[syntax]")
    );
}

#[test]
fn a_bad_personal_config_stops_inspection_even_with_a_schema_override() {
    let dir = workdir(&[
        ("app.json", "{}"),
        ("app.schema.json", r#"{"type":"object"}"#),
        (
            "jsonvet.toml",
            r#"schemas = [{ files = "app.json", schema = "app.schema.json" }]"#,
        ),
        (
            "config/jsonvet/jsonvet.toml",
            r#"remote-schemas = ["http://schemas.example.com/"]"#,
        ),
    ]);
    for flags in [&[][..], &["--schema", "app.schema.json"][..]] {
        let (_, checked) = run(&dir, &[flags, &["app.json"]].concat(), 2);
        let (policy, inspected) = run(&dir, &[flags, &["--inspect", "app.json"]].concat(), 2);
        assert!(policy.is_empty(), "{policy}");
        assert!(checked.contains("`remote-schemas`"), "{checked}");
        assert_eq!(checked, inspected);
    }
}

#[test]
fn no_schema_reasons_match_checks_and_inspection_is_read_only() {
    let dir = workdir(&[
        ("remote.json", r#"{"$schema":"https://example.com/schema"}"#),
        ("missing.json", r#"{"$schema":"absent.schema.json"}"#),
        ("broken.json", r#"{"$schema":"absent.schema.json","x":}"#),
        ("modeline.json", "// -*- jsonc -*-\n{}\n"),
    ]);
    for (file, reason, code, note) in [
        (
            "remote.json",
            "no local $schema or allowed $schema URL",
            0,
            "",
        ),
        ("missing.json", "is missing", 0, "absent.schema.json"),
        ("broken.json", "syntax errors prevent", 1, ""),
    ] {
        let (policy, _) = run(&dir, &["--inspect", file], 0);
        assert!(policy.contains(reason), "{policy}");
        let (_, stderr) = run(&dir, &[file], code);
        assert_eq!(stderr.is_empty(), note.is_empty(), "{stderr}");
        assert!(stderr.contains(note), "{stderr}");
    }
    let file = "modeline.json";
    let (policy, _) = run(&dir, &["--schema-catalog", "--inspect", file], 0);
    assert!(policy.contains("Dialect: jsonc (automatic)"), "{policy}");
    assert!(policy.contains("no usable fresh cached index"), "{policy}");
    assert!(!dir.join("cache").exists());
    let (policy, _) = run(
        &dir,
        &["--require-schema-files", "--inspect", "missing.json"],
        0,
    );
    assert!(
        policy.contains("an error with --require-schema-files"),
        "{policy}"
    );
    run(&dir, &["--require-schema-files", "missing.json"], 1);
    assert!(
        run(&dir, &["--explain", "duplicate-key"], 0)
            .0
            .contains("duplicate-key")
    );
}

#[test]
fn an_absolute_path_can_match_a_different_command_line_override() {
    let dir = workdir(&[("settings.json", "{name: 0}")]);
    let path = dir.join("settings.json");
    let path = path.to_str().expect("UTF-8 path");
    let dialect = format!("json:{path}");
    let flags = ["--dialect", &dialect];
    let (policy, _) = run(&dir, &[&flags[..], &["--inspect", path]].concat(), 0);
    assert!(policy.contains("Dialect: json5 (automatic)"), "{policy}");
    assert!(policy.contains("Dialect: json (--dialect)"), "{policy}");
    run(&dir, &[&flags[..], &["."]].concat(), 0);
    let (checked, _) = run(&dir, &[&flags[..], &[path]].concat(), 1);
    assert!(checked.contains("[syntax]"), "{checked}");
}

#[test]
fn inspection_rejects_extra_paths_and_other_command_modes() {
    let file = "trailing.json";
    let original = r#"{"x":0,}"#;
    let dir = workdir(&[(file, original)]);
    for flags in [
        &["--fix"][..],
        &["--unsafe-fixes"],
        &["--stdin-filename", file],
        &["--list-rules"],
        &["--explain", "duplicate-key"],
        &["--format", "json"],
        &["--color", "always"],
        &["--max-warnings", "0"],
        &["--ignore", "duplicate-key"],
        &["--inspect", file],
        &[file],
    ] {
        run(
            &dir,
            &[&["--inspect", file, "--dialect", "json"][..], flags].concat(),
            2,
        );
        assert_eq!(common::read(&dir, file), original);
    }
    for path in [".", "-"] {
        run(&dir, &["--inspect", path], 2);
    }
}

#[cfg(unix)]
#[test]
fn inspection_accounts_for_symlinks_and_parent_components() {
    let dir = workdir(&[
        ("target/parent.json", "{}"),
        ("target/sub/nested.json", "{}"),
    ]);
    std::os::unix::fs::symlink("target/sub", dir.join("link")).expect("symlink");
    let (policy, _) = run(&dir, &["--inspect", "link/nested.json"], 0);
    assert!(
        policy.contains("the walk does not follow symlinks"),
        "{policy}"
    );
    let (policy, _) = run(&dir, &["--inspect", "link/../parent.json"], 0);
    assert!(policy.contains("Discovery: included"), "{policy}");
}

#[test]
fn the_bare_inspect_flag_does_not_take_an_existing_files_name() {
    let dir = workdir(&[("--inspect", "["), ("other.json", "{}")]);
    for args in [&["--inspect"][..], &["--inspect", "other.json"]] {
        let (checked, _) = run(&dir, args, 1);
        assert!(
            checked.contains("--inspect:1:") && checked.contains("error[syntax]"),
            "{checked}"
        );
    }
    let (policy, _) = run(&dir, &["--inspect=other.json"], 0);
    assert!(policy.contains("Discovery: included"), "{policy}");
}
