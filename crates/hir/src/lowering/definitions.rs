//! Resolve declaration names, selection ranges and subtype facts.

use super::{IrFacts, subrange};
use crate::{HirDefinition, HirProperty};
use rules::ir::{DefName, RulesIr, SchemaId, TypeId};
use std::borrow::Cow;
use text::{LogicalPath, TextRange};

pub(super) fn uses_ordinal_names(ir: &RulesIr, schema: SchemaId) -> bool {
    ir.fields(schema).into_iter().any(|id| {
        matches!(
            ir.field(id).def.as_ref().map(|def| def.name),
            Some(DefName::Ordinal { .. })
        )
    })
}

// Ordinal definitions refer to the entire source, even when the current
// traversal visits only a subtree. Count all top-level blocks of that key
// and keep the first discriminator site (which may itself be malformed).
#[derive(Default)]
pub(super) struct OrdinalIndex {
    keys: std::collections::BTreeMap<String, OrdinalKey>,
}

struct OrdinalKey {
    first: usize,
    blocks: Vec<u32>,
}

impl OrdinalIndex {
    fn new(props: &[HirProperty]) -> Self {
        let mut index = Self::default();
        for (i, p) in props.iter().enumerate().filter(|(_, p)| p.top_level) {
            let key = index
                .keys
                .entry(p.key.to_ascii_lowercase())
                .or_insert_with(|| OrdinalKey {
                    first: i,
                    blocks: Vec::new(),
                });
            if p.scalar.is_none() {
                key.blocks.push(p.key_range.start());
            }
        }
        index
    }

    fn get(&self, name: &str) -> Option<&OrdinalKey> {
        self.keys.get(super::LocalDefinitions::fold(name).as_ref())
    }
}

/// Resolve the spelling and its navigation range in the same sibling scan.
/// Only generated ordinal names need storage of their own.
pub(super) fn instance_name<'a>(
    ir: &RulesIr,
    def: &rules::ir::DefSpec,
    property: Option<&'a HirProperty>,
    path: &'a LogicalPath,
    props: &'a [HirProperty],
    siblings: &[usize],
    ordinals: &mut Option<std::sync::Arc<OrdinalIndex>>,
) -> Option<(Cow<'a, str>, TextRange)> {
    let (raw, range) = match def.name {
        DefName::Key => {
            let p = property?;
            (Cow::Borrowed(p.key.as_ref()), p.key_range)
        }
        DefName::Field(field) => {
            let field = ir.strings().resolve(field);
            let scalar = siblings.iter().find_map(|i| {
                let p = &props[*i];
                p.key
                    .eq_ignore_ascii_case(field)
                    .then_some(p.scalar.as_ref())
                    .flatten()
            })?;
            (Cow::Borrowed(scalar.value.as_ref()), scalar.range)
        }
        DefName::Ordinal { field, separator } => {
            let p = property.filter(|p| p.top_level && p.scalar.is_none())?;
            let ordinals =
                ordinals.get_or_insert_with(|| std::sync::Arc::new(OrdinalIndex::new(props)));
            let discriminator = props[ordinals.get(ir.strings().resolve(field))?.first]
                .scalar
                .as_ref()?;
            let ordinal = ordinals
                .get(&p.key)?
                .blocks
                .partition_point(|offset| *offset < p.key_range.start());
            (
                Cow::Owned(format!(
                    "{}{}{ordinal}",
                    discriminator.value.to_ascii_lowercase(),
                    ir.strings().resolve(separator)
                )),
                p.key_range,
            )
        }
        DefName::File => {
            let file = path.as_str().rsplit('/').next()?;
            let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
            (Cow::Borrowed(stem), TextRange::empty(0))
        }
    };
    if def.strip_prefix.is_none() && def.strip_suffix.is_none() {
        return Some((raw, range));
    }
    let folded = raw.to_ascii_lowercase();
    let start = def
        .strip_prefix
        .map(|prefix| ir.strings().resolve(prefix))
        .filter(|prefix| folded.starts_with(prefix))
        .map_or(0, str::len);
    let end = def
        .strip_suffix
        .map(|suffix| ir.strings().resolve(suffix))
        .filter(|suffix| folded[start..].ends_with(suffix))
        .map_or(raw.len(), |suffix| raw.len() - suffix.len());
    let selection = match def.name {
        DefName::Key | DefName::Field(_) => subrange(range, &raw, start, end),
        DefName::Ordinal { .. } | DefName::File => range,
    };
    let name = match raw {
        Cow::Borrowed(text) => Cow::Borrowed(&text[start..end]),
        Cow::Owned(mut text) => {
            text.truncate(end);
            text.drain(..start);
            Cow::Owned(text)
        }
    };
    Some((name, selection))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn push_definition<'a>(
    ir: &RulesIr,
    out: &mut IrFacts,
    ty: TypeId,
    name: &str,
    range: TextRange,
    selection: TextRange,
    attribute_keys: impl Iterator<Item = &'a std::sync::Arc<str>>,
    subtypes: Vec<std::sync::Arc<str>>,
) {
    let kind: std::sync::Arc<str> =
        vfs::intern_shard_string(ir.strings().resolve(ir.type_info(ty).name));
    let name = ir.type_info(ty).identifier(name).into_owned();
    let definition = HirDefinition {
        kind: kind.clone(),
        name: name.clone(),
        range,
        selection_range: selection,
    };
    if !out.local_definitions.insert(&definition) {
        return;
    }
    out.definitions.push(definition);
    let attributes = crate::DefinitionAttributes {
        kind,
        name,
        definition_range: range,
        attribute_keys: attribute_keys.cloned().collect(),
        subtypes,
        capture: None,
    };
    out.local_definitions.insert_attributes(&attributes);
    out.definition_attributes.push(attributes);
}
pub(super) fn subtype_names(
    ir: &RulesIr,
    ty: TypeId,
    subtype: Option<rules::ir::Symbol>,
) -> Vec<std::sync::Arc<str>> {
    subtype
        .into_iter()
        .filter_map(|symbol| {
            ir.type_info(ty)
                .subtypes
                .iter()
                .find(|candidate| candidate.name == symbol)
                .map(|candidate| vfs::intern_shard_string(ir.strings().resolve(candidate.name)))
        })
        .collect()
}
pub(super) fn reference_symbol_name(
    ir: &RulesIr,
    type_id: TypeId,
    value: &str,
    strip_prefix: Option<rules::ir::Symbol>,
) -> Option<String> {
    let Some(prefix) = strip_prefix else {
        return Some(ir.type_info(type_id).identifier(value).into_owned());
    };
    let prefix = ir.strings().resolve(prefix);
    // The authored reference omits the definition's prefix. Restore it for
    // membership and navigation; an already-prefixed value violates this
    // matcher, just as it does in RulesIr::scalar_matches.
    if value
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
    {
        return None;
    }
    Some(
        ir.type_info(type_id)
            .identifier(&format!("{prefix}{value}"))
            .into_owned(),
    )
}

#[test]
fn definition_affixes_preserve_case_text_and_selection_offsets() {
    let mut ir = (*game::eu4::first_party_ir().unwrap()).clone();
    let mut def = rules::ir::DefSpec {
        type_id: ir.type_by_name("scripted_effect").unwrap(),
        subtype: None,
        name: DefName::Key,
        strip_prefix: Some(ir.strings.intern_folded("Pre_")),
        strip_suffix: Some(ir.strings.intern_folded("_End")),
    };
    let field = ir.strings.intern_folded("id");
    let source = r#"PRE_Café_END = { ID = Pre_Zürich_end id = other }
        plain = { id = "PRE_Québec_END" } pre_end = { id = pre__end }"#;
    let path = LogicalPath::parse("common/scripted_effects/affixes.txt").unwrap();
    let hir = crate::lower_shared_with_ir(
        std::sync::Arc::new(parser::parse(parser::FileFormat::Script, source)),
        &path,
        &rules::RuleSet::from_ir_catalog(&ir),
        &ir.game.profile,
        &ir,
    );
    let props = hir.properties();
    for (name, i, siblings, expected, selected) in [
        (DefName::Key, 0, &[][..], "Café", "Café"),
        (DefName::Field(field), 0, &[1, 2], "Zürich", "Zürich"),
        (DefName::Key, 3, &[], "plain", "plain"),
        (
            DefName::Field(field),
            3,
            &[4],
            "Québec",
            r#""PRE_Québec_END""#,
        ),
        (DefName::Key, 5, &[], "end", "end"),
        (DefName::Field(field), 5, &[6], "", ""),
    ] {
        def.name = name;
        let (actual, selection) = instance_name(
            &ir,
            &def,
            Some(&props[i]),
            &path,
            props,
            siblings,
            &mut None,
        )
        .unwrap();
        assert_eq!(actual, expected);
        assert_eq!(
            &source[selection.start() as usize..selection.end() as usize],
            selected
        );
    }
}
