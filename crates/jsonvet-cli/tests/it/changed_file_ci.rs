//! Run the documented Bash recipe against Git and the built CLI on Linux and macOS.
#![cfg(unix)]
#![allow(clippy::expect_used, reason = "a broken test setup should fail loudly")]

use crate::common;

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::{Command, Output};

#[test]
fn changed_file_recipe() {
    let dir = common::workdir(&[
        ("unchanged.json", "[\n"),
        ("space name.json", "{\n  \"y\": 1,\n  \"x\": 2\n}\n"),
        ("deleted.json", "{}\n"),
        ("schemas/local.json", "{}\n"),
    ]);

    git(&dir, &["init", "-q"]);
    let base = commit(&dir);
    let search_path = path_with_jsonvet(&dir);

    let run = |base: &str, success, expected: &[&str]| {
        let out = run_recipe(&dir, recipe(), base, &search_path);
        let text = String::from_utf8_lossy(&out.stdout);
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.success(), success, "{text}{err}");
        assert!(err.is_empty(), "{err}");
        if expected.is_empty() {
            assert!(text.is_empty(), "{text}");
        }
        for item in expected {
            assert!(text.contains(item), "{text:?} lacks {item:?}");
        }
        text.into_owned()
    };
    run(&base, true, &[]);

    fs::remove_file(dir.join("deleted.json")).expect("delete a tracked file");
    let before_duplicate = commit(&dir);
    run(&base, true, &[]);

    fs::write(
        dir.join("space name.json"),
        "{\n  \"x\": 1,\n  \"x\": 2\n}\n",
    )
    .expect("introduce a duplicate key on the second line");
    commit(&dir);
    let patch = git(
        &dir,
        &["diff", "-U0", &before_duplicate, "HEAD", "--", "*.json"],
    );
    assert!(patch.contains("@@ -2 +2 @@"), "{patch}");
    let out = run(
        &base,
        false,
        &["space name.json:3:3: error[duplicate-key]", "first at 2:3"],
    );
    assert!(!out.contains("deleted.json"), "{out}");
    assert!(!out.contains("unchanged.json"), "{out}");

    for name in ["nested/jsonvet.toml", "schemas/local.json"] {
        let before_policy = git(&dir, &["rev-parse", "HEAD"]).trim().to_owned();
        if name.starts_with("nested/") {
            fs::create_dir(dir.join("nested")).expect("create nested settings directory");
            fs::write(dir.join(name), "").expect("add nested settings");
        } else {
            fs::remove_file(dir.join(name)).expect("delete a local schema");
        }
        commit(&dir);
        run(
            &before_policy,
            false,
            &["unchanged.json:2:1: error[syntax]"],
        );
    }
}

#[test]
fn attributes_changes_check_files_that_have_different_checkout_bytes() {
    let dir = common::workdir(&[("data.json", "{}\n")]);
    git(&dir, &["init", "-q"]);
    let base = commit(&dir);
    fs::write(
        dir.join(".gitattributes"),
        "data.json working-tree-encoding=UTF-32BE\n",
    )
    .expect("change checkout encoding");
    git(&dir, &["add", ".gitattributes"]);
    git(&dir, &["commit", "-qm", "change checkout encoding"]);
    git(
        &dir,
        &["clone", "-q", "--no-hardlinks", ".", ".git/checkout"],
    );
    let checkout = dir.join(".git/checkout");
    assert_eq!(git(&checkout, &["status", "--porcelain"]), "");

    let out = run_recipe(&checkout, recipe(), &base, &path_with_jsonvet(&dir));
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("file is UTF-32 (BE)"),
        "{out:?}"
    );
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn a_large_change_set_fits_in_multiple_argument_batches() {
    let dir = common::workdir(&[("baseline.txt", "")]);
    git(&dir, &["init", "-q"]);
    let base = commit(&dir);
    // Linux x86-64 limits argv to 128 KiB at this stack limit. These paths alone use over 160 KiB.
    let long = "x".repeat(220);
    for i in 0..750 {
        fs::write(dir.join(format!("{i:03}-{long}.json")), "{}\n").expect("add a valid file");
    }
    commit(&dir);
    let script = format!("ulimit -s 256 || exit\n{}", recipe());
    let out = run_recipe(&dir, &script, &base, &path_with_jsonvet(&dir));
    assert!(out.status.success(), "{out:?}");
}

fn run_recipe(dir: &Path, script: &str, base: &str, search_path: &OsStr) -> Output {
    command(dir, "bash")
        .args(["-c", script, "check-changed.sh", base])
        .env("PATH", search_path)
        .output()
        .expect("run the Bash recipe")
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = command(dir, "git")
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
}

fn commit(dir: &Path) -> String {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-qm", "fixture"]);
    git(dir, &["rev-parse", "HEAD"]).trim().to_owned()
}

fn command(dir: &Path, program: &str) -> Command {
    let mut cmd = common::clean_command(program);
    for var in local_git_vars().lines() {
        cmd.env_remove(var);
    }
    cmd.current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null");
    cmd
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
    let docs = include_str!("../../../../docs/usage.md");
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
