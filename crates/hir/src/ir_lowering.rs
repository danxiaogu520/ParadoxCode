//! HIR facts lowered from the compiled Rules IR.
use crate::reader::NameRole;
use parser::ParsedFile;
mod prefix;
mod roots;
mod scope_inference;
pub(crate) use prefix::PrefixMemo;
use rules::ir::{
    DefName, FieldId, Matcher, MatcherId, RefTarget, RootRule, RulesIr, SchemaId, Shape,
    SubtypeSet, SymbolFacts, TypeId,
};
pub(crate) use scope_inference::capture_reference;
use text::{LogicalPath, TextRange};

use crate::{
    FieldFact, HirDefinition, HirProperty, HirReference, HirReferenceOrigin, HirScalar, SchemaFact,
    ScopeFact, ScopeState, ScopeValue,
};

#[derive(Clone, Default)]
struct LocalDefinitions {
    names: std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
    sites: std::collections::BTreeSet<(String, String, TextRange)>,
    subtypes: std::collections::BTreeSet<(String, String)>,
}
impl LocalDefinitions {
    fn fold(value: &str) -> std::borrow::Cow<'_, str> {
        if value.bytes().any(|c| c.is_ascii_uppercase()) {
            value.to_ascii_lowercase().into()
        } else {
            value.into()
        }
    }
    fn member(&self, kind: &str, name: &str) -> bool {
        self.names
            .get(Self::fold(kind).as_ref())
            .is_some_and(|names| names.contains(Self::fold(name).as_ref()))
    }
    fn attribute_member(&self, name: &str, subtype: &str) -> bool {
        self.subtypes
            .contains(&(name.to_ascii_lowercase(), subtype.to_ascii_lowercase()))
    }
    fn insert_attributes(&mut self, attributes: &crate::DefinitionAttributes) {
        for subtype in &attributes.subtypes {
            self.subtypes.insert((
                attributes.name.to_ascii_lowercase(),
                subtype.to_ascii_lowercase(),
            ));
        }
    }
    fn insert(&mut self, definition: &HirDefinition) {
        let kind = definition.kind.to_ascii_lowercase();
        let name = definition.name.to_ascii_lowercase();
        self.names
            .entry(kind.clone())
            .or_default()
            .insert(name.clone());
        self.sites.insert((kind, name, definition.range));
    }
}

#[derive(Clone)]
pub(super) struct IrFacts {
    pub prefix_memo: Option<PrefixMemo>,
    root_memo: Option<std::sync::Arc<roots::RootMemo>>,
    fork_generation: usize,
    query_context: crate::query::OwnedQueryContext,
    query_depth: usize,
    pub analysis_coverage: crate::analysis::AnalysisCoverage,
    pub pattern_ambiguous: std::cell::Cell<bool>,
    pub pattern_search_incomplete: std::cell::Cell<bool>,
    pub overload_facts: Vec<crate::block_checking::OverloadFact>,
    pub unknown_ranges: Vec<TextRange>,
    pub retain_validation_facts: bool,
    pub symbol_facts_dependency: std::cell::Cell<bool>,
    pub schema_facts: Vec<SchemaFact>,
    pub field_facts: Vec<FieldFact>,
    pub scope_facts: Vec<ScopeFact>,
    pub definitions: Vec<HirDefinition>,
    local_definitions: LocalDefinitions,
    pub references: Vec<HirReference>,
    pub binding_references: Vec<HirReference>,
    pub definition_attributes: Vec<crate::DefinitionAttributes>,
    pub template_kinds: std::sync::Arc<std::collections::BTreeSet<String>>,
    pub runtime_parameter_guards: Vec<(TextRange, Option<TextRange>)>,
}
impl IrFacts {
    fn has_templates(&self) -> bool {
        self.template_kinds
            .iter()
            .any(|kind| self.local_definitions.names.contains_key(kind))
    }
    fn in_template(&self, range: TextRange) -> bool {
        self.has_templates()
            && self.definitions.iter().any(|definition| {
                definition.range.start() <= range.start()
                    && range.end() <= definition.range.end()
                    && self
                        .template_kinds
                        .contains(&definition.kind.to_ascii_lowercase())
            })
    }
}

struct FactsRef<'a>(Option<&'a dyn SymbolFacts>, &'a std::cell::Cell<bool>);
impl SymbolFacts for FactsRef<'_> {
    fn template_accepts_no_arguments(
        &self,
        ty: TypeId,
        name: &str,
        checkpoint: &mut dyn FnMut() -> bool,
    ) -> Option<bool> {
        self.1.set(true);
        self.0
            .and_then(|facts| facts.template_accepts_no_arguments(ty, name, checkpoint))
    }
    fn facts_complete(&self) -> bool {
        self.0.is_none_or(SymbolFacts::facts_complete)
    }
    fn type_member(&self, ty: TypeId, name: &str) -> bool {
        self.1.set(true);
        self.0.is_some_and(|facts| facts.type_member(ty, name))
    }

    fn type_subtype_member(&self, ty: TypeId, subtype: rules::ir::Symbol, name: &str) -> bool {
        self.1.set(true);
        self.0
            .is_some_and(|facts| facts.type_subtype_member(ty, subtype, name))
    }
}

pub(super) fn lower(
    ir: &RulesIr,
    path: &LogicalPath,
    props: &[HirProperty],
    bare_values: &[HirScalar],
    syntax: &ParsedFile,
    facts: Option<&dyn SymbolFacts>,
    retain_validation_facts: bool,
) -> IrFacts {
    let children = crate::scope::property_children(props);
    let mut out = IrFacts {
        prefix_memo: None,
        root_memo: None,
        fork_generation: 0,
        query_context: Default::default(),
        query_depth: 0,
        analysis_coverage: Default::default(),
        pattern_search_incomplete: std::cell::Cell::new(false),
        pattern_ambiguous: std::cell::Cell::new(false),
        overload_facts: Vec::new(),
        unknown_ranges: Vec::new(),
        retain_validation_facts,
        symbol_facts_dependency: std::cell::Cell::new(false),
        schema_facts: vec![],
        field_facts: vec![],
        scope_facts: vec![],
        definitions: vec![],
        local_definitions: LocalDefinitions::default(),
        references: vec![],
        binding_references: vec![],
        definition_attributes: vec![],
        template_kinds: template_kinds(ir),
        runtime_parameter_guards: Vec::new(),
    };
    let unknown = ScopeState::initial(ScopeValue::Unknown);
    let Some((_, file)) = ir.file_rule(path) else {
        return out;
    };
    if let RootRule::Schema(schema) = file.root
        && let Some(memo) = facts.and_then(roots::for_facts)
        && !uses_ordinal_names(ir, schema)
    {
        out.root_memo = Some(memo);
    }
    let roots: Vec<(SchemaId, Vec<usize>, SubtypeSet, ScopeState)> = match &file.root {
        RootRule::Schema(schema) => vec![(
            *schema,
            props
                .iter()
                .enumerate()
                .filter_map(|(i, p)| p.top_level.then_some(i))
                .collect(),
            SubtypeSet::default(),
            unknown.clone(),
        )],
        RootRule::Instance { def, body, scope } => {
            let indices = props
                .iter()
                .enumerate()
                .filter_map(|(i, p)| p.top_level.then_some(i))
                .collect::<Vec<_>>();
            let mut body_subtypes = SubtypeSet::default();
            if let Some(def) = def
                && let Some(subtype) = def.subtype
            {
                body_subtypes.insert(def.type_id, subtype);
            }
            if let Some(def) = def
                && let Some(name) = instance_name(ir, def, None, path, props, &indices)
            {
                let selection =
                    definition_selection(ir, def, None, props, &indices, syntax.root().range());
                push_definition(
                    ir,
                    &mut out,
                    def.type_id,
                    name.clone(),
                    syntax.root().range(),
                    selection,
                    indices
                        .iter()
                        .map(|index| props[*index].key.clone())
                        .collect(),
                    subtype_names_from_set(ir, def.type_id, &body_subtypes),
                );
                add_bindings(ir, def.type_id, &name, selection, &mut out);
            }
            let state = transition_state(ir, unknown.clone(), scope.as_ref(), "");
            body.map(|schema| (schema, indices, body_subtypes, state))
                .into_iter()
                .collect()
        }
        RootRule::Opaque => Vec::new(),
    };
    let mut seen_defs = std::collections::BTreeSet::new();
    for (schema, indices, subtypes, state) in roots {
        if out.retain_validation_facts {
            out.schema_facts.push(SchemaFact {
                range: syntax.root().range(),
                schema,
                subtypes: subtypes.clone(),
                state: state.clone(),
            });
        }
        descend(
            ir,
            path,
            props,
            bare_values,
            &children,
            indices,
            schema,
            subtypes,
            state,
            facts,
            syntax,
            &mut out,
            &mut seen_defs,
            syntax.root().range(),
            None,
            None,
        );
    }
    merge_attribute_summaries(&mut out.definition_attributes);
    out.schema_facts
        .sort_by_key(|f| (f.range.start(), f.range.end()));
    out.field_facts.sort_by_key(|f| f.range);
    out.scope_facts.sort_by_key(|f| f.range);
    out.definitions.sort_by_key(|d| d.selection_range.start());
    out.references.sort_by_key(|r| r.range.start());
    out.binding_references.sort_by_key(|r| r.range.start());
    if out.pattern_ambiguous.get() {
        out.analysis_coverage
            .residuals
            .insert(crate::analysis::ResidualReason::Interpretation);
    }
    if out.pattern_search_incomplete.get() {
        out.analysis_coverage
            .limits
            .insert(crate::analysis::AnalysisLimit::PatternSearch);
    }
    out
}

fn merge_attribute_summaries(attributes: &mut Vec<crate::DefinitionAttributes>) {
    let mut sites = std::collections::BTreeMap::new();
    let mut merged: Vec<crate::DefinitionAttributes> = Vec::new();
    for summary in std::mem::take(attributes) {
        let site = (
            summary.kind.to_ascii_lowercase(),
            summary.name.to_ascii_lowercase(),
            summary.definition_range,
        );
        if let Some(index) = sites.get(&site).copied() {
            let retained: &mut crate::DefinitionAttributes = &mut merged[index];
            if retained.capture != summary.capture {
                retained.capture = None;
            }
            for key in summary.attribute_keys {
                if !retained
                    .attribute_keys
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(&key))
                {
                    retained.attribute_keys.push(key);
                }
            }
            for subtype in summary.subtypes {
                if !retained
                    .subtypes
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(&subtype))
                {
                    retained.subtypes.push(subtype);
                }
            }
        } else {
            sites.insert(site, merged.len());
            merged.push(summary);
        }
    }
    *attributes = merged;
}

fn template_kinds(ir: &RulesIr) -> std::sync::Arc<std::collections::BTreeSet<String>> {
    if let Some(kinds) = ir.prepared_template_kinds() {
        return kinds;
    }
    let Some(template) = ir.trait_by_name("Template") else {
        return Default::default();
    };
    std::sync::Arc::new(
        ir.types
            .iter()
            .filter(|ty| {
                ty.trait_impls
                    .iter()
                    .any(|implementation| implementation.trait_id == template)
            })
            .map(|ty| ir.strings().resolve(ty.name).to_ascii_lowercase())
            .collect(),
    )
}

fn subtype_names_from_set(ir: &RulesIr, ty: TypeId, set: &SubtypeSet) -> Vec<std::sync::Arc<str>> {
    ir.type_info(ty)
        .subtypes
        .iter()
        .filter(|subtype| set.contains(ty, subtype.name))
        .map(|subtype| ir.strings().resolve(subtype.name).into())
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn lower_schema_fragment(
    ir: &RulesIr,
    syntax: &ParsedFile,
    props: &[HirProperty],
    bare_values: &[HirScalar],
    schema: SchemaId,
    subtypes: SubtypeSet,
    state: ScopeState,
    facts: &dyn SymbolFacts,
    root_range: Option<TextRange>,
    unknown_ranges: &[TextRange],
    prefix_memo: Option<PrefixMemo>,
) -> IrFacts {
    let children = crate::scope::property_children(props);
    let root_range = root_range.unwrap_or(syntax.root().range());
    let mut out = IrFacts {
        prefix_memo: prefix_memo.filter(|_| !uses_ordinal_names(ir, schema)),
        root_memo: None,
        fork_generation: 0,
        query_context: Default::default(),
        query_depth: 0,
        analysis_coverage: Default::default(),
        pattern_search_incomplete: std::cell::Cell::new(false),
        pattern_ambiguous: std::cell::Cell::new(false),
        overload_facts: Vec::new(),
        unknown_ranges: unknown_ranges.to_vec(),
        retain_validation_facts: true,
        symbol_facts_dependency: std::cell::Cell::new(false),
        schema_facts: vec![SchemaFact {
            range: root_range,
            schema,
            subtypes: subtypes.clone(),
            state: state.clone(),
        }],
        field_facts: vec![],
        scope_facts: vec![],
        definitions: vec![],
        local_definitions: LocalDefinitions::default(),
        references: vec![],
        binding_references: vec![],
        definition_attributes: vec![],
        template_kinds: template_kinds(ir),
        runtime_parameter_guards: Vec::new(),
    };
    let path = LogicalPath::parse("").expect("empty fragment path");
    let included = props
        .iter()
        .enumerate()
        .filter(|(_, property)| {
            root_range.start() <= property.range.start() && property.range.end() <= root_range.end()
        })
        .map(|(index, _)| index)
        .collect::<std::collections::BTreeSet<_>>();
    let nested = included
        .iter()
        .flat_map(|index| children[*index].iter().copied())
        .collect::<std::collections::BTreeSet<_>>();
    descend(
        ir,
        &path,
        props,
        bare_values,
        &children,
        included.difference(&nested).copied().collect(),
        schema,
        subtypes,
        state,
        Some(facts),
        syntax,
        &mut out,
        &mut std::collections::BTreeSet::new(),
        root_range,
        None,
        None,
    );
    merge_attribute_summaries(&mut out.definition_attributes);
    out.schema_facts
        .sort_by_key(|fact| (fact.range.start(), fact.range.end()));
    out.field_facts.sort_by_key(|fact| fact.range);
    out.scope_facts.sort_by_key(|fact| fact.range);
    out.definitions
        .sort_by_key(|def| def.selection_range.start());
    if out.pattern_ambiguous.get() {
        out.analysis_coverage
            .residuals
            .insert(crate::analysis::ResidualReason::Interpretation);
    }
    if out.pattern_search_incomplete.get() {
        out.analysis_coverage
            .limits
            .insert(crate::analysis::AnalysisLimit::PatternSearch);
    }
    out
}
#[allow(clippy::too_many_arguments)]
fn descend(
    ir: &RulesIr,
    path: &LogicalPath,
    props: &[HirProperty],
    bare_values: &[HirScalar],
    children: &[Vec<usize>],
    indices: Vec<usize>,
    schema: SchemaId,
    subtypes: SubtypeSet,
    state: ScopeState,
    facts: Option<&dyn SymbolFacts>,
    source: &ParsedFile,
    out: &mut IrFacts,
    seen: &mut std::collections::BTreeSet<(u32, u32)>,
    container_range: TextRange,
    branch_self_schema: Option<SchemaId>,
    receiver: Option<scope_inference::Receiver>,
) {
    let needs_query=ir.prepared_schema_queries(schema).unwrap_or_else(|| {
        ir.schema(schema).items.is_some_and(|matcher|matcher_contains_query(ir,matcher))
            || ir.fields(schema).iter().any(|id| {
                let field=ir.field(*id);
                field.scope.as_ref().is_some_and(|scope|scope.set_by_bool.is_some())
                    || matcher_contains_query(ir,field.key)
                    || matches!(field.value,rules::ir::FieldValue::Scalar(matcher) if matcher_contains_query(ir,matcher))
            })
    });
    let query_context = if needs_query {
        crate::query::PropertyQueryContext::from_indices(props, &indices)
            .with_unknown_ranges(&out.unknown_ranges)
            .defer_templates(out.in_template(container_range))
            .to_owned()
    } else {
        Default::default()
    };
    out.query_context = query_context.clone();
    if let Some(matcher) = ir.schema(schema).items {
        // Only direct list members use this matcher. Nested properties own
        // their values, even when they also contain unkeyed list elements.
        let start =
            bare_values.partition_point(|item| item.range.start() < container_range.start());
        let items = bare_values[start..]
            .iter()
            .take_while(|item| item.range.start() < container_range.end());
        for item in items.filter(|item| {
            item.range.end() <= container_range.end()
                && !indices.iter().any(|index| {
                    let child = &props[*index];
                    child.range.start() <= item.range.start()
                        && item.range.end() <= child.range.end()
                })
        }) {
            collect_matcher_refs(ir, matcher, &item.value, item.range, facts, out);
        }
    }
    // A root whose definition depends on earlier siblings is not self-contained.
    let ordered_root = out.root_memo.is_some()
        && indices.first().is_some_and(|i| props[*i].top_level)
        && ir
            .fields(schema)
            .iter()
            .any(|id| ir.field(*id).repeat_as_reference);
    let mut ordinals = crate::cardinality::KeyOccurrences::default();
    let mut slots = crate::reader::OperandSlots::default();
    let mut next_sibling = 0;
    let start_attrs = out.definition_attributes.len();
    for (position, index) in indices.iter().copied().enumerate() {
        out.query_context = query_context.clone();
        let p = &props[index];
        // An unreadable operator cannot introduce a definition or contribute
        // a field to the enclosing block. Keep its property for the repair.
        if (p.operator.is_some() || ir.schema(schema).assignments_only())
            && !ir
                .game
                .profile
                .accepts_script_operator(p.operator.as_deref())
        {
            continue;
        }
        let mut role = slots.record(ir, schema, p);
        let root_memo = if p.top_level && !needs_query && !ordered_root {
            out.root_memo.clone()
        } else {
            None
        };
        let root_metadata = root_memo.as_ref().map(|_| roots::Metadata::take(out));
        if let (Some(memo), Some(facts)) = (&root_memo, facts)
            && let Some(delta) =
                memo.lookup(path, source, p, schema, &subtypes, &state, out, seen, facts)
        {
            delta.apply(out, seen);
            if let Some(metadata) = root_metadata {
                metadata.restore(out);
            }
            continue;
        }
        let root_capture = root_memo
            .as_ref()
            .and_then(|memo| memo.capture(path, source, p, schema, &subtypes, &state, out, seen));
        let recording = root_capture
            .as_ref()
            .and_then(|_| facts.map(crate::memo_facts::RecordingFacts::new));
        let facts = recording
            .as_ref()
            .map(|facts| facts as &dyn SymbolFacts)
            .or(facts);
        if let Some(hit) = out.prefix_memo.as_ref().and_then(|memo| {
            memo.lookup(
                props,
                bare_values,
                p,
                schema,
                &subtypes,
                &state,
                branch_self_schema,
                out,
                seen,
            )
        }) {
            if let Some(memo) = &mut out.prefix_memo {
                memo.hits += 1;
            }
            hit.apply(out, seen);
            if let Some(metadata) = root_metadata {
                metadata.restore(out);
            }
            continue;
        }
        let capture = out.prefix_memo.as_ref().and_then(|memo| {
            memo.capture(
                ir,
                props,
                bare_values,
                p,
                schema,
                &subtypes,
                &state,
                branch_self_schema,
                out,
                seen,
            )
        });
        let shape = if p.scalar.is_some() {
            Shape::Scalar
        } else {
            Shape::Block
        };
        let exact_candidates = ir.lookup_exact(schema, &p.key, shape).collect::<Vec<_>>();
        let candidates = if exact_candidates.is_empty() {
            ir.lookup(schema, &p.key, shape)
                .filter(|id| matcher_accepts_key(ir, ir.field(*id).key, &p.key, facts, out))
                .collect()
        } else {
            // Exact dispatch entries shadow patterns of this value shape.
            exact_candidates
        };
        let scoped = candidates
            .iter()
            .copied()
            .filter(|id| {
                let field = ir.field(*id);
                field.scope.as_ref().is_none_or(|effect| {
                    effect.scopes_in.is_empty()
                        || state.current.first().is_none_or(|current| {
                            scope_value_allows(ir, current, &effect.scopes_in)
                        })
                })
            })
            .collect::<Vec<_>>();
        let mut candidates = if scoped.is_empty() {
            candidates
        } else {
            scoped
        };
        candidates.sort_by_key(|id| std::cmp::Reverse(field_value_priority(ir, *id)));
        if let Some(scalar) = &p.scalar {
            for id in &candidates {
                if let rules::ir::FieldValue::Scalar(matcher) = ir.field(*id).value
                    && matcher_has_pattern(ir, matcher)
                    && crate::checking::scalar_outcome(
                        ir,
                        matcher,
                        &scalar.value,
                        &FactsRef(facts, &out.symbol_facts_dependency),
                    )
                    .1
                    .is_some()
                {
                    out.pattern_search_incomplete.set(true);
                }
            }
        }
        let selected = p
            .scalar
            .as_ref()
            .and_then(|scalar| {
                candidates.iter().copied().find(|id| {
                    let rules::ir::FieldValue::Scalar(matcher) = ir.field(*id).value else {
                        return false;
                    };
                    // Untyped alternatives must not hide a malformed typed value.
                    field_value_priority(ir, *id) > 0
                        && (reference_matches(ir, matcher, &scalar.value, facts, out)
                            || definitely_non_reference(ir, matcher, &scalar.value)
                            || crate::checking::scalar_outcome_with_context(
                                ir,
                                matcher,
                                &scalar.value,
                                &FactsRef(facts, &out.symbol_facts_dependency),
                                &out.query_context,
                            )
                            .0 == Some(true))
                })
            })
            .or_else(|| candidates.first().copied());
        // A runtime target or preview can leave the current scope unknown. Keep
        // scalar overloads until the IDE can also check the value's registers;
        // a stateless ROOT match cannot choose country vs province here.
        let uncertain_scope = state.current.first().is_none_or(|scope| match scope {
            ScopeValue::Unknown => true,
            ScopeValue::Known(names) => names.len() != 1 || names[0].eq_ignore_ascii_case("any"),
            ScopeValue::Invalid => false,
        });
        let mut candidates = if (p.scalar.is_some() && uncertain_scope)
            || (p.scalar.is_none() && candidates.len() > 1)
        {
            candidates
        } else {
            selected.into_iter().collect::<Vec<_>>()
        };
        let mut fork = false;
        if p.scalar.is_none() && candidates.len() > 1 {
            let template_text = out.in_template(p.range);
            let checked = crate::block_checking::select_overloads::<std::convert::Infallible>(
                ir,
                props,
                children,
                index,
                schema,
                &state,
                &candidates,
                &FactsRef(facts, &out.symbol_facts_dependency),
                &out.unknown_ranges,
                template_text,
                &mut || Ok(()),
            )
            .expect("infallible checkpoint");
            out.analysis_coverage.merge(&checked.coverage);
            candidates = checked.value.fields.clone();
            fork = checked.value.validation != crate::analysis::Validation::Valid;
            if out.retain_validation_facts {
                out.overload_facts.push(checked.value);
            }
        }
        // Scope alternatives remain in FieldFact for diagnostics. Symbol
        // collection must still respect each alternative's value domain: a
        // religion accepted by one overload is not an unresolved country tag
        // merely because another overload uses that namespace.
        let scalar_symbol_fields = p.scalar.as_ref().map(|scalar| {
            let matching = candidates
                .iter()
                .copied()
                .filter(|id| match ir.field(*id).value {
                    rules::ir::FieldValue::Scalar(matcher) => {
                        reference_matches(ir, matcher, &scalar.value, facts, out)
                            || definitely_non_reference(ir, matcher, &scalar.value)
                            || crate::checking::scalar_outcome_with_context(
                                ir,
                                matcher,
                                &scalar.value,
                                &FactsRef(facts, &out.symbol_facts_dependency),
                                &out.query_context,
                            )
                            .0 == Some(true)
                    }
                    _ => false,
                })
                .collect::<Vec<_>>();
            if matching.is_empty() {
                candidates.clone()
            } else {
                matching
            }
        });
        if candidates.is_empty()
            && shape == Shape::Block
            && !crate::parameters::delimited_parameters(&p.key, p.key_range, '$').is_empty()
            && out.in_template(p.range)
        {
            // A replacement can supply a scope key. Retain symbols reachable through the
            // declared link body with unknown current scope; this is not a concrete field
            // selection, so defer structural/scope facts until invocation bindings exist.
            let schemas = ir
                .schema(schema)
                .patterns
                .iter()
                .filter_map(|field| {
                    matches!(ir.matcher(ir.field(*field).key), Matcher::Link)
                        .then(|| ir.child(*field, schema))
                        .flatten()
                })
                .collect::<std::collections::BTreeSet<_>>();
            for child_schema in schemas {
                let schema_start = out.schema_facts.len();
                let field_start = out.field_facts.len();
                let scope_start = out.scope_facts.len();
                let reference_start = out.references.len();
                let mut child_state = state.clone();
                child_state.current = vec![ScopeValue::Unknown];
                descend(
                    ir,
                    path,
                    props,
                    bare_values,
                    children,
                    children[index].clone(),
                    child_schema,
                    subtypes.clone(),
                    child_state,
                    facts,
                    source,
                    out,
                    seen,
                    p.value_range.unwrap_or(p.range),
                    None,
                    None,
                );
                out.schema_facts.truncate(schema_start);
                out.field_facts.truncate(field_start);
                out.scope_facts.truncate(scope_start);
                for reference in &mut out.references[reference_start..] {
                    if reference.origin == HirReferenceOrigin::SemanticTyped {
                        reference.origin = HirReferenceOrigin::UnboundScope;
                    }
                }
            }
        }
        let entry = if let [id] = candidates.as_slice()
            && let Some(effect) = &ir.field(*id).scope
            && !effect.entry.is_empty()
            && let Some(body) = ir.child(*id, schema)
        {
            scope_inference::guarded_entry(ir, body, &effect.entry, props, children, index)
        } else {
            None
        };
        let branch = if let [id] = candidates.as_slice()
            && out.definition_attributes.len() > start_attrs
        {
            scope_inference::guarded_links(
                ir,
                schema,
                props,
                children,
                &indices[..position],
                index,
                *id,
                source,
                &out.definition_attributes[start_attrs..],
                &state,
                facts,
                out,
            )
        } else {
            None
        };
        let state = branch.as_ref().unwrap_or(&state);
        let captured = if shape == Shape::Block && !p.top_level && !out.in_template(container_range)
        {
            scope_inference::captured_link(
                ir,
                schema,
                props,
                children,
                &indices[..position],
                &p.key,
                state,
                receiver,
                facts,
                out,
            )
        } else {
            None
        };
        let saved_scope = captured.as_ref();
        if out.retain_validation_facts {
            out.field_facts.push(FieldFact {
                range: p.key_range,
                schema,
                fields: candidates.clone(),
                subtypes: subtypes.clone(),
            });
        }
        if out.retain_validation_facts {
            out.scope_facts.push(ScopeFact {
                range: p.key_range,
                context: ir.strings().resolve(ir.schema(schema).name).to_owned(),
                parent_path: Vec::new(),
                state: state.clone(),
                transition: candidates.first().map(|id| {
                    transition_with_capture(
                        ir,
                        state.clone(),
                        ir.field(*id).scope.as_ref(),
                        &p.key,
                        saved_scope,
                        entry.as_ref(),
                        Some((schema, &query_context)),
                    )
                }),
            });
        }
        // Advance only on demand. Include siblings replayed from a prefix memo,
        // without counting children or counting one property per overload.
        if role.is_none()
            && candidates
                .iter()
                .any(|id| ir.field(*id).repeat_as_reference)
        {
            let mut ordinal = 1;
            for sibling in &indices[next_sibling..=position] {
                ordinal = ordinals.record(&props[*sibling]);
            }
            if ordinal > 1 {
                role = Some(NameRole::Source);
            }
            next_sibling = position + 1;
        }
        if fork {
            lower_overload_branches(out, seen, candidates, |branch, branch_seen, id| {
                lower_field_candidate(
                    ir,
                    path,
                    props,
                    bare_values,
                    children,
                    index,
                    schema,
                    &subtypes,
                    state,
                    saved_scope,
                    entry.as_ref(),
                    facts,
                    source,
                    branch,
                    branch_seen,
                    branch_self_schema,
                    scalar_symbol_fields.as_ref(),
                    role,
                    id,
                );
            });
        } else {
            for id in candidates {
                out.query_context = query_context.clone();
                lower_field_candidate(
                    ir,
                    path,
                    props,
                    bare_values,
                    children,
                    index,
                    schema,
                    &subtypes,
                    state,
                    saved_scope,
                    entry.as_ref(),
                    facts,
                    source,
                    out,
                    seen,
                    branch_self_schema,
                    scalar_symbol_fields.as_ref(),
                    role,
                    id,
                );
            }
        }
        if let Some(capture) = capture
            && let Some(mut memo) = out.prefix_memo.take()
        {
            memo.remember(capture, out, seen);
            out.prefix_memo = Some(memo);
        }
        if let (Some(memo), Some(capture), Some(recording)) = (root_memo, root_capture, recording) {
            memo.remember(capture, out, seen, recording.finish());
        }
        if let Some(metadata) = root_metadata {
            metadata.restore(out);
        }
    }
    // A literal tag in a template can establish the type of a possible save.
    // An uninstantiated template cannot by itself send that object anywhere.
    if indices.len() > 1
        && out.definition_attributes[start_attrs..]
            .iter()
            .any(|a| a.capture.is_some())
        && !out.in_template(container_range)
    {
        let attrs = &mut out.definition_attributes[start_attrs..];
        scope_inference::record_handoffs(ir, schema, props, children, &indices, attrs);
    }
}

/// Keep the temporary facts for ambiguous overloads off the recursive
/// stack when descending through ordinary blocks, including deep templates.
#[inline(never)]
fn lower_overload_branches(
    out: &mut IrFacts,
    seen: &std::collections::BTreeSet<(u32, u32)>,
    candidates: Vec<FieldId>,
    mut lower: impl FnMut(&mut IrFacts, &mut std::collections::BTreeSet<(u32, u32)>, FieldId),
) {
    out.fork_generation += 1;
    // Branches read definition ancestry and the current query context,
    // but all other fact vectors are append-only within this property.
    // Share that prefix in `out` instead of cloning it for every branch.
    let definition_prefix = out.definitions.len();
    let mut branches = Vec::new();
    for id in candidates {
        let mut branch = IrFacts {
            prefix_memo: None,
            root_memo: None,
            fork_generation: 0,
            query_context: out.query_context.clone(),
            query_depth: out.query_depth,
            analysis_coverage: out.analysis_coverage.clone(),
            pattern_ambiguous: out.pattern_ambiguous.clone(),
            pattern_search_incomplete: out.pattern_search_incomplete.clone(),
            overload_facts: Vec::new(),
            unknown_ranges: out.unknown_ranges.clone(),
            retain_validation_facts: out.retain_validation_facts,
            symbol_facts_dependency: out.symbol_facts_dependency.clone(),
            schema_facts: Vec::new(),
            field_facts: Vec::new(),
            scope_facts: Vec::new(),
            definitions: out.definitions.clone(),
            local_definitions: out.local_definitions.clone(),
            references: Vec::new(),
            binding_references: Vec::new(),
            definition_attributes: Vec::new(),
            template_kinds: out.template_kinds.clone(),
            runtime_parameter_guards: Vec::new(),
        };
        let mut branch_seen = seen.clone();
        lower(&mut branch, &mut branch_seen, id);
        branches.push(branch);
    }
    if let Some(first) = branches.first() {
        macro_rules! common {
            ($field:ident) => {
                common!($field, 0)
            };
            ($field:ident,$prefix:expr) => {
                let additions = first.$field[$prefix..]
                    .iter()
                    .filter(|item| {
                        out.$field.contains(item)
                            || branches
                                .iter()
                                .all(|branch| branch.$field[$prefix..].contains(item))
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                out.$field.extend(additions);
            };
        }
        common!(field_facts);
        common!(scope_facts);
        let definitions = first.definitions[definition_prefix..]
            .iter()
            .filter(|item| {
                out.definitions.contains(item)
                    || branches
                        .iter()
                        .all(|branch| branch.definitions[definition_prefix..].contains(item))
            })
            .cloned()
            .collect::<Vec<_>>();
        for definition in &definitions {
            out.local_definitions.insert(definition);
        }
        out.definitions.extend(definitions);
        common!(references);
        common!(binding_references);
        let attribute_start = out.definition_attributes.len();
        common!(definition_attributes);
        for attributes in &out.definition_attributes[attribute_start..] {
            out.local_definitions.insert_attributes(attributes);
        }
        common!(runtime_parameter_guards);
        common!(overload_facts);
        out.schema_facts.extend(
            branches
                .iter()
                .flat_map(|branch| branch.schema_facts.iter().cloned()),
        );
        out.schema_facts
            .sort_by_key(|fact| (fact.range, fact.schema.index()));
        out.schema_facts.dedup();
        for branch in &branches {
            out.analysis_coverage.merge(&branch.analysis_coverage);
        }
        out.symbol_facts_dependency.set(
            branches
                .iter()
                .any(|branch| branch.symbol_facts_dependency.get()),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn lower_field_candidate(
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
    facts: Option<&dyn SymbolFacts>,
    source: &ParsedFile,
    out: &mut IrFacts,
    seen: &mut std::collections::BTreeSet<(u32, u32)>,
    branch_self_schema: Option<SchemaId>,
    scalar_symbol_fields: Option<&Vec<FieldId>>,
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
            (matcher, &scalar.value, scalar.range)
        } else {
            (field.key, &p.key, p.key_range)
        };
        if let Matcher::Def { type_id, subtype } = ir.matcher(target) {
            if role == NameRole::Source {
                out.references.push(HirReference {
                    dispatch: None,
                    kind: ir.strings().resolve(ir.type_info(*type_id).name).into(),
                    name: ir.type_info(*type_id).identifier(name).into_owned(),
                    range,
                    origin: HirReferenceOrigin::SemanticTyped,
                    subtype: subtype.map(|subtype| ir.strings().resolve(subtype).into()),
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
            scope_inference::record_caller(out, start, state, p.key_range);
        }
    }
    let mut candidate_subtypes = SubtypeSet::default();
    if !key_def_is_field_def && let Matcher::Def { type_id, subtype } = ir.matcher(field.key) {
        if let Some(subtype) = subtype {
            candidate_subtypes.insert(*type_id, *subtype);
        }
        let name = p.key.clone();
        push_definition(
            ir,
            out,
            *type_id,
            name.clone(),
            p.range,
            p.key_range,
            children[index]
                .iter()
                .map(|child| props[*child].key.clone())
                .collect(),
            subtype_names_from_set(ir, *type_id, &candidate_subtypes),
        );
        add_bindings(ir, *type_id, &name, p.key_range, out);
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
            scalar.value.clone(),
            p.range,
            scalar.range,
            children[index]
                .iter()
                .map(|child| props[*child].key.clone())
                .collect(),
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
        if let Some(name) = instance_name(ir, def, Some(p), path, props, &children[index]) {
            let selection =
                definition_selection(ir, def, Some(p), props, &children[index], p.key_range);
            if seen.insert((p.key_range.start(), id.index() as u32)) {
                push_definition(
                    ir,
                    out,
                    def.type_id,
                    name.clone(),
                    p.range,
                    selection,
                    children[index]
                        .iter()
                        .map(|child| props[*child].key.clone())
                        .collect(),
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
                && scope_inference::has_capability(ir, id, rules::source::CAPTURE_DISPATCH)
            {
                scope_inference::record_caller(out, start, state, s.range);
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
        let mut child_state = transition_with_capture(
            ir,
            state.clone(),
            field.scope.as_ref(),
            &p.key,
            saved_scope,
            entry,
            Some((schema, &out.query_context)),
        );
        if p.top_level
            && let Some(def) = &field.def
            && ir.type_info(def.type_id).track_callers
            && let Some(from) = scope_inference::caller_scope(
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
            child_state.from = vec![from];
        }
        if let Some(range) = p.value_range
            && out.retain_validation_facts
        {
            out.schema_facts.push(SchemaFact {
                range,
                schema: child_schema,
                subtypes: child_subtypes.clone(),
                state: child_state.clone(),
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
                children[index].clone(),
                child_schema,
                child_subtypes,
                child_state,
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
                scope_inference::Receiver::for_field(ir, id, schema, index),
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

#[allow(clippy::too_many_arguments)]
fn lower_template_arguments(
    ir: &RulesIr,
    source: &ParsedFile,
    _path: &LogicalPath,
    props: &[HirProperty],
    children: &[usize],
    kind: &str,
    name: &str,
    state: &ScopeState,
    facts: &dyn SymbolFacts,
    out: &mut IrFacts,
    _seen: &mut std::collections::BTreeSet<(u32, u32)>,
) {
    // Unknown definition-side bindings remain holes. Concrete siblings still
    // contribute independently provable references.
    let symbolic_context = out.has_templates()
        && out.definitions.iter().any(|definition| {
            children.iter().any(|index| {
                definition.range.start() <= props[*index].range.start()
                    && props[*index].range.end() <= definition.range.end()
            }) && out
                .template_kinds
                .contains(&definition.kind.to_ascii_lowercase())
        });
    let Some(ty) = ir.type_by_name(kind) else {
        return;
    };
    let Some(template) = facts.template(ty, name) else {
        out.analysis_coverage
            .limits
            .insert(crate::analysis::AnalysisLimit::UnavailableTemplate);
        return;
    };
    let Some(schema) = crate::template::template_body(ir, ty) else {
        return;
    };
    let mut values = std::collections::BTreeMap::new();
    let mut raw = std::collections::BTreeMap::new();
    let mut present = std::collections::BTreeSet::new();
    for index in children {
        let property = &props[*index];
        let parameter = property.key.clone();
        if !template.program.parameters.contains(parameter.as_str()) {
            // Unexpected arguments abort native compilation. Do not publish the
            // body’s writes or references as facts of this invocation.
            return;
        }
        if !present.insert(parameter.clone()) {
            continue;
        }
        if let Some(scalar) = &property.scalar {
            if symbolic_context && scalar.value.contains('$') {
                continue;
            }
            values.insert(
                parameter.clone(),
                crate::template::binding_value(source, scalar),
            );
            if let Some(text) = source.text(scalar.range) {
                raw.insert(parameter, text.to_owned());
            }
        }
    }
    let body = crate::template_instance::instantiate::<std::convert::Infallible>(
        ir,
        facts,
        template,
        &values,
        &raw,
        &present,
        schema,
        state.clone(),
        &[],
        crate::template_instance::InstanceGoal::Facts,
        &mut || Ok(()),
    )
    .expect("infallible checkpoint");
    let mut coverage = body.coverage.clone();
    if symbolic_context {
        // Definition-side parameters are deferred until an invocation supplies
        // them. Their expected holes do not make the declaration's lexical
        // references incomplete. Actual calls and resource/source frontiers
        // retain their coverage below.
        coverage
            .residuals
            .remove(&crate::analysis::ResidualReason::Binding);
    }
    out.analysis_coverage.merge(&coverage);
    let project = |range| {
        crate::template_instance::project_source_range(
            &body.rendered,
            range,
            source,
            children.iter().map(|index| &props[*index]),
        )
    };
    let reference_start = out.references.len();
    let mut affixed = std::collections::BTreeMap::<_, Option<HirReference>>::new();
    for call in &body.rendered.calls {
        let partial;
        let (parameter, relative) = if let Some(exact) = &call.source {
            exact
        } else {
            // A single inserted substring is useful for navigation. Keep
            // the incomplete edit coverage even if we can identify it.
            out.analysis_coverage
                .limits
                .insert(crate::analysis::AnalysisLimit::Output);
            let Some(source) = call.affixed_source() else {
                continue;
            };
            partial = source;
            &partial
        };
        let Some(range) = crate::template_instance::project_binding_range(
            parameter,
            *relative,
            source,
            children.iter().map(|index| &props[*index]),
        ) else {
            out.analysis_coverage
                .limits
                .insert(crate::analysis::AnalysisLimit::Output);
            continue;
        };
        let mut reference = HirReference {
            dispatch: ir
                .type_by_name(&call.kind)
                .and_then(|ty| scope_inference::dispatch(ir, ty, &call.name, None)),
            kind: call.kind.clone().into(),
            name: call.name.clone(),
            range,
            origin: crate::HirReferenceOrigin::DynamicDefinition,
            subtype: None,
        };
        if let Some(dispatch) = &mut reference.dispatch {
            dispatch.root = scope_inference::caller(out, state, range);
        }
        if call.source.is_some() {
            out.references.push(reference);
        } else {
            affixed
                .entry(range)
                .and_modify(|existing| {
                    if existing.as_ref() != Some(&reference) {
                        *existing = None;
                    }
                })
                .or_insert(Some(reference));
        }
    }
    let definition_start = out.definitions.len();
    let binding_start = out.binding_references.len();
    let mut origins = std::collections::BTreeMap::new();
    for definition in body.hir.definitions() {
        if body
            .rendered
            .dependencies(definition.selection_range)
            .is_empty()
        {
            continue;
        }
        if body.rendered.has_hole(definition.selection_range)
            || body
                .rendered
                .has_unresolved_structure(definition.selection_range)
        {
            continue;
        }
        let selection = match project(definition.selection_range) {
            Some(range) => range,
            None => {
                // Keep a generated identity for fact discovery, but an empty
                // selection cannot become a rename edit of an entire argument.
                out.analysis_coverage
                    .limits
                    .insert(crate::analysis::AnalysisLimit::Output);
                let dependencies = body.rendered.dependencies(definition.selection_range);
                let Some(scalar) = children
                    .iter()
                    .filter_map(|index| {
                        let arg = &props[*index];
                        dependencies
                            .contains(&arg.key)
                            .then_some(arg.scalar.as_ref())
                            .flatten()
                    })
                    .next()
                else {
                    continue;
                };
                TextRange::empty(scalar.range.start())
            }
        };
        let range = project(definition.range).unwrap_or(selection);
        origins.insert(definition.range, range);
        let mut projected = definition.clone();
        projected.range = range;
        projected.selection_range = selection;
        out.local_definitions.insert(&projected);
        out.definitions.push(projected);
    }
    for attributes in body.hir.definition_attributes() {
        if let Some(range) = origins.get(&attributes.definition_range) {
            let mut attrs = attributes.clone();
            attrs.definition_range = *range;
            out.local_definitions.insert_attributes(&attrs);
            out.definition_attributes.push(attrs);
        }
    }
    for (refs, destination) in [
        (body.hir.references(), &mut out.references),
        (
            body.hir.binding_references_for_hover(),
            &mut out.binding_references,
        ),
    ] {
        for reference in refs {
            if body.rendered.dependencies(reference.range).is_empty() {
                continue;
            }
            let Some(range) = project(reference.range) else {
                out.analysis_coverage
                    .limits
                    .insert(crate::analysis::AnalysisLimit::Output);
                continue;
            };
            let mut reference = reference.clone();
            reference.range = range;
            destination.push(reference);
        }
    }
    let mut keys = std::collections::BTreeSet::new();
    let mut i = 0;
    out.definitions.retain(|definition| {
        let old = i < definition_start;
        i += 1;
        old || keys.insert((
            definition.kind.clone(),
            definition.name.clone(),
            definition.range,
            definition.selection_range,
        ))
    });
    if !affixed.is_empty() {
        // An exact reference takes precedence. Two different generated
        // names using the same argument have no unique cursor target.
        for reference in &out.references[reference_start..] {
            affixed.remove(&reference.range);
        }
        out.references.extend(affixed.into_values().flatten());
    }
    dedup_template_references(&mut out.references, reference_start);
    dedup_template_references(&mut out.binding_references, binding_start);
}

fn dedup_template_references(references: &mut Vec<HirReference>, previous: usize) {
    let mut keys = std::collections::BTreeSet::new();
    let mut i = 0;
    references.retain(|reference| {
        let old = i < previous;
        i += 1;
        old || keys.insert((
            reference.kind.clone(),
            reference.name.clone(),
            reference.range,
        ))
    });
}

pub(super) fn transition_state(
    ir: &RulesIr,
    state: ScopeState,
    effect: Option<&rules::ir::ScopeEffect>,
    key: &str,
) -> ScopeState {
    transition_with_capture(ir, state, effect, key, None, None, None)
}

fn transition_with_capture(
    ir: &RulesIr,
    mut state: ScopeState,
    effect: Option<&rules::ir::ScopeEffect>,
    key: &str,
    saved_scope: Option<&ScopeValue>,
    entry: Option<&ScopeValue>,
    parent: Option<(SchemaId, &crate::query::OwnedQueryContext)>,
) -> ScopeState {
    if key.contains('.') && link_or_register_matches(ir, key) {
        for segment in key.split('.') {
            state = transition_state(ir, state, None, segment);
        }
    }
    if let Some((register, _)) = ir.scopes.register(ir.strings(), key) {
        let value = crate::ir_scope_register_value(ir, &state, key)
            .cloned()
            .unwrap_or(ScopeValue::Unknown);
        if register.role != rules::source::RegisterRole::Current {
            state.previous.insert(
                0,
                state
                    .current
                    .first()
                    .cloned()
                    .unwrap_or(ScopeValue::Unknown),
            );
            state.current.insert(0, value);
        }
    }
    if let Some(link) = ir.scopes.links.iter().find(|link| {
        template_key_matches(ir, &link.pattern, key)
            && link_from_matches(ir, link, state.current.first())
    }) {
        state.previous.insert(
            0,
            state
                .current
                .first()
                .cloned()
                .unwrap_or(ScopeValue::Unknown),
        );
        state.current.insert(
            0,
            match link.to {
                rules::ir::ScopeRef::Any => saved_scope
                    .or_else(|| state.guarded_links.as_ref()?.get(key))
                    .cloned()
                    .unwrap_or(ScopeValue::Unknown),
                rules::ir::ScopeRef::Type(scope) => {
                    ScopeValue::known_single(ir.strings().resolve(scope))
                }
            },
        );
    }
    if let Some(e) = effect {
        if !e.entry.is_empty() {
            let value = entry.cloned().unwrap_or_else(|| {
                ScopeValue::known(
                    e.entry
                        .iter()
                        .map(|scope| ir.strings().resolve(*scope).to_owned()),
                )
            });
            state = ScopeState::initial(value);
        }
        if let Some(push) = e.push {
            state.previous.insert(
                0,
                state
                    .current
                    .first()
                    .cloned()
                    .unwrap_or(ScopeValue::Unknown),
            );
            state
                .current
                .insert(0, ScopeValue::known_single(ir.strings().resolve(push)));
        }
        let fixed = e.set.iter().map(|(reg, scope)| {
            let scope = ir.strings().resolve(*scope);
            let value = if scope == "any" {
                ScopeValue::Unknown
            } else {
                ScopeValue::known_single(scope)
            };
            (*reg, value)
        });
        let conditional = e.set_by_bool.as_ref().map(|choice| {
            let value =
                match parent.and_then(|(schema, context)| choice.select(ir, schema, context)) {
                    Some(scope) => ScopeValue::known_single(ir.strings().resolve(scope)),
                    None => ScopeValue::known(
                        [choice.yes, choice.no].map(|s| ir.strings().resolve(s).to_owned()),
                    ),
                };
            (choice.register, value)
        });
        for (reg, value) in fixed.chain(conditional) {
            let name = ir.strings().resolve(reg);
            if let Some((register, depth)) = ir.scopes.register(ir.strings(), name) {
                match register.role {
                    rules::source::RegisterRole::Root => state.root = value,
                    rules::source::RegisterRole::Current => {
                        set_register(&mut state.current, 0, value)
                    }
                    rules::source::RegisterRole::Previous => {
                        set_register(&mut state.previous, depth - 1, value)
                    }
                    rules::source::RegisterRole::From => {
                        set_register(&mut state.from, depth - 1, value)
                    }
                }
            }
        }
    }
    state
}

pub(super) fn scope_value_allows(
    ir: &RulesIr,
    current: &ScopeValue,
    expected: &[rules::ir::Symbol],
) -> bool {
    match current {
        ScopeValue::Unknown => true,
        ScopeValue::Invalid => false,
        ScopeValue::Known(names) => names.iter().any(|name| {
            ir.strings().lookup_folded(name).is_some_and(|actual| {
                expected
                    .iter()
                    .any(|expected| ir.scopes_compatible(actual, *expected))
            })
        }),
    }
}

fn matcher_accepts_key(
    ir: &RulesIr,
    matcher_id: MatcherId,
    key: &str,
    facts: Option<&dyn SymbolFacts>,
    out: &IrFacts,
) -> bool {
    match ir.matcher(matcher_id) {
        Matcher::Scalar | Matcher::Def { .. } => true,
        Matcher::Literal(value) => ir.strings().resolve(*value).eq_ignore_ascii_case(key),
        Matcher::Enum { id } => ir
            .enum_info(*id)
            .rows
            .iter()
            .any(|row| ir.strings().resolve(row.name).eq_ignore_ascii_case(key)),
        Matcher::Int { min, max } => key.parse::<i64>().is_ok_and(|value| {
            min.is_none_or(|min| value >= min) && max.is_none_or(|max| value <= max)
        }),
        Matcher::Date => {
            key.split('.').count() == 3 && key.split('.').all(|part| part.parse::<u32>().is_ok())
        }
        Matcher::Pattern(parts) => {
            let mut no_cancel = || false;
            let mut budget = rules::pattern::SearchBudget::new(Default::default(), &mut no_cancel);
            let result = rules::pattern::search_with_context(
                ir,
                parts,
                key,
                &mut budget,
                &rules::query::QueryContextWithFacts::new(
                    ir,
                    &FactsRef(facts, &out.symbol_facts_dependency),
                    &out.query_context,
                ),
                &mut |matcher, text| Some(matcher_accepts_key(ir, matcher, text, facts, out)),
            );
            if budget.limit.is_some() {
                out.pattern_search_incomplete.set(true);
            }
            result.matched != Some(false)
        }
        Matcher::Union(items) => items
            .iter()
            .any(|item| matcher_accepts_key(ir, *item, key, facts, out)),
        Matcher::Ref(RefTarget::Type {
            type_id,
            subtype,
            strip_prefix,
        }) => {
            let Some(key) = reference_symbol_name(ir, *type_id, key, *strip_prefix) else {
                return false;
            };
            let local = out
                .local_definitions
                .member(ir.strings().resolve(ir.type_info(*type_id).name), &key);
            if local {
                return subtype.is_none_or(|required| {
                    out.local_definitions
                        .attribute_member(&key, ir.strings().resolve(required))
                });
            }
            out.symbol_facts_dependency.set(true);
            facts.is_some_and(|facts| match subtype {
                Some(subtype) => facts.type_subtype_member(*type_id, *subtype, &key),
                None => facts.type_member(*type_id, &key),
            })
        }

        Matcher::Query(_) => {
            crate::checking::scalar_outcome_with_context(
                ir,
                matcher_id,
                key,
                &FactsRef(facts, &out.symbol_facts_dependency),
                &out.query_context,
            )
            .0 != Some(false)
        }
        Matcher::Scope(scope) => ir.scope_matches(*scope, key),
        Matcher::ScopedEnum { scope, id } => {
            ir.enum_contains(*id, key)
                && (ir.scope_matches(*scope, key)
                    || ir.scopes.register(ir.strings(), key).is_some())
        }
        Matcher::Link => link_key_matches(ir, key),
        Matcher::Opaque
        | Matcher::Loc
        | Matcher::Path(_)
        | Matcher::Bool
        | Matcher::Float { .. } => true,
    }
}

fn field_value_priority(ir: &RulesIr, field: rules::ir::FieldId) -> u8 {
    let rules::ir::FieldValue::Scalar(matcher) = ir.field(field).value else {
        return 0;
    };
    matcher_value_priority(ir, matcher)
}

fn matcher_value_priority(ir: &RulesIr, matcher: MatcherId) -> u8 {
    match ir.matcher(matcher) {
        Matcher::Loc | Matcher::Ref(_) | Matcher::Enum { .. } | Matcher::Query(_) => 4,
        Matcher::Literal(_) | Matcher::Bool | Matcher::Int { .. } | Matcher::Date => 3,
        Matcher::Union(items) => items
            .iter()
            .map(|item| matcher_value_priority(ir, *item))
            .max()
            .unwrap_or(0),
        Matcher::Scalar | Matcher::Opaque | Matcher::Path(_) => 0,
        _ => 1,
    }
}
fn template_key_matches(ir: &RulesIr, parts: &[rules::ir::PatternPart], key: &str) -> bool {
    if let [rules::ir::PatternPart::Text(text)] = parts {
        return key.eq_ignore_ascii_case(ir.strings().resolve(*text));
    }
    let mut cursor = 0;
    for (index, part) in parts.iter().enumerate() {
        match part {
            rules::ir::PatternPart::Text(text) => {
                let literal = ir.strings().resolve(*text);
                let offset = if index == 0 {
                    if !key[cursor..]
                        .get(..literal.len())
                        .is_some_and(|head| head.eq_ignore_ascii_case(literal))
                    {
                        return false;
                    }
                    0
                } else {
                    let Some(offset) = find_ascii_case_insensitive(&key[cursor..], literal) else {
                        return false;
                    };
                    offset
                };
                cursor += offset + literal.len();
            }
            rules::ir::PatternPart::Hole(_) => {
                if index + 1 == parts.len() {
                    cursor = key.len();
                } else if let rules::ir::PatternPart::Text(next) = parts[index + 1] {
                    let needle = ir.strings().resolve(next);
                    let Some(offset) = find_ascii_case_insensitive(&key[cursor..], needle) else {
                        return false;
                    };
                    cursor += offset;
                }
            }
        }
    }
    cursor == key.len()
}

fn find_ascii_case_insensitive(text: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    text.as_bytes()
        .windows(needle.len())
        .position(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
}

pub(super) fn link_key_matches(ir: &RulesIr, key: &str) -> bool {
    link_expression_matches(ir, key, true)
}

pub(super) fn link_or_register_matches(ir: &RulesIr, key: &str) -> bool {
    link_expression_matches(ir, key, false)
}

fn link_expression_matches(ir: &RulesIr, key: &str, as_key: bool) -> bool {
    let single = as_key && ir.scopes.single_link_keys;
    if key.contains('.') {
        return !single
            && key.split('.').all(|segment| {
                !segment.is_empty() && link_expression_matches(ir, segment, as_key)
            });
    }
    if let Some((_, depth)) = ir.scopes.register(ir.strings(), key) {
        return !single || depth == 1;
    }
    ir.scopes
        .links
        .iter()
        .any(|link| !(as_key && link.value_only) && template_key_matches(ir, &link.pattern, key))
}

fn set_register(registers: &mut Vec<ScopeValue>, index: usize, value: ScopeValue) {
    if registers.len() <= index {
        registers.resize(index + 1, ScopeValue::Unknown);
    }
    registers[index] = value;
}

fn link_from_matches(
    ir: &RulesIr,
    link: &rules::ir::LinkInfo,
    current: Option<&ScopeValue>,
) -> bool {
    let Some(current) = current else { return true };
    if matches!(current, ScopeValue::Unknown) || link.from.is_empty() {
        return true;
    }
    let ScopeValue::Known(current) = current else {
        return false;
    };
    link.from.iter().any(|from| match from {
        rules::ir::ScopeRef::Any => true,
        rules::ir::ScopeRef::Type(expected) => current.iter().any(|known| {
            ir.strings
                .lookup_folded(known)
                .is_some_and(|actual| ir.scopes_compatible(actual, *expected))
        }),
    })
}
fn uses_ordinal_names(ir: &RulesIr, schema: SchemaId) -> bool {
    ir.fields(schema).into_iter().any(|id| {
        matches!(
            ir.field(id).def.as_ref().map(|def| def.name),
            Some(DefName::Ordinal { .. })
        )
    })
}

fn instance_name(
    ir: &RulesIr,
    def: &rules::ir::DefSpec,
    property: Option<&HirProperty>,
    path: &LogicalPath,
    props: &[HirProperty],
    siblings: &[usize],
) -> Option<String> {
    let raw = match def.name {
        DefName::Key => property.map(|p| p.key.clone()),
        DefName::Field(field) => siblings.iter().find_map(|i| {
            let p = &props[*i];
            if p.key.eq_ignore_ascii_case(ir.strings().resolve(field)) {
                p.scalar.as_ref().map(|s| s.value.clone())
            } else {
                None
            }
        }),
        DefName::Ordinal { field, separator } => {
            let p = property.filter(|p| p.top_level && p.scalar.is_none())?;
            let discriminator = props
                .iter()
                .find(|other| {
                    other.top_level && other.key.eq_ignore_ascii_case(ir.strings().resolve(field))
                })?
                .scalar
                .as_ref()?;
            let ordinal = props
                .iter()
                .take_while(|other| other.key_range.start() < p.key_range.start())
                .filter(|other| {
                    other.top_level
                        && other.scalar.is_none()
                        && other.key.eq_ignore_ascii_case(&p.key)
                })
                .count();
            Some(format!(
                "{}{}{ordinal}",
                discriminator.value.to_ascii_lowercase(),
                ir.strings().resolve(separator)
            ))
        }
        DefName::File => path
            .as_str()
            .rsplit('/')
            .next()
            .map(|s| s.rsplit_once('.').map_or(s, |(stem, _)| stem).to_owned()),
    }?;
    let mut name = raw;
    if let Some(prefix) = def.strip_prefix {
        let x = ir.strings().resolve(prefix);
        if name.to_ascii_lowercase().starts_with(x) {
            name.drain(..x.len());
        }
    }
    if let Some(suffix) = def.strip_suffix {
        let x = ir.strings().resolve(suffix);
        if name.to_ascii_lowercase().ends_with(x) {
            name.truncate(name.len().saturating_sub(x.len()));
        }
    }
    Some(name)
}

fn definition_selection(
    ir: &RulesIr,
    def: &rules::ir::DefSpec,
    property: Option<&HirProperty>,
    props: &[HirProperty],
    siblings: &[usize],
    fallback: TextRange,
) -> TextRange {
    match def.name {
        DefName::Key => property.map_or(fallback, |property| {
            definition_name_selection(ir, def, &property.key, property.key_range)
        }),
        DefName::Field(field) => siblings
            .iter()
            .find_map(|index| {
                let property = &props[*index];
                property
                    .key
                    .eq_ignore_ascii_case(ir.strings().resolve(field))
                    .then(|| {
                        property.scalar.as_ref().map(|scalar| {
                            definition_name_selection(ir, def, &scalar.value, scalar.range)
                        })
                    })
                    .flatten()
            })
            .unwrap_or(fallback),
        DefName::Ordinal { .. } => fallback,
        DefName::File => TextRange::new(0, 0).unwrap_or(fallback),
    }
}

fn definition_name_selection(
    ir: &RulesIr,
    def: &rules::ir::DefSpec,
    value: &str,
    range: TextRange,
) -> TextRange {
    let folded = value.to_ascii_lowercase();
    let start = def
        .strip_prefix
        .map(|prefix| ir.strings().resolve(prefix))
        .filter(|prefix| folded.starts_with(prefix))
        .map_or(0, str::len);
    let end = def
        .strip_suffix
        .map(|suffix| ir.strings().resolve(suffix))
        .filter(|suffix| folded[start..].ends_with(suffix))
        .map_or(value.len(), |suffix| value.len() - suffix.len());
    subrange(range, value, start, end)
}
#[allow(clippy::too_many_arguments)]
fn push_definition(
    ir: &RulesIr,
    out: &mut IrFacts,
    ty: TypeId,
    name: String,
    range: TextRange,
    selection: TextRange,
    attribute_keys: Vec<String>,
    subtypes: Vec<std::sync::Arc<str>>,
) {
    let kind = ir.strings().resolve(ir.type_info(ty).name).to_owned();
    let name = if ir.type_info(ty).numeric_id_max.is_some() {
        ir.type_info(ty).identifier(&name).into_owned()
    } else {
        name
    };
    if out.local_definitions.sites.contains(&(
        kind.to_ascii_lowercase(),
        name.to_ascii_lowercase(),
        range,
    )) {
        return;
    }
    let definition = HirDefinition {
        kind: kind.clone().into(),
        name: name.clone(),
        range,
        selection_range: selection,
    };
    out.local_definitions.insert(&definition);
    out.definitions.push(definition);
    let attributes = crate::DefinitionAttributes {
        kind: kind.into(),
        name,
        definition_range: range,
        attribute_keys: attribute_keys.into_iter().map(Into::into).collect(),
        subtypes,
        capture: None,
    };
    out.local_definitions.insert_attributes(&attributes);
    out.definition_attributes.push(attributes);
}
fn subtype_names(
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
                .map(|candidate| ir.strings().resolve(candidate.name).into())
        })
        .collect()
}
fn reference_symbol_name(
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
fn collect_matcher_refs(
    ir: &RulesIr,
    id: MatcherId,
    value: &str,
    range: TextRange,
    facts: Option<&dyn SymbolFacts>,
    out: &mut IrFacts,
) {
    collect_matcher_refs_with_definitions(ir, id, value, range, facts, out, true);
}

/// A literal empty fallback accepts an extra spelling but cannot contribute a
/// reference. Keep the same weak key semantics for all non-empty branches.
fn is_optional_localisation(ir: &RulesIr, items: &[MatcherId]) -> bool {
    let (mut scalar, mut localisation) = (false, false);
    for &item in items {
        match ir.matcher(item) {
            Matcher::Scalar => scalar = true,
            Matcher::Literal(s) if ir.strings().resolve(*s).is_empty() => {}
            Matcher::Ref(RefTarget::Type {
                type_id,
                subtype: None,
                strip_prefix: None,
            }) if ir.strings().resolve(ir.type_info(*type_id).name) == "localisation" => {
                localisation = true;
            }
            _ => return false,
        }
    }
    scalar && localisation
}

fn collect_matcher_refs_with_definitions(
    ir: &RulesIr,
    id: MatcherId,
    value: &str,
    range: TextRange,
    facts: Option<&dyn SymbolFacts>,
    out: &mut IrFacts,
    allow_definitions: bool,
) {
    // Relaxed identity matching must never revive declarations from an invalid
    // outer Pattern. Query projections are always reference-only below.
    let allow_definitions = allow_definitions
        && match ir.matcher(id) {
            Matcher::Pattern(parts) if matcher_contains_query(ir, id) => {
                pattern_value_holes(ir, parts, value, facts, Some(out), false).is_some()
            }
            _ => true,
        };
    match ir.matcher(id) {
        Matcher::Query(query) => {
            if out.query_depth >= 64 {
                out.pattern_search_incomplete.set(true);
                return;
            }
            out.query_depth += 1;
            let resolution = if query.projection == rules::ir::QueryProjection::Keys
                && query.selector.is_none()
            {
                ir.query_selected_fields(
                    query,
                    value,
                    &FactsRef(facts, &out.symbol_facts_dependency),
                    &rules::query::ReferenceQueryContext::new(&out.query_context),
                )
            } else {
                ir.query_fields(
                    query,
                    &FactsRef(facts, &out.symbol_facts_dependency),
                    &rules::query::ReferenceQueryContext::new(&out.query_context),
                )
            };
            if resolution.state == rules::query::QueryState::Deferred {
                out.analysis_coverage
                    .residuals
                    .insert(crate::analysis::ResidualReason::Binding);
            }
            for field in resolution.fields {
                let projected = match query.projection {
                    rules::ir::QueryProjection::Keys => Some(ir.field(field).key),
                    rules::ir::QueryProjection::Values => match ir.field(field).value {
                        rules::ir::FieldValue::Scalar(matcher) => Some(matcher),
                        _ => None,
                    },
                };
                if let Some(projected) = projected {
                    // A query projects identity, never the source field's declaration effects.
                    collect_matcher_refs_with_definitions(
                        ir, projected, value, range, facts, out, false,
                    );
                }
            }
            out.query_depth -= 1;
        }
        Matcher::Ref(RefTarget::Type {
            type_id,
            subtype,
            strip_prefix,
        }) => {
            let Some(name) = reference_symbol_name(ir, *type_id, value, *strip_prefix) else {
                return;
            };
            out.references.push(HirReference {
                dispatch: scope_inference::dispatch(ir, *type_id, &name, *subtype),
                kind: ir.strings().resolve(ir.type_info(*type_id).name).into(),
                name,
                range,
                origin: HirReferenceOrigin::SemanticTyped,
                subtype: subtype.map(|subtype| ir.strings().resolve(subtype).into()),
            });
        }
        // Enum rows are declared literals, not workspace symbol references.
        // Membership is checked by the field matcher; resolving a row against
        // an unrelated symbol namespace would report valid literals as missing.
        Matcher::Enum { .. } => {}
        Matcher::Loc if value.trim().is_empty() => {}
        Matcher::Loc => out.references.push(HirReference {
            dispatch: None,
            kind: "localisation".into(),
            name: value.into(),
            range,
            origin: HirReferenceOrigin::SemanticTyped,
            subtype: None,
        }),
        Matcher::Def { type_id, subtype } if allow_definitions => push_definition(
            ir,
            out,
            *type_id,
            value.to_owned(),
            range,
            range,
            Vec::new(),
            subtype_names(ir, *type_id, *subtype),
        ),
        Matcher::Union(items) => {
            // Keep possible weak references in disk shards even when their translation is
            // supplied later by a different root. Navigation resolves them against its snapshot.
            if is_optional_localisation(ir, items) {
                if !value.is_empty()
                    && value.parse::<f64>().is_err()
                    && value.bytes().all(|b| {
                        b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'$')
                    })
                {
                    out.references.push(HirReference {
                        dispatch: None,
                        kind: "localisation".into(),
                        name: value.to_owned(),
                        range,
                        origin: HirReferenceOrigin::OptionalLocalisation,
                        subtype: None,
                    });
                }
                return;
            }
            let alternatives = items.to_vec();
            let definite = alternatives
                .iter()
                .copied()
                .filter(|item| {
                    definitely_non_reference(ir, *item, value) && !matcher_has_reference(ir, *item)
                })
                .collect::<Vec<_>>();
            if !definite.is_empty() {
                // Enum fallbacks can overlap actual symbols (for example installed
                // DLC sprites). Retain navigation when a declared ref resolves.
                if definite
                    .iter()
                    .all(|id| matches!(ir.matcher(*id), Matcher::Enum { .. }))
                {
                    for item in &alternatives {
                        if matcher_has_reference(ir, *item)
                            && branch_reference_matches(ir, *item, value, facts, out)
                        {
                            collect_branch_references(
                                ir,
                                *item,
                                value,
                                range,
                                facts,
                                out,
                                allow_definitions,
                            );
                        }
                    }
                } else {
                    // A scope expression may itself contain typed template holes.
                    for item in definite {
                        if matches!(
                            ir.matcher(item),
                            Matcher::Scope(_) | Matcher::ScopedEnum { .. } | Matcher::Link
                        ) {
                            collect_matcher_refs_with_definitions(
                                ir,
                                item,
                                value,
                                range,
                                facts,
                                out,
                                allow_definitions,
                            );
                        }
                    }
                }
                return;
            }
            let refs = alternatives
                .iter()
                .copied()
                .filter(|item| matcher_can_reference(ir, *item, value))
                .collect::<Vec<_>>();
            let matches = refs
                .iter()
                .copied()
                .filter(|item| branch_reference_matches(ir, *item, value, facts, out))
                .collect::<Vec<_>>();
            let typed_matches = matches
                .iter()
                .copied()
                .filter(|id| matcher_has_typed_reference(ir, *id))
                .collect::<Vec<_>>();
            if !typed_matches.is_empty() {
                // Overlapping subtypes and namespaces can both resolve. Keep
                // their real targets; HirFile deduplicates identical sites.
                for selected in typed_matches {
                    collect_branch_references(
                        ir,
                        selected,
                        value,
                        range,
                        facts,
                        out,
                        allow_definitions,
                    );
                }
            } else if !matches.is_empty() {
                for selected in matches {
                    collect_branch_references(
                        ir,
                        selected,
                        value,
                        range,
                        facts,
                        out,
                        allow_definitions,
                    );
                }
            } else if refs.len() == 1 && !alternatives.iter().any(|id| scalar_fallback(ir, *id)) {
                collect_branch_references(ir, refs[0], value, range, facts, out, allow_definitions);
            }
        }
        Matcher::Pattern(parts) => {
            if let Some(holes) = pattern_value_holes(ir, parts, value, facts, Some(out), true) {
                for (matcher, start, end) in holes {
                    collect_matcher_refs_with_definitions(
                        ir,
                        matcher,
                        &value[start..end],
                        subrange(range, value, start, end),
                        facts,
                        out,
                        allow_definitions,
                    );
                }
            }
        }
        Matcher::Link | Matcher::Scope(_) | Matcher::ScopedEnum { .. } => {
            let mut offset = 0;
            for segment in value.split('.') {
                let segment_range = subrange(range, value, offset, offset + segment.len());
                for link in &ir.scopes.links {
                    if let Some(holes) =
                        pattern_value_holes(ir, &link.pattern, segment, facts, Some(out), true)
                    {
                        for (matcher, start, end) in holes {
                            collect_matcher_refs_with_definitions(
                                ir,
                                matcher,
                                &segment[start..end],
                                subrange(segment_range, segment, start, end),
                                facts,
                                out,
                                allow_definitions,
                            );
                        }
                    }
                }
                offset += segment.len() + 1;
            }
        }
        _ => {}
    }
}

fn definitely_non_reference(ir: &RulesIr, id: MatcherId, value: &str) -> bool {
    match ir.matcher(id) {
        Matcher::Literal(expected)=>ir.strings().resolve(*expected).eq_ignore_ascii_case(value),
        Matcher::Bool=>value.eq_ignore_ascii_case("yes")||value.eq_ignore_ascii_case("no"),
        Matcher::Int{min,max}=>value.parse::<i64>().is_ok_and(|n|min.is_none_or(|min|n>=min)&&max.is_none_or(|max|n<=max)),
        Matcher::Float{decimal,min,max}=>rules::ir::float_matches(value,*decimal,*min,*max),
        Matcher::Date=>value.split('.').count()==3&&value.split('.').all(|part|part.parse::<u32>().is_ok()),
        Matcher::Enum { id } | Matcher::ScopedEnum { id, .. } => ir.enum_contains(*id, value),
        Matcher::Scalar | Matcher::Loc => false,
        Matcher::Scope(expected)=>ir.scope_matches(*expected,value)||link_or_register_matches(ir,value),
        Matcher::Link=>link_key_matches(ir,value),
        Matcher::Opaque|Matcher::Path(_)|Matcher::Def{..}=>true,
        Matcher::Pattern(parts)=>pattern_value_holes(ir,parts,value,None,None,false).is_some()&&!parts.iter().any(|part|matches!(part,rules::ir::PatternPart::Hole(m) if matcher_has_reference(ir,*m))),
        Matcher::Union(items)=>items.iter().any(|item|definitely_non_reference(ir,*item,value)),
        Matcher::Ref(_)|Matcher::Query(_)=>false,
    }
}
// A fixed prefix such as event_target: cannot consume a bare tag. Keep
// unresolved references in a union when only one branch has the right shape.
// Queries and ambiguous multi-hole patterns still require full resolution.
fn matcher_can_reference(ir: &RulesIr, id: MatcherId, value: &str) -> bool {
    match ir.matcher(id) {
        Matcher::Union(items) => items
            .iter()
            .any(|item| matcher_can_reference(ir, *item, value)),
        Matcher::Pattern(parts)
            if !matcher_contains_query(ir, id)
                && parts
                    .iter()
                    .filter(|part| matches!(part, rules::ir::PatternPart::Hole(_)))
                    .count()
                    == 1 =>
        {
            matcher_has_reference(ir, id)
                && pattern_value_holes(ir, parts, value, None, None, true).is_some()
        }
        _ => matcher_has_reference(ir, id),
    }
}

fn matcher_has_reference(ir: &RulesIr, id: MatcherId) -> bool {
    match ir.matcher(id) {
        Matcher::Ref(_) | Matcher::Loc | Matcher::Query(_) => true,
        Matcher::Union(items) => items.iter().any(|item| matcher_has_reference(ir, *item)),
        Matcher::Pattern(parts) => parts.iter().any(
            |part| matches!(part,rules::ir::PatternPart::Hole(m) if matcher_has_reference(ir,*m)),
        ),
        _ => false,
    }
}

fn matcher_has_pattern(ir: &RulesIr, id: MatcherId) -> bool {
    match ir.matcher(id) {
        Matcher::Pattern(_) => true,
        Matcher::Union(items) => items.iter().any(|id| matcher_has_pattern(ir, *id)),
        _ => false,
    }
}
fn scalar_fallback(ir: &RulesIr, id: MatcherId) -> bool {
    match ir.matcher(id) {
        Matcher::Scalar => true,
        Matcher::Union(items) => items.iter().any(|item| scalar_fallback(ir, *item)),
        _ => false,
    }
}
fn matcher_has_typed_reference(ir: &RulesIr, id: MatcherId) -> bool {
    match ir.matcher(id) {
        Matcher::Ref(_) | Matcher::Query(_) => true,
        Matcher::Union(items) => items.iter().any(|item| matcher_has_typed_reference(ir, *item)),
        Matcher::Pattern(parts) => parts.iter().any(
            |part| matches!(part, rules::ir::PatternPart::Hole(m) if matcher_has_typed_reference(ir, *m)),
        ),
        _ => false,
    }
}
fn branch_reference_matches(
    ir: &RulesIr,
    id: MatcherId,
    value: &str,
    facts: Option<&dyn SymbolFacts>,
    out: &IrFacts,
) -> bool {
    match ir.matcher(id) {
        Matcher::Query(_) => {
            crate::checking::scalar_outcome_with_context(
                ir,
                id,
                value,
                &FactsRef(facts, &out.symbol_facts_dependency),
                &rules::query::ReferenceQueryContext::new(&out.query_context),
            )
            .0 == Some(true)
        }
        Matcher::Ref(_) => reference_matches(ir, id, value, facts, out),
        Matcher::Loc => true,
        Matcher::Pattern(parts) => pattern_value_holes(ir, parts, value, facts, Some(out), true)
            .is_some_and(|holes| {
                holes.iter().any(|(matcher, start, end)| {
                    matcher_has_reference(ir, *matcher)
                        && branch_reference_matches(ir, *matcher, &value[*start..*end], facts, out)
                })
            }),
        Matcher::Union(items) => items
            .iter()
            .any(|item| branch_reference_matches(ir, *item, value, facts, out)),
        _ => false,
    }
}
fn collect_branch_references(
    ir: &RulesIr,
    id: MatcherId,
    value: &str,
    range: TextRange,
    facts: Option<&dyn SymbolFacts>,
    out: &mut IrFacts,
    allow_definitions: bool,
) {
    match ir.matcher(id) {
        Matcher::Ref(_) | Matcher::Loc | Matcher::Query(_) => {
            collect_matcher_refs_with_definitions(
                ir,
                id,
                value,
                range,
                facts,
                out,
                allow_definitions,
            )
        }
        Matcher::Pattern(parts) => {
            if let Some(holes) = pattern_value_holes(ir, parts, value, facts, Some(out), true) {
                for (matcher, start, end) in holes {
                    if matcher_has_reference(ir, matcher) {
                        collect_branch_references(
                            ir,
                            matcher,
                            &value[start..end],
                            subrange(range, value, start, end),
                            facts,
                            out,
                            allow_definitions,
                        );
                    }
                }
            }
        }
        Matcher::Union(items) => {
            for item in items.iter() {
                collect_branch_references(ir, *item, value, range, facts, out, allow_definitions)
            }
        }
        _ => {}
    }
}
fn reference_matches(
    ir: &RulesIr,
    id: MatcherId,
    value: &str,
    facts: Option<&dyn SymbolFacts>,
    out: &IrFacts,
) -> bool {
    let Matcher::Ref(target) = ir.matcher(id) else {
        return false;
    };
    match target {
        RefTarget::Type {
            type_id,
            subtype,
            strip_prefix,
        } => {
            let Some(value) = reference_symbol_name(ir, *type_id, value, *strip_prefix) else {
                return false;
            };
            if out
                .local_definitions
                .member(ir.strings().resolve(ir.type_info(*type_id).name), &value)
            {
                return subtype.is_none_or(|required| {
                    out.local_definitions
                        .attribute_member(&value, ir.strings().resolve(required))
                });
            }
            out.symbol_facts_dependency.set(true);
            facts.is_some_and(|facts| match subtype {
                Some(subtype) => facts.type_subtype_member(*type_id, *subtype, &value),
                None => facts.type_member(*type_id, &value),
            })
        }
    }
}
fn matcher_contains_query(ir: &RulesIr, matcher: MatcherId) -> bool {
    match ir.matcher(matcher) {
        Matcher::Query(_) => true,
        Matcher::Union(items) => items.iter().any(|matcher| matcher_contains_query(ir, *matcher)),
        Matcher::Pattern(parts) => parts.iter().any(|part| matches!(part, rules::ir::PatternPart::Hole(matcher) if matcher_contains_query(ir, *matcher))),
        _ => false,
    }
}

fn pattern_value_holes(
    ir: &RulesIr,
    parts: &[rules::ir::PatternPart],
    value: &str,
    facts: Option<&dyn SymbolFacts>,
    out: Option<&IrFacts>,
    reference_only: bool,
) -> Option<Vec<(MatcherId, usize, usize)>> {
    let mut no_cancel = || false;
    let mut budget = rules::pattern::SearchBudget::new(Default::default(), &mut no_cancel);
    let multiple = parts
        .iter()
        .filter(|part| matches!(part, rules::ir::PatternPart::Hole(_)))
        .count()
        > 1;
    let mut primitive = |matcher, text: &str| {
        out.map_or(Some(true), |out| {
            Some(matcher_accepts_key(ir, matcher, text, facts, out))
        })
    };
    let empty = crate::query::OwnedQueryContext {
        unknown_key: true,
        ..Default::default()
    };
    let context = out.map_or(&empty, |out| &out.query_context);
    let local_dependency = std::cell::Cell::new(false);
    let query_facts = FactsRef(
        facts,
        out.map_or(&local_dependency, |out| &out.symbol_facts_dependency),
    );
    let references = rules::query::ReferenceQueryContext::new(context);
    // Only reference extraction may retain an invalid call target. The
    // definitely_non_reference path also uses this search for field candidacy.
    let context: &dyn rules::query::QueryContext =
        if reference_only { &references } else { context };
    let context = rules::query::QueryContextWithFacts::new(ir, &query_facts, context);
    let query_hole = parts.iter().any(|part| match part {
        rules::ir::PatternPart::Hole(matcher) => matcher_contains_query(ir, *matcher),
        _ => false,
    });
    let result = if multiple {
        rules::pattern::unique_search_with_context(
            ir,
            parts,
            value,
            &mut budget,
            &context,
            &mut primitive,
        )
    } else if query_hole {
        rules::pattern::search_with_context(ir, parts, value, &mut budget, &context, &mut primitive)
    } else {
        rules::pattern::search_with_context(ir, parts, value, &mut budget, &context, &mut |_, _| {
            Some(true)
        })
    };
    if result.matched.is_none()
        && budget.limit.is_none()
        && let Some(out) = out
    {
        out.pattern_ambiguous.set(true);
    }
    if budget.limit.is_some()
        && let Some(out) = out
    {
        out.pattern_search_incomplete.set(true);
    }
    (result.matched == Some(true)).then_some(result.holes)
}
fn subrange(range: TextRange, value: &str, from: usize, to: usize) -> TextRange {
    if usize::try_from(range.len()).ok() == Some(value.len()) {
        let Some(start) = u32::try_from(from)
            .ok()
            .and_then(|offset| range.start().checked_add(offset))
        else {
            return range;
        };
        let Some(end) = u32::try_from(to)
            .ok()
            .and_then(|offset| range.start().checked_add(offset))
        else {
            return range;
        };
        TextRange::new(start, end).unwrap_or(range)
    } else {
        range
    }
}
fn add_bindings(ir: &RulesIr, ty: TypeId, name: &str, range: TextRange, out: &mut IrFacts) {
    let info = ir.type_info(ty);
    for implementation in &info.trait_impls {
        for (_, argument) in &implementation.arguments {
            if let rules::ir::TraitArgument::Binding(binding) = argument {
                for (kind, template, required) in [
                    ("localisation", binding.loc, binding.required),
                    ("sprite", binding.sprite, binding.required),
                ] {
                    let Some(template) = template else { continue };
                    let reference = HirReference {
                        dispatch: None,
                        kind: kind.into(),
                        name: binding.expand(ir.strings(), template, name),
                        range,
                        origin: if kind == "sprite" {
                            HirReferenceOrigin::DerivedSprite
                        } else {
                            HirReferenceOrigin::DerivedLocalisation
                        },
                        subtype: None,
                    };
                    out.binding_references.push(reference.clone());
                    if required {
                        out.references.push(reference);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod template_key_tests {
    use super::*;
    use rules::ir::PatternPart;

    fn reference_match(ir: &RulesIr, parts: &[PatternPart], key: &str) -> bool {
        let folded = key.to_ascii_lowercase();
        let mut cursor = 0;
        for (index, part) in parts.iter().enumerate() {
            match part {
                PatternPart::Text(text) => {
                    let literal = ir.strings().resolve(*text).to_ascii_lowercase();
                    let Some(offset) = folded[cursor..].find(&literal) else {
                        return false;
                    };
                    if index == 0 && offset != 0 {
                        return false;
                    }
                    cursor += offset + literal.len();
                }
                PatternPart::Hole(_) => {
                    if index + 1 == parts.len() {
                        cursor = key.len();
                    } else if let PatternPart::Text(next) = parts[index + 1] {
                        let literal = ir.strings().resolve(next).to_ascii_lowercase();
                        let Some(offset) = folded[cursor..].find(&literal) else {
                            return false;
                        };
                        cursor += offset;
                    }
                }
            }
        }
        cursor == key.len()
    }

    #[test]
    fn borrowed_template_matching_preserves_greedy_ascii_folded_search() {
        let mut ir = (*game::eu4::first_party_ir().unwrap()).clone();
        let hole = ir
            .scopes
            .links
            .iter()
            .flat_map(|link| link.pattern.iter())
            .find_map(|part| {
                if let PatternPart::Hole(matcher) = part {
                    Some(*matcher)
                } else {
                    None
                }
            })
            .expect("scope template hole");
        let [empty, prefix, suffix, accented, foo, bar] =
            ["", "pre_", "_post", "é", "foo", "bar"].map(|text| ir.strings.intern_verbatim(text));
        let mut patterns = ir
            .scopes
            .links
            .iter()
            .map(|link| link.pattern.to_vec())
            .collect::<Vec<_>>();
        patterns.extend([
            vec![PatternPart::Text(foo)],
            vec![
                PatternPart::Text(prefix),
                PatternPart::Hole(hole),
                PatternPart::Text(suffix),
            ],
            vec![PatternPart::Hole(hole), PatternPart::Text(accented)],
            vec![
                PatternPart::Text(empty),
                PatternPart::Hole(hole),
                PatternPart::Text(empty),
            ],
            vec![PatternPart::Text(foo), PatternPart::Text(bar)],
            vec![
                PatternPart::Hole(hole),
                PatternPart::Text(suffix),
                PatternPart::Hole(hole),
                PatternPart::Text(accented),
            ],
        ]);
        let keys = [
            "",
            "ROOT",
            "root",
            "owner",
            "FRA",
            "foo",
            "FoO",
            "foobar",
            "foo_gap_bar",
            "pre_x_post",
            "PRE_国_POST",
            "pre_é_post_post",
            "xpre_x_post",
            "pre_x_post_tail",
            "é",
            "É",
            "国é",
            "x_posté",
            "x_post_posté",
            "event_target:test",
            "event_target:国",
            "event_target:",
            "var:foo",
            "invalid:name",
        ];
        for parts in &patterns {
            for key in keys {
                assert_eq!(
                    template_key_matches(&ir, parts, key),
                    reference_match(&ir, parts, key),
                    "{parts:?} {key:?}"
                );
            }
        }
    }
}
