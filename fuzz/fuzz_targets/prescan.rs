//! Any text and a file name: when the document's first top-level `$schema` holds a path, the
//! pre-scan that decides whether to parse for it must say so. A miss skips the schema without a
//! word.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&which, rest)) = data.split_first() else {
        return;
    };
    let name = ["i.json", "i.jsonc", "i.json5", "i.jsonl"][usize::from(which & 3)];
    let text = String::from_utf8_lossy(rest);
    assert!(!jsonvet_cli::prescan_misses(name, &text), "{text:?}");
});
