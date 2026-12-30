//! Rule-aware, game-independent semantic lowering boundary.
//!
//! Template contracts and query responsibilities are documented in `crates/hir/TEMPLATES.md`.

use std::sync::Arc;

use parser::ParsedFile;
use rules::{GameProfile, RuleSet};
use text::LogicalPath;

pub mod analysis;
#[path = "checking/blocks.rs"]
pub mod block_checking;
pub mod cardinality;
pub mod checking;
mod collector;
mod incremental;
pub mod localisation;
mod lowering;
pub use incremental::{
    rebase_ignored_quoted_edit, rebase_ignored_quoted_scalar, rebase_ignored_token_edit,
    rebase_script_value_edit,
};
mod memo;
pub use memo::SymbolReadSnapshot;
mod model;
mod parameters;
pub mod query;
pub mod reader;
mod scope;
pub mod template;
#[path = "template/instance.rs"]
pub mod template_instance;
#[path = "template/relations.rs"]
pub mod template_relations;
#[path = "template/scope.rs"]
pub mod template_scope;
#[path = "template/text/mod.rs"]
pub mod template_text;

pub use model::*;
fn range_within(inner: text::TextRange, outer: text::TextRange) -> bool {
    inner.start() >= outer.start() && inner.end() <= outer.end()
}

/// Lowers a parsed PDX file into game-independent structural facts.
#[must_use]
pub fn lower(syntax: ParsedFile, rules: &RuleSet) -> HirFile {
    lower_shared(Arc::new(syntax), rules)
}

/// Lowers a shared parsed file without copying its CST.
#[must_use]
pub fn lower_shared(syntax: Arc<ParsedFile>, rules: &RuleSet) -> HirFile {
    lower_shared_impl(syntax, None, rules, None, None, None, true)
}

/// Lowers a parsed file with an explicitly selected game profile and logical path.
#[must_use]
pub fn lower_with_profile(
    syntax: ParsedFile,
    logical_path: &LogicalPath,
    rules: &RuleSet,
    profile: &GameProfile,
) -> HirFile {
    lower_shared_with_profile(Arc::new(syntax), logical_path, rules, profile)
}

/// Lowers a shared parsed file with profile-aware semantic interpretation.
#[must_use]
pub fn lower_shared_with_profile(
    syntax: Arc<ParsedFile>,
    logical_path: &LogicalPath,
    rules: &RuleSet,
    profile: &GameProfile,
) -> HirFile {
    lower_shared_impl(
        syntax,
        Some(logical_path),
        rules,
        Some(profile),
        None,
        None,
        true,
    )
}

/// Lowers a shared parsed file directly from the compiled Rules IR.
#[must_use]
pub fn lower_shared_with_ir(
    syntax: Arc<ParsedFile>,
    logical_path: &LogicalPath,
    rules: &RuleSet,
    profile: &GameProfile,
    ir: &rules::ir::RulesIr,
) -> HirFile {
    lower_shared_impl(
        syntax,
        Some(logical_path),
        rules,
        Some(profile),
        Some(ir),
        None,
        true,
    )
}

/// IR lowering with workspace facts for symbol references and subtype predicates.
#[must_use]
pub fn lower_shared_with_ir_and_facts(
    syntax: Arc<ParsedFile>,
    logical_path: &LogicalPath,
    rules: &RuleSet,
    profile: &GameProfile,
    ir: &rules::ir::RulesIr,
    facts: &dyn rules::ir::SymbolFacts,
) -> HirFile {
    lower_shared_impl(
        syntax,
        Some(logical_path),
        rules,
        Some(profile),
        Some(ir),
        Some(facts),
        true,
    )
}

/// Lowers the facts consumed by disk indexing, without validation-only tables.
/// The frontend must be discarded after extracting its shard; semantic queries
/// use the full lowering functions above.
#[must_use]
pub fn lower_shared_for_index_with_ir(
    syntax: Arc<ParsedFile>,
    logical_path: &LogicalPath,
    rules: &RuleSet,
    profile: &GameProfile,
    ir: &rules::ir::RulesIr,
    facts: Option<&dyn rules::ir::SymbolFacts>,
) -> HirFile {
    lower_shared_impl(
        syntax,
        Some(logical_path),
        rules,
        Some(profile),
        Some(ir),
        facts,
        false,
    )
}

/// Applies the same declared scope transition used by the IR source walker.
#[must_use]
pub fn transition_ir_scope(
    ir: &rules::ir::RulesIr,
    state: ScopeState,
    effect: Option<&rules::ir::ScopeEffect>,
    key: &str,
) -> ScopeState {
    lowering::transition_state(ir, state, effect, key)
}

/// Recognizes a declared register chain or scope-link pattern.
#[must_use]
pub fn is_ir_scope_link(ir: &rules::ir::RulesIr, key: &str) -> bool {
    lowering::link_or_register_matches(ir, key)
}

/// Whether this spelling is valid as a scope block key, independent of input scope.
#[must_use]
pub fn is_ir_scope_key(ir: &rules::ir::RulesIr, key: &str) -> bool {
    lowering::link_key_matches(ir, key)
}

/// Reads the state slot selected by a declared register spelling or chain.
#[must_use]
pub fn ir_scope_register_value<'a>(
    ir: &rules::ir::RulesIr,
    state: &'a ScopeState,
    key: &str,
) -> Option<&'a ScopeValue> {
    let (register, depth) = ir.scopes.register(ir.strings(), key)?;
    register_value(state, register.role, depth)
}

fn register_value(
    state: &ScopeState,
    role: rules::source::RegisterRole,
    depth: usize,
) -> Option<&ScopeValue> {
    match role {
        rules::source::RegisterRole::Root => Some(&state.root),
        rules::source::RegisterRole::Current => state.current.first(),
        rules::source::RegisterRole::Previous => state.previous.get(depth - 1),
        rules::source::RegisterRole::From => state.from.get(depth - 1),
    }
}

/// Lowers a quoted or otherwise embedded script under a caller-selected schema.
/// Ranges are local to `syntax`; callers that embed the fragment can map them
/// back to their containing token with the parser source map.
#[must_use]
pub fn lower_ir_schema(
    syntax: Arc<ParsedFile>,
    ir: &rules::ir::RulesIr,
    schema: rules::ir::SchemaId,
    subtypes: rules::ir::SubtypeSet,
    state: ScopeState,
    facts: &dyn rules::ir::SymbolFacts,
) -> HirFile {
    lower_ir_schema_range_impl(syntax, ir, schema, subtypes, state, facts, None, &[])
}

/// Lowers a trial instance with explicit virtual-hole byte ranges.
#[allow(clippy::too_many_arguments)]
pub fn lower_ir_schema_with_holes(
    syntax: Arc<ParsedFile>,
    ir: &rules::ir::RulesIr,
    schema: rules::ir::SchemaId,
    subtypes: rules::ir::SubtypeSet,
    state: ScopeState,
    facts: &dyn rules::ir::SymbolFacts,
    holes: &[text::TextRange],
) -> HirFile {
    lower_ir_schema_range_impl(syntax, ir, schema, subtypes, state, facts, None, holes)
}

/// Lowers the original CST inside a selected container without a standalone reparse.
#[allow(clippy::too_many_arguments)]
pub fn lower_ir_schema_in_range(
    syntax: Arc<ParsedFile>,
    ir: &rules::ir::RulesIr,
    schema: rules::ir::SchemaId,
    subtypes: rules::ir::SubtypeSet,
    state: ScopeState,
    facts: &dyn rules::ir::SymbolFacts,
    range: text::TextRange,
) -> HirFile {
    lower_ir_schema_range_impl(syntax, ir, schema, subtypes, state, facts, Some(range), &[])
}
#[allow(clippy::too_many_arguments)]
fn lower_ir_schema_range_impl(
    syntax: Arc<ParsedFile>,
    ir: &rules::ir::RulesIr,
    schema: rules::ir::SchemaId,
    subtypes: rules::ir::SubtypeSet,
    state: ScopeState,
    facts: &dyn rules::ir::SymbolFacts,
    range: Option<text::TextRange>,
    holes: &[text::TextRange],
) -> HirFile {
    let collected = collector::collect(&syntax);
    lower_ir_schema_collected(
        syntax, ir, schema, subtypes, state, facts, range, holes, collected,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_ir_schema_collected(
    syntax: Arc<ParsedFile>,
    ir: &rules::ir::RulesIr,
    schema: rules::ir::SchemaId,
    subtypes: rules::ir::SubtypeSet,
    state: ScopeState,
    facts: &dyn rules::ir::SymbolFacts,
    range: Option<text::TextRange>,
    holes: &[text::TextRange],
    collected: collector::CollectedFacts,
) -> HirFile {
    lower_ir_schema_collected_with_memo(
        syntax, ir, schema, subtypes, state, facts, range, holes, collected, &mut None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_ir_schema_collected_with_memo(
    syntax: Arc<ParsedFile>,
    ir: &rules::ir::RulesIr,
    schema: rules::ir::SchemaId,
    subtypes: rules::ir::SubtypeSet,
    state: ScopeState,
    facts: &dyn rules::ir::SymbolFacts,
    range: Option<text::TextRange>,
    holes: &[text::TextRange],
    collected: collector::CollectedFacts,
    prefix_memo: &mut Option<lowering::PrefixMemo>,
) -> HirFile {
    let mut ir_facts = lowering::lower_schema_fragment(
        ir,
        &syntax,
        &collected.properties,
        &collected.bare_values,
        schema,
        subtypes,
        state,
        facts,
        range,
        holes,
        prefix_memo.take(),
    );
    *prefix_memo = ir_facts.prefix_memo.take();
    let template_definitions = ir_facts
        .definitions
        .iter()
        .filter(|definition| {
            ir_facts
                .template_kinds
                .contains(&definition.kind.to_ascii_lowercase())
        })
        .collect::<Vec<_>>();
    let (parameter_definitions, parameter_references) = (Vec::new(), Vec::new());
    let dynamic_templates = template::lowering::lower_dynamic_templates_ir(
        &syntax,
        &template_definitions,
        &collected.parameter_conditionals,
        &parameter_references,
    );
    let mut analysis_coverage = ir_facts.analysis_coverage.clone();
    if template::lowering::missing_template(&template_definitions, &dynamic_templates) {
        analysis_coverage
            .limits
            .insert(analysis::AnalysisLimit::UnavailableTemplate);
    }
    HirFile {
        facts: Arc::new(model::SemanticFacts {
            overload_facts: ir_facts.overload_facts,
            definitions: ir_facts.definitions,
            references: ir_facts.references,
            scope_facts: ir_facts.scope_facts,
            schema_facts: ir_facts.schema_facts,
            field_facts: ir_facts.field_facts,
            parameter_definitions,
            parameter_references,
            dynamic_templates,
            definition_attributes: ir_facts.definition_attributes,
            binding_references: ir_facts.binding_references,
            runtime_parameter_guards: ir_facts.runtime_parameter_guards,
        }),
        logical_path: None,
        definition_order: Default::default(),
        dispatch_order: Default::default(),
        root_inputs: None,
        symbol_reads: None,
        analysis_coverage,
        syntax,
        scope: Scope::Unknown,
        properties: collected.properties,
        localisation_entries: collected.localisation_entries,
        bare_values: collected.bare_values,
        unknown_constructs: collected.unknown_constructs,
        parameter_conditionals: collected.parameter_conditionals,
        uses_ir: true,
        symbol_facts_dependency: ir_facts.symbol_facts_dependency.get(),
    }
}

fn lower_shared_impl(
    syntax: Arc<ParsedFile>,
    logical_path: Option<&LogicalPath>,
    _rules: &RuleSet,
    profile: Option<&GameProfile>,
    ir: Option<&rules::ir::RulesIr>,
    symbol_facts: Option<&dyn rules::ir::SymbolFacts>,
    retain_validation_facts: bool,
) -> HirFile {
    let collected = collector::collect(&syntax);
    lower_shared_recorded(
        syntax,
        logical_path,
        profile,
        ir,
        symbol_facts,
        retain_validation_facts,
        collected,
        None,
    )
}

impl HirFile {
    fn collected_facts(&self) -> collector::CollectedFacts {
        collector::CollectedFacts {
            properties: self.properties.clone(),
            localisation_entries: self.localisation_entries.clone(),
            bare_values: self.bare_values.clone(),
            unknown_constructs: self.unknown_constructs.clone(),
            parameter_conditionals: self.parameter_conditionals.clone(),
        }
    }
}

/// Reuses lexical facts only for the identical immutable syntax tree.
/// With a complete workspace and a proven independent file schema, roots
/// that could not have consulted any names can also retain semantic facts.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn relower_shared_with_ir(
    syntax: Arc<ParsedFile>,
    previous: Option<&HirFile>,
    logical_path: &LogicalPath,
    profile: &GameProfile,
    ir: &rules::ir::RulesIr,
    facts: Option<&dyn rules::ir::SymbolFacts>,
) -> HirFile {
    let previous = previous.filter(|p| Arc::ptr_eq(&p.syntax, &syntax));
    let collected = previous.map_or_else(|| collector::collect(&syntax), HirFile::collected_facts);
    lower_shared_recorded(
        syntax,
        Some(logical_path),
        Some(profile),
        Some(ir),
        facts,
        true,
        collected,
        previous.map(Reuse::Workspace),
    )
}

enum Reuse<'a> {
    Workspace(&'a HirFile),
    Edit(lowering::replay::Plan<'a>),
}

#[allow(clippy::too_many_arguments)]
fn lower_shared_recorded(
    syntax: Arc<ParsedFile>,
    logical_path: Option<&LogicalPath>,
    profile: Option<&GameProfile>,
    ir: Option<&rules::ir::RulesIr>,
    facts: Option<&dyn rules::ir::SymbolFacts>,
    retain_validation_facts: bool,
    collected: collector::CollectedFacts,
    reuse: Option<Reuse<'_>>,
) -> HirFile {
    let recorded = facts.map(memo::RecordingFacts::for_file);
    let symbol_facts = recorded.as_ref().map(|r| r as &dyn rules::ir::SymbolFacts);
    let fallback_ir = std::cell::LazyCell::new(rules::ir::RulesIr::empty);
    let selected = ir.unwrap_or_else(|| &fallback_ir);
    let anonymous = LogicalPath::parse("anonymous.txt").expect("logical path");
    let replay = reuse.and_then(|source| match source {
        Reuse::Workspace(base) => {
            lowering::replay::Plan::workspace(base, selected, logical_path?, symbol_facts?)
        }
        Reuse::Edit(plan) => Some(plan),
    });
    let mut facts = lowering::lower(
        selected,
        logical_path.unwrap_or(&anonymous),
        &collected.properties,
        &collected.bare_values,
        &syntax,
        symbol_facts,
        retain_validation_facts,
        replay,
    );
    let root_inputs = facts.root_inputs(selected, collected.properties.len());
    let base_reads = facts.finish_base_reads();
    if syntax.format() == parser::FileFormat::Localisation {
        localisation::collect_references(&syntax, selected, &mut facts.references);
    }
    if !collected.localisation_entries.is_empty() {
        let kind = vfs::intern_shard_string("localisation");
        facts
            .definitions
            .extend(
                collected
                    .localisation_entries
                    .iter()
                    .map(|entry| HirDefinition {
                        kind: Arc::clone(&kind),
                        name: entry.name.clone(),
                        range: entry.range,
                        selection_range: entry.name_range,
                    }),
            );
    }
    let mut references = std::mem::take(&mut facts.references);
    // Preserve HirFile::references' source-order contract through deduplication.
    // Only equal ranges require a case-insensitive comparison of the kinds.
    references.sort_by(|left, right| {
        left.range
            .cmp(&right.range)
            .then_with(|| {
                left.kind
                    .bytes()
                    .map(|byte| byte.to_ascii_lowercase())
                    .cmp(right.kind.bytes().map(|byte| byte.to_ascii_lowercase()))
            })
            .then_with(|| left.name.cmp(&right.name))
    });
    references.dedup_by(|left, right| {
        left.range == right.range
            && left.name == right.name
            && left.kind.eq_ignore_ascii_case(&right.kind)
    });
    let template_definitions = facts
        .definitions
        .iter()
        .filter(|definition| facts.is_template_kind(&definition.kind))
        .collect::<Vec<_>>();
    let (parameter_definitions, parameter_references) = parameters::lower_parameters(
        &syntax,
        &collected.properties,
        &collected.parameter_conditionals,
        logical_path,
        profile,
        &template_definitions,
    );
    let dynamic_templates = template::lowering::lower_dynamic_templates_ir(
        &syntax,
        &template_definitions,
        &collected.parameter_conditionals,
        &parameter_references,
    );
    let mut analysis_coverage = facts.analysis_coverage.clone();
    if template::lowering::missing_template(&template_definitions, &dynamic_templates) {
        analysis_coverage
            .limits
            .insert(analysis::AnalysisLimit::UnavailableTemplate);
    }
    HirFile {
        facts: Arc::new(model::SemanticFacts {
            overload_facts: facts.overload_facts,
            definitions: facts.definitions,
            references,
            scope_facts: facts.scope_facts,
            parameter_definitions,
            parameter_references,
            dynamic_templates,
            definition_attributes: facts.definition_attributes,
            schema_facts: facts.schema_facts,
            field_facts: facts.field_facts,
            runtime_parameter_guards: facts.runtime_parameter_guards,
            binding_references: facts.binding_references,
        }),
        logical_path: logical_path.cloned(),
        definition_order: Default::default(),
        dispatch_order: Default::default(),
        root_inputs,
        symbol_reads: recorded.map(|r| Arc::new(r.finish())).or(base_reads),
        analysis_coverage,
        syntax,
        scope: Scope::Unknown,
        properties: collected.properties,
        localisation_entries: collected.localisation_entries,
        bare_values: collected.bare_values,
        unknown_constructs: collected.unknown_constructs,
        parameter_conditionals: collected.parameter_conditionals,
        uses_ir: ir.is_some_and(|ir| !ir.schemas.is_empty()),
        symbol_facts_dependency: facts.symbol_facts_dependency.get(),
    }
}

/// Required and optional declared localisation mappings for hover.
#[must_use]
pub fn derived_localisation_references_for_hover(
    hir: &HirFile,
    _logical_path: &LogicalPath,
    _rules: &RuleSet,
) -> Vec<HirReference> {
    hir.binding_references_for_hover()
        .iter()
        .filter(|r| r.kind.eq_ignore_ascii_case("localisation"))
        .cloned()
        .collect()
}

/// Required and optional declared sprite mappings for hover.
#[must_use]
pub fn derived_sprite_references_for_hover(
    hir: &HirFile,
    _logical_path: &LogicalPath,
    _rules: &RuleSet,
) -> Vec<HirReference> {
    hir.binding_references_for_hover()
        .iter()
        .filter(|r| r.kind.eq_ignore_ascii_case("sprite"))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests;

/// Case-insensitive ASCII prefix test that allocates nothing.
pub fn ascii_ci_starts_with(haystack: &str, needle: &str) -> bool {
    haystack.len() >= needle.len()
        && haystack.is_char_boundary(needle.len())
        && haystack.as_bytes()[..needle.len()]
            .iter()
            .zip(needle.as_bytes())
            .all(|(left, right)| left.eq_ignore_ascii_case(right))
}
