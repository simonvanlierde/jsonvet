//! `remote-schemas` through the real CLI, with a seeded cache and no network dependency.

#![allow(clippy::expect_used, reason = "test setup must fail loudly")]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

mod common;

const SCHEMA: &str = "https://schemas.example.com/server.json";
const OWN_CONFIG: &str = "remote-schemas = [\"https://schemas.example.com/\"]\n";

/// Seeds the remote cache with `body` for `url`, fetched now or expired.
fn seed(path: &Path, url: &str, body: &str, fresh: bool) {
    let cache = path.join("cache/jsonvet/remote");
    std::fs::create_dir_all(&cache).expect("cache directory");
    // FNV-1a, 128 bits: the same name on every toolchain.
    let hash = url
        .bytes()
        .fold(0x6c62_272e_07bb_0142_62b8_2175_6295_c58d_u128, |h, b| {
            (h ^ u128::from(b)).wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b)
        });
    let time = if fresh {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_secs()
    } else {
        0
    };
    let envelope = serde_json::json!({"url": url, "fetched": time, "body": body});
    std::fs::write(
        cache.join(format!("{hash:032x}.json")),
        envelope.to_string(),
    )
    .expect("seed cache");
}

/// A project with a document whose `$schema` is [`SCHEMA`], cached, and an own config file
/// holding `own`, if any.
fn setup(own: Option<&str>) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "remote-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(path.join("project/.git")).expect("project root");
    std::fs::create_dir_all(path.join("config/jsonvet")).expect("config directory");
    if let Some(own) = own {
        std::fs::write(path.join("config/jsonvet/jsonvet.toml"), own).expect("own config");
    }
    seed(
        &path,
        SCHEMA,
        r#"{"type":"object","properties":{"port":{"type":"integer"}}}"#,
        true,
    );
    std::fs::write(
        path.join("project/server.json"),
        format!("{{\"$schema\":\"{SCHEMA}#\",\"port\":\"bad\"}}\n"),
    )
    .expect("document");
    path
}

fn run(path: &Path, args: &[&str]) -> Output {
    common::clean_env(&mut Command::new(env!("CARGO_BIN_EXE_jsonvet")))
        .current_dir(path.join("project"))
        .env("XDG_CACHE_HOME", path.join("cache"))
        .env("XDG_CONFIG_HOME", path.join("config"))
        .env("APPDATA", path.join("config"))
        .env("LANG", "C")
        .env_remove("JSONVET_LOCALE")
        .args(args)
        .output()
        .expect("run jsonvet")
}

fn text(output: &[u8]) -> String {
    String::from_utf8_lossy(output).into_owned()
}

#[test]
fn a_schema_url_under_an_own_prefix_is_checked_from_the_cache() {
    let path = setup(Some(OWN_CONFIG));
    let result = run(&path, &["server.json"]);
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert!(text(&result.stdout).contains("error[schema]"), "{result:?}");
    // Also where a project config file applies: the allowlist is the user's, for the run.
    std::fs::write(path.join("project/jsonvet.toml"), "[rules]\n").expect("project config");
    assert_eq!(run(&path, &["server.json"]).status.code(), Some(1));
    let inspect = run(&path, &["--inspect", "server.json"]);
    assert!(
        text(&inspect.stdout).contains(&format!("{SCHEMA} ($schema, allowed by remote-schemas)")),
        "{inspect:?}"
    );
    std::fs::write(
        path.join("project/server.json"),
        format!(r#"{{"\u0024schema":"{SCHEMA}","port":"bad"}}"#),
    )
    .expect("document with escaped schema key");
    let escaped = run(&path, &["server.json"]);
    assert_eq!(escaped.status.code(), Some(1), "{escaped:?}");
    assert!(
        text(&escaped.stdout).contains("error[schema]"),
        "{escaped:?}"
    );
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn without_an_own_prefix_a_schema_url_is_not_followed() {
    for (own, args) in [
        (None, &["server.json"][..]),
        (Some(OWN_CONFIG), &["--no-config", "server.json"][..]),
        (
            Some("remote-schemas = [\"https://schemas.example.com/other/\"]\n"),
            &["server.json"][..],
        ),
    ] {
        let path = setup(own);
        let result = run(&path, args);
        assert!(result.status.success(), "{own:?} {args:?} {result:?}");
        let _ = std::fs::remove_dir_all(path);
    }
}

#[test]
fn a_json_lines_record_does_not_choose_a_remote_schema() {
    let path = setup(Some(OWN_CONFIG));
    std::fs::rename(
        path.join("project/server.json"),
        path.join("project/server.jsonl"),
    )
    .expect("JSON Lines document");
    let result = run(&path, &["server.jsonl"]);
    assert!(result.status.success(), "{result:?}");
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn a_config_named_with_config_may_allow_downloads() {
    let path = setup(None);
    std::fs::write(path.join("mine.toml"), OWN_CONFIG).expect("config");
    let mine = path.join("mine.toml");
    let result = run(&path, &["--config", &mine.to_string_lossy(), "server.json"]);
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn a_project_config_cannot_allow_downloads() {
    let path = setup(None);
    for (name, config) in [
        ("jsonvet.toml", OWN_CONFIG.to_owned()),
        ("pyproject.toml", format!("[tool.jsonvet]\n{OWN_CONFIG}")),
    ] {
        std::fs::write(path.join("project").join(name), config).expect("project config");
        let result = run(&path, &["server.json"]);
        assert_eq!(result.status.code(), Some(2), "{name} {result:?}");
        assert!(
            text(&result.stderr)
                .contains("`remote-schemas` is allowed only in your own config file"),
            "{name} {result:?}"
        );
        std::fs::remove_file(path.join("project").join(name)).expect("remove");
    }
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn a_bad_prefix_is_a_usage_error() {
    for own in [
        "remote-schemas = [\"http://schemas.example.com/\"]\n",
        "remote-schemas = [\"https://schemas.example.com/a/../\"]\n",
        "remote-schemas = [1]\n",
        "remote-schemas = \"https://schemas.example.com/\"\n",
    ] {
        let path = setup(Some(own));
        let result = run(&path, &["server.json"]);
        assert_eq!(result.status.code(), Some(2), "{own} {result:?}");
        assert!(
            text(&result.stderr).contains("remote-schemas"),
            "{own} {result:?}"
        );
        let _ = std::fs::remove_dir_all(path);
    }
}

#[test]
fn an_unusable_remote_schema_is_a_note() {
    let path = setup(Some(OWN_CONFIG));
    seed(&path, SCHEMA, r#"{"type": 12}"#, true);
    let result = run(&path, &["server.json"]);
    assert!(result.status.success(), "{result:?}");
    let stderr = text(&result.stderr);
    assert!(
        stderr.contains(&format!(
            "server.json: checked without a schema, because its $schema {SCHEMA} cannot be used"
        )),
        "{stderr}"
    );
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn a_remote_schema_takes_precedence_over_the_catalog() {
    let path = setup(Some(OWN_CONFIG));
    // No catalog in the cache: a catalog lookup would need the network and stop the run.
    let result = run(&path, &["--schema-catalog", "server.json"]);
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert!(text(&result.stdout).contains("error[schema]"), "{result:?}");
    let _ = std::fs::remove_dir_all(path);
}

/// A `jsonvet lsp` process for `path`'s project, with its own config and cache.
#[cfg(unix)]
struct Server {
    child: std::process::Child,
    messages: std::sync::mpsc::Receiver<serde_json::Value>,
}

#[cfg(unix)]
impl Server {
    fn start(path: &Path) -> Self {
        let mut child = common::clean_env(&mut Command::new(env!("CARGO_BIN_EXE_jsonvet")))
            .arg("lsp")
            .current_dir(path.join("project"))
            .env("XDG_CACHE_HOME", path.join("cache"))
            .env("XDG_CONFIG_HOME", path.join("config"))
            .env("NO_PROXY", "*")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("start jsonvet lsp");
        let mut stdout = std::io::BufReader::new(child.stdout.take().expect("stdout"));
        let (send, messages) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            while let Some(message) = lsp_server::Message::read(&mut stdout).expect("message") {
                if send
                    .send(serde_json::to_value(message).expect("JSON"))
                    .is_err()
                {
                    break;
                }
            }
        });
        let mut server = Self { child, messages };
        let root = format!("file://{}", path.join("project").display());
        server.send(
            &serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"capabilities": {}, "rootUri": root}}),
        );
        server.until(|message| message["id"] == 1);
        server.send(&serde_json::json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}));
        server
    }

    fn send(&mut self, message: &serde_json::Value) {
        use std::io::Write;
        let body = message.to_string();
        let stdin = self.child.stdin.as_mut().expect("stdin");
        write!(stdin, "Content-Length: {}\r\n\r\n{body}", body.len()).expect("send");
        stdin.flush().expect("flush");
    }

    /// Messages until one that `wanted` picks, which it returns.
    fn until(&mut self, wanted: impl Fn(&serde_json::Value) -> bool) -> serde_json::Value {
        loop {
            let message = self
                .messages
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("a message within 10 seconds");
            if wanted(&message) {
                return message;
            }
        }
    }

    fn open(&mut self, path: &Path) -> String {
        let file = path.join("project/server.json");
        let uri = format!("file://{}", file.display());
        let text = std::fs::read_to_string(&file).expect("document");
        self.send(&serde_json::json!({"jsonrpc": "2.0", "method": "textDocument/didOpen",
            "params": {"textDocument": {"uri": uri, "languageId": "json", "version": 1, "text": text}}}));
        uri
    }
}

#[cfg(unix)]
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(unix)]
fn is_diagnostics(message: &serde_json::Value) -> bool {
    message["method"] == "textDocument/publishDiagnostics"
}

#[cfg(unix)]
fn schema_errors(message: &serde_json::Value) -> usize {
    message["params"]["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .filter(|diagnostic| diagnostic["code"] == "schema")
        .count()
}

#[cfg(unix)]
#[test]
fn the_language_server_checks_against_a_cached_remote_schema() {
    let path = setup(Some(OWN_CONFIG));
    let mut server = Server::start(&path);
    server.open(&path);
    let published = server.until(is_diagnostics);
    assert_eq!(schema_errors(&published), 1, "{published}");
    drop(server);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn a_run_without_prefixes_needs_no_cache_folder() {
    let path = setup(None);
    let result = common::clean_env(&mut Command::new(env!("CARGO_BIN_EXE_jsonvet")))
        .current_dir(path.join("project"))
        .env("XDG_CONFIG_HOME", path.join("config"))
        .env_remove("XDG_CACHE_HOME")
        .env_remove("HOME")
        .env_remove("LOCALAPPDATA")
        .arg("server.json")
        .output()
        .expect("run jsonvet");
    assert!(result.status.success(), "{result:?}");
    let _ = std::fs::remove_dir_all(path);
}

#[cfg(unix)]
#[test]
fn the_language_server_rechecks_an_open_file_after_refreshing_its_schema() {
    // The test transport serves a JSON object with no schema keywords at /json.
    let url = "https://schemas.example.test/json";
    let path = setup(Some(
        "remote-schemas = [\"https://schemas.example.test/\"]\n",
    ));
    seed(&path, url, r#"{"type":"integer"}"#, false);
    std::fs::write(
        path.join("project/server.json"),
        format!(r#"{{"$schema":"{url}"}}"#),
    )
    .expect("document");
    let mut server = Server::start(&path);
    server.open(&path);
    let before = server.until(is_diagnostics);
    let after =
        server.until(|message| is_diagnostics(message) || message["method"] == "window/logMessage");
    assert_eq!(schema_errors(&before), 1, "{before}");
    assert!(is_diagnostics(&after), "{after}");
    assert_eq!(schema_errors(&after), 0, "{after}");
    drop(server);
    let _ = std::fs::remove_dir_all(path);
}
