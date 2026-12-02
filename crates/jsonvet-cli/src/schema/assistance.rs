//! Schema annotations and completion candidates for one document path.

use std::{
    cell::OnceCell,
    collections::{HashMap, HashSet},
    hash::{Hash, Hasher},
    ops::Range,
    sync::{Arc, OnceLock},
};

use jsonschema_value::cmp::equal;
use jsonvet::{Config, EditorStep, EventKind, Rule, Severity};
use referencing::{Draft, Registry, Resolver, ResourceRef};
use serde_json::{Map, Value};

use super::{
    Schema,
    fold::number,
    limits::{DEFAULT_BASE, offline_registry, schema_resource},
};

const BRANCHES: [(&str, bool); 3] = [("allOf", true), ("anyOf", false), ("oneOf", false)];

#[derive(Clone)]
struct Node<'a> {
    value: &'a Value,
    resolver: Resolver<'a>,
    draft: Draft,
}

impl<'a> Node<'a> {
    fn child(&self, value: &'a Value) -> Option<Self> {
        let draft = self.draft.detect(value);
        let resolver = self
            .resolver
            .in_subresource(ResourceRef::new(value, draft))
            .ok()?;
        Some(Self {
            value,
            resolver,
            draft,
        })
    }

    fn reference(&self) -> (Option<Self>, bool) {
        let Some(reference) = self.value.get("$ref").and_then(Value::as_str) else {
            return (None, false);
        };
        let replaces = matches!(self.draft, Draft::Draft4 | Draft::Draft6 | Draft::Draft7);
        (self.resolve(reference), replaces)
    }

    fn resolve(&self, reference: &str) -> Option<Self> {
        let (value, resolver, draft) = self.resolver.lookup(reference).ok()?.into_inner();
        Some(Self {
            value,
            resolver,
            draft,
        })
    }

    fn branches(&self) -> impl DoubleEndedIterator<Item = (bool, &'a [Value])> + use<'a> {
        let value = self.value;
        BRANCHES.into_iter().filter_map(move |(keyword, required)| {
            Some((required, value.get(keyword)?.as_array()?.as_slice()))
        })
    }

    fn at(&self, step: &EditorStep<'_>) -> Option<Self> {
        let value = match step {
            EditorStep::Key(name) => self
                .value
                .get("properties")
                .and_then(|props| props.get(name.as_ref()))
                .or_else(|| {
                    // Without evaluating regexes, we cannot tell whether this fallback applies
                    // when the schema also uses patternProperties.
                    if self.value.get("patternProperties").is_some() {
                        return None;
                    }
                    self.value.get("additionalProperties")
                })?,
            EditorStep::Index(index) => {
                let items = self.value.get("items");
                if self.draft.is_known_keyword("prefixItems") {
                    self.value
                        .get("prefixItems")
                        .and_then(|v| v.get(index))
                        .or(items)?
                } else if let Some(tuple) = items.and_then(Value::as_array) {
                    tuple
                        .get(*index)
                        .or_else(|| self.value.get("additionalItems"))?
                } else {
                    items?
                }
            }
        };
        self.child(value)
    }
}

/// Keep only the schema data needed for editor requests, not the compiled validator and regexes.
pub(crate) struct Assistance {
    schema: Arc<Value>,
    registry: OnceLock<Option<Registry<'static>>>,
}

pub(crate) struct PropertyNames<'a>(Vec<&'a Map<String, Value>>);

impl<'a> PropertyNames<'a> {
    pub(crate) fn iter(&self) -> impl Iterator<Item = &'a str> {
        self.0.iter().flat_map(|map| map.keys().map(String::as_str))
    }

    pub(crate) fn contains(&self, name: &str) -> bool {
        self.0.iter().any(|map| map.contains_key(name))
    }
}

pub(crate) struct Annotation<'a> {
    pub(crate) title: Option<&'a str>,
    pub(crate) description: Option<&'a str>,
}

impl Schema {
    pub(crate) fn assistance(&self) -> Assistance {
        Assistance {
            schema: Arc::clone(&self.compiled.schema),
            registry: OnceLock::new(),
        }
    }
}

impl Assistance {
    fn root(&self) -> Option<Node<'_>> {
        let value = self.schema.as_ref();
        let resource = schema_resource(value);
        let draft = resource.draft();
        let base = resource.id().unwrap_or(DEFAULT_BASE);
        let registry = self.registry.get_or_init(|| {
            offline_registry(resource, Arc::clone(&self.schema))
                .ok()?
                .prepare()
                .ok()
        });
        let base = referencing::uri::from_str(base).ok()?;
        let resolver = registry
            .as_ref()?
            .resolver(base)
            .in_subresource(resource)
            .ok()?;
        Some(Node {
            value,
            resolver,
            draft,
        })
    }

    /// Walk properties and array slots, looking through combinators and ordinary offline refs.
    /// This finds candidates, not an instance-dependent validation result.
    fn at_path<'a>(&'a self, path: &[EditorStep<'_>]) -> Vec<&'a Value> {
        let Some(root) = self.root() else {
            return Vec::new();
        };
        let mut nodes = vec![root];
        for step in path {
            nodes = expand(nodes)
                .into_iter()
                .filter_map(|node| node.at(step))
                .collect();
            if nodes.is_empty() {
                return Vec::new();
            }
        }
        expand(nodes).into_iter().map(|node| node.value).collect()
    }

    pub(crate) fn properties(&self, path: &[EditorStep<'_>]) -> PropertyNames<'_> {
        PropertyNames(
            self.at_path(path)
                .into_iter()
                .filter_map(|schema| schema.get("properties")?.as_object())
                .collect(),
        )
    }

    pub(crate) fn annotations(
        &self,
        path: &[EditorStep<'_>],
    ) -> impl Iterator<Item = Annotation<'_>> {
        self.at_path(path).into_iter().filter_map(|schema| {
            let field = |key| schema.get(key)?.as_str().filter(|s| !s.trim().is_empty());
            let title = field("title");
            let description = field("description").filter(|d| Some(*d) != title);
            (title.is_some() || description.is_some()).then_some(Annotation { title, description })
        })
    }

    /// Combine explicit enum constraints without guessing which alternative matches the document.
    /// Sibling members only rank the values: a stale or missed sibling must never hide one.
    pub(crate) fn enum_values<'a>(
        &'a self,
        path: &[EditorStep<'_>],
        read_siblings: impl Fn() -> Map<String, Value>,
    ) -> RankedEnums<'a> {
        let Some(root) = self.root() else {
            return RankedEnums::default();
        };
        let all = |walk: Option<Enums<'a>>| {
            walk.map_or_else(Vec::new, |set| Arc::unwrap_or_clone(set.values))
        };
        let siblings = OnceCell::new();
        let narrowed =
            EnumWalk::new(&|| Some(siblings.get_or_init(&read_siblings))).at(&root, path, 0);
        if siblings.get().is_none_or(Map::is_empty) {
            return RankedEnums {
                values: all(narrowed),
                preferred: 0,
            };
        }
        let fits: HashSet<_> = narrowed
            .iter()
            .flat_map(|set| set.values.iter().map(|&value| EnumValue(value)))
            .collect();
        let (mut values, others): (Vec<_>, Vec<_>) =
            all(EnumWalk::new(&|| None).at(&root, path, 0))
                .into_iter()
                .partition(|&value| fits.contains(&EnumValue(value)));
        // All or none agreeing carries no ranking signal.
        let preferred = if others.is_empty() { 0 } else { values.len() };
        values.extend(others);
        RankedEnums { values, preferred }
    }
}

/// Enum suggestions, with the first `preferred` agreeing with the complete sibling members.
#[derive(Default)]
pub(crate) struct RankedEnums<'a> {
    pub(crate) values: Vec<&'a Value>,
    pub(crate) preferred: usize,
}

/// Read complete scalar members near the edit, without treating its old value as evidence.
pub(crate) fn scalar_siblings(
    text: &str,
    config: &Config,
    object: Option<usize>,
    edit: Range<usize>,
) -> Map<String, Value> {
    const CONTEXT_BYTES: usize = 16 * 1024;
    let Some(open) = object else {
        return Map::new();
    };
    if edit.end - open > CONTEXT_BYTES {
        return Map::new();
    }
    let before = &text[open..edit.start];
    // On large files, keep only the prefix so a clipped token cannot become evidence.
    let after = if text.len() - open <= CONTEXT_BYTES {
        &text[edit.end..]
    } else {
        ""
    };
    let local = [before, "null", after].concat();
    let mut depth = 0usize;
    let mut key = None;
    let mut known = Map::new();
    let config = Config::new(config.dialect()).rule(Rule::DuplicateKey, Severity::Warning);
    let report = jsonvet::parse_with(&local, &config, &mut |event| match event.kind {
        EventKind::ObjectStart | EventKind::ArrayStart => depth += 1,
        EventKind::End => depth = depth.saturating_sub(1),
        EventKind::Key(raw) if depth == 1 => key = Some(jsonvet::key_text(&raw).into_owned()),
        kind if depth == 1 && event.offset != before.len() => {
            let value = match kind {
                EventKind::Null => Some(Value::Null),
                EventKind::Bool(value) => Some(Value::Bool(value)),
                EventKind::String(value) if !value.contains('\u{FFFD}') => {
                    Some(Value::String(value.into_owned()))
                }
                EventKind::Number(text) => number(text),
                _ => None,
            };
            if let Some((key, value)) = key.take().zip(value)
                && !key.contains('\u{FFFD}')
            {
                known.insert(key, value);
            }
        }
        _ => {}
    });
    if report
        .problems()
        .iter()
        .any(|problem| problem.rule() == Rule::DuplicateKey)
    {
        known.clear();
    }
    known
}

/// Follow each branch once at this document path. A recursive ref may still be followed again
/// after stepping into the next object or array slot.
fn expand(nodes: Vec<Node<'_>>) -> Vec<Node<'_>> {
    let mut pending = nodes;
    pending.reverse();
    let mut seen = HashSet::new();
    let mut expanded = Vec::new();
    while let Some(node) = pending.pop() {
        if !seen.insert((std::ptr::from_ref(node.value), node.resolver.base_uri())) {
            continue;
        }
        let (referenced, replaces) = node.reference();
        pending.extend(referenced);
        if replaces {
            continue;
        }
        for (_, branches) in node.branches().rev() {
            pending.extend(
                branches
                    .iter()
                    .rev()
                    .filter_map(|branch| node.child(branch)),
            );
        }
        expanded.push(node);
    }
    expanded
}

/// "Open" sets have examples but impose no constraint. Closed sets contain exactly the allowed
/// values. A branch without an enum is open even if validation has other things to say about it.
#[derive(Clone)]
struct Enums<'a> {
    open: bool,
    values: Arc<Vec<&'a Value>>,
}

impl Enums<'_> {
    fn open() -> Self {
        Self {
            open: true,
            values: Arc::default(),
        }
    }

    fn intersect(sets: Vec<Self>, work: &mut usize) -> Option<Self> {
        let mut closed = sets.iter().filter(|set| !set.open);
        let Some(first) = closed.next() else {
            return Self::union(sets, work);
        };
        let mut result = first.clone();
        for other in closed {
            if result.values.is_empty() {
                break;
            }
            if Arc::ptr_eq(&result.values, &other.values) {
                continue;
            }
            charge(work, result.values.len() + other.values.len())?;
            let allowed: HashSet<_> = other.values.iter().map(|&v| EnumValue(v)).collect();
            Arc::make_mut(&mut result.values).retain(|v| allowed.contains(&EnumValue(v)));
        }
        Some(result)
    }

    fn union(mut sets: Vec<Self>, work: &mut usize) -> Option<Self> {
        if sets.len() <= 1 {
            return Some(sets.pop().unwrap_or_else(Self::open));
        }
        charge(work, sets.iter().map(|set| set.values.len()).sum())?;
        let open = sets.iter().any(|set| set.open);
        let mut seen = HashSet::new();
        let values = sets
            .iter()
            .flat_map(|set| set.values.iter())
            .copied()
            .filter(|v| seen.insert(EnumValue(v)))
            .collect();
        Some(Self {
            open,
            values: Arc::new(values),
        })
    }
}

/// Bound reprocessing of the same enum through intersecting or recursive combinators.
fn charge(work: &mut usize, values: usize) -> Option<()> {
    *work = work.saturating_add(values);
    (*work <= 1_000_000).then_some(())
}

type EnumKey = (*const Value, Arc<referencing::Uri<String>>, usize);

struct EnumWalk<'a, 's> {
    // None marks a ref cycle at the same document path. A ref that consumes a path step is new.
    memo: HashMap<EnumKey, Option<Enums<'a>>>,
    work: usize,
    siblings: &'s dyn Fn() -> Option<&'s Map<String, Value>>,
}

impl<'a, 's> EnumWalk<'a, 's> {
    fn new(siblings: &'s dyn Fn() -> Option<&'s Map<String, Value>>) -> Self {
        Self {
            memo: HashMap::new(),
            work: 0,
            siblings,
        }
    }

    fn at(&mut self, node: &Node<'a>, path: &[EditorStep<'_>], depth: usize) -> Option<Enums<'a>> {
        let key = (
            std::ptr::from_ref(node.value),
            node.resolver.base_uri(),
            path.len(),
        );
        if let Some(known) = self.memo.get(&key) {
            return Some(known.clone().unwrap_or_else(Enums::open));
        }
        // Keep a deeply recursive schema from making an interactive request unbounded.
        if depth >= 128 || self.memo.len() >= 16_384 {
            return None;
        }
        self.memo.insert(key.clone(), None);
        let result = self.visit(node, path, depth + 1)?;
        self.memo.insert(key, Some(result.clone()));
        Some(result)
    }

    fn visit(
        &mut self,
        node: &Node<'a>,
        path: &[EditorStep<'_>],
        depth: usize,
    ) -> Option<Enums<'a>> {
        if node.value == &Value::Bool(false) {
            return Some(Enums {
                open: false,
                values: Arc::default(),
            });
        }
        let mut required = Vec::new();
        let (referenced, replaces) = node.reference();
        if let Some(referenced) = referenced {
            required.push(self.at(&referenced, path, depth)?);
        }
        if replaces {
            return Enums::intersect(required, &mut self.work);
        }
        if let Some((step, rest)) = path.split_first() {
            if let Some(child) = node.at(step) {
                required.push(self.at(&child, rest, depth)?);
            }
            if let (EditorStep::Key(name), [], Some(values)) =
                (step, rest, node.value.get("enum").and_then(Value::as_array))
            {
                let known = (self.siblings)();
                charge(
                    &mut self.work,
                    values.len().saturating_mul(1 + known.map_or(0, Map::len)),
                )?;
                let projected = values.iter().filter_map(|value| {
                    let object = value.as_object()?;
                    if known.is_some_and(|known| {
                        known.iter().any(|(key, value)| {
                            key != name.as_ref()
                                && !object
                                    .get(key)
                                    .is_some_and(|candidate| equal(candidate, value))
                        })
                    }) {
                        return None;
                    }
                    object.get(name.as_ref())
                });
                required.push(Enums {
                    open: false,
                    values: Arc::new(projected.collect()),
                });
            }
        } else if let Some(values) = node.value.get("enum").and_then(Value::as_array) {
            required.push(Enums {
                open: false,
                values: Arc::new(values.iter().collect()),
            });
        }
        for (conjunctive, branches) in node.branches() {
            let options = branches
                .iter()
                .filter_map(|branch| node.child(branch))
                .map(|child| self.at(&child, path, depth))
                .collect::<Option<Vec<_>>>()?;
            if conjunctive {
                required.extend(options);
            } else {
                required.push(Enums::union(options, &mut self.work)?);
            }
        }
        Enums::intersect(required, &mut self.work)
    }
}

/// JSON Schema considers whole numbers equal regardless of their JSON spelling.
struct EnumValue<'a>(&'a Value);

impl PartialEq for EnumValue<'_> {
    fn eq(&self, other: &Self) -> bool {
        equal(self.0, other.0)
    }
}

impl Eq for EnumValue<'_> {}

impl Hash for EnumValue<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        std::mem::discriminant(self.0).hash(state);
        match self.0 {
            Value::Number(number) => {
                let float = number.as_f64().unwrap_or_default();
                if float == 0.0 { 0 } else { float.to_bits() }.hash(state);
            }
            Value::Array(values) => {
                values.len().hash(state);
                for value in values {
                    Self(value).hash(state);
                }
            }
            Value::Object(object) => {
                object.len().hash(state);
                let mut keys: Vec<_> = object.keys().collect();
                keys.sort_unstable();
                for key in keys {
                    key.hash(state);
                    Self(&object[key]).hash(state);
                }
            }
            value => value.hash(state),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};

    use serde_json::json;

    use super::{Assistance, EnumValue, Enums, charge, scalar_siblings};
    use jsonvet::{Config, Dialect, EditorStep};
    use std::sync::{Arc, OnceLock};

    #[test]
    fn enum_hash_respects_numeric_equality_and_container_boundaries() {
        assert!(EnumValue(&json!(1)) == EnumValue(&json!(1.0)));
        assert!(EnumValue(&json!(1)) != EnumValue(&json!(2)));
        let hashes = BuildHasherDefault::<DefaultHasher>::default();
        assert_eq!(
            hashes.hash_one(EnumValue(&json!(0.0))),
            hashes.hash_one(EnumValue(&json!(-0.0)))
        );
        assert_eq!(
            hashes.hash_one(EnumValue(&json!({"n": [1.0]}))),
            hashes.hash_one(EnumValue(&json!({"n": [1]})))
        );
        assert_ne!(
            hashes.hash_one(EnumValue(&json!([[], [[]]]))),
            hashes.hash_one(EnumValue(&json!([[[]], []])))
        );
    }

    #[test]
    fn ranking_reads_only_complete_scalar_siblings() {
        let config = Config::new(Dialect::Json);
        let text = r#"{"nested":{"child":1},"edit":null,"nullish":null,"flag":true,"known":"yes","invalid":"\ud800"}"#;
        let edit = text.find("null").expect("edit starts at the first null");
        let known = scalar_siblings(text, &config, Some(0), edit..edit + 4);
        assert_eq!(
            json!(known),
            json!({"nullish":null,"flag":true,"known":"yes"})
        );
    }

    #[test]
    fn ranking_context_reaches_the_exact_byte_limit_from_the_object() {
        let config = Config::new(Dialect::Json);
        let prefix = r#"  {"known":"yes","edit":"#;
        for extra in [0, 1] {
            let at = (16 * 1024) + 2 - 4 + extra;
            let text = format!("{prefix}{}null}}", " ".repeat(at - prefix.len()));
            let known = scalar_siblings(&text, &config, Some(2), at..at + 4);
            let expected = if extra == 0 {
                json!({"known":"yes"})
            } else {
                json!({})
            };
            assert_eq!(json!(known), expected, "{extra} bytes over the limit");

            let prefix = r#"  {"edit":null,"after":"yes""#;
            let at = prefix.find("null").expect("edit");
            let padding = (16 * 1024) + 2 - 1 + extra - prefix.len();
            let text = format!("{prefix}{}}}", " ".repeat(padding));
            let known = scalar_siblings(&text, &config, Some(2), at..at + 4);
            let expected = if extra == 0 {
                json!({"after":"yes"})
            } else {
                json!({})
            };
            assert_eq!(
                json!(known),
                expected,
                "{extra} context bytes over the limit"
            );
        }
    }

    #[test]
    fn recursive_enum_completion_stops_at_the_depth_limit() {
        let schema = Assistance {
            schema: Arc::new(json!({
                "$ref": "#/$defs/node",
                "$defs": {"node": {"properties": {
                    "next": {"$ref": "#/$defs/node"},
                    "mode": {"enum": [42]}
                }}}
            })),
            registry: OnceLock::new(),
        };
        let query = |depth| {
            let path: Vec<_> = std::iter::repeat_with(|| EditorStep::Key("next".into()))
                .take(depth)
                .chain([EditorStep::Key("mode".into())])
                .collect();
            schema.enum_values(&path, Default::default).values
        };
        assert_eq!(query(1), [&json!(42)]);
        assert_eq!(query(70), [] as [&serde_json::Value; 0]);
    }

    #[test]
    fn intersecting_two_enums_charges_both_sets() {
        let one = json!(1);
        let two = json!(2);
        let closed = |values| Enums {
            open: false,
            values: Arc::new(values),
        };
        let mut work = 999_998;
        assert!(
            Enums::intersect(
                vec![closed(vec![&one]), closed(vec![&one, &two])],
                &mut work
            )
            .is_none()
        );
    }

    #[test]
    fn enum_work_budget_counts_repeated_combinations() {
        let mut work = 0;
        for _ in 0..5 {
            assert_eq!(charge(&mut work, 200_000), Some(()));
        }
        assert_eq!(charge(&mut work, 1), None);
    }
}
