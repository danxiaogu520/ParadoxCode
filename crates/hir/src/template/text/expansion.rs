//! Expand nested calls while retaining source mappings and resource limits.

use super::{
    BindingSource, BindingUses, CallSite, ConsumedCall, RenderFrame, RenderKey, RenderTask,
    RenderedTemplate, append_slice, binding_range, binding_uses, dispatch::Frames,
    render_with_views, shared,
};
use crate::analysis::AnalysisLimit;
use rules::template::Template;
use std::collections::{BTreeMap, BTreeSet};

/// Materializes a bounded concrete/partial Template container for structural checking.
/// Calls are identified by ordinary rule selection, not by matching arbitrary key strings.
#[allow(clippy::too_many_arguments)]
pub fn render_expanded<E>(
    ir: &rules::ir::RulesIr,
    facts: &dyn rules::ir::SymbolFacts,
    template: std::sync::Arc<Template>,
    bindings: &BTreeMap<String, String>,
    raw: &BTreeMap<String, String>,
    present: &BTreeSet<String>,
    schema: rules::ir::SchemaId,
    state: crate::ScopeState,
    byte_limit: usize,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<RenderedTemplate, E> {
    render_expanded_impl(
        ir,
        facts,
        template,
        bindings,
        raw,
        present,
        schema,
        state,
        byte_limit,
        16 * 1024 * 1024,
        false,
        checkpoint,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_expanded_impl<E>(
    ir: &rules::ir::RulesIr,
    facts: &dyn rules::ir::SymbolFacts,
    template: std::sync::Arc<Template>,
    bindings: &BTreeMap<String, String>,
    raw: &BTreeMap<String, String>,
    present: &BTreeSet<String>,
    schema: rules::ir::SchemaId,
    state: crate::ScopeState,
    byte_limit: usize,
    frame_cache_bytes: usize,
    share_blocks: bool,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<RenderedTemplate, E> {
    let mut output = RenderedTemplate::default();
    if bindings.values().any(|value| value.len() > byte_limit)
        || raw.values().any(|value| value.len() > byte_limit)
    {
        output.coverage.limits.insert(AnalysisLimit::TextBytes);
        output.frontiers.push(0);
        return Ok(output);
    }
    let mut work = vec![RenderTask::Enter {
        template,
        call: None,
        bindings: bindings.clone(),
        raw: raw.clone(),
        present: present.clone(),
        root_names: bindings
            .keys()
            .chain(present.iter())
            .map(|name| (name.clone(), BTreeSet::from([name.clone()])))
            .collect(),
        binding_sources: bindings
            .iter()
            .map(|(name, value)| {
                (
                    name.clone(),
                    BindingSource {
                        parameter: name.clone(),
                        quote_layers: 0,
                        borrowed_carrier: false,
                        script: false,
                        offsets: std::sync::Arc::from((0..=value.len() as u32).collect::<Vec<_>>()),
                    },
                )
            })
            .collect(),
        from_literal_call: false,
        influence: BTreeSet::new(),
        schema,
        state: Box::new(state),
    }];
    // One query reads one immutable facts view. Repeated frames have already
    // recorded their reads in that query, so local reuse needs no opaque global
    // memo or cross-file dependency replay. Charge retained CST/HIR conservatively.
    let mut dispatch = Frames::new(ir, facts, byte_limit, frame_cache_bytes);
    let mut frame_renders = std::collections::HashMap::<RenderKey, RenderFrame>::new();
    let mut frames = 0;
    let mut processed_bytes = 0usize;
    let mut binding_budget = 262_144;
    let mut visiting = std::collections::HashSet::new();
    let mut shared_blocks = share_blocks.then(shared::LiteralBlocks::default);
    while let Some(task) = work.pop() {
        checkpoint()?;
        match task {
            RenderTask::Block(boundary) => {
                shared_blocks
                    .as_mut()
                    .expect("literal block pass")
                    .emit(boundary, &mut output);
            }
            RenderTask::Exit {
                identity,
                call,
                start,
            } => {
                visiting.remove(&identity);
                if let Some(index) = call {
                    output.calls[index].expansion =
                        text::TextRange::new(start, output.text.len() as u32);
                }
            }
            RenderTask::Emit { source, range } => {
                if !append_slice(&mut output, &source, range, byte_limit) {
                    break;
                }
            }
            RenderTask::Enter {
                template,
                call,
                bindings,
                raw,
                present,
                root_names,
                binding_sources,
                from_literal_call,
                influence,
                schema,
                state,
            } => {
                let state = *state;
                frames += 1;
                if frames > 100_000 {
                    output.coverage.limits.insert(AnalysisLimit::Nodes);
                    output.frontiers.push(output.text.len() as u32);
                    break;
                }
                let identity = format!(
                    "{}:{}:{bindings:?}:{present:?}:{state:?}",
                    template.kind, template.name
                );
                if !visiting.insert(identity.clone()) {
                    output.coverage.limits.insert(AnalysisLimit::RecursiveState);
                    output.frontiers.push(output.text.len() as u32);
                    break;
                }
                work.push(RenderTask::Exit {
                    identity,
                    call,
                    start: output.text.len() as u32,
                });
                let render_key = RenderKey {
                    template: std::sync::Arc::as_ptr(&template) as usize,
                    schema,
                    bindings: bindings.clone(),
                    raw: raw.clone(),
                    present: present.clone(),
                };
                let mut rendered = if let Some(cached) = frame_renders.get(&render_key) {
                    cached.rendered.clone()
                } else {
                    let uses = if template.program.parameters.is_empty()
                        && !template.source.contains('$')
                    {
                        // Literal bodies have no insertion whose consumption
                        // kind needs classification. Their ordinary dispatch
                        // and transitive calls are still lowered below.
                        std::sync::Arc::new(BindingUses {
                            owner: template.clone(),
                            scalar: BTreeSet::new(),
                            raw: BTreeSet::new(),
                            script: BTreeSet::new(),
                        })
                    } else {
                        binding_uses(ir, &template, &bindings, schema, facts)
                    };
                    let mut interrupted = None;
                    let rendered = render_with_views(
                        &template,
                        &bindings,
                        &present,
                        &raw,
                        &uses.scalar,
                        &uses.raw,
                        &uses.script,
                        byte_limit,
                        &mut || match checkpoint() {
                            Ok(()) => true,
                            Err(error) => {
                                interrupted = Some(error);
                                false
                            }
                        },
                    );
                    if let Some(error) = interrupted {
                        return Err(error);
                    }
                    let bytes = template
                        .source
                        .len()
                        .saturating_mul(128)
                        .saturating_add(1024)
                        .saturating_add(rendered.text.len().saturating_mul(32))
                        .saturating_add(
                            (bindings.len() + raw.len() + present.len()).saturating_mul(128),
                        )
                        .saturating_add(rendered.pieces.len().saturating_mul(512))
                        .saturating_add(
                            bindings
                                .iter()
                                .chain(&raw)
                                .map(|(key, value)| key.len() + value.len())
                                .sum::<usize>()
                                .saturating_mul(8),
                        )
                        .saturating_add(
                            present
                                .iter()
                                .map(String::len)
                                .sum::<usize>()
                                .saturating_mul(8),
                        );
                    if rendered.coverage.limits.is_empty() && dispatch.reserve(bytes) {
                        frame_renders.insert(
                            render_key,
                            RenderFrame {
                                _owner: template.clone(),
                                rendered: rendered.clone(),
                            },
                        );
                    }
                    rendered
                };
                for piece in &mut rendered.pieces {
                    piece.from_literal_call = from_literal_call;
                    if let Some(name) = &piece.binding_name
                        && let (Some(binding), Some(value)) =
                            (binding_sources.get(name), bindings.get(name))
                    {
                        let generated = &rendered.text
                            [piece.range.start() as usize..piece.range.end() as usize];
                        if let Some(projected) = super::projection::insertion(
                            binding,
                            value,
                            raw.get(name).map(String::as_str),
                            generated,
                            piece.script,
                        ) {
                            piece.binding_source = Some(projected);
                        }
                    }

                    if piece.binding_source.as_ref().is_some_and(|map| map.script) {
                        piece.script = true;
                    }
                    piece.parameters = piece
                        .parameters
                        .iter()
                        .flat_map(|name| {
                            root_names
                                .get(name)
                                .cloned()
                                .unwrap_or_else(|| BTreeSet::from([name.clone()]))
                        })
                        .collect();
                    // Add caller dependencies once, before any slices of this
                    // frame are scheduled or projected into nested arguments.
                    piece.parameters.extend(influence.iter().cloned());
                }
                processed_bytes = processed_bytes.saturating_add(rendered.text.len());
                if processed_bytes > byte_limit.saturating_mul(16) {
                    output.coverage.limits.insert(AnalysisLimit::TextBytes);
                    output.frontiers.push(output.text.len() as u32);
                    break;
                }
                output.coverage.merge(&rendered.coverage);
                let Some(hir) =
                    dispatch.lower(&mut rendered, schema, &state, frames > 1, checkpoint)?
                else {
                    output.coverage.merge(&rendered.coverage);
                    output.frontiers.push(output.text.len() as u32);
                    break;
                };
                // Only a projected call keeps its parent rendering. Most
                // literal frames never need a second copy of the source map.
                let call_view = rendered
                    .pieces
                    .iter()
                    .any(|piece| piece.binding_source.is_some())
                    .then(|| std::sync::Arc::new(rendered.clone()));
                let mut calls = Vec::new();
                // Properties arrive in source order. Every earlier covered
                // start precedes this one, so only the furthest end is needed.
                let mut covered_end = None;
                let hole = rendered.first_structural_hole();
                let frontier = rendered.frontiers.iter().copied().min();
                for property in hir.properties() {
                    checkpoint()?;
                    if hole.is_some_and(|start| start <= property.key_range.end())
                        || frontier.is_some_and(|start| {
                            start <= property.key_range.end() || start < property.range.end()
                        })
                        || covered_end.is_some_and(|end| property.range.end() <= end)
                    {
                        continue;
                    }
                    let Some(field) = hir.field_fact_at(property.key_range) else {
                        continue;
                    };
                    if let Some(blocks) = &shared_blocks
                        && blocks.plan(ir, &hir, &rendered, property, field, &mut calls)
                    {
                        covered_end = Some(property.range.end());
                        continue;
                    }
                    let Some(kind) = field
                        .fields
                        .iter()
                        .find_map(|id| crate::template::template_kind(ir, ir.field(*id).key))
                    else {
                        continue;
                    };
                    let Some(type_id) = ir.type_by_name(&kind) else {
                        continue;
                    };
                    let call = rendered
                        .touching(property.key_range)
                        .any(|piece| {
                            piece.binding_source.is_some()
                                && piece.range.start() < property.key_range.end()
                                && property.key_range.start() < piece.range.end()
                        })
                        .then(|| {
                            let index = output.calls.len();
                            output.calls.push(ConsumedCall {
                                kind: kind.clone(),
                                name: property.key.to_string(),
                                source: binding_range(&rendered, property.key_range),
                                expansion: None,
                                site: CallSite {
                                    view: call_view
                                        .as_ref()
                                        .expect("projected key has a binding")
                                        .clone(),
                                    schema,
                                    state: state.clone(),
                                    key_range: property.key_range,
                                },
                            });
                            index
                        });
                    let Some(callee) = facts.template(type_id, &property.key) else {
                        rendered
                            .coverage
                            .limits
                            .insert(AnalysisLimit::UnavailableTemplate);
                        output
                            .coverage
                            .limits
                            .insert(AnalysisLimit::UnavailableTemplate);
                        if let Some(range) = property.value_range {
                            rendered.unresolved_bindings.push(range);
                        }
                        covered_end = Some(property.range.end());
                        continue;
                    };
                    let Some(body) = crate::template::template_body(ir, type_id) else {
                        continue;
                    };
                    let parent = hir
                        .schema_facts()
                        .iter()
                        .filter(|parent| {
                            parent.schema == field.schema
                                && parent.range.start() <= property.key_range.start()
                                && property.key_range.end() <= parent.range.end()
                        })
                        .min_by_key(|parent| parent.range.len());
                    let scope = parent.map_or_else(|| state.clone(), |parent| parent.state.clone());
                    let mut child_bindings = BTreeMap::new();
                    let mut child_raw = BTreeMap::new();
                    let mut child_present = BTreeSet::new();
                    let mut child_roots = BTreeMap::new();
                    let mut child_sources = BTreeMap::new();
                    let mut rejected = false;
                    for argument in hir.properties_in_range(property.range).filter(|argument| {
                        argument.path.len() == property.path.len() + 1
                            && argument.path.starts_with(&property.path)
                    }) {
                        let name = argument.key.to_string();
                        if !child_present.insert(name.clone()) {
                            continue;
                        }
                        if !callee.program.parameters.contains(name.as_str()) {
                            rejected = true;
                            if !from_literal_call && !rendered.is_literal(property.range) {
                                rendered
                                    .binding_issues
                                    .push(crate::checking::ConstraintEvidence {
                                        severity: rules::source::Severity::Error,
                                        kind: crate::checking::IssueKind::Key,
                                        range: argument.key_range,
                                        explanation:
                                            crate::checking::Explanation::UnknownParameter {
                                                key: property.key.to_string(),
                                                parameter: name.to_string(),
                                            },
                                        container: property.range,
                                    });
                            }
                            continue;
                        }
                        let Some(value) = &argument.scalar else {
                            continue;
                        };
                        let roots = rendered.dependencies(value.range);
                        let raw = rendered
                            .text
                            .get(value.range.start() as usize..value.range.end() as usize);
                        let (logical, decoded) = match raw
                            .filter(|_| value.quoted)
                            .and_then(parser::decode_quoted_script)
                        {
                            Some((text, map)) => (text, Some(map)),
                            None => (value.value.to_string(), None),
                        };
                        if let Some(source) = super::projection::argument(
                            &rendered,
                            value,
                            logical.len(),
                            decoded.as_ref(),
                        ) {
                            child_sources.insert(name.clone(), source);
                        }
                        if !rendered.has_hole(value.range) {
                            child_bindings.insert(name.clone(), logical);
                            if let Some(raw) = raw {
                                child_raw.insert(name.clone(), raw.to_owned());
                            }
                        }
                        child_roots.insert(name, roots);
                    }
                    // A complete script splice can supply any subset of an
                    // argument list. Its names become known only after parsing.
                    if !rejected
                        && child_present.len() < callee.program.parameters.len()
                        && !rendered.has_hole(property.range)
                        && rendered.touching(property.range).any(|piece| {
                            piece.script
                                && piece.range.start() < property.range.end()
                                && property.range.start() < piece.range.end()
                        })
                    {
                        if let Some(reads) = crate::template::direct_reads(
                            &callee.program,
                            Some(&child_present),
                            &mut binding_budget,
                            checkpoint,
                        )? {
                            let missing = reads
                                .difference(&child_present)
                                .map(|name| format!("`{name}`"))
                                .collect::<Vec<_>>();
                            if !missing.is_empty() {
                                rejected = true;
                                rendered
                                    .binding_issues
                                    .push(crate::checking::ConstraintEvidence {
                                        severity: rules::source::Severity::Error,
                                        kind: crate::checking::IssueKind::Cardinality,
                                        range: property.key_range,
                                        explanation:
                                            crate::checking::Explanation::MissingParameters {
                                                key: property.key.to_string(),
                                                names: missing,
                                            },
                                        container: property.range,
                                    });
                            }
                        } else {
                            rendered.coverage.limits.insert(AnalysisLimit::Nodes);
                        }
                    }
                    if rejected {
                        // Retain the rejected map for source projection. Its keys
                        // must never be interpreted as statements in the body.
                        if let Some(range) = property.value_range {
                            rendered.unresolved_bindings.push(range);
                        }
                        covered_end = Some(property.range.end());
                        continue;
                    }
                    let mut child_influence = influence.clone();
                    child_influence.extend(rendered.dependencies(property.key_range));
                    calls.push((
                        property.range,
                        RenderTask::Enter {
                            template: callee,
                            call,
                            bindings: child_bindings,
                            raw: child_raw,
                            present: child_present,
                            root_names: child_roots,
                            binding_sources: child_sources,
                            from_literal_call: from_literal_call
                                || rendered.is_literal(property.range),
                            influence: child_influence,
                            schema: body,
                            state: Box::new(scope),
                        },
                    ));
                    covered_end = Some(property.range.end());
                }
                calls.sort_by_key(|(range, _)| (range.start(), range.end()));
                let rendered = std::sync::Arc::new(rendered);
                let mut tasks = Vec::new();
                let mut from = 0;
                for (range, call) in calls {
                    tasks.push(RenderTask::Emit {
                        source: rendered.clone(),
                        range: text::TextRange::new(from, range.start())
                            .expect("ordered call prefix"),
                    });
                    tasks.push(call);
                    from = range.end();
                }
                tasks.push(RenderTask::Emit {
                    source: rendered.clone(),
                    range: text::TextRange::new(from, rendered.text.len() as u32)
                        .expect("call suffix"),
                });
                work.extend(tasks.into_iter().rev());
            }
        }
    }

    Ok(output)
}
