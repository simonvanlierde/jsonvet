use std::{collections::HashSet, path::Path};

use jsonvet::{CursorKind, editor_cursor};
use serde_json::{Value, json};

use super::{Client, Document, Lines, resolver};

pub(super) fn answer(
    document: &Document,
    path: &Path,
    params: &Value,
    client: &Client,
    hover: bool,
) -> Value {
    let Some(result) = (|| {
        let position = params.get("position")?;
        position.get("line")?.as_u64()?;
        position.get("character")?.as_u64()?;
        let editor = document
            .scans
            .editor
            .get_or_init(|| {
                // A queued request may arrive between a skipped check and the check that replaces it.
                let resolver = resolver(path, &client.roots).ok()?;
                crate::check_file(path, &document.text, resolver, &|_| {})
                    .ok()?
                    .1
            })
            .as_ref()?;
        let text = &document.text;
        let lines = Lines::new(text, client.utf8);
        let at = lines.offset(Some(position));
        let cursor = editor_cursor(text, &editor.config, at, hover)?;
        // An LSP completion edit must be on the same line as the request position.
        if !hover && text[cursor.span.clone()].contains(['\r', '\n']) {
            return None;
        }
        let schemas = editor.schema.at_path(&cursor.path);
        let range = lines.span(cursor.span.clone());
        let source = &text[cursor.span.start..at];
        Some(match cursor.kind {
            CursorKind::Hover => {
                let value = annotation(&schemas)?;
                json!({ "contents": { "kind": "plaintext", "value": value }, "range": range })
            }
            CursorKind::Property {
                existing,
                has_colon,
            } => {
                let names = schemas
                    .iter()
                    .filter_map(|schema| schema.get("properties")?.as_object())
                    .flat_map(|props| props.keys())
                    .filter(|name| !existing.contains(name.as_str()));
                let mut seen = HashSet::new();
                completions(
                    source,
                    cursor.decoded_prefix.as_deref(),
                    &range,
                    if has_colon { "" } else { ": " },
                    10,
                    names
                        .filter(|name| seen.insert(*name))
                        .map(|name| (Some(name.as_str()), json!(name).to_string())),
                )
            }
            CursorKind::Value => {
                let values = schemas
                    .iter()
                    .filter_map(|schema| schema.get("enum")?.as_array())
                    .flatten();
                let mut seen = HashSet::new();
                completions(
                    source,
                    cursor.decoded_prefix.as_deref(),
                    &range,
                    "",
                    20,
                    values
                        .filter(|value| seen.insert(*value))
                        .map(|value| (value.as_str(), value.to_string())),
                )
            }
        })
    })() else {
        return Value::Null;
    };
    result
}

fn annotation(schemas: &[&Value]) -> Option<String> {
    let field = |key| {
        schemas
            .iter()
            .filter_map(|schema| schema.get(key)?.as_str())
            .find(|s| !s.trim().is_empty())
    };
    match (field("title"), field("description")) {
        (Some(title), Some(description)) if title != description => {
            Some(format!("{title}\n\n{description}"))
        }
        (Some(text), _) | (_, Some(text)) => Some(text.to_owned()),
        _ => None,
    }
}

/// Keep each reply bounded. Prefix matching lets a further keystroke find candidates beyond
/// a full first page and lets JSON5 single-quoted or bare input match double-quoted edits.
fn completions<'a>(
    source: &str,
    decoded: Option<&str>,
    range: &Value,
    suffix: &str,
    kind: u8,
    candidates: impl Iterator<Item = (Option<&'a str>, String)>,
) -> Value {
    let mut budget = 256 * 1024;
    let mut items = Vec::new();
    let mut incomplete = false;
    for (name, literal) in candidates {
        let label = if kind == 10 {
            name.filter(|name| !name.contains(['\r', '\n']))
                .unwrap_or(&literal)
        } else {
            &literal
        };
        let filter = if let Some(decoded) = decoded {
            let Some(rest) = name.and_then(|name| name.strip_prefix(decoded)) else {
                continue;
            };
            format!("{source}{rest}")
        } else {
            let filter = match source.as_bytes().first() {
                Some(b'\'') if literal.starts_with('"') => {
                    format!("'{}'", literal[1..literal.len() - 1].replace('\'', "\\'"))
                }
                Some(b'"') => literal.clone(),
                _ => label.to_owned(),
            };
            if !filter.starts_with(source) {
                continue;
            }
            filter
        };
        let bytes = label.len() + literal.len() + filter.len() + 256;
        if bytes > budget {
            incomplete = true;
            if bytes > 256 * 1024 {
                continue;
            }
            break;
        }
        budget -= bytes;
        items.push(json!({
            "label": label,
            "kind": kind,
            "filterText": filter,
            "textEdit": { "range": range, "newText": format!("{literal}{suffix}") },
        }));
    }
    if incomplete {
        json!({ "isIncomplete": true, "items": items })
    } else {
        Value::Array(items)
    }
}
