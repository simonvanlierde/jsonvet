//! `format` on any text, every dialect and a few option sets: no panic, output that checks clean of
//! syntax errors, and a second pass that changes nothing. Sorting keys keeps every value.
#![no_main]

use std::path::Path;

use jsonvet::{Config, Dialect, FormatOptions, Indent, Rule, check, format, format_file, parse};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| {
    let option_sets = [
        FormatOptions::default(),
        FormatOptions {
            indent: Indent::Tab,
            width: 20,
            bracket_spacing: false,
            normalize_json5: true,
            fill_numbers: true,
            sort_keys: true,
        },
    ];
    for dialect in Dialect::ALL.iter().copied() {
        // `format` recurses once per level; the CLI runs it on a 64 MiB stack, the fuzzer on 8 MiB.
        let config = Config::new(dialect).max_depth(128);
        for options in &option_sets {
            let Ok(out) = format(text, &config, options) else {
                continue;
            };
            assert!(
                check(&out, &config)
                    .problems()
                    .iter()
                    .all(|p| p.rule() != Rule::Syntax),
                "{dialect:?}: {text:?} -> {out:?} has a syntax error"
            );
            if let Ok(again) = format(&out, &config, options) {
                assert_eq!(again, out, "{dialect:?}: {text:?} -> {out:?}");
            }
            if options.sort_keys
                && let (Some(before), Some(after)) = (kinds(text, &config), kinds(&out, &config))
            {
                assert_eq!(
                    before, after,
                    "{dialect:?}: {text:?} -> {out:?} lost or added a value"
                );
            }
        }
    }
    let path = Path::new("input.json");
    let dialect = Dialect::for_path_and_text(path, text).expect("a .json dialect");
    let config = Config::new(dialect).max_depth(128);
    if let Ok(out) = format_file(path, text, &config, &option_sets[0]).map(|f| f.text) {
        assert_eq!(Dialect::for_path_and_text(path, &out), Some(dialect));
        assert!(
            check(&out, &config)
                .problems()
                .iter()
                .all(|p| p.rule() != Rule::Syntax),
            "{dialect:?}: {text:?} -> {out:?} has a syntax error"
        );
        if let Ok(again) = format_file(path, &out, &config, &option_sets[0]).map(|f| f.text) {
            assert_eq!(again, out, "{dialect:?}: {text:?} -> {out:?}");
        }
    }
});

/// The kinds of a document's parse events, sorted, so a reordering compares equal.
fn kinds(text: &str, config: &Config) -> Option<Vec<String>> {
    let mut kinds: Vec<String> = parse(text, config)
        .1?
        .into_iter()
        .map(|e| format!("{:?}", e.kind))
        .collect();
    kinds.sort_unstable();
    Some(kinds)
}
