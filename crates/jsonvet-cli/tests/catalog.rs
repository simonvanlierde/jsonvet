//! Catalog selection through the real CLI, with a seeded cache and no network dependency.

#![allow(clippy::expect_used, reason = "test setup must fail loudly")]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

mod common;

const CATALOG: &str = "https://www.schemastore.org/api/json/catalog.json";
const SCHEMA: &str = "https://www.schemastore.org/jsonvet-test.json";

fn seed(cache: &Path, url: &str, body: &str) {
    seed_at(cache, url, body, 0);
}

/// Seeds an entry fetched `age` seconds ago.
fn seed_at(cache: &Path, url: &str, body: &str, age: u64) {
    // FNV-1a, 128 bits: the same name on every toolchain.
    let hash = url
        .bytes()
        .fold(0x6c62_272e_07bb_0142_62b8_2175_6295_c58d_u128, |h, b| {
            (h ^ u128::from(b)).wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b)
        });
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs()
        - age;
    let envelope = serde_json::json!({"url": url, "fetched": time, "body": body});
    std::fs::write(
        cache.join(format!("{hash:032x}.json")),
        envelope.to_string(),
    )
    .expect("seed cache");
}

fn setup() -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "catalog-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let cache = path.join("cache/jsonvet/schemastore");
    std::fs::create_dir_all(&cache).expect("cache directory");
    std::fs::create_dir_all(path.join(".git")).expect("project root");
    seed(
        &cache,
        CATALOG,
        &serde_json::json!({"schemas":[{"url":SCHEMA,"fileMatch":["package.json", "rows.jsonl"]}]})
            .to_string(),
    );
    seed(
        &cache,
        SCHEMA,
        r#"{"type":"object","properties":{"port":{"type":"integer"}},"required":["port"]}"#,
    );
    std::fs::write(path.join("package.json"), "{\"port\":\"bad\"}\n").expect("document");
    path
}

fn run(path: &Path, args: &[&str]) -> std::process::Output {
    common::clean_env(&mut Command::new(env!("CARGO_BIN_EXE_jsonvet")))
        .current_dir(path)
        .env("XDG_CACHE_HOME", path.join("cache"))
        .env("LANG", "C")
        .env("LC_ALL", "C")
        .env_remove("JSONVET_LOCALE")
        .args(args)
        .output()
        .expect("run jsonvet")
}

#[test]
fn cached_catalog_rejects_invalid_documents_only_when_enabled() {
    let path = setup();
    assert!(
        run(&path, &["--no-config", "package.json"])
            .status
            .success()
    );
    let result = run(&path, &["--no-config", "--schema-catalog", "package.json"]);
    assert_eq!(result.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&result.stdout).contains("error[schema]"));
    std::fs::write(
        path.join("rows.jsonl"),
        "{\"port\":1}\n{\"port\":\"bad\"}\n",
    )
    .expect("JSON Lines");
    let result = run(&path, &["--no-config", "--schema-catalog", "rows.jsonl"]);
    assert_eq!(result.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&result.stdout).contains("rows.jsonl:2:"));
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn explicit_configured_and_local_schemas_override_catalog() {
    let path = setup();
    std::fs::write(path.join("local.json"), "{}\n").expect("local schema");
    assert!(
        run(
            &path,
            &[
                "--no-config",
                "--schema-catalog",
                "--schema",
                "local.json",
                "package.json"
            ]
        )
        .status
        .success()
    );
    std::fs::write(
        path.join("jsonvet.toml"),
        "schemas = [{files = 'package.json', schema = 'local.json'}]\n",
    )
    .expect("config");
    assert!(
        run(&path, &["--schema-catalog", "package.json"])
            .status
            .success()
    );
    std::fs::write(
        path.join("package.json"),
        "{\"$schema\":\"local.json\",\"port\":\"bad\"}\n",
    )
    .expect("own schema");
    assert!(
        run(&path, &["--no-config", "--schema-catalog", "package.json"])
            .status
            .success()
    );
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn a_missing_cache_home_only_affects_selected_downloads() {
    let path = setup();
    std::fs::write(
        path.join("own.toml"),
        format!("remote-schemas = ['{SCHEMA}']"),
    )
    .expect("download settings");
    std::fs::write(path.join("local.json"), "true").expect("local schema");
    for name in ["one.json", "two.json"] {
        std::fs::write(
            path.join(name),
            serde_json::json!({"$schema": SCHEMA}).to_string(),
        )
        .expect("document");
    }
    for fallback in [None, Some("relative-home")] {
        for (args, code, notes) in [
            (&["package.json"][..], 0, 0),
            (&["--schema", "local.json", "one.json"], 0, 0),
            (&["one.json", "two.json"], 0, 1),
            (
                &["--schema-catalog", "--schema", "local.json", "one.json"],
                0,
                0,
            ),
            (&["--schema-catalog", "one.json", "two.json"], 0, 1),
            (&["--schema-catalog", "package.json"], 2, 0),
        ] {
            let mut command = common::jsonvet_command();
            command
                .current_dir(&path)
                .env_remove("XDG_CACHE_HOME")
                .env_remove("LOCALAPPDATA")
                .env_remove("HOME")
                .env_remove("JSONVET_LOCALE")
                .env("LC_ALL", "C")
                .args(["--config", "own.toml"])
                .args(args);
            if let Some(home) = fallback {
                command.env("HOME", home).env("LOCALAPPDATA", home);
            }
            let result = command.output().expect("run jsonvet");
            let stderr = String::from_utf8_lossy(&result.stderr);
            assert_eq!(result.status.code(), Some(code), "{args:?}: {stderr}");
            assert_eq!(
                stderr.matches("checked without a schema").count(),
                notes,
                "{args:?}: {stderr}"
            );
            assert_eq!(
                stderr.contains("schema downloads need"),
                notes == 1 || code == 2,
                "{args:?}: {stderr}"
            );
        }
    }
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn catalog_precedence_uses_the_fixed_schema_declaration() {
    let path = setup();
    std::fs::write(path.join("local.json"), "{}\n").expect("local schema");
    for (first, last, expected) in [
        ("https://example.com/schema", "local.json", 0),
        ("local.json", "https://example.com/schema", 1),
    ] {
        std::fs::write(
            path.join("package.json"),
            format!(r#"{{"$schema":"{first}","$schema":"{last}","port":"bad"}}"#),
        )
        .expect("duplicate schema declarations");
        let fixed = run(
            &path,
            &[
                "--no-config",
                "--schema-catalog",
                "--fix",
                "--unsafe-fixes",
                "package.json",
            ],
        );
        let checked = run(&path, &["--no-config", "--schema-catalog", "package.json"]);
        assert_eq!(checked.status.code(), Some(expected));
        assert_eq!(fixed.status.code(), checked.status.code());
    }
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn an_unusable_catalog_schema_after_stdin_diagnostics_adds_no_second_json_document() {
    use std::io::Write;
    use std::process::Stdio;

    let path = setup();
    seed(
        &path.join("cache/jsonvet/schemastore"),
        CATALOG,
        r#"{"schemas":[{"url":"http://127.0.0.1/schema","fileMatch":["package.json"]}]}"#,
    );
    std::fs::write(path.join("local.json"), "false").expect("local schema");
    std::fs::write(
        path.join("jsonvet.toml"),
        "schemas = [{files = 'in.json', schema = 'local.json'}]\n",
    )
    .expect("config");
    let mut child = common::clean_env(&mut Command::new(env!("CARGO_BIN_EXE_jsonvet")))
        .current_dir(&path)
        .env("XDG_CACHE_HOME", path.join("cache"))
        .args([
            "--fix",
            "--format",
            "json",
            "--schema-catalog",
            "--stdin-filename",
            "in.json",
            "-",
            "package.json",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run jsonvet");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(b"{}")
        .expect("write input");
    let result = child.wait_with_output().expect("jsonvet exits");
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert_eq!(result.status.code(), Some(1), "{stderr}");
    assert_eq!(stderr.matches("\"schema_version\"").count(), 1, "{stderr}");
    assert!(stderr.contains("\"rule\":\"schema\""), "{stderr}");
    assert!(stderr.contains("unsupported catalog URL"), "{stderr}");
    let inspect = run(
        &path,
        &[
            "--no-config",
            "--schema-catalog",
            "--inspect",
            "package.json",
        ],
    );
    assert!(inspect.status.success(), "{inspect:?}");
    let policy = String::from_utf8_lossy(&inspect.stdout);
    assert!(
        policy.contains("the matching SchemaStore URL is not allowed"),
        "{policy}"
    );
    assert!(!policy.contains("127.0.0.1"), "{policy}");
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn matched_unsupported_origin_is_a_note_and_the_file_is_checked_without_a_schema() {
    let path = setup();
    seed(
        &path.join("cache/jsonvet/schemastore"),
        CATALOG,
        r#"{"schemas":[{"url":"http://127.0.0.1/schema","fileMatch":["package.json"]}]}"#,
    );
    let result = run(&path, &["--no-config", "--schema-catalog", "package.json"]);
    assert_eq!(result.status.code(), Some(0));
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("jsonvet: note: package.json: checked without a schema"),
        "{stderr}"
    );
    assert!(stderr.contains("unsupported catalog URL"), "{stderr}");
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn stale_cache_is_used_with_a_warning_when_the_refresh_fails() {
    let path = setup();
    let cache = path.join("cache/jsonvet/schemastore");
    let week_and_a_day = 8 * 24 * 60 * 60;
    seed_at(
        &cache,
        CATALOG,
        &serde_json::json!({"schemas":[{"url":SCHEMA,"fileMatch":["package.json"]}]}).to_string(),
        week_and_a_day,
    );
    let inspect = run(
        &path,
        &[
            "--no-config",
            "--schema-catalog",
            "--inspect",
            "package.json",
        ],
    );
    assert!(
        String::from_utf8_lossy(&inspect.stdout).contains("no usable fresh cached index"),
        "{inspect:?}"
    );
    // The test transport answers any URL containing "/json" with a canned body that fails catalog
    // parsing, which takes the same stale path as a network failure.
    let result = run(&path, &["--no-config", "--schema-catalog", "package.json"]);
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains(&format!("jsonvet: warning: using stale cached {CATALOG}:")),
        "{stderr}"
    );
    assert_eq!(result.status.code(), Some(1), "{stderr}");
    assert!(String::from_utf8_lossy(&result.stdout).contains("error[schema]"));
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn an_unusable_catalog_schema_does_not_stop_the_other_files() {
    let path = setup();
    let cache = path.join("cache/jsonvet/schemastore");
    seed(
        &cache,
        CATALOG,
        &serde_json::json!({"schemas":[
            {"url":"http://127.0.0.1/schema","fileMatch":["package.json","other.json"]},
            {"url":SCHEMA,"fileMatch":["rows.json"]}
        ]})
        .to_string(),
    );
    std::fs::write(path.join("other.json"), "{,}").expect("document");
    std::fs::write(path.join("rows.json"), "{\"port\":\"bad\"}").expect("document");
    let args = [
        "--no-config",
        "--schema-catalog",
        "package.json",
        "other.json",
    ];
    let result = run(&path, &args);
    let stderr = String::from_utf8_lossy(&result.stderr);
    // Exit 1: other.json is invalid, so it was checked after package.json's note.
    assert_eq!(result.status.code(), Some(1), "{stderr}");
    assert!(
        String::from_utf8_lossy(&result.stdout).contains("other.json"),
        "{stderr}"
    );
    assert_eq!(
        stderr.matches("checked without a schema").count(),
        1,
        "{stderr}"
    );
    let result = run(
        &path,
        &[
            "--no-config",
            "--schema-catalog",
            "package.json",
            "rows.json",
        ],
    );
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert_eq!(result.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("package.json: checked without a schema"),
        "{stderr}"
    );
    assert!(String::from_utf8_lossy(&result.stdout).contains("rows.json"));
    let json = run(
        &path,
        &[
            "--no-config",
            "--format",
            "json",
            "--schema-catalog",
            "package.json",
            "rows.json",
        ],
    );
    assert_eq!(json.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&json.stdout).expect("JSON report");
    let notes = report["notes"].as_array().expect("notes");
    assert_eq!(notes.len(), 1, "{notes:?}");
    let note = notes[0].as_str().expect("note text");
    assert!(
        note.starts_with("package.json: checked without a schema")
            && note.contains("http://127.0.0.1/schema"),
        "{note}"
    );
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn a_catalog_that_cannot_be_loaded_stops_the_run() {
    let path = setup();
    seed(&path.join("cache/jsonvet/schemastore"), CATALOG, "{");
    let result = run(&path, &["--no-config", "--schema-catalog", "package.json"]);
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert_eq!(result.status.code(), Some(2), "{stderr}");
    assert!(!stderr.contains("checked without a schema"), "{stderr}");
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn catalog_schemas_past_the_run_pattern_limit_stop_the_run_without_a_note() {
    let path = setup();
    let cache = path.join("cache/jsonvet/schemastore");
    // Each URL holds "/json", which the test transport answers without a network.
    let urls = [
        "https://www.schemastore.org/json-a.json",
        "https://www.schemastore.org/json-b.json",
    ];
    seed(
        &cache,
        CATALOG,
        &serde_json::json!({"schemas":[
            {"url":urls[0],"fileMatch":["a.json"]},
            {"url":urls[1],"fileMatch":["b.json"]}
        ]})
        .to_string(),
    );
    for (url, name) in urls.iter().zip(["a", "b"]) {
        let patterns: Vec<_> = (0..600)
            .map(|i| serde_json::json!({"pattern": format!("^{name}{i}$")}))
            .collect();
        seed(
            &cache,
            url,
            &serde_json::json!({"anyOf": patterns}).to_string(),
        );
        std::fs::write(path.join(format!("{name}.json")), "\"x\"").expect("document");
    }
    let result = run(
        &path,
        &["--no-config", "--schema-catalog", "a.json", "b.json"],
    );
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert_eq!(result.status.code(), Some(2), "{stderr}");
    assert!(!stderr.contains("checked without a schema"), "{stderr}");
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn inspection_uses_the_cached_catalog_match_without_loading_its_schema() {
    let path = setup();
    let cache = path.join("cache/jsonvet/schemastore");
    let schema = std::fs::read_dir(&cache)
        .expect("cache")
        .map(|entry| entry.expect("entry").path())
        .find(|path| {
            std::fs::read_to_string(path)
                .expect("envelope")
                .contains("properties")
        })
        .expect("schema envelope");
    std::fs::remove_file(&schema).expect("remove cached schema");
    let inspect = run(
        &path,
        &[
            "--no-config",
            "--schema-catalog",
            "--inspect",
            "package.json",
        ],
    );
    assert!(inspect.status.success(), "{inspect:?}");
    assert!(
        String::from_utf8_lossy(&inspect.stdout).contains(SCHEMA),
        "{inspect:?}"
    );
    assert!(!schema.exists());
}

#[test]
fn inspection_matches_the_json_lines_check_when_the_catalog_has_no_match() {
    let path = setup();
    std::fs::write(path.join("local.json"), r#"{"type":"string"}"#).expect("schema");
    std::fs::write(path.join("other.jsonl"), "{\"$schema\":\"local.json\"}\n").expect("document");
    let plain = run(&path, &["--no-config", "--inspect", "other.jsonl"]);
    assert!(
        String::from_utf8_lossy(&plain.stdout)
            .contains("a document $schema does not apply to JSON Lines"),
        "{plain:?}"
    );
    assert!(run(&path, &["--no-config", "other.jsonl"]).status.success());
    let checked = run(&path, &["--no-config", "--schema-catalog", "other.jsonl"]);
    assert!(checked.status.success(), "{checked:?}");
    let inspect = run(
        &path,
        &[
            "--no-config",
            "--schema-catalog",
            "--inspect",
            "other.jsonl",
        ],
    );
    let policy = String::from_utf8_lossy(&inspect.stdout);
    assert!(
        policy.contains("Schema: none (no match in the cached SchemaStore index)"),
        "{inspect:?}"
    );
}
