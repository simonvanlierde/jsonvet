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
            let schemas = &client.schemas;
            crate::check_file(path, &document.text, resolver, schemas, &|_| {}, |_, _| {})
                .ok()?
                .2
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
        CursorKind::Value { object } => {
            let ranked = schema.enum_values(&cursor.path, || {
                scalar_siblings(text, &editor.config, object, cursor.span.clone())
            });
            let rank = |index| match ranked.preferred {
                0 => Rank::Plain,
                preferred if index < preferred => Rank::Preferred,
                _ => Rank::Other,
            };
            completions(
                source,
                cursor.decoded_prefix.as_deref(),
                &range,
                "",
                VALUE,
                ranked
                    .values
                    .iter()
                    .enumerate()
                    .map(|(index, &value)| Candidate::Enum(value, rank(index), index)),
            )
        }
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
    /// The index keeps the ranked order, which clients otherwise replace with label order.
    Enum(&'a Value, Rank, usize),
}

#[derive(Clone, Copy, PartialEq)]
enum Rank {
    Plain,
    Preferred,
    Other,
}

impl<'a> Candidate<'a> {
    fn name(&self) -> Option<&'a str> {
        match self {
            Self::Property(name) => Some(name),
            Self::Enum(value, ..) => value.as_str(),
        }
    }

    fn literal(&self) -> Option<String> {
        let mut bytes = Limited::new(Vec::new(), REPLY_BYTES);
        match self {
            Self::Property(name) => serde_json::to_writer(&mut bytes, name),
            Self::Enum(value, ..) => serde_json::to_writer(&mut bytes, value),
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
        let mut item = json!({
            "label": label,
            "kind": kind,
            "filterText": filter,
            "textEdit": { "range": range, "newText": edit },
        });
        if let Candidate::Enum(_, rank, index) = candidate {
            // Fixed-width hex sorts as text in numeric order for any enum size.
            item["sortText"] = json!(format!("{index:08x}"));
            // Preferred values come first, so the first item sent is the best guess.
            if rank == Rank::Preferred && items.is_empty() {
                item["preselect"] = json!(true);
            }
            if rank == Rank::Other {
                item["detail"] = json!("Doesn't match the other members");
            }
        }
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

    use super::{
        Annotation, Candidate, PROPERTY, REPLY_BYTES, Rank, VALUE, annotation, completions,
    };

    fn property_items(names: &[&str]) -> serde_json::Value {
        let candidates = names.iter().map(|&name| Candidate::Property(name));
        completions("", None, &json!({}), ": ", PROPERTY, candidates)
    }

    /// Each item costs its serialized length plus one byte for the separating comma.
    #[test]
    fn completion_items_fill_the_reply_budget_exactly() {
        const ITEMS_BYTES: usize = REPLY_BYTES - 256;
        let length = |name: &str| {
            serde_json::to_vec(&property_items(&[name])[0])
                .expect("item")
                .len()
        };
        // A plain character adds 3 bytes to an item and a quote adds 8, so any length is reachable.
        let sized = |target: usize| {
            (0..3)
                .map(|quotes| "\"".repeat(quotes))
                .find_map(|quotes| {
                    let rest = target.checked_sub(length(&quotes))?;
                    (rest % 3 == 0).then(|| format!("{quotes}{}", "a".repeat(rest / 3)))
                })
                .expect("reachable length")
        };
        let fits = sized(ITEMS_BYTES - 1);
        assert_eq!(length(&fits), ITEMS_BYTES - 1);
        assert_eq!(property_items(&[&fits]).as_array().map(Vec::len), Some(1));
        assert_eq!(property_items(&[&sized(ITEMS_BYTES)]), json!([]));
        let (first, second) = (sized(1000), sized(ITEMS_BYTES - 1001 - 1));
        let both = property_items(&[&first, &second]);
        assert_eq!(
            both.as_array().map(Vec::len),
            Some(2),
            "budget spent exactly"
        );
        let over = property_items(&[&first, &sized(ITEMS_BYTES - 1001)]);
        assert_eq!(over["isIncomplete"], true);
        assert_eq!(over["items"].as_array().map(Vec::len), Some(1));
    }

    #[test]
    fn completion_sends_each_enum_value_once() {
        let (a, b) = (json!("a"), json!("b"));
        let items = completions(
            "",
            None,
            &json!({}),
            "",
            VALUE,
            [&a, &b, &a]
                .into_iter()
                .enumerate()
                .map(|(index, value)| Candidate::Enum(value, Rank::Plain, index)),
        );
        let labels: Vec<_> = items
            .as_array()
            .expect("items")
            .iter()
            .map(|item| &item["label"])
            .collect();
        assert_eq!(labels, [&json!("\"a\""), &json!("\"b\"")]);
    }

    #[test]
    fn completion_labels_and_filters_match_the_cursor() {
        let properties = property_items(&["alpha"]);
        assert_eq!(properties[0]["label"], "alpha");
        assert_eq!(properties[0]["filterText"], "alpha");

        for (value, source, decoded, filter) in [
            ("alpha", "", None, r#""alpha""#),
            ("alpha", r#""al"#, Some("al"), r#""alpha"#),
            ("\u{7}", r#""\u000"#, None, r#""\u0007""#),
            ("\u{7}", r"'\u000", None, r"'\u0007'"),
        ] {
            let value = json!(value);
            let literal = value.to_string();
            let items = completions(
                source,
                decoded,
                &json!({}),
                "",
                VALUE,
                std::iter::once(Candidate::Enum(&value, Rank::Plain, 0)),
            );
            assert_eq!(items[0]["label"], literal);
            assert_eq!(items[0]["filterText"], filter);
            assert_eq!(items[0]["textEdit"]["newText"], literal);
        }
    }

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
            let title = "\u{7}".repeat(48_000);
            let hover = annotation(
                std::iter::once(Annotation {
                    title: Some(&title),
                    description: None,
                }),
                markdown,
            )
            .expect("hover");
            assert_eq!(
                hover.strip_suffix('…').map(str::len),
                Some((REPLY_BYTES - 256) / 6),
            );
            assert!(
                serde_json::to_vec(&json!({"contents": {"value": hover}}))
                    .expect("reply")
                    .len()
                    < REPLY_BYTES
            );
        }
    }
}
