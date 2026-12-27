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

struct FactCollector<'syntax> {
    syntax: &'syntax ParsedFile,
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
        parent_path: &[String],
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
            self.bare_values.push(HirScalar {
                value: if node.kind() == CstKind::QuotedString {
                    parser::decode_quoted_script(value)
                        .map_or_else(|| value.trim_matches('"').to_owned(), |(text, _)| text)
                } else {
                    value.to_owned()
                },
                range: node.range(),
                quoted: node.kind() == CstKind::QuotedString,
            });
        }
        // A prefix inside an assigned value (e.g. `color = rgb { ... }`)
        // belongs to that value. It is neither a list item nor a new key.
        if node.kind() == CstKind::Value
            && let Some(header) = node.child(0)
            && header.kind() == CstKind::HeaderBlock
            && let Some(block) = header.child(1)
        {
            self.collect(block, false, inside_key, parent_path);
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
            let mut path = parent_path.to_vec();
            path.push(key.to_owned());
            self.properties.push(HirProperty {
                key: key.to_owned(),
                key_range: key_node.range(),
                range: node.range(),
                operator: node
                    .children()
                    .find(|child| child.kind() == CstKind::Operator)
                    .and_then(|operator| self.syntax.text(operator.range()))
                    .map(str::trim)
                    .filter(|operator| !operator.is_empty())
                    .map(str::to_owned),
                path: path.clone(),
                top_level,
                value_range: node
                    .child(if header { 1 } else { 2 })
                    .map(|child| child.range()),
                scalar: direct_scalar(self.syntax, node),
            });
            for child in node.children().skip(usize::from(header)) {
                self.collect(child, false, inside_key, &path);
            }
            return;
        }
        for child in node.children() {
            self.collect(
                child,
                top_level && node.kind() == CstKind::Document,
                inside_key || node.kind() == CstKind::Key,
                parent_path,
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
    let value = if scalar.kind() == CstKind::QuotedString {
        parser::decode_quoted_script(raw)
            .map_or_else(|| raw.trim_matches('"').to_owned(), |(text, _)| text)
    } else {
        raw.to_owned()
    };
    Some(HirScalar {
        value,
        range: scalar.range(),
        quoted: scalar.kind() == CstKind::QuotedString,
    })
}

pub(super) fn collect(syntax: &ParsedFile) -> CollectedFacts {
    let mut collector = FactCollector::new(syntax);
    collector.collect(syntax.root(), true, false, &[]);
    CollectedFacts {
        properties: Arc::new(collector.properties),
        localisation_entries: Arc::new(collector.localisation_entries),
        bare_values: Arc::new(collector.bare_values),
        unknown_constructs: Arc::new(collector.unknown_constructs),
        parameter_conditionals: Arc::new(collector.parameter_conditionals),
    }
}
