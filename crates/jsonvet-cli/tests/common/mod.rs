//! Helpers shared by the CLI integration tests: tests/it and the binaries beside it.
#![allow(
    dead_code,
    clippy::expect_used,
    reason = "each test binary uses only some of this file; a broken test setup should fail loudly"
)]

use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};

/// A fresh directory holding `files` (parent folders are made), inside the target directory and
/// marked as a repository root, so no config file above it applies.
pub(crate) fn workdir(files: &[(&str, &str)]) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "test-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    for (name, text) in files {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().expect("a parent")).expect("create dirs");
        fs::write(path, text).expect("write file");
    }
    fs::create_dir_all(dir.join(".git")).expect("mark the repository root");
    dir
}

/// The text of `name` in `dir`.
pub(crate) fn read(dir: &Path, name: &str) -> String {
    fs::read_to_string(dir.join(name)).expect("read file")
}

/// Remove the caller's color variables, `GITHUB_ACTIONS` and locale from `command`, which
/// change how output looks and what language it is in. A test that wants one sets it again.
pub(crate) fn clean_env(command: &mut Command) -> &mut Command {
    for var in [
        "NO_COLOR",
        "FORCE_COLOR",
        "CLICOLOR",
        "CLICOLOR_FORCE",
        "TERM",
        "GITHUB_ACTIONS",
        "LC_ALL",
        "LC_MESSAGES",
        "LANG",
    ] {
        command.env_remove(var);
    }
    command
}

/// A command for `program` with [`clean_env`] applied.
pub(crate) fn clean_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    clean_env(&mut command);
    command
}

/// The jsonvet binary as a [`clean_command`].
pub(crate) fn jsonvet_command() -> Command {
    clean_command(env!("CARGO_BIN_EXE_jsonvet"))
}

/// Exit code, stdout and stderr (each must be UTF-8) of a finished run. A run ended by a signal
/// fails with what it printed.
pub(crate) fn parts(out: Output) -> (i32, String, String) {
    let Some(code) = out.status.code() else {
        panic!(
            "no exit code: {}\nstdout:\n{}\nstderr:\n{}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    };
    (
        code,
        String::from_utf8(out.stdout).expect("UTF-8 output"),
        String::from_utf8(out.stderr).expect("UTF-8 errors"),
    )
}

/// Run `command` with `input` on its standard input (`None`: an empty one); return its
/// [`parts`].
pub(crate) fn output(command: &mut Command, input: Option<&str>) -> (i32, String, String) {
    let Some(input) = input else {
        return parts(command.output().expect("run jsonvet"));
    };
    let mut child = command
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
    parts(child.wait_with_output().expect("wait for jsonvet"))
}

/// Run [`jsonvet_command`] in `dir` with `args`; return its [`parts`].
pub(crate) fn run(dir: &Path, args: &[&str]) -> (i32, String, String) {
    output(jsonvet_command().args(args).current_dir(dir), None)
}

/// [`run`] with `input` on standard input.
pub(crate) fn run_stdin(dir: &Path, args: &[&str], input: &str) -> (i32, String, String) {
    output(jsonvet_command().args(args).current_dir(dir), Some(input))
}

/// Held by each memory test from before it builds its files: the global allocator counts the
/// whole process, so another test's allocations would add to the count.
static COUNTING: Mutex<()> = Mutex::new(());

/// Take the counting lock. A test that panicked holding it freed what it held, so the count is
/// still sound.
pub(crate) fn counting() -> MutexGuard<'static, ()> {
    COUNTING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A fresh folder `<prefix>-<name>` in the target directory, marked as a repository so the
/// project ends there. Each test binary uses its own `prefix`, as binaries can run at once.
pub(crate) fn folder(prefix: &str, name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{prefix}-{name}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join(".git")).expect("create the directory");
    dir
}

/// Rows written by `row` from their index, after `open` and joined by `between`, while `more`
/// says (from the text so far and the next index) another is wanted, then `close`.
fn rows_while(
    more: impl Fn(&str, usize) -> bool,
    open: &str,
    between: &str,
    close: &str,
    row: impl Fn(&mut String, usize),
) -> String {
    let mut text = String::from(open);
    let mut i = 0;
    while more(&text, i) {
        if i > 0 {
            text.push_str(between);
        }
        row(&mut text, i);
        i += 1;
    }
    text.push_str(close);
    text
}

/// `count` rows.
pub(crate) fn rows(
    count: usize,
    open: &str,
    between: &str,
    close: &str,
    row: impl Fn(&mut String, usize),
) -> String {
    rows_while(|_, i| i < count, open, between, close, row)
}

/// As many rows as it takes to reach `bytes` bytes before `close`.
pub(crate) fn rows_to_bytes(
    bytes: usize,
    open: &str,
    between: &str,
    close: &str,
    row: impl Fn(&mut String, usize),
) -> String {
    rows_while(|text, _| text.len() < bytes, open, between, close, row)
}

/// A small record of numbers, strings and arrays.
pub(crate) fn record(text: &mut String, i: usize) {
    write!(text, "{{\"x\": {i}, \"y\": [{i}, \"s\"], \"t\": \"text\"}}")
        .expect("write to a string");
}

/// Every file under `dir` but `.git`, with its bytes, so a test can see that a run wrote nothing.
pub(crate) fn tree(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut files = std::collections::BTreeMap::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(at) = dirs.pop() {
        for entry in fs::read_dir(&at).expect("read dir") {
            let path = entry.expect("dir entry").path();
            if path.is_dir() {
                if path.file_name() != Some(".git".as_ref()) {
                    dirs.push(path);
                }
            } else {
                let bytes = fs::read(&path).expect("read file");
                files.insert(path.strip_prefix(dir).expect("inside").to_path_buf(), bytes);
            }
        }
    }
    files
}

/// Apply the unified `diff` in `dir` with `patch -p0`, as a reader of `--diff` would.
#[cfg(unix)]
pub(crate) fn patch(dir: &Path, diff: &str) {
    let mut child = Command::new("patch")
        .args(["-p0", "-s"])
        .current_dir(dir)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .expect("run patch");
    child
        .stdin
        .take()
        .expect("a stdin pipe")
        .write_all(diff.as_bytes())
        .expect("write the diff");
    assert!(child.wait().expect("wait for patch").success(), "{diff}");
}
