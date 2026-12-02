use std::{collections::HashSet, io, path::Path};

use jsonvet::{CursorKind, editor_cursor, editor_existing_keys};
use serde_json::{Value, json};

use super::{Client, Document, HoverMarkup, Lines, resolver};
use crate::Incomplete;

const REPLY_BYTES: usize = 256 * 1024;
const PROPERTY: u8 = 10;
const VALUE: u8 = 12;

pub(super) fn answer(
    document: &Document,
    path: &Path,
    params: &Value,
    client: &Client,
    hover: bool,
) -> Value {
    request(document, path, params, client, hover).unwrap_or(Value::Null)
}

fn request(
    document: &Document,
    path: &Path,
    params: &Value,
    client: &Client,
    hover: bool,
) -> Option<Value> {
    let position = params.get("position")?;
    position.get("line")?.as_u64()?;
    position.get("character")?.as_u64()?;
    let editor = document
        .scans
        .editor
        .get_or_init(|| {
            let resolver = resolver(path, &client.roots).ok()?;
            crate::check_file(path, &document.text, resolver, &|_| {}, Incomplete::Read)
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
    let range = lines.span(cursor.span.clone());
    let source = &text[cursor.span.start..at];
    Some(match cursor.kind {
        CursorKind::Hover => {
            let schemas = editor.schema.at_path(&cursor.path);
            let markdown = client.hover_markup == HoverMarkup::Markdown;
            let value = annotation(&schemas, markdown)?;
            let kind = if markdown { "markdown" } else { "plaintext" };
            json!({ "contents": { "kind": kind, "value": value }, "range": range })
        }
        CursorKind::Property { object, has_colon } => {
            let schemas = editor.schema.at_path(&cursor.path);
            let properties: Vec<_> = schemas
                .iter()
                .filter_map(|schema| schema.get("properties")?.as_object())
                .collect();
            let decoded = cursor.decoded_prefix.as_deref();
            let matched = |key: &str| prefix(source, decoded, key).is_some();
            let mut candidates = properties
                .iter()
                .flat_map(|props| props.keys().map(String::as_str))
                .filter(|&key| matched(key))
                .peekable();
            if candidates.peek().is_none() {
                return Some(json!([]));
            }
            let existing = editor_existing_keys(
                text,
                editor.config.dialect(),
                object,
                cursor.span.start,
                |key| matched(key) && properties.iter().any(|map| map.contains_key(key)),
            );
            completions(
                source,
                decoded,
                &range,
                if has_colon { "" } else { ": " },
                PROPERTY,
                candidates
                    .filter(|name| !existing.contains(*name))
                    .map(Candidate::Property),
            )
        }
        CursorKind::Value => completions(
            source,
            cursor.decoded_prefix.as_deref(),
            &range,
            "",
            VALUE,
            editor
                .schema
                .enum_values(&cursor.path)
                .into_iter()
                .map(Candidate::Enum),
        ),
    })
}

/// Keep each schema's annotations in their own block rather than pairing different alternatives.
fn annotation(schemas: &[&Value], markdown: bool) -> Option<String> {
    let mut result = String::new();
    for schema in schemas {
        let field = |key| schema.get(key)?.as_str().filter(|s| !s.trim().is_empty());
        let title = field("title");
        let description = field("description").filter(|d| Some(*d) != title);
        if title.is_none() && description.is_none() {
            continue;
        }
        if !result.is_empty() {
            result.push_str("\n\n---\n\n");
        }
        let separator = if title.is_some() && description.is_some() {
            "\n\n"
        } else {
            ""
        };
        let block = title
            .unwrap_or_default()
            .chars()
            .chain(separator.chars())
            .chain(description.unwrap_or_default().chars());
        for c in block {
            // Any Unicode character takes at most six bytes including JSON or Markdown escapes.
            if result.len() >= (REPLY_BYTES - 256) / 6 {
                result.push('…');
                return Some(result);
            }
            if markdown && c.is_ascii_punctuation() {
                result.push('\\');
            }
            result.push(c);
        }
    }
    (!result.is_empty()).then_some(result)
}

enum Candidate<'a> {
    Property(&'a str),
    Enum(&'a Value),
}

impl<'a> Candidate<'a> {
    fn name(&self) -> Option<&'a str> {
        match self {
            Self::Property(name) => Some(name),
            Self::Enum(value) => value.as_str(),
        }
    }

    fn literal(&self) -> Option<String> {
        let mut bytes = Limited(Vec::new());
        match self {
            Self::Property(name) => serde_json::to_writer(&mut bytes, name),
            Self::Enum(value) => serde_json::to_writer(&mut bytes, value),
        }
        .ok()?;
        String::from_utf8(bytes.0).ok()
    }
}

struct Limited(Vec<u8>);

impl io::Write for Limited {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() > REPLY_BYTES - self.0.len() {
            return Err(io::Error::other("completion candidate exceeds reply limit"));
        }
        self.0.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

enum Prefix<'a> {
    Name(&'a str),
    Literal,
}

/// Check ordinary typed strings without serializing every name or enum entry. An unfinished
/// escape can only be compared to the candidate's JSON spelling.
fn prefix<'a>(source: &str, decoded: Option<&str>, name: &'a str) -> Option<Prefix<'a>> {
    if let Some(decoded) = decoded {
        Some(Prefix::Name(name.strip_prefix(decoded)?))
    } else if source.starts_with(['"', '\'']) {
        Some(Prefix::Literal)
    } else {
        Some(Prefix::Name(name.strip_prefix(source)?))
    }
}

/// The number of bytes `serde_json` writes between this string's quotes.
fn escaped_bytes(text: &str) -> usize {
    text.bytes()
        .map(|byte| match byte {
            b'"' | b'\\' | b'\t' | b'\r' | b'\n' | 8 | 12 => 2,
            0..=31 => 6,
            _ => 1,
        })
        .sum()
}

fn completions<'a>(
    source: &str,
    decoded: Option<&str>,
    range: &Value,
    suffix: &str,
    kind: u8,
    candidates: impl Iterator<Item = Candidate<'a>>,
) -> Value {
    let mut budget = REPLY_BYTES - 256;
    if source.len() > budget {
        return json!([]);
    }
    let empty_item = json!({
        "label": "", "kind": kind, "filterText": "",
        "textEdit": { "range": range, "newText": "" },
    });
    let overhead = empty_item.to_string().len() + 1;
    let mut items = Vec::new();
    let mut seen = HashSet::new();
    for candidate in candidates {
        let name = candidate.name();
        let rest = match name {
            Some(name) => match prefix(source, decoded, name) {
                Some(rest) => rest,
                None => continue,
            },
            None if source.starts_with(['"', '\'']) => continue,
            None => Prefix::Literal,
        };
        let Some(literal) = candidate.literal() else {
            continue;
        };
        let filter = if let Prefix::Name(rest) = rest {
            if source.is_empty() && kind == VALUE {
                literal.clone()
            } else {
                format!("{source}{rest}")
            }
        } else if source.starts_with('\'') && literal.starts_with('"') {
            format!("'{}'", literal[1..literal.len() - 1].replace('\'', "\\'"))
        } else {
            literal.clone()
        };
        if !filter.starts_with(source) {
            continue;
        }
        let label = if kind == PROPERTY {
            name.filter(|name| !name.contains(['\r', '\n']))
                .unwrap_or(&literal)
        } else {
            &literal
        };
        let edit = format!("{literal}{suffix}");
        let bytes = overhead + escaped_bytes(label) + escaped_bytes(&filter) + escaped_bytes(&edit);
        if bytes > REPLY_BYTES - 256 || seen.contains(&literal) {
            continue;
        }
        if bytes > budget {
            return json!({ "isIncomplete": true, "items": items });
        }
        budget -= bytes;
        items.push(json!({
            "label": label,
            "kind": kind,
            "filterText": filter,
            "textEdit": { "range": range, "newText": edit },
        }));
        seen.insert(literal);
    }
    Value::Array(items)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Candidate, PROPERTY, REPLY_BYTES, annotation, completions, escaped_bytes};

    #[test]
    fn schema_review_keeps_escaped_replies_within_the_wire_budget() {
        let controls = (0..=127).map(char::from).collect::<String>() + "é🌙";
        assert_eq!(
            escaped_bytes(&controls),
            json!(controls).to_string().len() - 2
        );
        let big = "\u{7}".repeat(48_000);
        let medium = "\u{7}".repeat(18_000);
        let second = format!("{medium}b");
        let reply = completions(
            "",
            None,
            &json!({}),
            ": ",
            PROPERTY,
            [big.as_str(), medium.as_str(), second.as_str()]
                .into_iter()
                .map(Candidate::Property),
        );
        assert_eq!(reply, json!([]));
        let medium = "\u{7}".repeat(10_000);
        let second = format!("{medium}b");
        let reply = completions(
            "",
            None,
            &json!({}),
            ": ",
            PROPERTY,
            [medium.as_str(), second.as_str()]
                .into_iter()
                .map(Candidate::Property),
        );
        assert_eq!(reply["isIncomplete"], true);
        assert_eq!(reply["items"].as_array().map(Vec::len), Some(1));
        assert!(serde_json::to_vec(&reply).expect("reply").len() < REPLY_BYTES);
        for markdown in [false, true] {
            let schema = json!({"title": "\u{7}é*".repeat(90_000)});
            let hover = annotation(&[&schema], markdown).expect("hover");
            assert!(hover.ends_with('…'));
            assert!(
                serde_json::to_vec(&json!({"contents": {"value": hover}}))
                    .expect("reply")
                    .len()
                    < REPLY_BYTES
            );
        }
    }
}
