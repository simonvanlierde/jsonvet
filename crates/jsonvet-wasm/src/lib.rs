//! The jsonvet library as WebAssembly, for the browser playground in `playground/`.

use std::collections::HashSet;
use std::fmt::Write;

use jsonvet::{Config, Dialect, FormatError, FormatOptions, Indent, RelatedKind, Rule, Utf16Index};
use wasm_bindgen::prelude::wasm_bindgen;

/// Check `text` in the dialect named `dialect` (a name or alias the CLI accepts, such as `json5`)
/// and return its problems as a JSON array, in document order. Each problem is an object with
/// `line` and `column` (1-based, columns in code points), `index` (where the problem starts, in
/// UTF-16 units, which is how a browser indexes the text), `severity`, `rule`, `message`, `path`
/// (the JSONPath of a duplicate key, otherwise `null`) and `related`: the other places the problem
/// names, as in the CLI's `--format json`, each with `message` (`first copy`, `opened here` or
/// `starts here`), `line`, `column`, `offset` (in bytes) and `index`. An unknown dialect is an
/// error.
///
/// # Errors
///
/// The message for an unknown dialect, which lists the known ones.
#[wasm_bindgen]
pub fn check(text: &str, dialect: &str) -> Result<String, String> {
    let dialect = dialect.parse::<Dialect>().map_err(|e| e.to_string())?;
    let report = jsonvet::check(text, &Config::new(dialect));
    let mut out = String::from("[");
    // Problems are ordered; related places may jump back across a long string.
    let (mut here, mut there) = (Utf16Index::default(), Utf16Index::default());
    for (i, problem) in report.problems().iter().enumerate() {
        let offset = problem.offset().min(text.len());
        let at = report.location(offset);
        if i > 0 {
            out.push(',');
        }
        // Writing to a String cannot fail.
        let _ = write!(
            out,
            r#"{{"line":{},"column":{},"index":{},"severity":"{}","rule":"{}","message":"#,
            at.line,
            at.column,
            here.at(text, offset),
            problem.severity(),
            problem.rule()
        );
        string(&mut out, &problem.to_string());
        out.push_str(r#","path":"#);
        match problem.path() {
            Some(path) => string(&mut out, path),
            None => out.push_str("null"),
        }
        out.push_str(r#","related":["#);
        if let Some(related) = problem.related() {
            let offset = related.offset.min(text.len());
            let at = report.location(offset);
            let label = match related.kind {
                RelatedKind::FirstOccurrence => "first copy",
                RelatedKind::Opened => "opened here",
                // NOTE: `RelatedKind` is non-exhaustive; `Start` is the only other kind so far.
                _ => "starts here",
            };
            let _ = write!(
                out,
                r#"{{"message":"{label}","line":{},"column":{},"offset":{offset},"index":{}}}"#,
                at.line,
                at.column,
                there.at(text, offset)
            );
        }
        out.push_str("]}");
    }
    out.push(']');
    Ok(out)
}

/// Fix the problems in `text` that have a mechanical fix, as `--fix` does, or with `unsafe_fixes`
/// also as `--unsafe-fixes` does (duplicate keys, keeping the last). Returns `null` when there is
/// nothing to fix, or the text has a syntax error the fixes would not remove, otherwise an object
/// with `text` (the fixed text) and `fixes`: each with `rule`, `index` (where the problem was in
/// the original text, in UTF-16 units), `safe` and `problems`: the `index` of each problem the fix
/// targets, so a caller need not match them by rule or message. Some can lie after a trailing
/// comma where `check` reports only syntax errors. Problems inside a member the fix drops are not
/// listed.
/// A duplicate-key fix also has `key`, the same for every fix of one key and different for each
/// key. Only the first of them in `fixes` lists its `problems`, the key's later copies, and the
/// others have `[]`, so m copies take O(m) output, not O(m^2). `only`, when not empty, limits the
/// fixes to those whose `index` it lists, which is how one correction's fix is applied.
///
/// # Errors
///
/// The message for an unknown dialect.
#[wasm_bindgen]
pub fn fix(text: &str, dialect: &str, unsafe_fixes: bool, only: &[u32]) -> Result<String, String> {
    let config = Config::new(dialect.parse::<Dialect>().map_err(|e| e.to_string())?);
    // The fixes name byte offsets: walk the text once to turn the listed UTF-16 indexes into them.
    let bytes: Vec<usize> = if only.is_empty() {
        Vec::new()
    } else {
        let mut only = only.to_vec();
        only.sort_unstable();
        let (mut units, mut found) = (0_u32, Vec::new());
        for (byte, c) in text.char_indices() {
            if only.binary_search(&units).is_ok() {
                found.push(byte);
            }
            units += u32::try_from(c.len_utf16()).unwrap_or(2);
        }
        // A missing final newline is reported at the end of the text, past every character.
        if only.binary_search(&units).is_ok() {
            found.push(text.len());
        }
        found
    };
    // Indexes that name no character leave nothing to fix, rather than every fix.
    let only = (!only.is_empty()).then_some(bytes.as_slice());
    let Ok(fixed) = jsonvet::try_fix(text, &config, unsafe_fixes, only) else {
        return Ok("null".to_owned());
    };
    let mut out = String::from(r#"{"text":"#);
    string(&mut out, &fixed.text);
    out.push_str(r#","fixes":["#);
    let (mut at, mut of) = (Utf16Index::default(), Utf16Index::default());
    // The keys whose fix already listed the shared later copies, by byte offset.
    let mut listed = HashSet::new();
    for (i, fix) in fixed.fixes.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            r#"{{"rule":"{}","index":{},"safe":{},"#,
            fix.rule,
            at.at(text, fix.offset.min(text.len())),
            fix.safe
        );
        let mut problems = fix.problems();
        if fix.rule == Rule::DuplicateKey
            && let Some(&key) = problems.first()
        {
            let _ = write!(out, r#""key":{},"#, of.at(text, key.min(text.len())));
            if !listed.insert(key) {
                problems = &[];
            }
        }
        out.push_str(r#""problems":["#);
        for (j, &problem) in problems.iter().enumerate() {
            let sep = if j > 0 { "," } else { "" };
            let _ = write!(out, "{sep}{}", of.at(text, problem.min(text.len())));
        }
        out.push_str("]}");
    }
    out.push_str("]}");
    Ok(out)
}

/// The nesting `format` accepts: it recurses once per level, and a wasm module has a 1 MiB stack,
/// where an overflow is a trap, not an error. Matches `serde_json`'s recursion limit.
const FORMAT_MAX_DEPTH: usize = 128;

/// Format `text` as `jsonvet fmt` does. `indent` is the spaces for one level, 0 for a tab; `width`
/// the most columns a container may take on one line; `normalize_json5` applies to JSON5 only;
/// `fill_numbers` fills number arrays; `sort_keys` sorts object keys.
///
/// # Errors
///
/// The reason nothing was formatted: an unknown dialect, a syntax error (as `line:column message`),
/// a text nested deeper than 128 levels, a text whose output would be too large, or a layout that would change a suppression's targets.
#[wasm_bindgen]
#[expect(
    clippy::too_many_arguments,
    clippy::fn_params_excessive_bools,
    reason = "one plain argument for each [format] setting, as JavaScript calls it"
)]
pub fn format(
    text: &str,
    dialect: &str,
    indent: u32,
    width: u32,
    bracket_spacing: bool,
    normalize_json5: bool,
    fill_numbers: bool,
    sort_keys: bool,
) -> Result<String, String> {
    let config = Config::new(dialect.parse::<Dialect>().map_err(|e| e.to_string())?)
        .max_depth(FORMAT_MAX_DEPTH);
    let options = FormatOptions {
        indent: if indent == 0 {
            Indent::Tab
        } else {
            Indent::Spaces(indent as usize)
        },
        width: width as usize,
        normalize_json5,
        bracket_spacing,
        fill_numbers,
        sort_keys,
    };
    jsonvet::format(text, &config, &options).map_err(|e| match &e {
        FormatError::Syntax(report) => report.problems().first().map_or_else(String::new, |p| {
            let at = report.location(p.offset().min(text.len()));
            format!("{}:{} {p}", at.line, at.column)
        }),
        e => e.to_string(),
    })
}

/// The jsonvet version this build is from, such as `3.2.0`.
#[wasm_bindgen]
#[must_use]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}

/// Append `s` as a JSON string. Keys in a path can hold any character, quotes included.
fn string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c < ' ' => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::{check, fix, format, string};

    #[test]
    fn duplicate_key_in_json5() {
        let text = "{\n  // port\n  \"port\": 80,\n  \"port\": 8080,\n}\n";
        let expected = r#"[{"line":4,"column":3,"index":28,"severity":"error","rule":"duplicate-key","message":"duplicate key $.port","path":"$.port","related":[{"message":"first copy","line":3,"column":3,"offset":14,"index":14}]}]"#;
        assert_eq!(check(text, "json5").as_deref(), Ok(expected));
    }

    #[test]
    fn same_problems_as_the_library() {
        let text = "{\"a\": 1, \"a\": 2, \"b\": [1 2]}";
        let report = jsonvet::check(text, &jsonvet::Config::new(jsonvet::Dialect::Json));
        let out = check(text, "json").unwrap_or_default();
        assert_eq!(report.problems().len(), 2);
        assert_eq!(out.matches("\"rule\":").count(), 2);
        assert_eq!(out.matches("},{").count(), 1, "{out}");
        assert!(out.contains(r#""rule":"syntax""#), "{out}");
        assert!(out.contains(r#""path":null"#), "{out}");
    }

    #[test]
    fn escapes_keys_in_paths() {
        let out = check("{\"a\\\"\\n\": 1, \"a\\\"\\n\": 2}", "json").unwrap_or_default();
        assert!(out.contains(r#""path":"$[\"a\\\"\\n\"]""#), "{out}");
    }

    #[test]
    fn escapes_control_characters() {
        let mut out = String::new();
        string(&mut out, "a\u{1}\u{1f} b");
        assert_eq!(out, r#""a\u0001\u001f b""#);
    }

    #[test]
    fn columns_count_code_points() {
        // `é` and `★` are one code point each: the second key starts at column 11, and at byte
        // column 15.
        let text = "{\"é★\": 1, \"é★\": 2}";
        for dialect in ["jsonc", "json5"] {
            let out = check(text, dialect).unwrap_or_default();
            assert!(
                out.starts_with(r#"[{"line":1,"column":11,"#),
                "{dialect}: {out}"
            );
        }
    }

    #[test]
    fn index_counts_utf16_units() {
        // `😀` is two UTF-16 units and `é` one; the second key's quote is at unit 11, not at byte 15.
        let out = check("{\"😀é\": 1, \"😀é\": 2}", "json").unwrap_or_default();
        assert!(
            out.starts_with(r#"[{"line":1,"column":11,"index":11,"#),
            "{out}"
        );
        // Two problems: the running count carries on from the first.
        let out = check("{\"a\": 1,\n\"a\": 2,\n\"a\": 3}", "json").unwrap_or_default();
        assert!(out.contains(r#""line":2,"column":1,"index":9,"#), "{out}");
        assert!(out.contains(r#""line":3,"column":1,"index":17,"#), "{out}");
    }

    #[test]
    fn json5_counts_a_line_separator_as_a_line_end() {
        let out = check("{\"a\": 1,\u{2028}\"a\": 2}", "json5").unwrap_or_default();
        let expected = r#"[{"line":2,"column":1,"index":9,"severity":"error","rule":"duplicate-key","message":"duplicate key $.a","path":"$.a","related":[{"message":"first copy","line":1,"column":2,"offset":1,"index":1}]}]"#;
        assert_eq!(out, expected);
    }

    // The same texts and strings as playground/smoke.mjs, which checks the built wasm.
    #[test]
    fn the_playground_smoke_texts() {
        let syntax = r#"[{"line":1,"column":10,"index":9,"severity":"error","rule":"duplicate-key","message":"duplicate key $.a","path":"$.a","related":[{"message":"first copy","line":1,"column":2,"offset":1,"index":1}]},{"line":1,"column":25,"index":24,"severity":"error","rule":"syntax","message":"missing `,`","path":null,"related":[]}]"#;
        assert_eq!(
            check("{\"a\": 1, \"a\": 2, \"b\": [1 2]}", "json").as_deref(),
            Ok(syntax)
        );
    }

    #[test]
    fn related_places_count_utf16_units() {
        // `😀` is two units and four bytes, so each first copy's index is two less than its
        // offset. The second problem's first copy comes before the first one's: the count moves
        // back.
        let out =
            check("[\"😀\", {\"a\": 1, \"b\": 1, \"b\": 2, \"a\": 2}]", "json").unwrap_or_default();
        assert!(
            out.contains(r#""related":[{"message":"first copy","line":1,"column":16,"offset":18,"index":16}]"#),
            "{out}"
        );
        assert!(
            out.contains(
                r#""related":[{"message":"first copy","line":1,"column":8,"offset":10,"index":8}]"#
            ),
            "{out}"
        );
    }

    #[test]
    fn an_unclosed_bracket_names_where_it_opened() {
        let out = check("{\"a\": [1,\n", "json").unwrap_or_default();
        assert!(out.contains(r#""rule":"syntax""#), "{out}");
        assert!(
            out.contains(
                r#""related":[{"message":"opened here","line":1,"column":7,"offset":6,"index":6}]"#
            ),
            "{out}"
        );
    }

    #[test]
    fn version_is_the_crates() {
        assert_eq!(super::version(), env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn jsonl_reports_the_line_of_the_record() {
        let out = check("{}\n{\"a\":1,\"a\":2}\n", "jsonl").unwrap_or_default();
        assert!(out.starts_with(r#"[{"line":2,"column":8,"#), "{out}");
        assert_eq!(out.matches("\"rule\":").count(), 1, "{out}");
    }

    #[test]
    fn fix_removes_a_trailing_comma_and_lists_it() {
        let out = fix("[1, 2,]", "json", false, &[]).unwrap_or_default();
        assert_eq!(
            out,
            r#"{"text":"[1, 2]","fixes":[{"rule":"syntax","index":5,"safe":true,"problems":[6]}]}"#
        );
    }

    #[test]
    fn fix_lists_every_fix_it_made() {
        let out = fix("{\"a\": [1,], \"b\": 2,}", "json", false, &[]).unwrap_or_default();
        assert_eq!(
            out,
            r#"{"text":"{\"a\": [1], \"b\": 2}","fixes":[{"rule":"syntax","index":8,"safe":true,"problems":[9]},{"rule":"syntax","index":18,"safe":true,"problems":[19]}]}"#
        );
    }

    #[test]
    fn mixed_line_endings_are_checked_and_fixed_from_their_note() {
        // `😀` is two units, so the CRLF at byte offset 9 is at index 7.
        let text = "[\n\"😀\",\r\n1]";
        let out = check(text, "json").unwrap_or_default();
        assert!(
            out.contains(r#""rule":"mixed-line-endings""#) && out.contains(r#""index":7,"#),
            "{out}"
        );
        assert_eq!(
            fix(text, "json", false, &[7]).as_deref(),
            Ok(
                r#"{"text":"[\u000a\"😀\",\u000a1]","fixes":[{"rule":"mixed-line-endings","index":7,"safe":true,"problems":[7]}]}"#
            )
        );
        assert_eq!(fix(text, "json", false, &[0]).as_deref(), Ok("null"));
    }

    #[test]
    fn fix_keeps_duplicate_keys_unless_asked() {
        let text = "{\"a\": 1, \"a\": 2}";
        assert_eq!(fix(text, "json", false, &[]).as_deref(), Ok("null"));
        let out = fix(text, "json", true, &[]).unwrap_or_default();
        assert!(out.starts_with(r#"{"text":"{\"a\": 2}","#), "{out}");
        assert!(out.contains(r#""safe":false"#), "{out}");
    }

    #[test]
    fn fix_with_only_applies_just_those_fixes() {
        let text = "{\"😀\": [1,], \"b\": [2,]}";
        // Indexes are UTF-16: the first comma is at 9, the second at 20.
        let all = fix(text, "json", false, &[]).unwrap_or_default();
        assert!(
            all.contains(r#""index":9,"#) && all.contains(r#""index":20,"#),
            "{all}"
        );
        let one = fix(text, "json", false, &[20]).unwrap_or_default();
        assert_eq!(
            fix(text, "json", false, &[20, 9, 20]).as_deref(),
            Ok(all.as_str())
        );
        assert!(
            one.starts_with(r#"{"text":"{\"😀\": [1,], \"b\": [2]}""#),
            "{one}"
        );
        assert_eq!(fix(text, "json", false, &[3]).as_deref(), Ok("null"));
    }

    #[test]
    fn a_fix_at_the_end_of_the_text_applies_from_its_note() {
        // A missing final newline is reported just past the last character.
        let text = "{\"a\":1}\n{\"b\":2}";
        let out = fix(text, "jsonl", false, &[15]).unwrap_or_default();
        assert!(
            out.contains(r#""text":"{\"a\":1}\u000a{\"b\":2}\u000a""#),
            "{out}"
        );
    }

    #[test]
    fn fix_leaves_a_syntax_error_and_an_unknown_dialect() {
        assert_eq!(fix("[1 2]", "json", true, &[]).as_deref(), Ok("null"));
        assert!(fix("{}", "yaml", false, &[]).is_err());
    }

    #[test]
    fn format_uses_the_options() {
        let text = "{\"a\":[1,2],\"b\":{}}";
        assert_eq!(
            format(text, "json", 2, 80, true, false, false, false).as_deref(),
            Ok("{ \"a\": [1, 2], \"b\": {} }\n")
        );
        assert_eq!(
            format(text, "json", 4, 10, false, false, false, false).as_deref(),
            Ok("{\n    \"a\": [\n        1,\n        2\n    ],\n    \"b\": {}\n}\n")
        );
        let tab = format(text, "json", 0, 10, true, false, false, false).unwrap_or_default();
        assert!(tab.contains("\n\t\"a\""), "{tab:?}");
        assert_eq!(
            format("[1,2,3,4,5,6,7]", "json", 2, 12, true, false, true, false).as_deref(),
            Ok("[\n  1, 2, 3,\n  4, 5, 6, 7\n]\n")
        );
    }

    #[test]
    fn format_normalizes_json5_only_when_asked() {
        let text = "{'a': 1}";
        assert_eq!(
            format(text, "json5", 2, 80, true, false, false, false).as_deref(),
            Ok("{ 'a': 1 }\n")
        );
        assert_eq!(
            format(text, "json5", 2, 80, true, true, false, false).as_deref(),
            Ok("{ a: 1 }\n")
        );
    }

    #[test]
    fn format_says_why_it_refused() {
        let err = format("{\n\"a\": [1 2]}", "json", 2, 80, true, false, false, false).unwrap_err();
        assert!(err.starts_with("2:"), "{err}");
        assert!(err.contains("missing `,`"), "{err}");
        let deep = format(&"[".repeat(400), "json", 2, 80, true, false, false, false);
        assert!(deep.is_err());
        assert!(format("{}", "yaml", 2, 80, true, false, false, false).is_err());
        let text = "{\"a\":1,\n// jsonvet-ignore duplicate-key\n\"a\":2,\"b\":1,\"b\":2}\n";
        assert_eq!(
            format(text, "jsonc", 2, 80, true, false, false, false).unwrap_err(),
            "not formatted: formatting would change which problems an inline suppression hides"
        );
    }

    #[test]
    fn format_refuses_deep_nesting_on_a_small_stack() {
        // A wasm module has a 1 MiB stack, and an overflow there is a trap, not an error.
        let run = |text: String| {
            std::thread::Builder::new()
                .stack_size(1 << 20)
                .spawn(move || format(&text, "json", 2, 80, true, false, false, false))
                .map_or_else(
                    |e| Err(e.to_string()),
                    |h| h.join().unwrap_or_else(|_| Err("panicked".to_owned())),
                )
        };
        let deep = run(format!("{}{}", "[".repeat(5000), "]".repeat(5000)));
        assert!(deep.unwrap_err().contains("nest"));
        let limit = super::FORMAT_MAX_DEPTH;
        assert!(run(format!("{}{}", "[".repeat(limit), "]".repeat(limit))).is_ok());
    }

    #[test]
    fn a_fix_names_the_problems_check_reports() {
        // The playground shows a correction's fix by its `problems`, never by matching rule or
        // message text. A trailing comma's problem is at the bracket, the fix at the comma.
        let cases = [
            ("\u{feff}[1]", "json", "BOM"),
            ("{}", "jsonl", "final newline"),
            ("[1, 2,]", "json", "trailing comma"),
            ("{\"a\":1,\"a\":2,\"a\":3}", "json", "duplicate keys"),
        ];
        for (text, dialect, what) in cases {
            let index = |out: &str, key: &str| -> Vec<String> {
                out.split(key)
                    .skip(1)
                    .map(|r| r.split([',', ']']).next().unwrap_or("").to_owned())
                    .collect()
            };
            let problems = index(&check(text, dialect).unwrap_or_default(), r#""index":"#);
            let fixed = fix(text, dialect, true, &[]).unwrap_or_default();
            let named = index(&fixed, r#""problems":["#);
            assert!(!problems.is_empty(), "{what}");
            // Only a problem's first index is what `check` lists before its related places.
            for p in problems.iter().take(1) {
                assert!(named.contains(p), "{what}: {p} not in {fixed}");
            }
        }
    }

    #[test]
    fn the_fixes_of_one_key_list_its_copies_once() {
        // Each fix of a key shares its `key`; only the first lists the later copies.
        assert_eq!(
            fix("{\"a\":1,\"a\":2,\"a\":3}", "json", true, &[]).as_deref(),
            Ok(concat!(
                r#"{"text":"{\"a\":3}","fixes":["#,
                r#"{"rule":"duplicate-key","index":1,"safe":false,"key":7,"problems":[7,13]},"#,
                r#"{"rule":"duplicate-key","index":7,"safe":false,"key":7,"problems":[]}]}"#
            ))
        );
    }

    #[test]
    fn trailing_comma_fixes_name_both_syntax_errors() {
        let text = "[[1,],]";
        let problems = check(text, "json").unwrap();
        assert_eq!(problems.matches(r#""rule":"syntax""#).count(), 2);
        assert!(problems.contains(r#""index":4,"severity":"error""#));
        assert!(problems.contains(r#""index":6,"severity":"error""#));
        assert_eq!(
            fix(text, "json", false, &[]).as_deref(),
            Ok(concat!(
                r#"{"text":"[[1]]","fixes":["#,
                r#"{"rule":"syntax","index":3,"safe":true,"problems":[4]},"#,
                r#"{"rule":"syntax","index":5,"safe":true,"problems":[6]}]}"#
            ))
        );
    }

    #[test]
    fn clean_text_and_unknown_dialect() {
        assert_eq!(check("{}", "jsonc").as_deref(), Ok("[]"));
        let err = check("{}", "yaml").unwrap_err();
        assert!(err.starts_with("unknown dialect `yaml`"), "{err}");
    }
}
