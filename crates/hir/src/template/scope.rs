//! Entry-scope projections over the shared Template arena, with explicit Any/All continuations.
use crate::analysis::{Analysis, AnalysisCoverage, AnalysisLimit, ResidualReason, Validation};
use crate::{ScopeState, ScopeValue};
use rules::ir::{FieldValue, Matcher, RulesIr, SchemaId, Shape, SymbolFacts};
use rules::template::{
    TemplateFragment, TemplateInstruction, TemplateOperand, TemplateProgram, TemplateToken,
};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    rc::Rc,
    sync::Arc,
};

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
struct StateKey {
    // Scheduled blocks share the arguments of their enclosing invocation.
    // Only the registers can change when entering a child scope.
    call: Rc<Invocation>,
    state: ScopeState,
}
#[derive(Debug, Eq, PartialEq, Hash)]
struct Invocation {
    kind: String,
    name: String,
    values: BTreeMap<String, String>,
    present: Option<BTreeMap<String, Presence>>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
enum Presence {
    Supplied,
    Conditional,
}

impl StateKey {
    fn supplied(&self, name: &str) -> Option<bool> {
        match self.call.present.as_ref()?.get(name) {
            Some(Presence::Supplied) => Some(true),
            Some(Presence::Conditional) => None,
            None => Some(false),
        }
    }
}

#[derive(Clone)]
struct ScopeMemo {
    value: Validation,
    coverage: AnalysisCoverage,
    reads: ScopeReads,
}
#[derive(Clone, Default)]
struct ScopeReads {
    conditions: BTreeSet<String>,
    dynamic: bool,
    root: bool,
    needs_fragment: bool,
}
impl ScopeReads {
    fn merge(&mut self, other: &Self) {
        self.conditions.extend(other.conditions.iter().cloned());
        self.dynamic |= other.dynamic;
        self.root |= other.root;
        self.needs_fragment |= other.needs_fragment;
    }
}
fn memo_key(key: &StateKey) -> String {
    format!("template:scope:{key:?}")
}
/// Every operator has one earlier parent. Children can arrive in any order:
/// Invalid decides All, Valid decides Any, and Unknown beats only the identity.
#[derive(Clone, Copy)]
enum Join {
    All,
    Any,
}

struct Constraint {
    parent: usize,
    join: Join,
    result: Validation,
}

impl Constraint {
    fn new(parent: usize, join: Join) -> Self {
        let result = match join {
            Join::All => Validation::Valid,
            Join::Any => Validation::Invalid,
        };
        Self {
            parent,
            join,
            result,
        }
    }

    fn include(&mut self, value: Validation) {
        let decisive = match self.join {
            Join::All => Validation::Invalid,
            Join::Any => Validation::Valid,
        };
        if value == decisive || (value == Validation::Unknown && self.result != decisive) {
            self.result = value;
        }
    }
}
enum Task {
    Call {
        key: StateKey,
        target: usize,
    },
    Exit(StateKey, usize),
    FinishEntry(usize),
    Block {
        program: Arc<TemplateProgram>,
        block: usize,
        schema: SchemaId,
        key: StateKey,
        target: usize,
    },
}

/// Scope-only result. Entry and ROOT are independent registers, but a command
/// can constrain the pair (e.g. province and country overloads of one trigger).
#[derive(Clone, Debug, Default)]
pub struct EntryScopeSummary {
    /// Scopes not independently rejected by unconditional statements.
    pub possible: Vec<String>,
    /// Allowed ROOT types for each entry that imposes a restriction. Omitted
    /// entries in `possible` accept any root not ruled out by the caller.
    pub roots_by_entry: BTreeMap<String, Vec<String>>,
    /// At least one otherwise possible entry failed for every possible ROOT.
    pub root_conflict: bool,
    /// Guards whose presence is unknown in the definition-side projection.
    pub conditions: BTreeSet<String>,
    /// Whether an unbound key can select another command or scope.
    pub dynamic: bool,
}

impl EntryScopeSummary {
    /// Approximate extra heap usage of the conditional ROOT constraints.
    pub fn root_bytes(&self) -> usize {
        self.roots_by_entry
            .iter()
            .map(|(scope, roots)| {
                scope.len() + 96 + roots.iter().map(|r| r.len() + 32).sum::<usize>()
            })
            .sum()
    }
}

const SCOPE_WORK: usize = 262_144;

/// Checks the actual call's scope. Supplied holes activate guards without supplying text.
#[allow(clippy::too_many_arguments)]
pub fn check_scope<E>(
    ir: &RulesIr,
    facts: &dyn SymbolFacts,
    kind: &str,
    name: &str,
    inputs: &crate::template::BindingInputs,
    state: ScopeState,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<Analysis<Validation>, E> {
    let mut remaining = SCOPE_WORK;
    let (reads, mut result) = solve(
        ir,
        facts,
        StateKey {
            call: Rc::new(Invocation {
                kind: kind.to_ascii_lowercase(),
                name: name.to_owned(),
                values: inputs.values.clone(),
                present: Some(
                    inputs
                        .present
                        .iter()
                        .map(|name| (name.clone(), Presence::Supplied))
                        .collect(),
                ),
            }),
            state: state.clone(),
        },
        &mut remaining,
        &mut ScopeLookups::default(),
        checkpoint,
    )?;
    // Spliced statements and local target saves depend on the ordered
    // siblings of the final expansion. Share diagnostics' validation with
    // the caller's actual registers. Display-only operands are skipped.
    if reads.needs_fragment
        && result.value != Validation::Invalid
        && result.coverage.is_complete()
        && let Some(ty) = ir.type_by_name(kind)
        && let Some(template) = facts.template(ty, name)
        && let Some(schema) = crate::template::template_body(ir, ty)
    {
        use crate::template_instance::{InstanceGoal, instantiate};
        // BindingInputs carries logical text. An argument passed through a
        // second call must remain one scalar until its final insertion site.
        let raw = inputs
            .values
            .iter()
            .filter(|(_, text)| {
                text.is_empty()
                    || text.contains(char::is_whitespace)
                    || text.contains(['=', '{', '}', '#', '"'])
            })
            .map(|(name, text)| {
                (
                    name.clone(),
                    format!("\"{}\"", parser::encode_quoted_script_text(text)),
                )
            })
            .collect();
        let instance = instantiate(
            ir,
            facts,
            template,
            &inputs.values,
            &raw,
            &inputs.present,
            schema,
            state,
            &[],
            InstanceGoal::Validation(text::UiLanguage::English),
            &mut || checkpoint(),
        )?;
        result.coverage.merge(&instance.coverage);
        if instance
            .evidence
            .iter()
            .any(|issue| issue.kind == crate::checking::IssueKind::Scope)
        {
            result.value = Validation::Invalid;
        } else if !instance.coverage.is_known() {
            result.value = Validation::Unknown;
        } else if result
            .coverage
            .residuals
            .iter()
            .all(|r| matches!(r, ResidualReason::Scope | ResidualReason::Interpretation))
        {
            // The parser has now seen the siblings after the splice. Absence
            // of a diagnostic alone is insufficient when FROM or a saved
            // target is still open, so verify each scope-dependent input.
            let confirmed = fragment_inputs_known(ir, facts, &instance.hir, checkpoint)?;
            result
                .coverage
                .residuals
                .remove(&ResidualReason::Interpretation);
            if confirmed {
                result.coverage.residuals.remove(&ResidualReason::Scope);
                result.value = Validation::Valid;
            } else {
                result.coverage.residuals.insert(ResidualReason::Scope);
                result.value = Validation::Unknown;
            }
        }
    }
    Ok(result)
}

fn fragment_inputs_known<E>(
    ir: &RulesIr,
    facts: &dyn SymbolFacts,
    hir: &crate::HirFile,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<bool, E> {
    use crate::checking;
    let display = checking::display_ranges(ir, hir);
    for fact in hir.field_facts() {
        checkpoint()?;
        if display.contains_descendant(fact.range) || fact.fields.is_empty() {
            continue;
        }
        let Some(p) = hir.property_at_key_range(fact.range) else {
            continue;
        };
        let Some(at) = hir.scope_fact_at(fact.range) else {
            return Ok(false);
        };
        let mut known = false;
        for &id in &fact.fields {
            if checking::field_scope_validation(ir, id, &at.state) != Validation::Valid {
                continue;
            }
            let field = ir.field(id);
            if matches!(
                ir.matcher(field.key),
                Matcher::Link | Matcher::Scope(_) | Matcher::ScopedEnum { .. }
            ) && checking::scalar_validation(ir, field.key, &p.key, &at.state, facts)
                != Validation::Valid
            {
                continue;
            }
            if let (FieldValue::Scalar(matcher), Some(v)) = (field.value, &p.scalar)
                && checking::matcher_has_scope(ir, matcher)
                && crate::is_ir_scope_link(ir, &v.value)
                && operand_scope(ir, facts, matcher, &v.value, &at.state, checkpoint)?.value
                    != Validation::Valid
            {
                continue;
            }
            known = true;
            break;
        }
        if !known {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Projects guaranteed entry requirements without treating unknown guards as unconditional.
/// Concrete argument forwarding still activates guards in callees when the argument is supplied.
pub fn entry_scopes<E>(
    ir: &RulesIr,
    facts: &dyn SymbolFacts,
    kind: &str,
    name: &str,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<Analysis<EntryScopeSummary>, E> {
    checkpoint()?;
    let Some(memo) = facts.entry_scope_memo() else {
        return entry_scopes_uncached(ir, facts, kind, name, checkpoint);
    };
    let key = format!("scope-entry:{}:{}", kind.to_ascii_lowercase(), name);
    if let Some(cached) = memo.get::<CachedEntryScopes>(&key)
        && cached.reads.validate_and_replay(facts, checkpoint)?
    {
        return Ok(cached.checked.clone());
    }
    let recording = crate::memo::RecordingFacts::new(facts);
    let checked = entry_scopes_uncached(ir, &recording, kind, name, checkpoint)?;
    let reads = recording.finish();
    checkpoint()?;
    // Missing/cyclic/recovered programs stay unresolved in an identical fact
    // view. Do not freeze a work-budget frontier that warm subqueries can advance.
    if !checked.coverage.limits.contains(&AnalysisLimit::Nodes) {
        let bytes = reads
            .bytes()
            .saturating_add(checked.value.root_bytes())
            .saturating_add(
                checked
                    .value
                    .conditions
                    .iter()
                    .map(|s| s.len() + 64)
                    .sum::<usize>(),
            )
            .saturating_add(1024);
        memo.replace(
            key,
            Arc::new(CachedEntryScopes {
                checked: checked.clone(),
                reads,
            }),
            bytes,
        );
    }
    Ok(checked)
}

struct CachedEntryScopes {
    checked: Analysis<EntryScopeSummary>,
    reads: crate::memo::Receipts,
}

fn entry_scopes_uncached<E>(
    ir: &RulesIr,
    facts: &dyn SymbolFacts,
    kind: &str,
    name: &str,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<Analysis<EntryScopeSummary>, E> {
    let mut summary = EntryScopeSummary::default();
    let mut coverage = AnalysisCoverage::default();
    // Only refine entries that read ROOT. Bound all speculative trials for
    // this definition together, independently of the regular entry checks.
    let mut trials = SCOPE_WORK;
    // With a separate entry memo these trials run under one new recorder.
    // A trial root has no bound arguments. Every nested call has a supplied
    // set (possibly empty), so it can never reuse a trial root's memo entry.
    let entry = if !ir.scopes.types.is_empty() && facts.entry_scope_memo().is_some() {
        ir.type_by_name(kind).and_then(|ty| {
            let schema = crate::template::template_body(ir, ty)?;
            let template = facts.template(ty, name)?;
            Some((Arc::clone(&template.program), schema))
        })
    } else {
        None
    };
    let mut lookups = ScopeLookups {
        entry,
        repeated: true,
        ..ScopeLookups::default()
    };
    let call = Rc::new(Invocation {
        kind: kind.to_ascii_lowercase(),
        name: name.to_owned(),
        values: BTreeMap::new(),
        present: None,
    });
    for scope in &ir.scopes.types {
        checkpoint()?;
        let scope = ir.strings().resolve(*scope);
        let mut state = ScopeState::initial(ScopeValue::known_single(scope));
        state.root = ScopeValue::Unknown;
        let mut key = StateKey {
            call: Rc::clone(&call),
            state,
        };
        let mut remaining = SCOPE_WORK;
        let (part, result) = solve(
            ir,
            facts,
            key.clone(),
            &mut remaining,
            &mut lookups,
            checkpoint,
        )?;
        summary.conditions.extend(part.conditions);
        summary.dynamic |= part.dynamic;
        if result.value == Validation::Invalid {
            coverage.merge(&result.coverage);
            continue;
        }
        if part.root && result.coverage.is_complete() {
            let mut roots = Vec::new();
            let mut refined = AnalysisCoverage::default();
            for root in &ir.scopes.types {
                checkpoint()?;
                let root = ir.strings().resolve(*root);
                key.state.root = ScopeValue::known_single(root);
                let (_, trial) = solve(
                    ir,
                    facts,
                    key.clone(),
                    &mut trials,
                    &mut lookups,
                    checkpoint,
                )?;
                refined.merge(&trial.coverage);
                if !refined.is_complete() {
                    break;
                }
                if trial.value != Validation::Invalid {
                    roots.push(root.to_owned());
                }
            }
            coverage.merge(&refined);
            if !refined.is_complete() {
                // Partial enumeration must never restrict the caller.
                coverage.merge(&result.coverage);
            } else if roots.is_empty() {
                summary.root_conflict = true;
                continue;
            } else if roots.len() < ir.scopes.types.len() {
                summary.roots_by_entry.insert(scope.to_owned(), roots);
            }
        } else {
            coverage.merge(&result.coverage);
        }
        summary.possible.push(scope.to_owned());
    }
    Ok(Analysis {
        value: summary,
        coverage,
    })
}

fn value<'a>(
    token: &'a TemplateToken,
    values: &'a BTreeMap<String, String>,
) -> Option<Cow<'a, str>> {
    if let [part] = token.fragments.as_slice() {
        return match part {
            TemplateFragment::Literal(text) => Some(Cow::Borrowed(text)),
            TemplateFragment::Parameter { name, .. } => values
                .get(name.as_ref())
                .map(|text| Cow::Borrowed(text.as_str())),
        };
    }
    token
        .fragments
        .iter()
        .map(|part| match part {
            TemplateFragment::Literal(text) => Some(text.as_str()),
            TemplateFragment::Parameter { name, .. } => {
                values.get(name.as_ref()).map(String::as_str)
            }
        })
        .collect::<Option<String>>()
        .map(Cow::Owned)
}

fn reads_root(ir: &RulesIr, spelling: &str) -> bool {
    spelling.split('.').any(|part| {
        ir.scopes
            .register(ir.strings(), part)
            .is_some_and(|(register, _)| register.role == rules::source::RegisterRole::Root)
    })
}

#[derive(Default)]
struct Arguments {
    present: BTreeMap<String, Presence>,
    values: BTreeMap<String, String>,
}

/// A guarded argument may be the first occurrence. Until its guard is
/// known, a later unconditional argument proves presence but not its value.
fn forwarded_arguments<E>(
    program: &TemplateProgram,
    operand: &TemplateOperand,
    key: &StateKey,
    remaining: &mut usize,
    coverage: &mut AnalysisCoverage,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<Option<Arguments>, E> {
    let mut args = Arguments::default();
    let TemplateOperand::Block(block) = operand else {
        return Ok(Some(args));
    };
    let mut pending = vec![(program.blocks[*block].iter(), false)];
    while let Some((items, conditional)) = pending.last_mut() {
        let Some(item) = items.next() else {
            pending.pop();
            continue;
        };
        checkpoint()?;
        if *remaining == 0 {
            coverage.limits.insert(AnalysisLimit::Nodes);
            return Ok(None);
        }
        *remaining -= 1;
        let conditional = *conditional;
        match item {
            TemplateInstruction::Dispatch(argument) => {
                let Some(name) = value(&argument.key, &key.call.values) else {
                    coverage.residuals.insert(ResidualReason::DynamicKey);
                    return Ok(None);
                };
                let name = name.into_owned();
                if conditional {
                    args.present.entry(name).or_insert(Presence::Conditional);
                } else if args
                    .present
                    .insert(name.clone(), Presence::Supplied)
                    .is_none()
                    && let TemplateOperand::Scalar(token) = &argument.value
                    && let Some(text) = value(token, &key.call.values)
                {
                    args.values.insert(name, text.into_owned());
                }
            }
            TemplateInstruction::When {
                name,
                negated,
                block,
            } => {
                let active = key.supplied(name).map(|present| present != *negated);
                if active != Some(false) {
                    pending.push((
                        program.blocks[*block].iter(),
                        conditional || active.is_none(),
                    ));
                }
            }
            TemplateInstruction::Consume(_) | TemplateInstruction::Recover(_) => {
                // A splice can change the argument map in either direction.
                coverage.residuals.insert(ResidualReason::Binding);
                return Ok(None);
            }
        }
    }
    Ok(Some(args))
}

/// Only a scope-dependent rejection constrains the caller. In particular,
/// a misspelt enum, unsupported register or bad ID must not make a definition
/// impossible to enter. Check all matcher arms, including non-scope ones.
fn operand_scope<E>(
    ir: &RulesIr,
    facts: &dyn SymbolFacts,
    matcher: rules::ir::MatcherId,
    text: &str,
    state: &ScopeState,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<Analysis<Validation>, E> {
    let mut checked = crate::checking::scalar_validation_cancellable(
        ir, matcher, text, state, facts, checkpoint,
    )?;
    if checked.value == Validation::Invalid {
        let neutral = crate::checking::scalar_validation_cancellable(
            ir,
            matcher,
            text,
            &ScopeState::initial(ScopeValue::Unknown),
            facts,
            checkpoint,
        )?;
        if !neutral.coverage.residuals.contains(&ResidualReason::Scope) {
            checked.value = Validation::Unknown;
            checked.coverage.merge(&neutral.coverage);
        }
    }
    Ok(checked)
}

fn append(nodes: &mut Vec<Constraint>, parent: usize, join: Join) -> usize {
    let id = nodes.len();
    nodes.push(Constraint::new(parent, join));
    id
}

/// Field dispatch and recognition of a register spelling do not depend on
/// the trial's ROOT or entry scope. Keep them only for this one facts view:
/// the first lookup still goes through the recording view and every trial
/// still validates operands and link transitions against its own registers.
#[derive(Default)]
struct ScopeLookups {
    entry: Option<(Arc<TemplateProgram>, SchemaId)>,
    dispatch: DispatchLookups,
    links: HashMap<String, bool>,
    repeated: bool,
}

type MatchingFields = HashMap<String, Vec<rules::ir::FieldId>>;

#[derive(Default)]
struct DispatchLookups {
    tables: HashMap<(SchemaId, Shape), MatchingFields>,
    stored: usize,
}

impl DispatchLookups {
    fn fields(
        &mut self,
        ir: &RulesIr,
        facts: &dyn SymbolFacts,
        schema: SchemaId,
        spelling: &str,
        shape: Shape,
    ) -> Cow<'_, [rules::ir::FieldId]> {
        let find = || crate::checking::field_candidates(ir, schema, spelling, shape, facts);
        let key = (schema, shape);
        if self.stored >= 4096 || spelling.len() > 256 {
            return self
                .tables
                .get(&key)
                .and_then(|names| names.get(spelling))
                .map_or_else(|| Cow::Owned(find()), |ids| Cow::Borrowed(ids.as_slice()));
        }
        let names = self.tables.entry(key).or_default();
        if !names.contains_key(spelling) {
            let ids = find();
            if ids.len() > 64 {
                return Cow::Owned(ids);
            }
            self.stored += 1;
            names.insert(spelling.to_owned(), ids);
        }
        Cow::Borrowed(&names[spelling])
    }
}

fn is_link(ir: &RulesIr, text: &str, links: &mut HashMap<String, bool>) -> bool {
    if let Some(&answer) = links.get(text) {
        return answer;
    }
    let answer = crate::is_ir_scope_link(ir, text);
    if links.len() < 4096 && text.len() <= 256 {
        links.insert(text.to_owned(), answer);
    }
    answer
}

fn solve<E>(
    ir: &RulesIr,
    facts: &dyn SymbolFacts,
    root: StateKey,
    remaining: &mut usize,
    lookups: &mut ScopeLookups,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<(ScopeReads, Analysis<Validation>), E> {
    let mut coverage = AnalysisCoverage::default();
    let mut summary = ScopeReads::default();
    let shared_memo = facts.template_memo();
    let mut nodes = vec![Constraint::new(0, Join::All)];
    let mut memo = HashMap::<StateKey, Arc<ScopeMemo>>::new();
    let mut visiting = HashSet::new();
    let mut parents = Vec::new();
    let mut work = vec![Task::Call {
        key: root,
        target: 0,
    }];
    while let Some(task) = work.pop() {
        checkpoint()?;
        if *remaining == 0 {
            coverage.limits.insert(AnalysisLimit::Nodes);
            break;
        }
        *remaining -= 1;
        match task {
            Task::FinishEntry(id) => {
                // Preserve the ordinary call/exit work and checkpoint counts.
                fold(&mut nodes, id, checkpoint)?;
            }
            Task::Exit(key, id) => {
                let verdict = fold(&mut nodes, id, checkpoint)?;
                let cached = Arc::new(ScopeMemo {
                    value: verdict,
                    coverage,
                    reads: summary,
                });
                if cached.coverage.is_complete()
                    && let Some(shared) = &shared_memo
                {
                    let bytes = 256
                        + cached
                            .reads
                            .conditions
                            .iter()
                            .map(|value| value.len() + 24)
                            .sum::<usize>();
                    shared.insert(memo_key(&key), cached.clone(), bytes);
                }
                (summary, coverage) = parents.pop().expect("one frame per scope call");
                summary.merge(&cached.reads);
                coverage.merge(&cached.coverage);
                visiting.remove(&key);
                memo.insert(key, cached);
            }
            Task::Call { key, target } => {
                if key.call.present.is_none()
                    && let Some((program, schema)) = &lookups.entry
                {
                    let body = append(&mut nodes, target, Join::All);
                    work.push(Task::FinishEntry(body));
                    work.push(Task::Block {
                        program: Arc::clone(program),
                        block: 0,
                        schema: *schema,
                        key,
                        target: body,
                    });
                    continue;
                }
                if visiting.contains(&key) {
                    coverage.limits.insert(AnalysisLimit::RecursiveState);
                    nodes[target].include(Validation::Unknown);
                    continue;
                }
                if let Some(cached) = memo
                    .get(&key)
                    .cloned()
                    .or_else(|| shared_memo.as_ref()?.get::<ScopeMemo>(&memo_key(&key)))
                {
                    nodes[target].include(cached.value);
                    coverage.merge(&cached.coverage);
                    summary.merge(&cached.reads);
                    continue;
                }
                let template = ir
                    .type_by_name(&key.call.kind)
                    .and_then(|id| facts.template(id, &key.call.name));
                let schema = ir
                    .type_by_name(&key.call.kind)
                    .and_then(|id| crate::template::template_body(ir, id));
                let (Some(template), Some(schema)) = (template, schema) else {
                    coverage.limits.insert(AnalysisLimit::UnavailableTemplate);
                    nodes[target].include(Validation::Unknown);
                    continue;
                };
                // An argument rejected by the compiler cannot impose the
                // callee's runtime scope on the wrapper.
                if key.call.present.as_ref().is_some_and(|names| {
                    names
                        .keys()
                        .any(|name| !template.program.parameters.contains(name.as_str()))
                }) {
                    coverage.residuals.insert(ResidualReason::Binding);
                    nodes[target].include(Validation::Unknown);
                    continue;
                }
                let body = append(&mut nodes, target, Join::All);
                // Cache only this callee's reads. A sibling may have read an
                // unavailable register or requested expansion of a text splice.
                parents.push((std::mem::take(&mut summary), std::mem::take(&mut coverage)));
                visiting.insert(key.clone());
                work.push(Task::Exit(key.clone(), body));
                work.push(Task::Block {
                    program: template.program.clone(),
                    block: 0,
                    schema,
                    key,
                    target: body,
                });
            }
            Task::Block {
                program,
                block,
                schema,
                key,
                target,
            } => {
                let mut uncertain_structure = false;
                for instruction in program.blocks[block].iter() {
                    checkpoint()?;
                    if *remaining == 0 {
                        coverage.limits.insert(AnalysisLimit::Nodes);
                        break;
                    }
                    *remaining -= 1;
                    match instruction {
                        TemplateInstruction::Recover(_) => {
                            uncertain_structure = true;
                            coverage.limits.insert(AnalysisLimit::StructuralRecovery);
                            nodes[target].include(Validation::Unknown);
                        }
                        TemplateInstruction::Consume(token) => {
                            if ir.schema(schema).items.is_none() {
                                uncertain_structure = true;
                                summary.needs_fragment |= token.fragments.iter().any(|part| {
                                    matches!(part, TemplateFragment::Parameter { name, .. }
                                        if key.call.values.contains_key(name.as_ref()))
                                });
                            }
                            if value(token, &key.call.values).is_none() {
                                summary.dynamic = true;
                                coverage.residuals.insert(ResidualReason::Binding);
                                nodes[target].include(Validation::Unknown);
                            }
                        }
                        TemplateInstruction::When {
                            name,
                            negated,
                            block,
                        } => {
                            if let Some(present) = key.supplied(name) {
                                if present != *negated {
                                    work.push(Task::Block {
                                        program: program.clone(),
                                        block: *block,
                                        schema,
                                        key: key.clone(),
                                        target,
                                    });
                                }
                            } else {
                                if program.blocks.iter().any(|block| {
                                    block.iter().any(|node| {
                                        matches!(
                                            node,
                                            TemplateInstruction::Consume(_)
                                                | TemplateInstruction::Recover(_)
                                        )
                                    })
                                }) {
                                    uncertain_structure = true;
                                }
                                summary.conditions.insert(name.to_string());
                                coverage.residuals.insert(ResidualReason::Binding);
                            }
                        }
                        TemplateInstruction::Dispatch(property) => {
                            if uncertain_structure {
                                nodes[target].include(Validation::Unknown);
                                coverage.residuals.insert(ResidualReason::Interpretation);
                                continue;
                            }
                            let Some(spelling) = value(&property.key, &key.call.values) else {
                                uncertain_structure = true;
                                summary.dynamic = true;
                                coverage.residuals.insert(ResidualReason::DynamicKey);
                                nodes[target].include(Validation::Unknown);
                                continue;
                            };
                            let shape = if matches!(property.value, TemplateOperand::Block(_)) {
                                Shape::Block
                            } else {
                                Shape::Scalar
                            };
                            let fields = if lookups.repeated {
                                lookups.dispatch.fields(ir, facts, schema, &spelling, shape)
                            } else {
                                Cow::Owned(crate::checking::field_candidates(
                                    ir, schema, &spelling, shape, facts,
                                ))
                            };
                            if fields.is_empty() {
                                continue;
                            } // Unknown command is a key goal, not a scope proof.
                            if shape == Shape::Block {
                                summary.root |= reads_root(ir, &spelling);
                            }
                            let alternatives = append(&mut nodes, target, Join::Any);
                            for &id in fields.iter() {
                                let field = ir.field(id);
                                let row = append(&mut nodes, alternatives, Join::All);
                                let mut allowed =
                                    crate::checking::field_scope_validation(ir, id, &key.state);
                                if matches!(
                                    ir.matcher(field.key),
                                    Matcher::Link | Matcher::Scope(_) | Matcher::ScopedEnum { .. }
                                ) {
                                    summary.needs_fragment |=
                                        crate::lowering::capture_reference(ir, &spelling).is_some();
                                    let scope = crate::checking::scalar_validation(
                                        ir, field.key, &spelling, &key.state, facts,
                                    );
                                    if scope == Validation::Invalid
                                        || allowed == Validation::Invalid
                                    {
                                        allowed = Validation::Invalid;
                                    } else if scope == Validation::Unknown {
                                        allowed = Validation::Unknown;
                                    }
                                }
                                if allowed == Validation::Unknown {
                                    coverage.residuals.insert(ResidualReason::Scope);
                                }
                                nodes[row].include(allowed);
                                if allowed == Validation::Invalid {
                                    continue;
                                }
                                if let (FieldValue::Scalar(matcher), TemplateOperand::Scalar(token)) =
                                    (field.value, &property.value)
                                    && crate::checking::matcher_has_scope(ir, matcher)
                                    && let Some(text) = value(token, &key.call.values)
                                    && (if lookups.repeated {
                                        is_link(ir, &text, &mut lookups.links)
                                    } else {
                                        crate::is_ir_scope_link(ir, &text)
                                    })
                                {
                                    let check = operand_scope(
                                        ir, facts, matcher, &text, &key.state, checkpoint,
                                    )?;
                                    summary.root |=
                                        check.value == Validation::Unknown && reads_root(ir, &text);
                                    coverage.merge(&check.coverage);
                                    nodes[row].include(check.value);
                                }
                                if let Some(kind) = crate::template::template_kind(ir, field.key) {
                                    let Some(args) = forwarded_arguments(
                                        &program,
                                        &property.value,
                                        &key,
                                        remaining,
                                        &mut coverage,
                                        checkpoint,
                                    )?
                                    else {
                                        nodes[row].include(Validation::Unknown);
                                        continue;
                                    };
                                    work.push(Task::Call {
                                        key: StateKey {
                                            call: Rc::new(Invocation {
                                                kind,
                                                name: spelling.to_string(),
                                                values: args.values,
                                                present: Some(args.present),
                                            }),
                                            state: key.state.clone(),
                                        },
                                        target: row,
                                    });
                                } else if let TemplateOperand::Block(block) = &property.value
                                    && let Some(child) = ir.child(id, schema)
                                {
                                    if field.control.as_ref().is_some_and(|control| {
                                        control.kind == rules::source::ControlKind::DisplayOnly
                                    }) {
                                        continue;
                                    }
                                    let mut next = key.clone();
                                    next.state = crate::transition_ir_scope(
                                        ir,
                                        next.state,
                                        field.scope.as_ref(),
                                        &spelling,
                                    );
                                    work.push(Task::Block {
                                        program: program.clone(),
                                        block: *block,
                                        schema: child,
                                        key: next,
                                        target: row,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    // A node limit can interrupt the walk before the corresponding exits.
    for (reads, outer) in parents {
        summary.merge(&reads);
        coverage.merge(&outer);
    }
    if !coverage.is_complete() {
        nodes[0].include(Validation::Unknown);
    }
    let result = fold(&mut nodes, 0, checkpoint)?;
    Ok((
        summary,
        Analysis {
            value: result,
            coverage,
        },
    ))
}

/// A call appends its body immediately before scheduling its children. Its
/// Exit runs before any older sibling, so those operators form a contiguous
/// suffix, even for a partial walk stopped by the node budget. Fold that
/// suffix into its parent and reuse the slots for subsequent calls.
fn fold<E>(
    nodes: &mut Vec<Constraint>,
    root: usize,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<Validation, E> {
    loop {
        checkpoint()?;
        let node = nodes.pop().expect("scope constraint root");
        if !nodes.is_empty() {
            nodes[node.parent].include(node.result);
        }
        if nodes.len() == root {
            return Ok(node.result);
        }
        debug_assert!(nodes.len() > root);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Validation::{Invalid, Unknown, Valid};

    #[test]
    fn unbound_entry_trials_match_regular_calls_at_work_cutoffs() {
        struct Definitions(Vec<Arc<rules::template::Template>>);
        impl SymbolFacts for Definitions {
            fn type_member(&self, _ty: rules::ir::TypeId, name: &str) -> bool {
                self.0.iter().any(|def| def.name == name)
            }
            fn template(
                &self,
                _ty: rules::ir::TypeId,
                name: &str,
            ) -> Option<Arc<rules::template::Template>> {
                self.0.iter().find(|def| def.name == name).cloned()
            }
        }
        let ir = game::eu4::first_party_ir().unwrap();
        let source = "entry_trial = { add_prestige = 1 capital_scope = { child_trial = yes } [[FLAG] add_stability = 1 ] }
            child_trial = { ROOT = { add_prestige = 1 } child_trial = yes }";
        let hir = crate::lower_shared_with_ir(
            Arc::new(parser::parse(parser::FileFormat::Script, source)),
            &text::LogicalPath::parse("common/scripted_effects/entry.txt").unwrap(),
            &game::eu4::runtime_rules().unwrap(),
            &game::eu4::profile(),
            &ir,
        );
        let facts = Definitions(
            hir.dynamic_templates()
                .iter()
                .cloned()
                .map(Arc::new)
                .collect(),
        );
        let kind = "scripted_effect";
        let ty = ir.type_by_name(kind).unwrap();
        let schema = crate::template::template_body(&ir, ty).unwrap();
        let template = facts.template(ty, "entry_trial").unwrap();
        let run = |fast: bool, mut work| {
            let root = StateKey {
                call: Rc::new(Invocation {
                    kind: kind.into(),
                    name: "entry_trial".into(),
                    values: BTreeMap::new(),
                    present: None,
                }),
                state: ScopeState::initial(ScopeValue::known_single("country")),
            };
            let mut lookups = ScopeLookups {
                entry: fast.then(|| (template.program.clone(), schema)),
                repeated: true,
                ..Default::default()
            };
            let mut checks = 0;
            let (reads, answer) = solve(&ir, &facts, root, &mut work, &mut lookups, &mut || {
                checks += 1;
                Ok::<_, ()>(())
            })
            .unwrap();
            (
                answer.value,
                answer.coverage,
                reads.conditions,
                reads.root,
                reads.dynamic,
                reads.needs_fragment,
                work,
                checks,
            )
        };
        for work in 0..64 {
            assert_eq!(run(true, work), run(false, work), "work budget {work}");
        }
        let (_, coverage, conditions, ..) = run(true, SCOPE_WORK);
        assert!(conditions.contains("FLAG"));
        assert!(coverage.limits.contains(&AnalysisLimit::RecursiveState));
    }

    #[test]
    fn scope_constraints_include_unknowns_and_empty_alternatives() {
        for join in [Join::All, Join::Any] {
            for inputs in [
                &[][..],
                &[Unknown],
                &[Valid, Unknown],
                &[Invalid, Unknown],
                &[Unknown, Invalid, Valid],
            ] {
                let mut node = Constraint::new(0, join);
                for &value in inputs {
                    node.include(value);
                }
                let (decisive, identity) = match join {
                    Join::All => (Invalid, Valid),
                    Join::Any => (Valid, Invalid),
                };
                assert_eq!(
                    node.result,
                    if inputs.contains(&decisive) {
                        decisive
                    } else if inputs.contains(&Unknown) {
                        Unknown
                    } else {
                        identity
                    }
                );
            }
        }
    }

    #[test]
    fn folding_a_nested_call_preserves_pending_siblings_and_reuses_slots() {
        let mut nodes = vec![Constraint::new(0, Join::All)];
        let either = append(&mut nodes, 0, Join::Any);
        let first = append(&mut nodes, either, Join::All);
        let second = append(&mut nodes, either, Join::All);
        let inner = append(&mut nodes, second, Join::All);
        let nested = append(&mut nodes, inner, Join::Any);
        nodes[nested].include(Unknown);
        let mut check = || Ok::<(), ()>(());
        assert_eq!(fold(&mut nodes, inner, &mut check), Ok(Unknown));
        let sibling = append(&mut nodes, first, Join::All);
        assert_eq!(sibling, inner);
        nodes[sibling].include(Valid);
        assert_eq!(fold(&mut nodes, sibling, &mut check), Ok(Valid));
        assert_eq!(fold(&mut nodes, 0, &mut check), Ok(Valid));
        assert!(nodes.is_empty());
    }
}
