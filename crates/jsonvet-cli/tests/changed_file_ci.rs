//! Run the documented Bash recipe against Git and the built CLI on Linux and macOS.
#![cfg(unix)]
#![allow(clippy::expect_used, reason = "a broken test setup should fail loudly")]

mod common;

use std::env;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::Command;

#[test]
fn changed_file_recipe() {
    let dir = common::workdir(&[
        ("unchanged.json", "[\n"),
        ("space name.json", "{\n  \"y\": 1,\n  \"x\": 2\n}\n"),
        ("deleted.json", "{}\n"),
        ("schemas/local.json", "{}\n"),
    ]);

    let locals = local_git_vars();
    let clean = |program| {
        let mut cmd = common::clean_command(program);
        for var in locals.lines() {
            cmd.env_remove(var);
        }
        cmd.current_dir(&dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null");
        cmd
    };
    let git = |args: &[&str]| {
        let out = clean("git")
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
            ])
            .args(args)
            .output()
            .expect("run Git");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).expect("Git output is UTF-8")
    };
    let commit = || {
        git(&["add", "-A"]);
        git(&["commit", "-qm", "fixture"]);
        git(&["rev-parse", "HEAD"]).trim().to_owned()
    };
    git(&["init", "-q"]);
    let base = commit();

    let script = recipe();

    let search_path = path_with_jsonvet(&dir);

    let run = |base: &str, status, expected: &[&str]| {
        let out = clean("bash")
            .args(["-c", script, "check-changed.sh", base])
            .env("PATH", &search_path)
            .output()
            .expect("run the Bash recipe");
        let text = String::from_utf8_lossy(&out.stdout);
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(status), "{text}{err}");
        assert!(err.is_empty(), "{err}");
        if expected.is_empty() {
            assert!(text.is_empty(), "{text}");
        }
        for item in expected {
            assert!(text.contains(item), "{text:?} lacks {item:?}");
        }
        text.into_owned()
    };
    run(&base, 0, &[]);

    fs::remove_file(dir.join("deleted.json")).expect("delete a tracked file");
    let before_duplicate = commit();
    run(&base, 0, &[]);

    fs::write(
        dir.join("space name.json"),
        "{\n  \"x\": 1,\n  \"x\": 2\n}\n",
    )
    .expect("introduce a duplicate key on the second line");
    commit();
    let patch = git(&["diff", "-U0", &before_duplicate, "HEAD", "--", "*.json"]);
    assert!(patch.contains("@@ -2 +2 @@"), "{patch}");
    let out = run(
        &base,
        1,
        &["space name.json:3:3: error[duplicate-key]", "first at 2:3"],
    );
    assert!(!out.contains("deleted.json"), "{out}");
    assert!(!out.contains("unchanged.json"), "{out}");

    for name in ["nested/jsonvet.toml", "schemas/local.json"] {
        let before_policy = git(&["rev-parse", "HEAD"]).trim().to_owned();
        if name.starts_with("nested/") {
            fs::create_dir(dir.join("nested")).expect("create nested settings directory");
            fs::write(dir.join(name), "").expect("add nested settings");
        } else {
            fs::remove_file(dir.join(name)).expect("delete a local schema");
        }
        commit();
        run(&before_policy, 1, &["unchanged.json:2:1: error[syntax]"]);
    }
}

fn local_git_vars() -> String {
    let locals = Command::new("git")
        .args(["rev-parse", "--local-env-vars"])
        .output()
        .expect("list Git environment variables");
    assert!(locals.status.success());
    String::from_utf8(locals.stdout).expect("Git environment variables are ASCII")
}

fn recipe() -> &'static str {
    let docs = include_str!("../../../docs/usage.md");
    let (_, section) = docs
        .split_once("## Check only changed files in CI\n")
        .expect("changed-file recipe heading");
    let (_, code) = section.split_once("```bash\n").expect("Bash fenced block");
    code.split_once("\n```")
        .expect("end of Bash fenced block")
        .0
}

fn path_with_jsonvet(dir: &Path) -> std::ffi::OsString {
    let bin = dir.join(".git/bin");
    fs::create_dir(&bin).expect("make bin directory");
    symlink(env!("CARGO_BIN_EXE_jsonvet"), bin.join("jsonvet")).expect("link the built CLI");
    env::join_paths(
        [bin]
            .into_iter()
            .chain(env::split_paths(&env::var_os("PATH").expect("PATH is set"))),
    )
    .expect("new PATH")
}
