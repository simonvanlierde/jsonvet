//! Schema annotations and completion candidates for one document path.

use std::{
    collections::HashSet,
    sync::{Arc, OnceLock},
};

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
    /// Walk properties and array slots, looking through combinators and ordinary offline refs.
    /// This finds candidates, not an instance-dependent validation result.
    pub(crate) fn at_path<'a>(&'a self, path: &[EditorStep<'_>]) -> Vec<&'a Value> {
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
        let Some(resolver) = registry.as_ref().and_then(|registry| {
            let base = referencing::uri::from_str(base).ok()?;
            registry.resolver(base).in_subresource(resource).ok()
        }) else {
            return Vec::new();
        };
        let mut nodes = vec![Node {
            value,
            resolver,
            draft,
        }];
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
        if let Some(reference) = node.value.get("$ref").and_then(Value::as_str) {
            if let Ok(target) = node.resolver.lookup(reference) {
                let (value, resolver, draft) = target.into_inner();
                pending.push(Node {
                    value,
                    resolver,
                    draft,
                });
            }
            // In these drafts a $ref replaces the schema, including its sibling keywords.
            if matches!(node.draft, Draft::Draft4 | Draft::Draft6 | Draft::Draft7) {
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
