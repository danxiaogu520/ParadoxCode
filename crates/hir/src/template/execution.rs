//! Interpret calls and instructions using an explicit work stack.

use super::{
    Domain, Environment, Facts, Interpreter, MemoSites, ParameterSite, StateKey, Task,
    active_program_context, direct_reads, forward_program, literal, matcher_has_query, memo_key,
    query_value_domain, substitute, template_body, template_kind,
};
use crate::analysis::{AnalysisLimit, ResidualReason};
use crate::{ScopeState, TemplateFragment, TemplateToken};
use rules::ir::{FieldValue, SchemaId, Shape};
use rules::template::{TemplateInstruction, TemplateOperand, TemplateProgram};
use std::collections::BTreeSet;
use std::sync::Arc;

impl<E> Interpreter<'_, E> {
    pub(super) fn call(
        &mut self,
        kind: &str,
        name: &str,
        env: &Environment,
        active: &BTreeSet<String>,
        state: ScopeState,
    ) -> Result<(), E> {
        let memo = self.facts.template_memo();
        let mut work = vec![Task::Call {
            via: None,
            kind: kind.to_ascii_lowercase(),
            name: name.to_owned(),
            env: Arc::new(env.clone()),
            active: Arc::new(active.clone()),
            state,
        }];
        while let Some(task) = work.pop() {
            (self.checkpoint)()?;
            if self.budget == 0 {
                self.coverage.limits.insert(AnalysisLimit::Nodes);
                break;
            }
            match task {
                Task::Exit(key, start, cache_key, via) => {
                    if self.coverage.is_complete()
                        && let (Some(memo), Some(cache_key)) = (&memo, cache_key)
                    {
                        let sites = self.sites[start..].to_vec();
                        let bytes = sites
                            .iter()
                            .map(|site| {
                                256 + site.query_context.estimated_bytes()
                                    + site
                                        .via
                                        .iter()
                                        .map(|call| {
                                            std::mem::size_of_val(call)
                                                + call.origin.0.len()
                                                + call.origin.1.len()
                                        })
                                        .sum::<usize>()
                                    + site
                                        .token
                                        .fragments
                                        .iter()
                                        .map(|fragment| match fragment {
                                            TemplateFragment::Literal(value) => value.len() + 32,
                                            TemplateFragment::Parameter { name, .. } => {
                                                name.len() + 32
                                            }
                                        })
                                        .sum::<usize>()
                            })
                            .sum();
                        memo.insert(
                            cache_key,
                            Arc::new(MemoSites {
                                sites,
                                coverage: self.coverage.clone(),
                            }),
                            bytes,
                        );
                    }
                    // Memo entries are relative to the callee. Attach the caller only
                    // after storing so another invocation cannot inherit this path.
                    append_forwarding(&mut self.sites[start..], via);
                    self.visiting.remove(&key);
                    self.completed.insert(key);
                }
                Task::Call {
                    via,
                    kind,
                    name,
                    env,
                    active,
                    state,
                } => {
                    let key = StateKey {
                        kind: kind.clone(),
                        name: name.clone(),
                        env: (*env).clone(),
                        active: (*active).clone(),
                        state: state.clone(),
                    };
                    if self.completed.contains(&key) {
                        continue;
                    }
                    let cache_key = (memo.is_some() && !self.parameter.is_empty()).then(|| {
                        memo_key(
                            &key,
                            self.parameter,
                            self.all_branches,
                            self.include_display_only,
                        )
                    });
                    if let (Some(memo), Some(cache_key)) = (&memo, &cache_key)
                        && let Some(cached) = memo.get::<MemoSites>(cache_key)
                    {
                        self.coverage.merge(&cached.coverage);
                        let start = self.sites.len();
                        self.sites.extend(cached.sites.iter().cloned());
                        append_forwarding(&mut self.sites[start..], via);
                        self.completed.insert(key);
                        continue;
                    }
                    let site_start = self.sites.len();
                    if !self.visiting.insert(key.clone()) {
                        self.coverage.limits.insert(AnalysisLimit::RecursiveState);
                        continue;
                    }
                    if let Some(type_id) = self.ir.type_by_name(&kind)
                        && let Some(template) = self.facts.template(type_id, &name)
                        && let Some(schema) = template_body(self.ir, type_id)
                    {
                        let nested = self.visiting.len() > 1;
                        // Native compilation rejects unknown names before testing guards
                        // or substituting any value. The rendered map supplies the span.
                        if nested
                            && active
                                .iter()
                                .any(|key| !template.program.parameters.contains(key.as_str()))
                        {
                            self.required.rejected_call = true;
                            self.visiting.remove(&key);
                            self.completed.insert(key);
                            continue;
                        }
                        if self.parameter.is_empty() {
                            self.require_program(
                                &template.program,
                                env.as_ref(),
                                active.as_ref(),
                                nested.then_some(name.as_str()),
                            )?;
                            if self.budget == 0 {
                                self.coverage.limits.insert(AnalysisLimit::Nodes);
                                continue;
                            }
                        }
                        work.push(Task::Exit(key, site_start, cache_key, via));
                        let query_context = Arc::new(active_program_context(
                            &template.program,
                            0,
                            &env,
                            &active,
                            self.all_branches,
                            self.parameter,
                        ));
                        work.push(Task::Walk {
                            schema,
                            program: template.program.clone(),
                            block: 0,
                            index: 0,
                            env,
                            active,
                            state,
                            cases: None,
                            query_context,
                            origin: (kind, name),
                        });
                    } else {
                        self.coverage
                            .limits
                            .insert(AnalysisLimit::UnavailableTemplate);
                        self.visiting.remove(&key);
                    }
                }
                Task::Walk {
                    schema,
                    program,
                    block,
                    index,
                    env,
                    active,
                    state,
                    cases,
                    query_context,
                    origin,
                } => {
                    let Some(instruction) =
                        program.blocks.get(block).and_then(|items| items.get(index))
                    else {
                        continue;
                    };
                    self.budget -= 1;
                    self.origin = origin.clone();
                    work.push(Task::Walk {
                        schema,
                        program: program.clone(),
                        block,
                        index: index + 1,
                        env: env.clone(),
                        active: active.clone(),
                        state: state.clone(),
                        cases: cases.clone(),
                        query_context: query_context.clone(),
                        origin: origin.clone(),
                    });
                    self.instruction(
                        schema,
                        program.clone(),
                        instruction,
                        env.as_ref(),
                        active.as_ref(),
                        state,
                        cases.as_ref(),
                        query_context,
                        origin,
                        &mut work,
                    )?;
                }
            }
        }
        Ok(())
    }

    fn require_program(
        &mut self,
        program: &TemplateProgram,
        env: &Environment,
        active: &BTreeSet<String>,
        callee: Option<&str>,
    ) -> Result<(), E> {
        let Some(reads) = direct_reads(program, Some(active), &mut self.budget, self.checkpoint)?
        else {
            self.coverage.limits.insert(AnalysisLimit::Nodes);
            return Ok(());
        };
        for name in reads.difference(active) {
            if let Some(callee) = callee {
                // Explicit forwarding is already a read in the caller. A name
                // absent from the map cannot be supplied by an outer namesake.
                if !env.contains_key(name) {
                    self.required
                        .missing_in_calls
                        .entry(callee.to_owned())
                        .or_default()
                        .insert(name.clone());
                }
            } else {
                self.required.missing.insert(name.clone());
            }
        }
        Ok(())
    }

    fn add(
        &mut self,
        domain: Domain,
        scalar_field: Option<rules::ir::FieldId>,
        severity: rules::source::Severity,
        token: TemplateToken,
        state: &ScopeState,
        query_context: &crate::query::OwnedQueryContext,
    ) {
        if matches!(domain, Domain::Unresolved) {
            self.coverage.residuals.insert(ResidualReason::Binding);
        }
        if token.fragments.iter().any(|part|matches!(part,TemplateFragment::Parameter{name,..} if name.as_ref() == self.parameter)) {
            self.sites.push(ParameterSite {
                origin: self.origin.clone(),
                via:Vec::new(),
                domain,
                scalar_field,
                severity,
                token,
                state: state.clone(),
                query_context: query_context.clone(),
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn instruction(
        &mut self,
        schema: SchemaId,
        program: Arc<TemplateProgram>,
        instruction: &TemplateInstruction,
        env: &Environment,
        active: &BTreeSet<String>,
        state: ScopeState,
        switch_cases: Option<&Domain>,
        query_context: Arc<crate::query::OwnedQueryContext>,
        origin: (String, String),
        work: &mut Vec<Task>,
    ) -> Result<(), E> {
        let ir = self.ir;
        match instruction {
            TemplateInstruction::Recover(_) => {
                self.coverage
                    .limits
                    .insert(AnalysisLimit::StructuralRecovery);
            }
            TemplateInstruction::When {
                name,
                negated,
                block,
            } => {
                if self.all_branches || active.contains(name.as_ref()) != *negated {
                    work.push(Task::Walk {
                        schema,
                        program: program.clone(),
                        block: *block,
                        index: 0,
                        env: Arc::new(env.clone()),
                        active: Arc::new(active.clone()),
                        state: state.clone(),
                        cases: switch_cases.cloned(),
                        query_context: query_context.clone(),
                        origin: origin.clone(),
                    });
                }
            }
            TemplateInstruction::Consume(token) => {
                let domain = Domain::Template {
                    schema,
                    complete: false,
                };
                self.add(
                    domain,
                    None,
                    rules::source::Severity::Error,
                    substitute(token, env),
                    &state,
                    query_context.as_ref(),
                );
            }
            TemplateInstruction::Dispatch(property) => {
                let token = substitute(&property.key, env);
                let shape = match &property.value {
                    TemplateOperand::Block(_) => Shape::Block,
                    _ => Shape::Scalar,
                };
                let Some(key) = literal(&token) else {
                    self.coverage.residuals.insert(ResidualReason::DynamicKey);
                    let domain = if shape == Shape::Block
                        && let Some(matchers) = switch_cases
                    {
                        matchers.clone()
                    } else {
                        let keys = ir
                            .fields(schema)
                            .into_iter()
                            .filter(|field| ir.shape(*field) == Some(shape))
                            .map(|field| ir.field(field).key)
                            .collect::<Vec<_>>();
                        if keys.iter().any(|matcher| matcher_has_query(ir, *matcher)) {
                            query_value_domain(ir, &keys, self.facts, query_context.as_ref())
                        } else {
                            Domain::Key { schema, shape }
                        }
                    };
                    self.add(
                        domain,
                        None,
                        rules::source::Severity::Error,
                        token,
                        &state,
                        query_context.as_ref(),
                    );
                    return Ok(());
                };
                let mut fields = crate::checking::field_candidates_with_context(
                    ir,
                    schema,
                    &key,
                    shape,
                    self.facts,
                    query_context.as_ref(),
                );
                let scoped = fields
                    .iter()
                    .copied()
                    .filter(|id| {
                        ir.field(*id).scope.as_ref().is_none_or(|scope| {
                            scope.scopes_in.is_empty()
                                || state.current.first().is_none_or(|current| {
                                    crate::lowering::scope_value_allows(
                                        ir,
                                        current,
                                        &scope.scopes_in,
                                    )
                                })
                        })
                    })
                    .collect::<Vec<_>>();
                if !scoped.is_empty() {
                    fields = scoped;
                }
                // Forward argument tokens through the callee's own schema rather than treating
                // its parameter block as effect statements.
                let callee = fields.iter().find_map(|id| {
                    template_kind(ir, ir.field(*id).key).filter(|kind| {
                        ir.type_by_name(kind)
                            .is_some_and(|type_id| self.facts.template(type_id, &key).is_some())
                    })
                });
                if let Some(kind) = callee {
                    let mut child_env = Environment::new();
                    let mut child_active = BTreeSet::new();
                    if let TemplateOperand::Block(block) = &property.value
                        && !forward_program(
                            &program,
                            *block,
                            env,
                            active,
                            &mut child_env,
                            &mut child_active,
                        )
                    {
                        // A whole list supplied by a text splice has no static
                        // argument names. Dispatch it after rendering the map.
                        self.coverage.residuals.insert(ResidualReason::Binding);
                        return Ok(());
                    }
                    work.push(Task::Call {
                        via: (!self.parameter.is_empty()).then(|| super::ForwardingSite {
                            origin: origin.clone(),
                            range: property.key.range,
                        }),
                        kind,
                        name: key.clone(),
                        env: Arc::new(child_env),
                        active: Arc::new(child_active),
                        state: state.clone(),
                    });
                    return Ok(());
                }
                match &property.value {
                    TemplateOperand::Scalar(value) => {
                        let token = substitute(value, env);
                        let matchers = fields
                            .iter()
                            .filter_map(|id| match ir.field(*id).value {
                                FieldValue::Scalar(matcher) => Some(matcher),
                                _ => None,
                            })
                            .collect::<Vec<_>>();
                        if !matchers.is_empty() {
                            let domain = query_value_domain(
                                ir,
                                &matchers,
                                self.facts,
                                query_context.as_ref(),
                            );
                            self.add(
                                domain,
                                (fields.len() == 1).then_some(fields[0]),
                                ir.field(fields[0]).severity,
                                token,
                                &state,
                                query_context.as_ref(),
                            );
                        }
                    }
                    TemplateOperand::Block(block) => {
                        for id in fields {
                            if !self.include_display_only
                                && ir.field(id).control.as_ref().is_some_and(|control| {
                                    control.kind == rules::source::ControlKind::DisplayOnly
                                })
                            {
                                continue;
                            }
                            if let Some(child) = ir.child(id, schema) {
                                let next = crate::transition_ir_scope(
                                    ir,
                                    state.clone(),
                                    ir.field(id).scope.as_ref(),
                                    &key,
                                );
                                let child_context = Arc::new(active_program_context(
                                    &program,
                                    *block,
                                    env,
                                    active,
                                    self.all_branches,
                                    self.parameter,
                                ));
                                let cases = ir.field(id).control.as_ref().and_then(|control| {
                                    let selector_schema = control.selector_schema?;
                                    let on = ir.strings().resolve(control.on?);
                                    let mut query = rules::ir::FieldQuery::new(
                                        selector_schema,
                                        rules::ir::QueryProjection::Values,
                                    );
                                    query.shape = Some(Shape::Scalar);
                                    query.call_args_none = true;
                                    let result = match rules::query::QueryContext::sibling(
                                        child_context.as_ref(),
                                        on,
                                    ) {
                                        rules::query::SiblingValue::Scalar(selector) => ir
                                            .query_selected_fields(
                                                &query,
                                                selector,
                                                &Facts(self.facts),
                                                child_context.as_ref(),
                                            ),
                                        rules::query::SiblingValue::Deferred => {
                                            return Some(Domain::Unresolved);
                                        }
                                        _ => return Some(Domain::Value(Vec::new())),
                                    };
                                    if result.state == rules::query::QueryState::Deferred {
                                        return Some(Domain::Unresolved);
                                    }
                                    Some(Domain::Value(
                                        result
                                            .fields
                                            .into_iter()
                                            .filter_map(|field| {
                                                ir.query_projected_matcher(&query, field)
                                            })
                                            .collect(),
                                    ))
                                });
                                work.push(Task::Walk {
                                    schema: child,
                                    program: program.clone(),
                                    block: *block,
                                    index: 0,
                                    env: Arc::new(env.clone()),
                                    active: Arc::new(active.clone()),
                                    state: next,
                                    cases,
                                    query_context: child_context,
                                    origin: origin.clone(),
                                });
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

/// A diagnostic only needs a short explanation. Keep deep expansions bounded.
fn append_forwarding(sites: &mut [ParameterSite], via: Option<super::ForwardingSite>) {
    if let Some(via) = via {
        for site in sites {
            if site.via.len() < 16 {
                site.via.push(via.clone());
            }
        }
    }
}
