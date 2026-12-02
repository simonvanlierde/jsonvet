//! Schema annotations and completion candidates for one document path.

use std::{
    collections::{HashMap, HashSet},
    hash::{Hash, Hasher},
    sync::{Arc, OnceLock},
};

use jsonschema_value::cmp::equal;
use jsonvet::EditorStep;
use referencing::{Draft, Registry, Resolver, ResourceRef};
use serde_json::Value;

use super::{Schema, limits::DEFAULT_BASE};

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

    fn reference(&self) -> Option<(&str, bool)> {
        let reference = self.value.get("$ref")?.as_str()?;
        let replaces = matches!(self.draft, Draft::Draft4 | Draft::Draft6 | Draft::Draft7);
        Some((reference, replaces))
    }

    fn resolve(&self, reference: &str) -> Option<Self> {
        let (value, resolver, draft) = self.resolver.lookup(reference).ok()?.into_inner();
        Some(Self {
            value,
            resolver,
            draft,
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
        let draft = Draft::default().detect(value);
        let resource = ResourceRef::new(value, draft);
        let base = resource.id().unwrap_or(DEFAULT_BASE);
        let registry = self.registry.get_or_init(|| {
            Registry::new()
                .draft(draft)
                .add(base, Arc::clone(&self.schema))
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
    pub(crate) fn at_path<'a>(&'a self, path: &[EditorStep<'_>]) -> Vec<&'a Value> {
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
    /// Combine explicit enum constraints without guessing which alternative matches the document.
    pub(crate) fn enum_values<'a>(&'a self, path: &[EditorStep<'_>]) -> Vec<&'a Value> {
        self.root()
            .and_then(|root| EnumWalk::default().at(&root, path, 0))
            .map_or_else(Vec::new, |result| Arc::unwrap_or_clone(result.values))
    }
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
        if let Some((reference, replaces)) = node.reference() {
            pending.extend(node.resolve(reference));
            if replaces {
                continue;
            }
        }
        for keyword in ["oneOf", "anyOf", "allOf"] {
            if let Some(branches) = node.value.get(keyword).and_then(Value::as_array) {
                pending.extend(
                    branches
                        .iter()
                        .rev()
                        .filter_map(|branch| node.child(branch)),
                );
            }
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

#[derive(Default)]
struct EnumWalk<'a> {
    // None marks a ref cycle at the same document path. A ref that consumes a path step is new.
    memo: HashMap<EnumKey, Option<Enums<'a>>>,
    work: usize,
}

impl<'a> EnumWalk<'a> {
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
        if let Some((reference, replaces)) = node.reference() {
            if let Some(referenced) = node.resolve(reference) {
                required.push(self.at(&referenced, path, depth)?);
            }
            if replaces {
                return Enums::intersect(required, &mut self.work);
            }
        }
        if let Some((step, rest)) = path.split_first() {
            if let Some(child) = node.at(step) {
                required.push(self.at(&child, rest, depth)?);
            }
        } else if let Some(values) = node.value.get("enum").and_then(Value::as_array) {
            required.push(Enums {
                open: false,
                values: Arc::new(values.iter().collect()),
            });
        }
        for keyword in ["allOf", "anyOf", "oneOf"] {
            if let Some(branches) = node.value.get(keyword).and_then(Value::as_array) {
                let options = branches
                    .iter()
                    .filter_map(|branch| node.child(branch))
                    .map(|child| self.at(&child, path, depth))
                    .collect::<Option<Vec<_>>>()?;
                if keyword == "allOf" {
                    required.extend(options);
                } else {
                    required.push(Enums::union(options, &mut self.work)?);
                }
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

    use super::{EnumValue, charge};

    #[test]
    fn enum_hash_respects_numeric_equality_and_container_boundaries() {
        let hashes = BuildHasherDefault::<DefaultHasher>::default();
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
    fn enum_work_budget_counts_repeated_combinations() {
        let mut work = 0;
        for _ in 0..5 {
            assert_eq!(charge(&mut work, 200_000), Some(()));
        }
        assert_eq!(charge(&mut work, 1), None);
    }
}
