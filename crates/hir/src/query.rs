//! Source-container context for rule field queries.
//!
//! Selectors inspect the physical sibling property before projecting the matched
//! rule field. Repeated containers with the same path must never share selectors.

mod schema;
pub use schema::SchemaFactIndex;

use crate::HirProperty;
use rules::query::{QueryContext, SiblingValue};
use rules::source::RepeatPolicy;
use std::borrow::Cow;
use text::TextRange;

/// Reuses physical-container membership across queries over one source-ordered file.
pub struct PropertyQueryIndex<'a> {
    properties: &'a [HirProperty],
    parents: Vec<Option<usize>>,
    children: Vec<Vec<&'a HirProperty>>,
    roots: Vec<&'a HirProperty>,
    containers: Vec<(TextRange, usize)>,
}

impl<'a> PropertyQueryIndex<'a> {
    pub fn new(properties: &'a [HirProperty]) -> Self {
        let parents = crate::scope::property_parents(properties).collect::<Vec<_>>();
        let mut children = vec![Vec::new(); properties.len()];
        for (index, &parent) in parents.iter().enumerate() {
            if let Some(parent) = parent {
                children[parent].push(&properties[index]);
            }
        }
        // Value starts normally follow source order. Include the source
        // index in the sort so the first owner still wins identical ranges.
        let mut containers = Vec::with_capacity(properties.len());
        for (index, property) in properties.iter().enumerate() {
            if let Some(range) = property.value_range {
                containers.push((range, index));
            }
        }
        containers.sort_unstable();
        Self {
            properties,
            parents,
            children,
            roots: properties
                .iter()
                .filter(|property| property.top_level)
                .collect(),
            containers,
        }
    }

    pub fn for_property(&self, property: &HirProperty) -> PropertyQueryContext<'_> {
        let index = self
            .properties
            .partition_point(|candidate| candidate.key_range < property.key_range);
        if !self
            .properties
            .get(index)
            .is_some_and(|candidate| candidate.key_range == property.key_range)
        {
            return PropertyQueryContext::for_property(self.properties, property);
        }
        let siblings = match self.parents[index] {
            Some(parent) if self.properties[parent].value_range.is_some() => &self.children[parent],
            Some(_) => return PropertyQueryContext::for_property(self.properties, property),
            None => &self.roots,
        };
        PropertyQueryContext::borrowed(siblings)
    }

    /// Return the direct owner of a physical value range.
    pub fn owner(&self, container: TextRange) -> Option<&'a HirProperty> {
        self.owner_index(container)
            .map(|index| &self.properties[index])
    }

    fn owner_index(&self, container: TextRange) -> Option<usize> {
        let index = self
            .containers
            .partition_point(|(range, _)| *range < container);
        self.containers
            .get(index)
            .filter(|(range, _)| *range == container)
            .map(|(_, owner)| *owner)
    }

    /// The CST scalar stream includes the right side of assignments. Only
    /// unkeyed tokens belonging directly to this block are list elements.
    /// An unknown child block still owns its contents even if it has no schema.
    pub fn is_direct_item(&self, container: TextRange, range: TextRange) -> bool {
        if range.start() < container.start() || range.end() > container.end() {
            return false;
        }
        let mut cursor = self
            .properties
            .partition_point(|property| property.key_range.start() <= range.start())
            .checked_sub(1);
        while let Some(index) = cursor {
            let property = &self.properties[index];
            if range.end() <= property.range.end() {
                return property.scalar.is_none() && property.value_range == Some(container);
            }
            cursor = self.parents[index];
        }
        self.owner(container).is_none()
    }

    pub fn in_container(&self, container: TextRange) -> PropertyQueryContext<'_> {
        match self.owner_index(container) {
            Some(parent) => PropertyQueryContext::borrowed(&self.children[parent]),
            None => PropertyQueryContext::in_container(self.properties, container),
        }
    }
}

/// Direct properties in one physical script container.
pub struct PropertyQueryContext<'a> {
    properties: Cow<'a, [&'a HirProperty]>,
    unknown_ranges: &'a [TextRange],
    defer_templates: bool,
}

impl<'a> PropertyQueryContext<'a> {
    /// Creates the context containing the supplied property, excluding descendants.
    pub fn for_property(properties: &'a [HirProperty], property: &HirProperty) -> Self {
        let parent = properties
            .iter()
            .filter(|parent| {
                parent.path.len() + 1 == property.path.len()
                    && property.path.starts_with(&parent.path)
                    && parent.range.start() <= property.range.start()
                    && property.range.end() <= parent.range.end()
            })
            .min_by_key(|parent| parent.range.len());
        match parent {
            Some(parent) => {
                Self::in_container(properties, parent.value_range.unwrap_or(parent.range))
            }
            None => Self::new(properties.iter().filter(|item| item.top_level).collect()),
        }
    }

    /// Creates a context for a container selected by an editor schema fact.
    pub fn for_container(properties: &'a [HirProperty], container: TextRange) -> Self {
        Self::in_container(properties, container)
    }

    /// Selects direct properties in a physical container, excluding nested bodies.
    pub fn in_container(properties: &'a [HirProperty], container: TextRange) -> Self {
        let contained = properties
            .iter()
            .filter(|property| {
                container.start() <= property.range.start()
                    && property.range.end() <= container.end()
            })
            .collect::<Vec<_>>();
        let depth = contained.iter().map(|property| property.path.len()).min();
        Self::new(
            contained
                .into_iter()
                .filter(|property| Some(property.path.len()) == depth)
                .collect(),
        )
    }

    /// Direct inputs for a reader whose repeated blocks write to one slot.
    /// Only combine siblings in this physical parent. Ordinary selectors and
    /// cardinality checks still use the individual containers.
    pub fn repeated_block_inputs(
        &self,
        hir: &'a crate::HirFile,
        name: &str,
        field: rules::ir::FieldId,
    ) -> Option<Self> {
        let mut inputs = Vec::new();
        for block in self.properties.iter() {
            if block.key.contains('$') || self.unknown(block.key_range) {
                return None;
            }
            if !block.key.eq_ignore_ascii_case(name) {
                continue;
            }
            let range = block.value_range?;
            if block.operator.is_none()
                || block.scalar.is_some()
                || hir.field_fact_at(block.key_range)?.fields.as_slice() != [field]
                || hir.parameter_conditionals().iter().any(|guard| {
                    block.range.start() < guard.range.end()
                        && guard.range.start() < block.range.end()
                })
                || hir.syntax().errors().iter().any(|error| {
                    range.start() <= error.range.start() && error.range.start() <= range.end()
                })
            {
                return None;
            }
            inputs.extend(
                hir.properties_in_range(range)
                    .filter(|p| p.path.len() == block.path.len() + 1),
            );
        }
        Some(Self::new(inputs).defer_templates(true))
    }

    pub(crate) fn from_indices(properties: &'a [HirProperty], indices: &[usize]) -> Self {
        Self::new(indices.iter().map(|index| &properties[*index]).collect())
    }

    fn new(properties: Vec<&'a HirProperty>) -> Self {
        Self {
            properties: Cow::Owned(properties),
            unknown_ranges: &[],
            defer_templates: false,
        }
    }

    fn borrowed(properties: &'a [&'a HirProperty]) -> Self {
        Self {
            properties: Cow::Borrowed(properties),
            unknown_ranges: &[],
            defer_templates: false,
        }
    }

    /// Editing holes do not prove a missing or invalid selector.
    pub fn with_unknown_ranges(mut self, ranges: &'a [TextRange]) -> Self {
        self.unknown_ranges = ranges;
        self
    }

    /// Unbound definition-side Template tokens defer selection until instantiation.
    pub fn defer_templates(mut self, defer: bool) -> Self {
        self.defer_templates = defer;
        self
    }

    /// Source token supplying a sibling selector, when the property is present.
    pub fn source_range(&self, name: &str) -> Option<TextRange> {
        self.properties
            .iter()
            .find(|property| property.key.eq_ignore_ascii_case(name))
            .map(|property| {
                property
                    .scalar
                    .as_ref()
                    .map_or(property.key_range, |scalar| scalar.range)
            })
    }

    /// Ordered slot readers cannot infer roles across a potential key or argument hole.
    pub(crate) fn known_entries(&self) -> Option<&[&'a HirProperty]> {
        (!self.properties.iter().any(|p| {
            p.operator.is_none()
                || self.unknown(p.key_range)
                || (self.defer_templates && p.key.contains('$'))
                || p.scalar.as_ref().is_some_and(|s| {
                    self.unknown(s.range) || (self.defer_templates && s.value.contains('$'))
                })
        }))
        .then_some(&self.properties)
    }

    fn unknown(&self, range: TextRange) -> bool {
        self.unknown_ranges
            .iter()
            .any(|unknown| unknown.start() < range.end() && range.start() < unknown.end())
    }
}

impl QueryContext for PropertyQueryContext<'_> {
    fn sibling(&self, name: &str) -> SiblingValue<'_> {
        self.select(name, None).0
    }

    fn repeated_sibling(&self, name: &str, policy: RepeatPolicy) -> SiblingValue<'_> {
        self.select(name, Some(policy)).0
    }

    fn scalar_input(
        &self,
        name: &str,
        repeat: Option<RepeatPolicy>,
    ) -> (SiblingValue<'_>, Option<TextRange>) {
        self.select(name, repeat)
    }
}

impl PropertyQueryContext<'_> {
    fn select(
        &self,
        name: &str,
        policy: Option<RepeatPolicy>,
    ) -> (SiblingValue<'_>, Option<TextRange>) {
        let mut found = None;
        let mut unknown_key = false;
        for property in self.properties.iter() {
            if self.unknown(property.key_range)
                || self.defer_templates && property.key.contains('$')
            {
                unknown_key = true;
                continue;
            }
            if property.key.eq_ignore_ascii_case(name) {
                if policy.is_none() && found.is_some() {
                    return (SiblingValue::Duplicate, None);
                }
                found = Some(*property);
                match policy {
                    Some(RepeatPolicy::First) => break,
                    Some(RepeatPolicy::Last) => unknown_key = false,
                    None => {}
                }
            }
        }
        if unknown_key {
            return (SiblingValue::Deferred, None);
        }
        let Some(property) = found else {
            return (SiblingValue::Missing, None);
        };
        let span = Some(
            property
                .scalar
                .as_ref()
                .map_or(property.key_range, |s| s.range),
        );
        let value = match property.scalar.as_ref() {
            _ if property.operator.is_none() => SiblingValue::Deferred,
            None if property.value_range.is_none() => SiblingValue::Deferred,
            None => SiblingValue::Invalid,
            Some(scalar)
                if self.unknown(scalar.range)
                    || self.defer_templates && scalar.value.contains('$') =>
            {
                SiblingValue::Deferred
            }
            Some(scalar) => SiblingValue::Scalar(&scalar.value),
        };
        (value, span)
    }
}

/// Immutable sibling evidence retained by Template parameter sites.
#[derive(Clone, Debug, Default)]
pub struct OwnedQueryContext {
    pub(crate) values: std::sync::Arc<std::collections::BTreeMap<String, OwnedSibling>>,
    pub(crate) unknown_key: bool,
    pub(crate) retained_bytes: usize,
}

#[derive(Clone, Debug)]
pub(crate) enum OwnedSibling {
    Scalar(std::sync::Arc<str>),
    Repeated(Box<[OwnedSibling; 2]>),
    Invalid,
    Deferred,
}

impl OwnedSibling {
    fn scalar_bytes(&self) -> usize {
        match self {
            Self::Scalar(text) => text.len(),
            _ => 0,
        }
    }

    fn evidence(&self) -> SiblingValue<'_> {
        match self {
            Self::Scalar(text) => SiblingValue::Scalar(text),
            Self::Repeated(_) => SiblingValue::Duplicate,
            Self::Deferred => SiblingValue::Deferred,
            Self::Invalid => SiblingValue::Invalid,
        }
    }
}

impl OwnedQueryContext {
    pub(crate) fn estimated_bytes(&self) -> usize {
        self.retained_bytes
    }

    pub(crate) fn insert(&mut self, name: String, value: OwnedSibling) {
        use std::collections::btree_map::Entry;
        match std::sync::Arc::make_mut(&mut self.values).entry(name.to_ascii_lowercase()) {
            Entry::Vacant(entry) => {
                self.retained_bytes += entry.key().len() + 64 + value.scalar_bytes();
                entry.insert(value);
            }
            Entry::Occupied(mut entry) => {
                // Retain only the two endpoints. Ordinary sibling queries continue
                // to see a duplicate, including on Template argument sites.
                self.retained_bytes += value.scalar_bytes();
                if let OwnedSibling::Repeated(pair) = entry.get_mut() {
                    self.retained_bytes -= pair[1].scalar_bytes();
                    pair[1] = value;
                } else {
                    self.retained_bytes += std::mem::size_of::<[OwnedSibling; 2]>();
                    let first = entry.insert(OwnedSibling::Deferred);
                    entry.insert(OwnedSibling::Repeated(Box::new([first, value])));
                }
            }
        }
    }
}

impl PropertyQueryContext<'_> {
    pub(crate) fn to_owned(&self) -> OwnedQueryContext {
        let mut result = OwnedQueryContext::default();
        for property in self.properties.iter() {
            if self.unknown(property.key_range)
                || self.defer_templates && property.key.contains('$')
            {
                result.unknown_key = true;
                continue;
            }
            let value = match &property.scalar {
                Some(scalar)
                    if self.unknown(scalar.range)
                        || self.defer_templates && scalar.value.contains('$') =>
                {
                    OwnedSibling::Deferred
                }
                Some(scalar) => OwnedSibling::Scalar(scalar.value.clone()),
                None if property.value_range.is_none() || property.operator.is_none() => {
                    OwnedSibling::Deferred
                }
                None => OwnedSibling::Invalid,
            };
            result.insert(property.key.to_string(), value);
        }
        result
    }
}

impl QueryContext for OwnedQueryContext {
    fn sibling(&self, name: &str) -> SiblingValue<'_> {
        let entry = self.values.get(&name.to_ascii_lowercase());
        if self.unknown_key && !matches!(entry, Some(OwnedSibling::Repeated(_))) {
            return SiblingValue::Deferred;
        }
        entry.map_or(SiblingValue::Missing, OwnedSibling::evidence)
    }

    fn repeated_sibling(&self, name: &str, policy: RepeatPolicy) -> SiblingValue<'_> {
        if self.unknown_key {
            return SiblingValue::Deferred;
        }
        match self.values.get(&name.to_ascii_lowercase()) {
            Some(OwnedSibling::Repeated(pair)) => match policy {
                RepeatPolicy::First => pair[0].evidence(),
                RepeatPolicy::Last => pair[1].evidence(),
            },
            Some(value) => value.evidence(),
            None => SiblingValue::Missing,
        }
    }
}

#[cfg(test)]
mod tests;
