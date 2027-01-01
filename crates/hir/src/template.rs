//! Binding-aware Template interpreter shared by indexing and IDE queries.

mod execution;

pub(crate) mod lowering;

use crate::analysis::{Analysis, AnalysisCoverage, AnalysisLimit};
use crate::{ScopeState, TemplateFragment, TemplateToken};
use rules::ir::{Matcher, MatcherId, SchemaId, Shape};
use rules::template::{TemplateInstruction, TemplateOperand, TemplateProgram};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

/// Existence is independent of text knowledge: a present editing hole has no known value.
#[derive(Clone, Debug, Default)]
pub struct BindingInputs {
    /// Concrete logical text, including known empty strings.
    pub values: BTreeMap<String, String>,
    /// Supplied keys, including editing holes.
    pub present: BTreeSet<String>,
}
impl BindingInputs {
    /// Concrete bindings have known text and are all present.
    pub fn concrete(values: &BTreeMap<String, String>) -> Self {
        Self {
            values: values.clone(),
            present: values.keys().cloned().collect(),
        }
    }
}

/// Logical Template binding view. Ordinary scalar HIR retains its original spelling.
pub fn binding_value(syntax: &parser::ParsedFile, scalar: &crate::HirScalar) -> String {
    syntax
        .text(scalar.range)
        .filter(|_| scalar.quoted)
        .and_then(parser::decode_quoted_script_text)
        .unwrap_or_else(|| scalar.value.to_string())
}

#[derive(Clone, Debug)]
/// Interpretation of one substituted token at its usage site.
pub enum Domain {
    /// Scalar matcher alternatives valid at one site.
    Value(Vec<MatcherId>),
    /// A key in a specific schema and value shape.
    Key { schema: SchemaId, shape: Shape },
    /// Template script consumption as a complete block or a spliced fragment.
    Template { schema: SchemaId, complete: bool },
    /// A recursive or unresolved usage grants no concrete constraint.
    Unresolved,
}

#[derive(Clone, Debug)]
/// A named call on the active path to a parameter consumer.
pub struct ForwardingSite {
    /// Definition that contains this call.
    pub origin: (String, String),
    /// Original call key in that definition.
    pub range: text::TextRange,
}

#[derive(Clone, Debug)]
/// One source-ranged parameter usage with its invocation scope.
pub struct ParameterSite {
    /// Template containing this usage; forwarded definitions can share offsets.
    pub origin: (String, String),
    /// Forwarding calls from the innermost site back to the root.
    pub via: Vec<ForwardingSite>,
    /// Scalar matcher, key or Template consumption.
    pub domain: Domain,
    /// The unique consuming scalar field, before its union matcher is flattened.
    pub scalar_field: Option<rules::ir::FieldId>,
    /// Severity of the consuming field when this argument fails validation.
    pub severity: rules::source::Severity,
    /// Definition-side token with forwarded substitutions.
    pub token: TemplateToken,
    /// Scope registers at the usage site.
    pub state: ScopeState,
    /// Bound physical siblings, including query dependencies inside Pattern holes.
    pub query_context: crate::query::OwnedQueryContext,
}

#[allow(clippy::too_many_arguments)]
/// Interpreters active branches, leaving the selected parameter unbound.
/// Returns a checkpoint error immediately if cancellation is requested.
pub fn parameter_sites<E>(
    ir: &rules::ir::RulesIr,
    facts: &dyn rules::ir::SymbolFacts,
    kind: &str,
    name: &str,
    parameter: &str,
    bindings: &BTreeMap<String, String>,
    state: ScopeState,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<Analysis<Vec<ParameterSite>>, E> {
    parameter_sites_with(
        ir, facts, kind, name, parameter, bindings, state, false, 262_144, None, checkpoint,
    )
}

#[allow(clippy::too_many_arguments)]
/// Same semantic goal with an explicit query-local work budget for audits and interactive policy.
pub fn parameter_sites_with_budget<E>(
    ir: &rules::ir::RulesIr,
    facts: &dyn rules::ir::SymbolFacts,
    kind: &str,
    name: &str,
    parameter: &str,
    bindings: &BTreeMap<String, String>,
    state: ScopeState,
    nodes: usize,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<Analysis<Vec<ParameterSite>>, E> {
    parameter_sites_with(
        ir, facts, kind, name, parameter, bindings, state, false, nodes, None, checkpoint,
    )
}

#[allow(clippy::too_many_arguments)]
/// Interpreters active branches for syntactic symbol indexing, including preview blocks.
/// Preview writes are declarations for navigation even though they do not execute.
/// Returns a checkpoint error immediately if cancellation is requested.
pub fn parameter_symbol_sites<E>(
    ir: &rules::ir::RulesIr,
    facts: &dyn rules::ir::SymbolFacts,
    kind: &str,
    name: &str,
    parameter: &str,
    bindings: &BTreeMap<String, String>,
    state: ScopeState,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<Analysis<Vec<ParameterSite>>, E> {
    parameter_sites_with(
        ir, facts, kind, name, parameter, bindings, state, true, 262_144, None, checkpoint,
    )
}

/// Binding-aware query shared by editing and syntactic symbol consumers.
#[allow(clippy::too_many_arguments)]
pub fn parameter_sites_with_inputs<E>(
    ir: &rules::ir::RulesIr,
    facts: &dyn rules::ir::SymbolFacts,
    kind: &str,
    name: &str,
    parameter: &str,
    inputs: &BindingInputs,
    state: ScopeState,
    include_display_only: bool,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<Analysis<Vec<ParameterSite>>, E> {
    parameter_sites_with(
        ir,
        facts,
        kind,
        name,
        parameter,
        &inputs.values,
        state,
        include_display_only,
        262_144,
        Some(&inputs.present),
        checkpoint,
    )
}

#[allow(clippy::too_many_arguments)]
fn parameter_sites_with<E>(
    ir: &rules::ir::RulesIr,
    facts: &dyn rules::ir::SymbolFacts,
    kind: &str,
    name: &str,
    parameter: &str,
    bindings: &BTreeMap<String, String>,
    state: ScopeState,
    include_display_only: bool,
    nodes: usize,
    present: Option<&BTreeSet<String>>,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<Analysis<Vec<ParameterSite>>, E> {
    let environment = bindings
        .iter()
        .filter(|(key, _)| key.as_str() != parameter)
        .map(|(key, value)| (key.clone(), vec![TemplateFragment::Literal(value.clone())]))
        .collect();
    let mut interpreter = Interpreter {
        ir,
        facts,
        parameter,
        checkpoint,
        coverage: AnalysisCoverage::default(),
        sites: Vec::new(),
        required: RequiredParameters::default(),
        completed: HashSet::new(),
        visiting: HashSet::new(),
        budget: nodes,
        all_branches: false,
        include_display_only,
        origin: (String::new(), String::new()),
    };
    interpreter.call(
        kind,
        name,
        &environment,
        &present
            .cloned()
            .unwrap_or_else(|| bindings.keys().cloned().collect()),
        state,
    )?;
    if bindings.values().any(|value| value.contains('$')) {
        interpreter
            .coverage
            .residuals
            .insert(crate::analysis::ResidualReason::TextInterpretation);
    }
    Ok(Analysis {
        value: interpreter.sites,
        coverage: interpreter.coverage,
    })
}

/// Inspects every definition-side branch before invocation bindings are known.
/// Returns a checkpoint error immediately if cancellation is requested.
pub fn definition_parameter_sites<E>(
    ir: &rules::ir::RulesIr,
    facts: &dyn rules::ir::SymbolFacts,
    kind: &str,
    name: &str,
    parameter: &str,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<Analysis<Vec<ParameterSite>>, E> {
    let mut interpreter = Interpreter {
        ir,
        facts,
        parameter,
        checkpoint,
        coverage: AnalysisCoverage::default(),
        sites: Vec::new(),
        required: RequiredParameters::default(),
        completed: HashSet::new(),
        visiting: HashSet::new(),
        budget: 262_144,
        all_branches: true,
        include_display_only: false,
        origin: (String::new(), String::new()),
    };
    interpreter.call(
        kind,
        name,
        &Environment::new(),
        &BTreeSet::new(),
        ScopeState::initial(crate::ScopeValue::Unknown),
    )?;
    Ok(Analysis {
        value: interpreter.sites,
        coverage: interpreter.coverage,
    })
}

/// Collects substitutions that remain unbound in active invocation branches.
/// Returns a checkpoint error immediately if cancellation is requested.
pub fn missing_parameters<E>(
    ir: &rules::ir::RulesIr,
    facts: &dyn rules::ir::SymbolFacts,
    kind: &str,
    name: &str,
    bindings: &BTreeMap<String, String>,
    state: ScopeState,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<Analysis<BTreeSet<String>>, E> {
    missing_parameters_with_inputs(
        ir,
        facts,
        kind,
        name,
        &BindingInputs::concrete(bindings),
        state,
        checkpoint,
    )
}

/// Missing text reads in active branches; present holes activate guards but are not missing keys.
#[allow(clippy::too_many_arguments)]
pub fn missing_parameters_with_inputs<E>(
    ir: &rules::ir::RulesIr,
    facts: &dyn rules::ir::SymbolFacts,
    kind: &str,
    name: &str,
    inputs: &BindingInputs,
    state: ScopeState,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<Analysis<BTreeSet<String>>, E> {
    let active = active_requirements(ir, facts, kind, name, inputs, state, checkpoint)?;
    let mut missing = active.value.missing;
    missing.extend(active.value.missing_in_calls.into_values().flatten());
    Ok(Analysis {
        value: missing,
        coverage: active.coverage,
    })
}

fn active_requirements<E>(
    ir: &rules::ir::RulesIr,
    facts: &dyn rules::ir::SymbolFacts,
    kind: &str,
    name: &str,
    inputs: &BindingInputs,
    state: ScopeState,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<Analysis<RequiredParameters>, E> {
    let bindings = &inputs.values;
    let env = bindings
        .iter()
        .map(|(key, value)| (key.clone(), vec![TemplateFragment::Literal(value.clone())]))
        .collect();
    let mut interpreter = Interpreter {
        ir,
        facts,
        parameter: "",
        checkpoint,
        coverage: AnalysisCoverage::default(),
        sites: Vec::new(),
        required: RequiredParameters::default(),
        completed: HashSet::new(),
        visiting: HashSet::new(),
        budget: 262_144,
        all_branches: false,
        // A tooltip still compiles named scripts. Only execution checks
        // (such as the caller's scope) may ignore its effects.
        include_display_only: true,
        origin: (String::new(), String::new()),
    };
    interpreter.call(kind, name, &env, &inputs.present, state)?;
    Ok(Analysis {
        value: interpreter.required,
        coverage: interpreter.coverage,
    })
}

/// Shared definition-side and active-call requiredness, including original spelling.
#[derive(Clone, Debug, Default)]
pub struct RequiredParameters {
    pub unconditional: BTreeSet<String>,
    /// Missing arguments of the public invocation.
    pub missing: BTreeSet<String>,
    /// Arguments omitted by a wrapper, grouped by the actual callee.
    pub missing_in_calls: BTreeMap<String, BTreeSet<String>>,
    /// A nested argument map is rejected before its body can be read.
    pub rejected_call: bool,
}

impl RequiredParameters {
    /// Both public and internal calls must have valid bindings.
    pub fn has_binding_error(&self) -> bool {
        !self.missing.is_empty() || !self.missing_in_calls.is_empty() || self.rejected_call
    }
}

/// The authoritative required-argument inference for both direct invocations and
/// empty-argument query eligibility. Nested eligibility requests defer rather
/// than starting a recursive query/call interpreter.
#[allow(clippy::too_many_arguments)]
pub fn required_parameters_with_inputs<E>(
    ir: &rules::ir::RulesIr,
    facts: &dyn rules::ir::SymbolFacts,
    kind: &str,
    name: &str,
    inputs: &BindingInputs,
    state: ScopeState,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<Analysis<RequiredParameters>, E> {
    checkpoint()?;
    let Some(memo) = facts.shared_template_memo() else {
        return required_parameters_uncached(ir, facts, kind, name, inputs, state, checkpoint);
    };
    let key = format!(
        "required:{}:{}:{inputs:?}:{state:?}",
        kind.to_ascii_lowercase(),
        name
    );
    if let Some(cached) = memo.get::<CachedRequired>(&key)
        && cached.reads.validate_and_replay(facts, checkpoint)?
    {
        return Ok(cached.checked.clone());
    }
    let recording = crate::memo::RecordingFacts::new(facts);
    let checked =
        required_parameters_uncached(ir, &recording, kind, name, inputs, state, checkpoint)?;
    let reads = recording.finish();
    checkpoint()?;
    if checked.coverage.is_complete() {
        let bytes = reads
            .bytes()
            .saturating_add(
                checked
                    .value
                    .missing
                    .iter()
                    .chain(&checked.value.unconditional)
                    .chain(checked.value.missing_in_calls.keys())
                    .chain(checked.value.missing_in_calls.values().flatten())
                    .map(|s| s.len() + 64)
                    .sum::<usize>(),
            )
            .saturating_add(512);
        memo.replace(
            key,
            Arc::new(CachedRequired {
                checked: checked.clone(),
                reads,
            }),
            bytes,
        );
    }
    Ok(checked)
}

struct CachedRequired {
    checked: Analysis<RequiredParameters>,
    reads: crate::memo::Receipts,
}

#[allow(clippy::too_many_arguments)]
fn required_parameters_uncached<E>(
    ir: &rules::ir::RulesIr,
    facts: &dyn rules::ir::SymbolFacts,
    kind: &str,
    name: &str,
    inputs: &BindingInputs,
    state: ScopeState,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<Analysis<RequiredParameters>, E> {
    let suppressed = RequirednessFacts {
        facts,
        dependent: std::cell::Cell::new(false),
    };
    let Analysis {
        mut value,
        mut coverage,
    } = active_requirements(ir, &suppressed, kind, name, inputs, state, checkpoint)?;
    if !facts.facts_complete() {
        coverage.limits.insert(AnalysisLimit::FactStability);
    }
    if suppressed.dependent.get() {
        coverage.limits.insert(AnalysisLimit::DependentQuery);
    }
    let mut unconditional = BTreeSet::new();
    if let Some(template) = ir
        .type_by_name(kind)
        .and_then(|ty| facts.template(ty, name))
    {
        if let Some(reads) = direct_reads(&template.program, None, &mut 262_144, checkpoint)? {
            unconditional = reads.difference(&inputs.present).cloned().collect();
        } else {
            coverage.limits.insert(AnalysisLimit::Nodes);
        }
    } else {
        coverage.limits.insert(AnalysisLimit::UnavailableTemplate);
    }
    value.missing.extend(unconditional.iter().cloned());
    value.unconditional = unconditional;
    Ok(Analysis { value, coverage })
}

/// Keep signatures, forwarded operands and reparsed argument maps on the
/// same bounded interpretation of optional segments and bare placeholders.
pub(super) fn direct_reads<E>(
    program: &TemplateProgram,
    active: Option<&BTreeSet<String>>,
    remaining: &mut usize,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<Option<BTreeSet<String>>, E> {
    let mut error = None;
    let reads = program.reads_with_checkpoint(active, &mut || {
        if let Err(failure) = checkpoint() {
            error = Some(failure);
            return true;
        }
        if *remaining == 0 {
            return true;
        }
        *remaining -= 1;
        false
    });
    if let Some(error) = error {
        return Err(error);
    }
    Ok(reads)
}

struct RequirednessFacts<'a> {
    facts: &'a dyn rules::ir::SymbolFacts,
    dependent: std::cell::Cell<bool>,
}
impl rules::ir::SymbolFacts for RequirednessFacts<'_> {
    fn asset_member(&self, category: &str, name: &str) -> Option<bool> {
        self.facts.asset_member(category, name)
    }
    fn facts_complete(&self) -> bool {
        self.facts.facts_complete()
    }
    fn type_member(&self, ty: rules::ir::TypeId, name: &str) -> bool {
        self.facts.type_member(ty, name)
    }
    fn type_subtype_member(
        &self,
        ty: rules::ir::TypeId,
        subtype: rules::ir::Symbol,
        name: &str,
    ) -> bool {
        self.facts.type_subtype_member(ty, subtype, name)
    }
    fn template(
        &self,
        ty: rules::ir::TypeId,
        name: &str,
    ) -> Option<Arc<rules::template::Template>> {
        self.facts.template(ty, name)
    }
    fn template_accepts_no_arguments(
        &self,
        _: rules::ir::TypeId,
        _: &str,
        _: &mut dyn FnMut() -> bool,
    ) -> Option<bool> {
        self.dependent.set(true);
        None
    }
}

type Environment = BTreeMap<String, Vec<TemplateFragment>>;

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
struct StateKey {
    kind: String,
    name: String,
    env: Environment,
    active: BTreeSet<String>,
    state: ScopeState,
}

#[derive(Clone)]
struct MemoSites {
    sites: Vec<ParameterSite>,
    coverage: AnalysisCoverage,
}

fn memo_key(state: &StateKey, parameter: &str, all_branches: bool, display: bool) -> String {
    // Source ranges remain in the key until all cached projections are fully relative.
    format!("{parameter}:{all_branches}:{display}:{state:?}")
}

enum Task {
    Call {
        via: Option<ForwardingSite>,
        kind: String,
        name: String,
        env: Arc<Environment>,
        active: Arc<BTreeSet<String>>,
        state: ScopeState,
    },
    Exit(StateKey, usize, Option<String>, Option<ForwardingSite>),
    Walk {
        schema: SchemaId,
        program: Arc<TemplateProgram>,
        block: usize,
        index: usize,
        env: Arc<Environment>,
        active: Arc<BTreeSet<String>>,
        state: ScopeState,
        cases: Option<Domain>,
        query_context: Arc<crate::query::OwnedQueryContext>,
        origin: (String, String),
    },
}

struct Interpreter<'a, E> {
    ir: &'a rules::ir::RulesIr,
    facts: &'a dyn rules::ir::SymbolFacts,
    parameter: &'a str,
    checkpoint: &'a mut dyn FnMut() -> Result<(), E>,
    coverage: AnalysisCoverage,
    sites: Vec<ParameterSite>,
    required: RequiredParameters,
    visiting: HashSet<StateKey>,
    completed: HashSet<StateKey>,
    budget: usize,
    all_branches: bool,
    include_display_only: bool,
    origin: (String, String),
}

struct Facts<'a>(&'a dyn rules::ir::SymbolFacts);
impl rules::ir::SymbolFacts for Facts<'_> {
    fn template_accepts_no_arguments(
        &self,
        ty: rules::ir::TypeId,
        name: &str,
        checkpoint: &mut dyn FnMut() -> bool,
    ) -> Option<bool> {
        self.0.template_accepts_no_arguments(ty, name, checkpoint)
    }
    fn facts_complete(&self) -> bool {
        self.0.facts_complete()
    }
    fn type_member(&self, id: rules::ir::TypeId, name: &str) -> bool {
        self.0.type_member(id, name)
    }
    fn type_subtype_member(
        &self,
        id: rules::ir::TypeId,
        subtype: rules::ir::Symbol,
        name: &str,
    ) -> bool {
        self.0.type_subtype_member(id, subtype, name)
    }
}

fn active_program_context(
    program: &TemplateProgram,
    block: usize,
    env: &Environment,
    active: &BTreeSet<String>,
    all_branches: bool,
    parameter: &str,
) -> crate::query::OwnedQueryContext {
    let mut context = crate::query::OwnedQueryContext::default();
    let mut pending = vec![block];
    while let Some(block) = pending.pop() {
        for instruction in program.blocks[block].iter() {
            match instruction {
                TemplateInstruction::Dispatch(property) => {
                    let key_token = substitute(&property.key, env);
                    let Some(key) = literal(&key_token) else {
                        if !key_token.fragments.iter().any(|fragment| matches!(fragment, TemplateFragment::Parameter {name,..} if name.as_ref() == parameter)) {
                            context.unknown_key = true;
                        }
                        continue;
                    };
                    let value = match &property.value {
                        TemplateOperand::Scalar(value) => literal(&substitute(value, env))
                            .map_or(crate::query::OwnedSibling::Deferred, |text| {
                                crate::query::OwnedSibling::Scalar(text.into())
                            }),
                        TemplateOperand::Block(_) => crate::query::OwnedSibling::Invalid,
                    };
                    context.insert(key, value);
                }
                TemplateInstruction::When { .. } if all_branches => context.unknown_key = true,
                TemplateInstruction::When {
                    name,
                    negated,
                    block,
                } if active.contains(name.as_ref()) != *negated => pending.push(*block),
                TemplateInstruction::Consume(_) | TemplateInstruction::Recover(_) => {
                    context.unknown_key = true
                }
                _ => {}
            }
        }
    }
    context
}

fn matcher_has_query(ir: &rules::ir::RulesIr, matcher: MatcherId) -> bool {
    match ir.matcher(matcher) {
        Matcher::Query(_) => true,
        Matcher::Union(items) => items.iter().any(|item| matcher_has_query(ir, *item)),
        Matcher::Pattern(parts) => parts.iter().any(|part| matches!(part, rules::ir::PatternPart::Hole(matcher) if matcher_has_query(ir, *matcher))),
        _ => false,
    }
}

fn query_value_domain(
    ir: &rules::ir::RulesIr,
    matchers: &[MatcherId],
    facts: &dyn rules::ir::SymbolFacts,
    context: &impl rules::query::QueryContext,
) -> Domain {
    let mut pending = matchers.to_vec();
    let mut result = Vec::new();
    let mut visited = BTreeSet::new();
    while let Some(matcher) = pending.pop() {
        if !visited.insert(matcher) {
            continue;
        }
        match ir.matcher(matcher) {
            Matcher::Query(query)
                if query.projection == rules::ir::QueryProjection::Values
                    || query.selector.is_some() =>
            {
                let selection = ir.query_fields(query, &Facts(facts), context);
                if selection.state == rules::query::QueryState::Deferred {
                    return Domain::Unresolved;
                }
                if selection.state == rules::query::QueryState::Resolved {
                    // Retain the original query and source-field provenance. The site
                    // carries its physical sibling context for all later projections.
                    result.push(matcher);
                }
            }
            Matcher::Union(items) => pending.extend(items.iter().rev().copied()),
            _ => result.push(matcher),
        }
    }
    result.sort_unstable();
    result.dedup();
    Domain::Value(result)
}

/// Returns the Template type referenced by a matcher.
pub fn template_kind(ir: &rules::ir::RulesIr, matcher: MatcherId) -> Option<String> {
    rules::template::template_key_type(ir, matcher, &mut || false)
        .map(|type_id| ir.strings().resolve(ir.type_info(type_id).name).to_owned())
}

fn forward_program(
    program: &TemplateProgram,
    block: usize,
    env: &Environment,
    active: &BTreeSet<String>,
    out: &mut Environment,
    child_active: &mut BTreeSet<String>,
) -> bool {
    let mut pending = vec![(block, 0)];
    while let Some((block, index)) = pending.pop() {
        let Some(instruction) = program.blocks[block].get(index) else {
            continue;
        };
        pending.push((block, index + 1));
        match instruction {
            TemplateInstruction::When {
                name,
                negated,
                block,
            } if active.contains(name.as_ref()) != *negated => pending.push((*block, 0)),
            TemplateInstruction::Consume(token) if token.fragments.iter().any(|fragment| {
                matches!(fragment, TemplateFragment::Parameter { name, .. } if active.contains(name.as_ref()))
            }) => return false,
            TemplateInstruction::Dispatch(property) => {
                if let Some(key) = literal(&substitute(&property.key, env))
                    && let TemplateOperand::Scalar(value) = &property.value
                {
                    if out.contains_key(&key) {
                        continue;
                    }
                    let token = substitute(value, env);
                    let present = value.fragments.iter().all(|fragment| match fragment {
                        TemplateFragment::Literal(_) => true,
                        TemplateFragment::Parameter { name, .. } => active.contains(name.as_ref()),
                    });
                    if present {
                        child_active.insert(key.clone());
                    }
                    out.insert(key, token.fragments);
                }
            }
            _ => {}
        }
    }
    true
}

fn substitute(token: &TemplateToken, env: &Environment) -> TemplateToken {
    let mut token = token.clone();
    token.fragments = token
        .fragments
        .iter()
        .flat_map(|fragment| match fragment {
            TemplateFragment::Parameter { name, .. } => env
                .get(name.as_ref())
                .cloned()
                .unwrap_or_else(|| vec![fragment.clone()]),
            TemplateFragment::Literal(_) => vec![fragment.clone()],
        })
        .collect();
    token
}

fn literal(token: &TemplateToken) -> Option<String> {
    token
        .fragments
        .iter()
        .map(|fragment| match fragment {
            TemplateFragment::Literal(text) => Some(text.as_str()),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()
        .map(|parts| parts.concat())
}

/// Body schema declared by the Template implementation of a type.
pub fn template_body(ir: &rules::ir::RulesIr, type_id: rules::ir::TypeId) -> Option<SchemaId> {
    let template = ir.template_trait()?;
    ir.type_info(type_id)
        .trait_impls
        .iter()
        .filter(|implementation| implementation.trait_id == template)
        .find_map(|implementation| {
            implementation
                .arguments
                .iter()
                .find_map(|(name, argument)| {
                    if ir.strings.resolve(*name) != "body" {
                        return None;
                    }
                    match argument {
                        rules::ir::TraitArgument::Text(body) => {
                            ir.schema_by_name(ir.strings.resolve(*body))
                        }
                        _ => None,
                    }
                })
        })
}

#[cfg(test)]
mod tests;
