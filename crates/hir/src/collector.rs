//! Loss-aware CST fact collection.

use parser::{CstKind, CstNode, ParsedFile};
use std::sync::Arc;
use text::TextRange;

use super::{
    HirLocalisationEntry, HirParameterConditional, HirProperty, HirScalar, HirUnknownConstruct,
};

pub(super) struct CollectedFacts {
    pub(super) properties: Arc<Vec<HirProperty>>,
    pub(super) localisation_entries: Arc<Vec<HirLocalisationEntry>>,
    pub(super) bare_values: Arc<Vec<HirScalar>>,
    pub(super) unknown_constructs: Arc<Vec<HirUnknownConstruct>>,
    pub(super) parameter_conditionals: Arc<Vec<HirParameterConditional>>,
}

// A document with mostly distinct names should not build a second
// property-sized index. After this many paths, only reuse earlier ones.
const MAX_SHARED_PATHS: usize = 1024;

struct FactCollector<'syntax> {
    syntax: &'syntax ParsedFile,
    // Index the first occurrence of each path by its canonical parent
    // and exact spelling. Never share ranges, operators or values.
    paths: rustc_hash::FxHashMap<(Option<usize>, &'syntax str), usize>,
    properties: Vec<HirProperty>,
    localisation_entries: Vec<HirLocalisationEntry>,
    bare_values: Vec<HirScalar>,
    unknown_constructs: Vec<HirUnknownConstruct>,
    parameter_conditionals: Vec<HirParameterConditional>,
}

impl<'syntax> FactCollector<'syntax> {
    fn new(syntax: &'syntax ParsedFile) -> Self {
        Self {
            syntax,
            paths: Default::default(),
            properties: Vec::new(),
            localisation_entries: Vec::new(),
            bare_values: Vec::new(),
            unknown_constructs: Vec::new(),
            parameter_conditionals: Vec::new(),
        }
    }

    fn collect(
        &mut self,
        node: CstNode<'_>,
        top_level: bool,
        inside_key: bool,
        parent: Option<usize>,
    ) {
        if node.kind() == CstKind::Error {
            self.unknown_constructs.push(HirUnknownConstruct {
                range: node.range(),
            });
        }
        if node.kind() == CstKind::QuotedString
            && let Some(raw) = self.syntax.text(node.range())
            && raw.contains("[[")
        {
            // The parameter compiler scans the joined token text, including
            // quoted payloads. Keep these spans separate from CST properties.
            let mut cursor = 0;
            while let Some(begin) = raw[cursor..].find("[[").map(|i| i + cursor) {
                let head = begin + 2;
                let Some(close) = raw[head..].find(']').map(|i| i + head) else {
                    break;
                };
                let Some(end) = raw[close + 1..].find(']').map(|i| i + close + 2) else {
                    break;
                };
                let condition = &raw[head..close];
                let negated = condition.starts_with('!');
                let name = condition.strip_prefix('!').unwrap_or(condition);
                let span = |from: usize, to: usize| {
                    TextRange::new(
                        node.range().start() + from as u32,
                        node.range().start() + to as u32,
                    )
                    .expect("offset inside quoted token")
                };
                if !name.is_empty() {
                    self.parameter_conditionals.push(HirParameterConditional {
                        name: name.to_owned(),
                        negated,
                        range: span(begin, end),
                        condition_range: span(head, close),
                        name_range: span(head + usize::from(negated), close),
                    });
                }
                cursor = end;
            }
        }
        if node.kind() == CstKind::ParameterBlock
            && let Some(condition) = node
                .children()
                .find(|child| child.kind() == CstKind::ParameterCondition)
            && let Some(raw) = self.syntax.text(condition.range()).map(str::trim)
        {
            let (negated, name) = raw
                .strip_prefix('!')
                .map_or((false, raw), |name| (true, name));
            if !name.is_empty() {
                let raw_text = self.syntax.text(condition.range()).unwrap_or_default();
                let name_offset = raw_text.find(name).unwrap_or(0);
                let start = condition
                    .range()
                    .start()
                    .saturating_add(u32::try_from(name_offset).unwrap_or(0));
                let end = start.saturating_add(u32::try_from(name.len()).unwrap_or(0));
                self.parameter_conditionals.push(HirParameterConditional {
                    name: name.to_owned(),
                    negated,
                    range: node.range(),
                    condition_range: condition.range(),
                    name_range: TextRange::new(start, end).unwrap_or(condition.range()),
                });
            }
        }
        if node.kind() == CstKind::LocalisationEntry
            && let Some(key) = node
                .children()
                .find(|child| child.kind() == CstKind::LocalisationKey)
            && let Some(name) = self.syntax.text(key.range())
        {
            self.localisation_entries.push(HirLocalisationEntry {
                name: name.trim().to_owned(),
                range: node.range(),
                name_range: key.range(),
            });
        }
        if matches!(node.kind(), CstKind::BareValue | CstKind::QuotedString)
            && !inside_key
            && let Some(value) = self
                .syntax
                .text(node.range())
                .map(str::trim)
                .filter(|value| !value.is_empty())
        {
            // A directly assigned value is also a bare-value fact. Reuse
            // its decoded spelling, including recovery for an unclosed quote.
            let assigned = self
                .properties
                .last()
                .and_then(|p| p.scalar.as_ref())
                .filter(|s| {
                    s.range == node.range() && s.quoted == (node.kind() == CstKind::QuotedString)
                });
            self.bare_values.push(
                assigned
                    .cloned()
                    .unwrap_or_else(|| scalar_fact(node, value)),
            );
        }
        // A prefix inside an assigned value (e.g. `color = rgb { ... }`)
        // belongs to that value. It is neither a list item nor a new key.
        if node.kind() == CstKind::Value
            && let Some(header) = node.child(0)
            && header.kind() == CstKind::HeaderBlock
            && let Some(block) = header.child(1)
        {
            self.collect(block, false, inside_key, parent);
            return;
        }
        // Keep the owner of `key { ... }` even without an operator. Otherwise
        // its fields leak into the surrounding schema and cause follow-on errors.
        let header = node.kind() == CstKind::HeaderBlock;
        if (header || node.kind() == CstKind::Property)
            && let Some(key_node) = node.child(0)
            && let Some(key) = self
                .syntax
                .text(key_node.range())
                .map(str::trim)
                .filter(|key| !key.is_empty())
        {
            let next = self.properties.len();
            let first = if self.paths.len() < MAX_SHARED_PATHS {
                *self.paths.entry((parent, key)).or_insert(next)
            } else {
                self.paths.get(&(parent, key)).copied().unwrap_or(next)
            };
            let (key, path) = if let Some(previous) = self.properties.get(first) {
                (Arc::clone(&previous.key), Arc::clone(&previous.path))
            } else {
                let key = Arc::<str>::from(key);
                let prefix = parent.map_or(&[][..], |i| self.properties[i].path.as_ref());
                let path = prefix
                    .iter()
                    .cloned()
                    .chain(std::iter::once(Arc::clone(&key)))
                    .collect();
                (key, path)
            };
            self.properties.push(HirProperty {
                key,
                key_range: key_node.range(),
                range: node.range(),
                operator: node
                    .children()
                    .find(|child| child.kind() == CstKind::Operator)
                    .and_then(|operator| self.syntax.text(operator.range()))
                    .map(str::trim)
                    .filter(|operator| !operator.is_empty())
                    .map(|op| match op {
                        "=" => std::borrow::Cow::Borrowed("="),
                        _ => std::borrow::Cow::Owned(op.to_owned()),
                    }),
                path,
                top_level,
                value_range: node
                    .child(if header { 1 } else { 2 })
                    .map(|child| child.range()),
                scalar: direct_scalar(self.syntax, node),
            });
            for child in node.children().skip(usize::from(header)) {
                self.collect(child, false, inside_key, Some(first));
            }
            return;
        }
        for child in node.children() {
            self.collect(
                child,
                top_level && node.kind() == CstKind::Document,
                inside_key || node.kind() == CstKind::Key,
                parent,
            );
        }
    }
}

fn direct_scalar(syntax: &ParsedFile, node: CstNode<'_>) -> Option<HirScalar> {
    let value = node
        .children()
        .find(|child| child.kind() == CstKind::Value)?;
    let scalar = value
        .children()
        .find(|child| matches!(child.kind(), CstKind::BareValue | CstKind::QuotedString))?;
    let raw = syntax.text(scalar.range())?.trim();
    Some(scalar_fact(scalar, raw))
}

fn scalar_fact(scalar: CstNode<'_>, raw: &str) -> HirScalar {
    let value = if scalar.kind() == CstKind::QuotedString {
        parser::decode_quoted_script_text(raw)
            .map_or_else(|| Arc::from(raw.trim_matches('"')), Arc::from)
    } else {
        Arc::from(raw)
    };
    HirScalar {
        value,
        range: scalar.range(),
        quoted: scalar.kind() == CstKind::QuotedString,
    }
}

pub(super) fn collect(syntax: &ParsedFile) -> CollectedFacts {
    let mut collector = FactCollector::new(syntax);
    collector.collect(syntax.root(), true, false, None);
    CollectedFacts {
        properties: Arc::new(collector.properties),
        localisation_entries: Arc::new(collector.localisation_entries),
        bare_values: Arc::new(collector.bare_values),
        unknown_constructs: Arc::new(collector.unknown_constructs),
        parameter_conditionals: Arc::new(collector.parameter_conditionals),
    }
}

#[test]
fn paths_compare_the_complete_spelling_without_sharing_occurrence_data() {
    let syntax = parser::parse(
        parser::FileFormat::Script,
        "a = { x = first } a = { x != second } b = { x = third } b = { X = last }",
    );
    let facts = collect(&syntax);
    let parts = &facts.properties;
    assert_eq!(parts.len(), 8);
    assert!(Arc::ptr_eq(&parts[0].path[0], &parts[1].path[0]));
    assert_eq!(parts[1].path, parts[3].path);
    assert!(Arc::ptr_eq(&parts[1].path, &parts[3].path));
    assert!(Arc::ptr_eq(&parts[1].key, &parts[3].key));
    assert!(!Arc::ptr_eq(&parts[1].path, &parts[5].path));
    assert!(!Arc::ptr_eq(&parts[5].path, &parts[7].path));
    assert_ne!(parts[1].range, parts[3].range);
    assert_eq!(parts[1].operator.as_deref(), Some("="));
    assert_eq!(parts[3].operator.as_deref(), Some("!="));
    assert_eq!(parts[3].scalar.as_ref().unwrap().value.as_ref(), "second");
    for (index, expected) in [
        (1, ["a", "x"]),
        (3, ["a", "x"]),
        (5, ["b", "x"]),
        (7, ["b", "X"]),
    ] {
        assert!(parts[index].path.iter().map(AsRef::as_ref).eq(expected));
    }
}

#[test]
fn path_table_saturation_preserves_new_and_repeated_subtrees() {
    use std::fmt::Write;
    let mut source = String::from("first = { x = 1 }\n");
    for i in 0..MAX_SHARED_PATHS {
        writeln!(source, "entry_{i} = 2").unwrap();
    }
    source.push_str("last = { x = 3 } first = { x = 4 }");
    let syntax = parser::parse(parser::FileFormat::Script, &source);
    let mut collector = FactCollector::new(&syntax);
    collector.collect(syntax.root(), true, false, None);
    assert_eq!(collector.paths.len(), MAX_SHARED_PATHS);
    let parts = collector.properties;
    let last = &parts[parts.len() - 3];
    assert!(last.path.iter().map(AsRef::as_ref).eq(["last", "x"]));
    let repeated = parts.last().unwrap();
    assert!(Arc::ptr_eq(&parts[1].path, &repeated.path));
    assert_eq!(repeated.scalar.as_ref().unwrap().value.as_ref(), "4");
}

#[test]
fn assigned_and_list_values_keep_distinct_ranges_and_decode_once() {
    let syntax = parser::parse(
        parser::FileFormat::Script,
        r#"a = "a\"b\\c\q[[tag]ok]" list = { "a\"b" x "" } z = "unfinished"#,
    );
    let facts = collect(&syntax);
    let values = &facts.bare_values;
    assert_eq!(values.len(), 5);
    let first = facts.properties[0].scalar.as_ref().unwrap();
    assert_eq!(first, &values[0]);
    assert!(Arc::ptr_eq(&first.value, &values[0].value));
    assert_eq!(values[0].value.as_ref(), r#"a"b\c\q[[tag]ok]"#);
    assert_eq!(facts.parameter_conditionals.len(), 1);
    assert_eq!(facts.parameter_conditionals[0].name, "tag");
    assert_eq!(values[1].value.as_ref(), "a\"b");
    assert_eq!(values[2].value.as_ref(), "x");
    assert!(!values[2].quoted);
    assert!(values[3].quoted);
    assert!(values[3].value.is_empty());
    assert_eq!(facts.properties[2].scalar.as_ref(), Some(&values[4]));
    assert_eq!(values[4].value.as_ref(), "unfinished");
    assert!(
        values
            .windows(2)
            .all(|w| w[0].range.end() <= w[1].range.start())
    );
}
