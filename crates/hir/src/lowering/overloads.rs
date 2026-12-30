//! Lower ambiguous field candidates without committing one branch prematurely.

use super::{
    IrFacts, add_bindings, collect_matcher_refs, descend, inference, instance_name,
    lower_template_arguments, push_definition, subtype_names_from_set, transition_with_capture,
};
use crate::reader::NameRole;
use crate::{HirProperty, HirReference, HirReferenceOrigin, SchemaFact, ScopeState, ScopeValue};
use parser::ParsedFile;
use rules::ir::{FieldId, Matcher, RulesIr, SchemaId, SubtypeSet, SymbolFacts};
use text::LogicalPath;

// Within one traversal the fact tables grow by appending. If alternatives
// disagree, an identical earlier fact still qualifies. Track a high-water
// source offset for each table, so a new sibling need not scan the prefix.
// Projected and out-of-order facts keep the original equality check.
#[derive(Clone, Default)]
struct Prefix {
    len: usize,
    latest: u32,
}

impl Prefix {
    fn contains<T: PartialEq>(&mut self, facts: &[T], item: &T, start: impl Fn(&T) -> u32) -> bool {
        for fact in &facts[self.len..] {
            self.latest = self.latest.max(start(fact));
        }
        self.len = facts.len();
        start(item) <= self.latest && facts.contains(item)
    }
}

#[derive(Clone, Default)]
pub(super) struct MergeState {
    schemas: usize,
    field_facts: Prefix,
    scope_facts: Prefix,
    definitions: Prefix,
    references: Prefix,
    binding_references: Prefix,
    definition_attributes: Prefix,
    runtime_parameter_guards: Prefix,
    overload_facts: Prefix,
}

impl MergeState {
    pub(super) fn truncate(&mut self, schemas: usize, fields: usize, scopes: usize) {
        // An overestimate of the last offset is safe, but a shortened
        // vector must recheck any later additions to the discarded tail.
        self.schemas = self.schemas.min(schemas);
        self.field_facts.len = self.field_facts.len.min(fields);
        self.scope_facts.len = self.scope_facts.len.min(scopes);
    }
}

/// Keep the temporary facts for ambiguous overloads off the recursive
/// stack when descending through ordinary blocks, including deep templates.
#[inline(never)]
pub(super) fn lower_overload_branches(
    out: &mut IrFacts,
    seen: &std::collections::BTreeSet<(u32, u32)>,
    range: text::TextRange,
    candidates: &[FieldId],
    mut lower: impl FnMut(&mut IrFacts, &mut std::collections::BTreeSet<(u32, u32)>, FieldId),
) {
    out.fork_generation += 1;
    // Move the append-only definition prefix through the alternatives.
    // Lookups borrow the same immutable parent. Each branch owns its new
    // sites and attributes, including any nested branches it may visit.
    let definition_prefix = out.definitions.len();
    let inherited = std::sync::Arc::new(std::mem::take(&mut out.local_definitions));
    let mut branches = Vec::with_capacity(candidates.len());
    for &id in candidates {
        let mut branch = IrFacts {
            prefix_memo: None,
            root_memo: None,
            ordinal_index: out.ordinal_index.clone(),
            fork_generation: 0,
            merge_state: None,
            query_context: out.query_context.clone(),
            query_depth: out.query_depth,
            analysis_coverage: out.analysis_coverage.clone(),
            pattern_ambiguous: out.pattern_ambiguous.clone(),
            pattern_search_incomplete: out.pattern_search_incomplete.clone(),
            overload_facts: Vec::new(),
            unknown_ranges: out.unknown_ranges.clone(),
            retain_validation_facts: out.retain_validation_facts,
            base_misses: None,
            symbol_facts_dependency: out.symbol_facts_dependency.clone(),
            schema_facts: Vec::new(),
            field_facts: Vec::new(),
            scope_facts: Vec::new(),
            definitions: std::mem::take(&mut out.definitions),
            local_definitions: super::LocalDefinitions {
                parent: Some(inherited.clone()),
                ..Default::default()
            },
            references: Vec::new(),
            binding_references: Vec::new(),
            definition_attributes: Vec::new(),
            template_kinds: out.template_kinds.clone(),
            runtime_parameter_guards: Vec::new(),
        };
        // Only keys of this property and its descendants can be inserted.
        // Branches do not read prefix/root memos or export their seen set.
        let mut branch_seen = seen
            .range((range.start(), 0)..=(range.end(), u32::MAX))
            .copied()
            .collect();
        lower(&mut branch, &mut branch_seen, id);
        let additions = branch.definitions.split_off(definition_prefix);
        out.definitions = std::mem::replace(&mut branch.definitions, additions);
        branch.local_definitions = Default::default();
        branches.push(branch);
    }
    out.local_definitions =
        std::sync::Arc::into_inner(inherited).expect("branches released their parent");
    if let Some(first) = branches.first() {
        let merged = out.merge_state.get_or_insert_with(Default::default);
        macro_rules! common {
            ($field:ident, $range:tt) => {
                let additions = first
                    .$field
                    .iter()
                    .filter(|item| {
                        branches
                            .iter()
                            .skip(1)
                            .all(|branch| branch.$field.contains(item))
                            || merged
                                .$field
                                .contains(&out.$field, *item, |fact| fact.$range.start())
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                out.$field.extend(additions);
            };
        }
        common!(field_facts, range);
        common!(scope_facts, range);
        common!(definitions, range);
        for definition in &out.definitions[definition_prefix..] {
            out.local_definitions.insert(definition);
        }
        common!(references, range);
        common!(binding_references, range);
        let attribute_start = out.definition_attributes.len();
        common!(definition_attributes, definition_range);
        for attributes in &out.definition_attributes[attribute_start..] {
            out.local_definitions.insert_attributes(attributes);
        }
        common!(runtime_parameter_guards, 0);
        common!(overload_facts, range);
        for branch in &branches {
            out.analysis_coverage.merge(&branch.analysis_coverage);
        }
        out.symbol_facts_dependency.set(
            branches
                .iter()
                .any(|branch| branch.symbol_facts_dependency.get()),
        );
        merge_branch_schemas(&mut out.schema_facts, &mut merged.schemas, branches);
    }
}

// Each ambiguity merges its schemas in source order, with the schema id
// breaking equal-range ties. Later siblings normally append beyond the
// sorted prefix. Only overlapping additions need a new whole-table merge.
fn merge_branch_schemas(facts: &mut Vec<SchemaFact>, sorted: &mut usize, branches: Vec<IrFacts>) {
    let key = |fact: &SchemaFact| (fact.range, fact.schema.index());
    let mut tail = facts.split_off(*sorted);
    tail.extend(branches.into_iter().flat_map(|branch| branch.schema_facts));
    tail.sort_by_key(key);
    if facts
        .last()
        .zip(tail.first())
        .is_some_and(|(a, b)| key(a) > key(b))
    {
        facts.extend(tail);
        facts.sort_by_key(key);
        facts.dedup();
    } else {
        for fact in tail {
            if facts.last() != Some(&fact) {
                facts.push(fact);
            }
        }
    }
    *sorted = facts.len();
}

#[allow(clippy::too_many_arguments)]
pub(super) fn lower_field_candidate(
    ir: &RulesIr,
    path: &LogicalPath,
    props: &[HirProperty],
    bare_values: &[crate::HirScalar],
    children: &[Vec<usize>],
    index: usize,
    schema: SchemaId,
    subtypes: &SubtypeSet,
    state: &ScopeState,
    saved_scope: Option<&ScopeValue>,
    entry: Option<&ScopeValue>,
    recorded_transition: Option<&ScopeState>,
    facts: Option<&dyn SymbolFacts>,
    source: &ParsedFile,
    out: &mut IrFacts,
    seen: &mut std::collections::BTreeSet<(u32, u32)>,
    branch_self_schema: Option<SchemaId>,
    scalar_symbol_fields: Option<&[FieldId]>,
    role: Option<NameRole>,
    id: FieldId,
) {
    let p = &props[index];
    let field = ir.field(id);
    if let Some(control) = &field.control
        && matches!(
            control.kind,
            rules::source::ControlKind::Branch | rules::source::ControlKind::BranchContinue
        )
    {
        let guard = control.guard.and_then(|guard| {
            children[index].iter().find_map(|child| {
                let child = &props[*child];
                child
                    .key
                    .eq_ignore_ascii_case(ir.strings().resolve(guard))
                    .then_some(child.range)
            })
        });
        out.runtime_parameter_guards.push((p.range, guard));
    }
    // Explicit names and shorthand keys share a destination and one source.
    // Keep every source reference, even when a later write supersedes it.
    if let Some(role @ (NameRole::NonSymbol | NameRole::Source)) = role
        && (field.repeat_as_reference
            || matches!(ir.schema(schema).reader.as_deref(),
            Some(rules::reader::BlockReader::Operand { shorthand, .. }) if *shorthand == id))
        && let Some(scalar) = &p.scalar
        && let rules::ir::FieldValue::Scalar(matcher) = field.value
    {
        let (target, name, range) = if field.repeat_as_reference {
            (matcher, scalar.value.as_ref(), scalar.range)
        } else {
            (field.key, p.key.as_ref(), p.key_range)
        };
        if let Matcher::Def { type_id, subtype } = ir.matcher(target) {
            if role == NameRole::Source {
                out.references.push(HirReference {
                    dispatch: None,
                    kind: vfs::intern_shard_string(
                        ir.strings().resolve(ir.type_info(*type_id).name),
                    ),
                    name: ir.type_info(*type_id).identifier(name).into_owned(),
                    range,
                    origin: HirReferenceOrigin::SemanticTyped,
                    subtype: subtype
                        .map(|subtype| vfs::intern_shard_string(ir.strings().resolve(subtype))),
                });
            }
            return;
        }
    }
    let key_def_is_field_def = matches!(
        (&field.def, ir.matcher(field.key)),
        (
            Some(def),
            Matcher::Def { type_id, subtype }
        ) if def.type_id == *type_id && def.subtype == *subtype
    );
    if !key_def_is_field_def {
        let start = out.references.len();
        collect_matcher_refs(ir, field.key, &p.key, p.key_range, facts, out);
        if out.references[start..].iter().any(|r| r.dispatch.is_some())
            && crate::template::template_kind(ir, field.key).is_some()
        {
            inference::record_caller(out, start, state, p.key_range);
        }
    }
    let mut candidate_subtypes = SubtypeSet::default();
    if !key_def_is_field_def && let Matcher::Def { type_id, subtype } = ir.matcher(field.key) {
        if let Some(subtype) = subtype {
            candidate_subtypes.insert(*type_id, *subtype);
        }
        let name = p.key.as_ref();
        push_definition(
            ir,
            out,
            *type_id,
            name,
            p.range,
            p.key_range,
            children[index].iter().map(|child| &props[*child].key),
            subtype_names_from_set(ir, *type_id, &candidate_subtypes),
        );
        add_bindings(ir, *type_id, name, p.key_range, out);
    }
    if let rules::ir::FieldValue::Scalar(matcher) = field.value
        && let Some(scalar) = &p.scalar
        && let Matcher::Def { type_id, subtype } = ir.matcher(matcher)
    {
        let mut value_subtypes = candidate_subtypes.clone();
        if let Some(subtype) = subtype {
            value_subtypes.insert(*type_id, *subtype);
        }
        push_definition(
            ir,
            out,
            *type_id,
            &scalar.value,
            p.range,
            scalar.range,
            children[index].iter().map(|child| &props[*child].key),
            subtype_names_from_set(ir, *type_id, &value_subtypes),
        );
        if ir.type_info(*type_id).capture_scope
            && !scalar.value.contains('$')
            && let Some(ScopeValue::Known(names)) = state.current.first()
            && let [scope] = names.as_ref()
            && !scope.eq_ignore_ascii_case("any")
            && let Some(attrs) = out.definition_attributes.last_mut()
            && attrs.definition_range == p.range
            && attrs.kind.as_ref() == ir.strings().resolve(ir.type_info(*type_id).name)
        {
            attrs.capture = Some(std::sync::Arc::new(rules::ir::ScopeCapture {
                scope: scope.to_string(),
                receiver: None,
            }));
        }
        add_bindings(ir, *type_id, &scalar.value, scalar.range, out);
    }
    if let Some(def) = &field.def {
        if let Some(subtype) = def.subtype {
            candidate_subtypes.insert(def.type_id, subtype);
        }
        if let Some((name, selection)) = instance_name(
            ir,
            def,
            Some(p),
            path,
            props,
            &children[index],
            &mut out.ordinal_index,
        ) {
            if seen.insert((p.key_range.start(), id.index() as u32)) {
                push_definition(
                    ir,
                    out,
                    def.type_id,
                    &name,
                    p.range,
                    selection,
                    children[index].iter().map(|child| &props[*child].key),
                    subtype_names_from_set(ir, def.type_id, &candidate_subtypes),
                );
            }
            add_bindings(ir, def.type_id, &name, selection, out);
        }
    }
    if let rules::ir::FieldValue::Scalar(matcher) = field.value
        && let Some(s) = &p.scalar
    {
        // Pure scalar definitions already have the property's range,
        // attributes and bindings above. Collecting them again with
        // the token range would create a second definition.
        if !matches!(ir.matcher(matcher), Matcher::Def { .. })
            && scalar_symbol_fields
                .as_ref()
                .is_none_or(|fields| fields.contains(&id))
        {
            let start = out.references.len();
            collect_matcher_refs(ir, matcher, &s.value, s.range, facts, out);
            if !field.capabilities.is_empty()
                && inference::has_capability(ir, id, rules::source::CAPTURE_DISPATCH)
            {
                inference::record_caller(out, start, state, s.range);
            }
        }
    }
    if p.scalar.is_none()
        && let Some(kind) = crate::template::template_kind(ir, field.key)
    {
        // The first pass has no workspace facts yet. Missing template
        // templates must still schedule a replay once definitions exist.
        out.symbol_facts_dependency.set(true);
        if let Some(facts) = facts {
            lower_template_arguments(
                ir,
                source,
                path,
                props,
                &children[index],
                &kind,
                &p.key,
                state,
                facts,
                out,
                seen,
            );
        }
    }
    if let Some(child_schema) = if matches!(field.value, rules::ir::FieldValue::SelfBlock) {
        Some(branch_self_schema.unwrap_or(schema))
    } else {
        ir.child(id, schema)
    } {
        if p.scalar.as_ref().is_some_and(|scalar| scalar.quoted) {
            return;
        }
        let key_def = match ir.matcher(field.key) {
            Matcher::Def { type_id, subtype } => Some((*type_id, *subtype)),
            _ => None,
        };
        let value_def = match field.value {
            rules::ir::FieldValue::Scalar(matcher) => match ir.matcher(matcher) {
                Matcher::Def { type_id, subtype } => Some((*type_id, *subtype)),
                _ => None,
            },
            _ => None,
        };
        let instance_def = field
            .def
            .as_ref()
            .map(|def| (def.type_id, def.subtype))
            .or(key_def)
            .or(value_def);
        let mut child_subtypes = if instance_def.is_some() {
            SubtypeSet::default()
        } else {
            subtypes.clone()
        };
        if let Some((type_id, Some(subtype))) = instance_def {
            child_subtypes.insert(type_id, subtype);
        }
        let mut child_state = recorded_transition.map_or_else(
            || {
                transition_with_capture(
                    ir,
                    std::borrow::Cow::Borrowed(state),
                    field.scope.as_ref(),
                    &p.key,
                    saved_scope,
                    entry,
                    Some((schema, &out.query_context)),
                )
            },
            std::borrow::Cow::Borrowed,
        );
        if p.top_level
            && let Some(def) = &field.def
            && ir.type_info(def.type_id).track_callers
            && let Some(from) = inference::caller_scope(
                ir,
                def,
                child_schema,
                props,
                &children[index],
                p.range,
                out,
                facts,
            )
        {
            child_state.to_mut().from = vec![from];
        }
        if let Some(range) = p.value_range
            && out.retain_validation_facts
        {
            out.schema_facts.push(SchemaFact {
                range,
                schema: child_schema,
                subtypes: child_subtypes.clone(),
                state: child_state.as_ref().clone(),
            });
        }
        // A list of scalars has no child properties. Visit its item matcher
        // for navigation and rename, including entries ignored at load time.
        if !children[index].is_empty() || ir.schema(child_schema).items.is_some() {
            let first_attribute = out.definition_attributes.len();
            let first_reference = out.references.len();
            descend(
                ir,
                path,
                props,
                bare_values,
                children,
                &children[index],
                child_schema,
                child_subtypes,
                &child_state,
                facts,
                source,
                out,
                seen,
                p.value_range.unwrap_or(p.range),
                field
                    .control
                    .as_ref()
                    .filter(|control| {
                        matches!(
                            control.kind,
                            rules::source::ControlKind::Weighted
                                | rules::source::ControlKind::Chance
                                | rules::source::ControlKind::Switch
                        )
                    })
                    .map(|_| schema),
                inference::Receiver::for_field(ir, id, schema, index),
            );
            if field
                .control
                .as_ref()
                .is_some_and(|c| c.kind == rules::source::ControlKind::DisplayOnly)
            {
                // Preview symbols remain navigable but cannot save or hand off
                // an object to a later event, even under an explicit ROOT.
                for attrs in &mut out.definition_attributes[first_attribute..] {
                    attrs.capture = None;
                }
                for reference in &mut out.references[first_reference..] {
                    reference.dispatch = None;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_merge_matches_full_stable_sort_on_overlap_and_truncation() {
        let ir = game::eu4::first_party_ir().unwrap();
        let schema = ir.schema_by_name("effect").unwrap();
        let mut facts = Vec::new();
        let mut merge = MergeState::default();
        for starts in [
            &[15, 5, 15, 10][..],
            &[15, 20],
            &[6, 12, 10],
            &[12, 24, 1, 3],
        ] {
            for &start in starts {
                facts.push(SchemaFact {
                    schema,
                    range: text::TextRange::new(start, start + 3).unwrap(),
                    subtypes: Default::default(),
                    state: ScopeState::initial(ScopeValue::Unknown),
                });
            }
            let mut expected = facts.clone();
            expected.sort_by_key(|fact| (fact.range, fact.schema.index()));
            expected.dedup();
            merge_branch_schemas(&mut facts, &mut merge.schemas, Vec::new());
            assert_eq!(facts, expected);
            assert_eq!(merge.schemas, facts.len());
            if starts.contains(&6) {
                facts.truncate(3);
                merge.truncate(facts.len(), 0, 0);
            }
        }
    }

    #[test]
    fn fork_prefix_rechecks_replacements_after_truncation() {
        let mut merge = MergeState::default();
        let mut offsets = vec![(11, 'a'), (2, 'b'), (4, 'c')];
        for extra in [(2, 'c'), (20, 'd'), (1, 'e')] {
            offsets.push(extra);
            for candidate in [(11, 'a'), (4, 'c'), (2, 'c'), (18, 'd'), extra] {
                assert_eq!(
                    merge.field_facts.contains(&offsets, &candidate, |v| v.0),
                    offsets.contains(&candidate)
                );
            }
            offsets.truncate(2);
            merge.truncate(0, offsets.len(), 0);
        }
    }
}
