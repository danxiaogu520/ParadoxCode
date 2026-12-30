//! Ordered, source-ranged dynamic-definition templates.

use parser::{CstKind, CstNode, ParsedFile};
use text::TextRange;

use crate::{
    HirDefinition, HirParameterConditional, HirParameterReference, Template, TemplateConditional,
    TemplateFragment, TemplateItem, TemplateProperty, TemplateToken, TemplateValue, range_within,
};

pub(crate) fn missing_template(definitions: &[&HirDefinition], templates: &[Template]) -> bool {
    // Lowering emits at most one body per declaration. On recovery, another
    // declaration at the same range may still have provided the body.
    definitions.len() != templates.len()
        && definitions.iter().any(|definition| {
            let first = templates
                .partition_point(|t| t.definition_range.start() < definition.range.start());
            !templates[first..]
                .iter()
                .take_while(|t| t.definition_range.start() == definition.range.start())
                .any(|t| t.definition_range == definition.range)
        })
}

pub(crate) fn lower_dynamic_templates_ir(
    syntax: &ParsedFile,
    definitions: &[&HirDefinition],
    conditionals: &[HirParameterConditional],
    references: &[HirParameterReference],
) -> Vec<Template> {
    let mut templates = Vec::with_capacity(definitions.len());
    for definition in definitions {
        let Some(owner) = find_node(syntax.root(), CstKind::Property, definition.range) else {
            continue;
        };
        let Some(block) = property_value_child(owner, CstKind::Block) else {
            continue;
        };
        let first = references.partition_point(|r| r.range.start() < definition.range.start());
        let owner_references = references[first..]
            .iter()
            .take_while(|r| r.range.start() < definition.range.end())
            .filter(|reference| reference.owner_range == definition.range)
            .collect::<Vec<_>>();
        let Some(items) = template_items(syntax, block.children(), conditionals, &owner_references)
        else {
            continue;
        };
        let mut program = rules::template::TemplateProgram::compile(&items);
        // Quoted optional segments have no separate conditional CST node.
        program.parameters.extend(
            owner_references
                .iter()
                .filter(|reference| reference.kind == crate::HirParameterReferenceKind::Conditional)
                .map(|reference| vfs::intern_shard_string(&reference.name)),
        );
        templates.push(Template {
            source: std::sync::Arc::from(syntax.text(block.range()).unwrap_or("")),
            kind: definition.kind.clone(),
            name: definition.name.clone(),
            definition_range: definition.range,
            body_range: block.range(),
            program: std::sync::Arc::new(program),
            items: std::sync::Arc::from(items),
        });
    }
    templates.sort_by_key(|template| template.definition_range.start());
    templates
}

fn template_items<'t>(
    syntax: &ParsedFile,
    nodes: impl Iterator<Item = CstNode<'t>>,
    conditionals: &[HirParameterConditional],
    references: &[&HirParameterReference],
) -> Option<Vec<TemplateItem>> {
    let mut items = Vec::new();
    for node in nodes {
        match node.kind() {
            CstKind::Property => {
                if let Some(property) = template_property(syntax, node, conditionals, references) {
                    items.push(TemplateItem::Property(property));
                } else {
                    items.push(TemplateItem::Recover(template_token(
                        syntax, node, references,
                    )?));
                }
            }
            CstKind::BareValue | CstKind::QuotedString => {
                items.push(TemplateItem::BareValue(template_token(
                    syntax, node, references,
                )?));
            }
            CstKind::ParameterBlock => {
                let first =
                    conditionals.partition_point(|c| c.range.start() < node.range().start());
                let conditional = conditionals[first..]
                    .iter()
                    .take_while(|c| c.range.start() == node.range().start())
                    .find(|conditional| conditional.range == node.range())?;
                let body = node
                    .children()
                    .filter(|child| child.kind() != CstKind::ParameterCondition)
                    .collect::<Vec<_>>();
                items.push(TemplateItem::Conditional(TemplateConditional {
                    name: vfs::intern_shard_string(&conditional.name),
                    negated: conditional.negated,
                    range: conditional.range,
                    items: template_items(syntax, body.iter().copied(), conditionals, references)?,
                }));
            }
            CstKind::Comment | CstKind::Bom => {}
            CstKind::Error
            | CstKind::HeaderBlock
            | CstKind::Document
            | CstKind::Key
            | CstKind::Operator
            | CstKind::Value
            | CstKind::Block
            | CstKind::ParameterCondition
            | CstKind::LocalisationDocument
            | CstKind::LanguageHeader
            | CstKind::LocalisationEntry
            | CstKind::LocalisationKey
            | CstKind::Version
            | CstKind::LocalisationString
            | CstKind::UnquotedValue => items.push(TemplateItem::Recover(template_token(
                syntax, node, references,
            )?)),
        }
    }
    Some(items)
}

fn template_property(
    syntax: &ParsedFile,
    node: CstNode<'_>,
    conditionals: &[HirParameterConditional],
    references: &[&HirParameterReference],
) -> Option<TemplateProperty> {
    let key = node.children().find(|child| child.kind() == CstKind::Key)?;
    let operator = node
        .children()
        .find(|child| child.kind() == CstKind::Operator)
        .and_then(|operator| syntax.text(operator.range()))
        .map(str::trim)
        .filter(|operator| !operator.is_empty())
        .map(vfs::intern_shard_string);
    let value = node
        .children()
        .find(|child| child.kind() == CstKind::Value)?
        .children()
        .next()?;
    let value = match value.kind() {
        CstKind::BareValue | CstKind::QuotedString => {
            TemplateValue::Scalar(template_token(syntax, value, references)?)
        }
        CstKind::Block => TemplateValue::Block {
            range: value.range(),
            items: template_items(syntax, value.children(), conditionals, references)?,
        },
        _ => return None,
    };
    Some(TemplateProperty {
        key: template_token(syntax, key, references)?,
        range: node.range(),
        operator,
        value,
    })
}

fn template_token(
    syntax: &ParsedFile,
    node: CstNode<'_>,
    references: &[&HirParameterReference],
) -> Option<TemplateToken> {
    let raw = syntax.text(node.range())?;
    let quoted = raw.starts_with('"') && raw.ends_with('"') && raw.len() >= 2;
    let content_range = if quoted {
        TextRange::new(
            node.range().start().saturating_add(1),
            node.range().end().saturating_sub(1),
        )?
    } else {
        node.range()
    };
    let first = references.partition_point(|r| r.range.start() < content_range.start());
    let slots = references[first..]
        .iter()
        .take_while(|r| r.range.start() < content_range.end())
        .copied()
        .filter(|reference| {
            reference.kind != crate::HirParameterReferenceKind::Conditional
                && range_within(reference.range, content_range)
        });
    let mut fragments = Vec::new();
    let mut cursor = content_range.start();
    for reference in slots {
        if reference.range.start() < cursor {
            continue;
        }
        if cursor < reference.range.start() {
            fragments.push(TemplateFragment::Literal(
                syntax
                    .text(TextRange::new(cursor, reference.range.start())?)?
                    .to_owned(),
            ));
        }
        fragments.push(TemplateFragment::Parameter {
            name: vfs::intern_shard_string(&reference.name),
            range: reference.range,
        });
        cursor = reference.range.end();
    }
    if cursor < content_range.end() {
        fragments.push(TemplateFragment::Literal(
            syntax
                .text(TextRange::new(cursor, content_range.end())?)?
                .to_owned(),
        ));
    }
    if fragments.is_empty() {
        fragments.push(TemplateFragment::Literal(
            syntax.text(content_range)?.to_owned(),
        ));
    }
    Some(TemplateToken {
        range: node.range(),
        quoted,
        fragments,
    })
}

fn property_value_child(node: CstNode<'_>, kind: CstKind) -> Option<CstNode<'_>> {
    node.children()
        .find(|child| child.kind() == CstKind::Value)?
        .children()
        .find(|child| child.kind() == kind)
}

fn find_node(node: CstNode<'_>, kind: CstKind, range: TextRange) -> Option<CstNode<'_>> {
    if node.kind() == kind && node.range() == range {
        return Some(node);
    }
    if !range_within(range, node.range()) {
        return None;
    }
    node.children_covering(range)
        .find_map(|child| find_node(child, kind, range))
}
