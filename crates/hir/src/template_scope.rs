//! Entry-scope projections over the shared Template arena, with explicit Any/All continuations.
use crate::analysis::{Analysis, AnalysisCoverage, AnalysisLimit, ResidualReason, Validation};
use crate::{ScopeState, ScopeValue};
use rules::ir::{FieldValue, Matcher, RulesIr, SchemaId, Shape, SymbolFacts};
use rules::template::{
    TemplateFragment, TemplateInstruction, TemplateOperand, TemplateProgram, TemplateToken,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
};

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
struct StateKey {
    kind: String,
    name: String,
    values: BTreeMap<String, String>,
    present: Option<BTreeMap<String, Presence>>,
    state: ScopeState,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
enum Presence {
    Supplied,
    Conditional,
}

impl StateKey {
    fn supplied(&self, name: &str) -> Option<bool> {
        match self.present.as_ref()?.get(name) {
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
}
fn memo_key(key: &StateKey) -> String {
    format!("template:scope:{key:?}")
}
enum Constraint {
    All(Vec<usize>),
    Any(Vec<usize>),
    Value(Validation),
}
enum Task {
    Call {
        key: StateKey,
        target: usize,
    },
    Exit(StateKey),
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
    let (_, result) = solve(
        ir,
        facts,
        StateKey {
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
            state,
        },
        &mut remaining,
        checkpoint,
    )?;
    Ok(result)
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
    let Some(memo) = facts.shared_template_memo() else {
        return entry_scopes_uncached(ir, facts, kind, name, checkpoint);
    };
    let key = format!("scope-entry:{}:{}", kind.to_ascii_lowercase(), name);
    if let Some(cached) = memo.get::<CachedEntryScopes>(&key)
        && cached.reads.validate_and_replay(facts, checkpoint)?
    {
        return Ok(cached.checked.clone());
    }
    let recording = crate::memo_facts::RecordingFacts::new(facts);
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
    reads: crate::memo_facts::Receipts,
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
    for scope in &ir.scopes.types {
        checkpoint()?;
        let scope = ir.strings().resolve(*scope);
        let state = ScopeState {
            root: ScopeValue::Unknown,
            current: vec![ScopeValue::known_single(scope)],
            previous: Vec::new(),
            from: Vec::new(),
        };
        let mut key = StateKey {
            kind: kind.to_ascii_lowercase(),
            name: name.to_owned(),
            values: BTreeMap::new(),
            present: None,
            state,
        };
        let mut remaining = SCOPE_WORK;
        let (part, result) = solve(ir, facts, key.clone(), &mut remaining, checkpoint)?;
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
                let (_, trial) = solve(ir, facts, key.clone(), &mut trials, checkpoint)?;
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

fn value(token: &TemplateToken, values: &BTreeMap<String, String>) -> Option<String> {
    token
        .fragments
        .iter()
        .map(|part| match part {
            TemplateFragment::Literal(text) => Some(text.as_str()),
            TemplateFragment::Parameter { name, .. } => {
                values.get(name.as_ref()).map(String::as_str)
            }
        })
        .collect()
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
                let Some(name) = value(&argument.key, &key.values) else {
                    coverage.residuals.insert(ResidualReason::DynamicKey);
                    return Ok(None);
                };
                if conditional {
                    args.present.entry(name).or_insert(Presence::Conditional);
                } else if args
                    .present
                    .insert(name.clone(), Presence::Supplied)
                    .is_none()
                    && let TemplateOperand::Scalar(token) = &argument.value
                    && let Some(text) = value(token, &key.values)
                {
                    args.values.insert(name, text);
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

fn append(nodes: &mut Vec<Constraint>, parent: usize, node: Constraint) -> usize {
    let id = nodes.len();
    nodes.push(node);
    match &mut nodes[parent] {
        Constraint::All(children) | Constraint::Any(children) => children.push(id),
        Constraint::Value(_) => {}
    }
    id
}

fn solve<E>(
    ir: &RulesIr,
    facts: &dyn SymbolFacts,
    root: StateKey,
    remaining: &mut usize,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<(ScopeReads, Analysis<Validation>), E> {
    let mut coverage = AnalysisCoverage::default();
    let mut summary = ScopeReads::default();
    let shared_memo = facts.template_memo();
    let mut nodes = vec![Constraint::All(Vec::new())];
    let mut memo = HashMap::new();
    let mut visiting = HashSet::new();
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
            Task::Exit(key) => {
                if let Some(id) = memo.get(&key).copied() {
                    let verdict = fold(&nodes, id, checkpoint)?;
                    nodes[id] = Constraint::Value(verdict);
                    if coverage.is_complete()
                        && let Some(shared) = &shared_memo
                    {
                        let cached = ScopeMemo {
                            value: verdict,
                            coverage: coverage.clone(),
                            reads: summary.clone(),
                        };
                        let bytes = 256
                            + cached
                                .reads
                                .conditions
                                .iter()
                                .map(|value| value.len() + 24)
                                .sum::<usize>();
                        shared.insert(memo_key(&key), Arc::new(cached), bytes);
                    }
                }
                visiting.remove(&key);
            }
            Task::Call { key, target } => {
                if visiting.contains(&key) {
                    coverage.limits.insert(AnalysisLimit::RecursiveState);
                    append(&mut nodes, target, Constraint::Value(Validation::Unknown));
                    continue;
                }
                if let Some(existing) = memo.get(&key).copied() {
                    if let Constraint::All(children) = &mut nodes[target] {
                        children.push(existing);
                    }
                    continue;
                }
                if let Some(shared) = &shared_memo
                    && let Some(cached) = shared.get::<ScopeMemo>(&memo_key(&key))
                {
                    append(&mut nodes, target, Constraint::Value(cached.value));
                    coverage.merge(&cached.coverage);
                    summary
                        .conditions
                        .extend(cached.reads.conditions.iter().cloned());
                    summary.dynamic |= cached.reads.dynamic;
                    summary.root |= cached.reads.root;
                    continue;
                }
                let template = ir
                    .type_by_name(&key.kind)
                    .and_then(|id| facts.template(id, &key.name));
                let schema = ir
                    .type_by_name(&key.kind)
                    .and_then(|id| crate::template::template_body(ir, id));
                let (Some(template), Some(schema)) = (template, schema) else {
                    coverage.limits.insert(AnalysisLimit::UnavailableTemplate);
                    append(&mut nodes, target, Constraint::Value(Validation::Unknown));
                    continue;
                };
                // An argument rejected by the compiler cannot impose the
                // callee's runtime scope on the wrapper.
                if key.present.as_ref().is_some_and(|names| {
                    names
                        .keys()
                        .any(|name| !template.program.parameters.contains(name.as_str()))
                }) {
                    coverage.residuals.insert(ResidualReason::Binding);
                    append(&mut nodes, target, Constraint::Value(Validation::Unknown));
                    continue;
                }
                let body = append(&mut nodes, target, Constraint::All(Vec::new()));
                memo.insert(key.clone(), body);
                visiting.insert(key.clone());
                work.push(Task::Exit(key.clone()));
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
                            append(&mut nodes, target, Constraint::Value(Validation::Unknown));
                        }
                        TemplateInstruction::Consume(token) => {
                            if ir.schema(schema).items.is_none() {
                                uncertain_structure = true;
                            }
                            if value(token, &key.values).is_none() {
                                summary.dynamic = true;
                                coverage.residuals.insert(ResidualReason::Binding);
                                append(&mut nodes, target, Constraint::Value(Validation::Unknown));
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
                                append(&mut nodes, target, Constraint::Value(Validation::Unknown));
                                coverage.residuals.insert(ResidualReason::Interpretation);
                                continue;
                            }
                            let Some(spelling) = value(&property.key, &key.values) else {
                                uncertain_structure = true;
                                summary.dynamic = true;
                                coverage.residuals.insert(ResidualReason::DynamicKey);
                                append(&mut nodes, target, Constraint::Value(Validation::Unknown));
                                continue;
                            };
                            let shape = if matches!(property.value, TemplateOperand::Block(_)) {
                                Shape::Block
                            } else {
                                Shape::Scalar
                            };
                            let fields = crate::checking::field_candidates(
                                ir, schema, &spelling, shape, facts,
                            );
                            if fields.is_empty() {
                                continue;
                            } // Unknown command is a key goal, not a scope proof.
                            if shape == Shape::Block {
                                summary.root |= reads_root(ir, &spelling);
                            }
                            let alternatives =
                                append(&mut nodes, target, Constraint::Any(Vec::new()));
                            for id in fields {
                                let field = ir.field(id);
                                let row =
                                    append(&mut nodes, alternatives, Constraint::All(Vec::new()));
                                let mut allowed =
                                    crate::checking::field_scope_validation(ir, id, &key.state);
                                if matches!(
                                    ir.matcher(field.key),
                                    Matcher::Link | Matcher::Scope(_) | Matcher::ScopedEnum { .. }
                                ) {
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
                                append(&mut nodes, row, Constraint::Value(allowed));
                                if allowed == Validation::Invalid {
                                    continue;
                                }
                                if let (FieldValue::Scalar(matcher), TemplateOperand::Scalar(token)) =
                                    (field.value, &property.value)
                                    && crate::checking::matcher_has_scope(ir, matcher)
                                    && let Some(text) = value(token, &key.values)
                                    && crate::is_ir_scope_link(ir, &text)
                                {
                                    let check = operand_scope(
                                        ir, facts, matcher, &text, &key.state, checkpoint,
                                    )?;
                                    summary.root |=
                                        check.value == Validation::Unknown && reads_root(ir, &text);
                                    coverage.merge(&check.coverage);
                                    append(&mut nodes, row, Constraint::Value(check.value));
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
                                        append(
                                            &mut nodes,
                                            row,
                                            Constraint::Value(Validation::Unknown),
                                        );
                                        continue;
                                    };
                                    work.push(Task::Call {
                                        key: StateKey {
                                            kind,
                                            name: spelling.clone(),
                                            values: args.values,
                                            present: Some(args.present),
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
    if !coverage.is_complete() {
        append(&mut nodes, 0, Constraint::Value(Validation::Unknown));
    }
    let result = fold(&nodes, 0, checkpoint)?;
    Ok((
        summary,
        Analysis {
            value: result,
            coverage,
        },
    ))
}

fn fold<E>(
    nodes: &[Constraint],
    root: usize,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<Validation, E> {
    let mut values = HashMap::new();
    let mut pending = vec![(root, false)];
    while let Some((id, finish)) = pending.pop() {
        checkpoint()?;
        if values.contains_key(&id) {
            continue;
        }
        match &nodes[id] {
            Constraint::Value(value) => {
                values.insert(id, *value);
            }
            Constraint::All(children) | Constraint::Any(children) => {
                if !finish {
                    pending.push((id, true));
                    pending.extend(children.iter().map(|id| (*id, false)));
                    continue;
                }
                let any = matches!(nodes[id], Constraint::Any(_));
                let outcomes = children
                    .iter()
                    .map(|id| values.get(id).copied().unwrap_or(Validation::Unknown))
                    .collect::<Vec<_>>();
                values.insert(
                    id,
                    if any {
                        if outcomes.contains(&Validation::Valid) {
                            Validation::Valid
                        } else if outcomes.contains(&Validation::Unknown) {
                            Validation::Unknown
                        } else {
                            Validation::Invalid
                        }
                    } else if outcomes.contains(&Validation::Invalid) {
                        Validation::Invalid
                    } else if outcomes.contains(&Validation::Unknown) {
                        Validation::Unknown
                    } else {
                        Validation::Valid
                    },
                );
            }
        }
    }
    Ok(values.get(&root).copied().unwrap_or(Validation::Unknown))
}
