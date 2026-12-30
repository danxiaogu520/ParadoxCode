//! HIR facts lowered from the compiled Rules IR.

mod arguments;
mod definitions;
mod inference;
mod overloads;
mod prefix;
mod references;
pub(super) mod replay;
mod roots;
mod scope;
mod traversal;

use arguments::lower_template_arguments;
use definitions::{
    instance_name, push_definition, reference_symbol_name, subtype_names, uses_ordinal_names,
};
use overloads::{lower_field_candidate, lower_overload_branches};
use references::{
    collect_matcher_refs, definitely_non_reference, matcher_contains_query, matcher_has_pattern,
    reference_matches, subrange,
};
use scope::{field_value_priority, matcher_accepts_key, transition_with_capture};
pub(super) use scope::{
    link_key_matches, link_or_register_matches, scope_value_allows, transition_state,
};
use traversal::descend;

pub(crate) use inference::capture_reference;
use parser::ParsedFile;
pub(crate) use prefix::PrefixMemo;
use rules::ir::{
    DefName, FieldId, Matcher, MatcherId, RefTarget, RootRule, RulesIr, SchemaId, Shape,
    SubtypeSet, SymbolFacts, TypeId,
};
use text::{LogicalPath, TextRange};

use crate::{
    FieldFact, HirDefinition, HirProperty, HirReference, HirReferenceOrigin, HirScalar, SchemaFact,
    ScopeFact, ScopeState, ScopeValue,
};

type LocalNames = std::collections::BTreeMap<
    std::sync::Arc<str>,
    std::collections::BTreeSet<std::sync::Arc<str>>,
>;

#[derive(Clone, Default)]
struct LocalDefinitions {
    // Alternative blocks can read earlier declarations, but none of their
    // speculative writes are visible to a sibling branch.
    parent: Option<std::sync::Arc<Self>>,
    names: LocalNames,
    sites: std::collections::BTreeSet<(TextRange, std::sync::Arc<str>, std::sync::Arc<str>)>,
    subtypes: std::collections::BTreeSet<(String, String)>,
}
impl LocalDefinitions {
    fn visible(&self) -> impl Iterator<Item = &Self> {
        std::iter::successors(Some(self), |scope| scope.parent.as_deref())
    }

    fn fold(value: &str) -> std::borrow::Cow<'_, str> {
        if value.bytes().any(|c| c.is_ascii_uppercase()) {
            value.to_ascii_lowercase().into()
        } else {
            value.into()
        }
    }
    fn member(&self, kind: &str, name: &str) -> bool {
        let kind = Self::fold(kind);
        let name = Self::fold(name);
        self.visible().any(|scope| {
            scope
                .names
                .get(kind.as_ref())
                .is_some_and(|names| names.contains(name.as_ref()))
        })
    }
    fn attribute_member(&self, name: &str, subtype: &str) -> bool {
        let key = (name.to_ascii_lowercase(), subtype.to_ascii_lowercase());
        self.visible().any(|scope| scope.subtypes.contains(&key))
    }
    fn insert_attributes(&mut self, attributes: &crate::DefinitionAttributes) {
        for subtype in &attributes.subtypes {
            self.subtypes.insert((
                attributes.name.to_ascii_lowercase(),
                subtype.to_ascii_lowercase(),
            ));
        }
    }
    fn insert(&mut self, definition: &HirDefinition) -> bool {
        // The name lookup, the declaration site and any captured root keys
        // share one folded spelling. Type names are usually already folded.
        let kind = match Self::fold(&definition.kind) {
            std::borrow::Cow::Borrowed(_) => definition.kind.clone(),
            std::borrow::Cow::Owned(folded) => folded.into(),
        };
        let name = std::sync::Arc::<str>::from(Self::fold(&definition.name));
        self.names
            .entry(kind.clone())
            .or_default()
            .insert(name.clone());
        let site = (definition.range, kind, name);
        if let Some(parent) = &self.parent
            && parent.visible().any(|scope| scope.sites.contains(&site))
        {
            return false;
        }
        self.sites.insert(site)
    }
}

#[derive(Clone)]
pub(super) struct IrFacts {
    pub prefix_memo: Option<PrefixMemo>,
    root_memo: Option<roots::Session>,
    ordinal_index: Option<std::sync::Arc<definitions::OrdinalIndex>>,
    fork_generation: usize,
    merge_state: Option<Box<overloads::MergeState>>,
    query_context: crate::query::OwnedQueryContext,
    query_depth: usize,
    pub analysis_coverage: crate::analysis::AnalysisCoverage,
    pub pattern_ambiguous: std::cell::Cell<bool>,
    pub pattern_search_incomplete: std::cell::Cell<bool>,
    pub overload_facts: Vec<crate::block_checking::OverloadFact>,
    pub unknown_ranges: Vec<TextRange>,
    pub retain_validation_facts: bool,
    // During base lowering keep the cheap negative lookups separate. Any
    // other dependency (e.g. template expansion) needs the ordinary replay.
    base_misses: Option<std::cell::RefCell<replay::BaseLookups>>,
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
    fn local_member(
        &self,
        ir: &RulesIr,
        ty: TypeId,
        subtype: Option<rules::ir::Symbol>,
        name: &str,
    ) -> Option<bool> {
        self.local_definitions
            .member(ir.strings().resolve(ir.type_info(ty).name), name)
            .then(|| {
                subtype.is_none_or(|required| {
                    self.local_definitions
                        .attribute_member(name, ir.strings().resolve(required))
                })
            })
    }

    fn member(
        &self,
        ir: &RulesIr,
        facts: Option<&dyn SymbolFacts>,
        ty: TypeId,
        subtype: Option<rules::ir::Symbol>,
        name: &str,
    ) -> bool {
        // A local hit may become a workspace lookup after an earlier
        // declaration changes. Include both in the dependent span.
        if let Some(base) = &self.base_misses {
            base.borrow_mut().record_root();
        }
        let local = self.local_member(ir, ty, subtype, name);
        if let Some(session) = &self.root_memo {
            session.record_local(ir, self, ty, subtype, name, local);
        }
        if let Some(answer) = local {
            return answer;
        }
        if let Some(facts) = facts {
            self.symbol_facts_dependency.set(true);
            return match subtype {
                Some(subtype) => facts.type_subtype_member(ty, subtype, name),
                None => facts.type_member(ty, name),
            };
        }
        if !self.symbol_facts_dependency.get()
            && self
                .base_misses
                .as_ref()
                .is_none_or(|reads| !reads.borrow_mut().receipts.record_miss(ty, subtype, name))
        {
            self.symbol_facts_dependency.set(true);
        }
        false
    }

    // Only direct membership misses may account for the whole dependency.
    // Publish the full dependency flag even when validation is possible.
    pub(super) fn finish_base_reads(&mut self) -> Option<std::sync::Arc<crate::memo::Receipts>> {
        if self.symbol_facts_dependency.get() {
            return None;
        }
        let reads = self
            .base_misses
            .take()?
            .into_inner()
            .receipts
            .finish_base()?;
        self.symbol_facts_dependency.set(true);
        Some(std::sync::Arc::new(reads))
    }

    fn has_templates(&self) -> bool {
        self.template_kinds.iter().any(|kind| {
            self.local_definitions
                .visible()
                .any(|scope| scope.names.contains_key(kind.as_str()))
        })
    }
    pub(super) fn is_template_kind(&self, kind: &str) -> bool {
        self.template_kinds
            .contains(LocalDefinitions::fold(kind).as_ref())
    }
    fn enclosing_template(&self, range: TextRange) -> Option<&HirDefinition> {
        if !self.has_templates() {
            return None;
        }
        // The traversal appends a declaration immediately before its body.
        // Keep the reverse-order tie break used for caller scope inference.
        self.definitions.iter().rev().find(|definition| {
            definition.range.start() <= range.start()
                && range.end() <= definition.range.end()
                && self.is_template_kind(&definition.kind)
        })
    }
    fn in_template(&self, range: TextRange) -> bool {
        self.enclosing_template(range).is_some()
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

#[allow(clippy::too_many_arguments)]
pub(super) fn lower(
    ir: &RulesIr,
    path: &LogicalPath,
    props: &[HirProperty],
    bare_values: &[HirScalar],
    syntax: &ParsedFile,
    facts: Option<&dyn SymbolFacts>,
    retain_validation_facts: bool,
    replay: Option<replay::Plan<'_>>,
) -> IrFacts {
    let children = crate::scope::property_children(props);
    let mut out = IrFacts {
        prefix_memo: None,
        root_memo: None,
        ordinal_index: None,
        fork_generation: 0,
        merge_state: None,
        query_context: Default::default(),
        query_depth: 0,
        analysis_coverage: Default::default(),
        pattern_search_incomplete: std::cell::Cell::new(false),
        pattern_ambiguous: std::cell::Cell::new(false),
        overload_facts: Vec::new(),
        unknown_ranges: Vec::new(),
        retain_validation_facts,
        base_misses: (facts.is_none() && retain_validation_facts).then(Default::default),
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
        out.root_memo = Some(roots::Session::new(memo, syntax));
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
                && let Some((name, selection)) =
                    instance_name(ir, def, None, path, props, &indices, &mut out.ordinal_index)
            {
                push_definition(
                    ir,
                    &mut out,
                    def.type_id,
                    &name,
                    syntax.root().range(),
                    selection,
                    indices.iter().map(|index| &props[*index].key),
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
        let indices = if let Some(plan) = &replay {
            plan.restore_prefix(&mut out);
            plan.active(&indices)
        } else {
            &indices
        };
        descend(
            ir,
            path,
            props,
            bare_values,
            &children,
            indices,
            schema,
            subtypes,
            &state,
            facts,
            syntax,
            &mut out,
            &mut seen_defs,
            syntax.root().range(),
            None,
            None,
        );
        if let Some(plan) = &replay
            && plan.restore_suffix(&mut out).is_none()
        {
            // A range crossing an unproved boundary must never be published.
            return lower(
                ir,
                path,
                props,
                bare_values,
                syntax,
                facts,
                retain_validation_facts,
                None,
            );
        }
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
    // Distinct, source-ordered sites cannot have duplicate summaries.
    if attributes
        .windows(2)
        .all(|pair| pair[0].definition_range < pair[1].definition_range)
    {
        return;
    }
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
        .map(|subtype| vfs::intern_shard_string(ir.strings().resolve(subtype.name)))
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
        ordinal_index: None,
        fork_generation: 0,
        merge_state: None,
        query_context: Default::default(),
        query_depth: 0,
        analysis_coverage: Default::default(),
        pattern_search_incomplete: std::cell::Cell::new(false),
        pattern_ambiguous: std::cell::Cell::new(false),
        overload_facts: Vec::new(),
        unknown_ranges: unknown_ranges.to_vec(),
        retain_validation_facts: true,
        base_misses: None,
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
        &included.difference(&nested).copied().collect::<Vec<_>>(),
        schema,
        subtypes,
        &state,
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
                        kind: vfs::intern_shard_string(kind),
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
mod keys;
