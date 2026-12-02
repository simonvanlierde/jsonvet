use std::{collections::HashSet, io, path::Path};

use jsonvet::{CursorKind, editor_cursor, editor_existing_keys};
use serde_json::{Value, json};

use super::{Client, Document, HoverMarkup, Lines, resolver};
use crate::schema::assistance::{Annotation, scalar_siblings};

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
    let range = lines.span(cursor.span.clone());
    let source = &text[cursor.span.start..at];
    let schema = editor.assistance()?;
    Some(match cursor.kind {
        CursorKind::Hover => {
            let markdown = client.hover_markup == HoverMarkup::Markdown;
            let value = annotation(schema.annotations(&cursor.path), markdown)?;
            let kind = if markdown { "markdown" } else { "plaintext" };
            json!({ "contents": { "kind": kind, "value": value }, "range": range })
        }
        CursorKind::Property { object, has_colon } => {
            let properties = schema.properties(&cursor.path);
            let decoded = cursor.decoded_prefix.as_deref();
            let matched = |key: &str| prefix(source, decoded, key).is_some();
            let mut candidates = properties.iter().filter(|&key| matched(key)).peekable();
            if candidates.peek().is_none() {
                return Some(json!([]));
            }
            let existing = editor_existing_keys(
                text,
                editor.config.dialect(),
                object,
                cursor.span.start,
                |key| matched(key) && properties.contains(key),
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
        CursorKind::Value { object } => completions(
            source,
            cursor.decoded_prefix.as_deref(),
            &range,
            "",
            VALUE,
            schema
                .enum_values(&cursor.path, || {
                    scalar_siblings(text, &editor.config, object, cursor.span.clone())
                })
                .into_iter()
                .map(Candidate::Enum),
        ),
    })
}

/// Keep each schema's annotations in their own block rather than pairing different alternatives.
fn annotation<'a>(
    annotations: impl Iterator<Item = Annotation<'a>>,
    markdown: bool,
) -> Option<String> {
    let mut result = String::new();
    for Annotation { title, description } in annotations {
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
        let mut bytes = Limited::new(Vec::new(), REPLY_BYTES);
        match self {
            Self::Property(name) => serde_json::to_writer(&mut bytes, name),
            Self::Enum(value) => serde_json::to_writer(&mut bytes, value),
        }
        .ok()?;
        String::from_utf8(bytes.output).ok()
    }
}

struct Limited<W> {
    output: W,
    remaining: usize,
}

impl<W> Limited<W> {
    fn new(output: W, remaining: usize) -> Self {
        Self { output, remaining }
    }
}

impl<W: io::Write> io::Write for Limited<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() > self.remaining {
            return Err(io::Error::other("completion exceeds reply limit"));
        }
        let written = self.output.write(data)?;
        self.remaining -= written;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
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

fn completions<'a>(
    source: &str,
    decoded: Option<&str>,
    range: &Value,
    suffix: &str,
    kind: u8,
    candidates: impl Iterator<Item = Candidate<'a>>,
) -> Value {
    const ITEMS_BYTES: usize = REPLY_BYTES - 256;
    let mut budget = ITEMS_BYTES;
    if source.len() > budget {
        return json!([]);
    }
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
        if seen.contains(&literal) {
            continue;
        }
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
        let item = json!({
            "label": label,
            "kind": kind,
            "filterText": filter,
            "textEdit": { "range": range, "newText": edit },
        });
        let mut wire = Limited::new(io::sink(), ITEMS_BYTES - 1);
        if serde_json::to_writer(&mut wire, &item).is_err() {
            continue;
        }
        let bytes = ITEMS_BYTES - wire.remaining;
        if bytes > budget {
            return json!({ "isIncomplete": true, "items": items });
        }
        budget -= bytes;
        items.push(item);
        seen.insert(literal);
    }
    Value::Array(items)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Annotation, Candidate, PROPERTY, REPLY_BYTES, annotation, completions};

    #[test]
    fn schema_review_keeps_escaped_replies_within_the_wire_budget() {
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
            let title = "\u{7}é*".repeat(90_000);
            let hover = annotation(
                std::iter::once(Annotation {
                    title: Some(&title),
                    description: None,
                }),
                markdown,
            )
            .expect("hover");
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
