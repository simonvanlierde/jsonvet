//! The input split into a schema and an instance at the first NUL (or the middle, with none),
//! checked as `--schema` does, offline: the schema loads or is refused with a message, and the
//! instance's findings stay within the caps of ADR 0010: at most 100 errors and one summary per
//! document, each at an offset inside the text. A hang or an out-of-memory exit is a cap that
//! failed, since no wall-clock timeout backs them up.
#![no_main]

use libfuzzer_sys::fuzz_target;

// Smaller than the CLI's 64 MiB schema limit, to keep each run quick.
const MAX_SCHEMA_BYTES: usize = 1 << 20;

fuzz_target!(|data: &[u8]| {
    let Some((&which, data)) = data.split_first() else {
        return;
    };
    let at = data.iter().position(|&b| b == 0).unwrap_or(data.len() / 2);
    let (schema, instance) = data.split_at(at);
    let instance = instance.strip_prefix(&[0]).unwrap_or(instance);
    if schema.len() > MAX_SCHEMA_BYTES {
        return;
    }
    let schema = String::from_utf8_lossy(schema);
    let instance = String::from_utf8_lossy(instance);
    let name = ["i.json", "i.jsonc", "i.json5", "i.jsonl"][usize::from(which & 3)];
    let Ok(found) = jsonvet_cli::check_schema_text(&schema, name, &instance) else {
        return;
    };
    // A JSON Lines file holds one document a line; the others hold one.
    let documents = if name == "i.jsonl" { instance.lines().count() + 1 } else { 1 };
    assert!(found.len() <= documents * 101, "{} findings", found.len());
    assert!(found.iter().all(|&(offset, _)| offset <= instance.len()));
    assert!(found.iter().filter(|f| f.1).count() <= documents);
});
