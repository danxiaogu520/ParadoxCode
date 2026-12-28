use crate::ir_semantic::{self, WorkspaceFacts};
use crate::support::{ParsedContent, ParsedInput, word_range};
use crate::types::{CancellationToken, Cancelled, CompletionItem, CompletionKind};
use engine::AnalysisSnapshot;
use hir::analysis::{Analysis, AnalysisCoverage, AnalysisLimit};
use rules::ir::{FieldId, FieldValue, Matcher, MatcherId, RefTarget, Shape};
use std::collections::{BTreeSet, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use text::{TextRange, TextSize};

pub(crate) fn try_ir_completion(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    position: TextSize,
    cancellation: &CancellationToken,
) -> Result<Option<Analysis<Vec<CompletionItem>>>, Cancelled> {
    try_ir_completion_goal(snapshot, input, position, cancellation, false)
}
pub(crate) fn try_ir_completion_for_protocol(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    position: TextSize,
    cancellation: &CancellationToken,
) -> Result<Option<Analysis<Vec<CompletionItem>>>, Cancelled> {
    try_ir_completion_goal(snapshot, input, position, cancellation, true)
}
fn try_ir_completion_goal(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    position: TextSize,
    cancellation: &CancellationToken,
    protocol: bool,
) -> Result<Option<Analysis<Vec<CompletionItem>>>, Cancelled> {
    if let Some(projected) =
        projected_consumption_completion(snapshot, input, position, cancellation, protocol)?
    {
        return Ok(Some(projected));
    }
    let mut coverage = AnalysisCoverage::default();
    let items = try_ir_completion_inner(snapshot, input, position, cancellation, 0, &mut coverage)?;
    Ok(items.map(|value| Analysis { value, coverage }))
}

fn projected_consumption_completion(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    position: u32,
    cancellation: &CancellationToken,
    protocol: bool,
) -> Result<Option<Analysis<Vec<CompletionItem>>>, Cancelled> {
    projected_consumption_completion_goal(
        snapshot,
        input,
        position,
        cancellation,
        validation_workers(),
        protocol,
    )
}

#[cfg(test)]
fn projected_consumption_completion_with_workers(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    position: u32,
    cancellation: &CancellationToken,
    max_workers: usize,
) -> Result<Option<Analysis<Vec<CompletionItem>>>, Cancelled> {
    projected_consumption_completion_goal(
        snapshot,
        input,
        position,
        cancellation,
        max_workers,
        false,
    )
}
fn projected_consumption_completion_goal(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    position: TextSize,
    cancellation: &CancellationToken,
    max_workers: usize,
    protocol: bool,
) -> Result<Option<Analysis<Vec<CompletionItem>>>, Cancelled> {
    let Some(projection) =
        crate::ir_template::consumption_at(snapshot, input, position, cancellation)?
    else {
        return Ok(None);
    };
    let mut coverage = projection.body.coverage.clone();
    let incomplete = AtomicBool::new(!coverage.is_complete());
    let validator = crate::ir_template::ConsumptionEditValidator::new(snapshot, input, &projection);
    let mut items = Vec::new();
    let mut seen = BTreeSet::new();
    for point in &projection.positions {
        cancellation.checkpoint()?;
        let mut contexts = projection
            .body
            .hir
            .schema_facts()
            .iter()
            .filter(|context| contains(context.range, point.generated))
            .collect::<Vec<_>>();
        let shortest = contexts.iter().map(|context| context.range.len()).min();
        contexts.retain(|context| Some(context.range.len()) == shortest);
        for context in contexts {
            let parsed = std::sync::Arc::new(projection.body.hir.syntax().clone());
            let fragment_hir = hir::lower_ir_schema_in_range(
                parsed.clone(),
                snapshot.ir(),
                context.schema,
                context.subtypes.clone(),
                context.state.clone(),
                &WorkspaceFacts { snapshot },
                context.range,
            );
            let mut fragment = input.clone();
            fragment.source = parsed.source_handle();
            fragment.parsed = ParsedContent::Text(parsed);
            fragment.hir = Some(std::sync::Arc::new(fragment_hir));
            let candidates = try_ir_completion_inner(
                snapshot,
                &fragment,
                point.generated,
                cancellation,
                1,
                &mut coverage,
            )?
            .unwrap_or_default();
            if !coverage.is_complete() {
                incomplete.store(true, Ordering::Release);
            }
            let checked = validate_projected_candidates(
                candidates,
                &projection,
                point,
                &validator,
                cancellation,
                max_workers,
                protocol.then_some(&incomplete),
            )?;
            coverage.merge(&checked.coverage);
            for item in checked.value {
                if seen.insert((
                    item.label.clone(),
                    item.replacement_range,
                    item.insert_text.clone(),
                    item.is_snippet,
                )) {
                    items.push(item);
                }
            }
        }
    }
    Ok(Some(Analysis {
        value: items,
        coverage,
    }))
}

// Extra workers are shared by concurrent requests. The caller also validates
// one chunk, so a typing burst cannot multiply the helper-thread budget.
fn validation_workers() -> usize {
    std::thread::available_parallelism()
        .map_or(1, usize::from)
        .saturating_sub(1)
        .clamp(1, 6)
}
fn extra_validation_workers() -> &'static AtomicUsize {
    static WORKERS: std::sync::OnceLock<AtomicUsize> = std::sync::OnceLock::new();
    WORKERS.get_or_init(|| AtomicUsize::new(validation_workers() - 1))
}

struct ValidationWorkerPermit;
impl ValidationWorkerPermit {
    fn acquire() -> Option<Self> {
        let mut free = extra_validation_workers().load(Ordering::Relaxed);
        while free > 0 {
            match extra_validation_workers().compare_exchange_weak(
                free,
                free - 1,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => return Some(Self),
                Err(current) => free = current,
            }
        }
        None
    }
}
impl Drop for ValidationWorkerPermit {
    fn drop(&mut self) {
        extra_validation_workers().fetch_add(1, Ordering::Release);
    }
}

fn validate_projected_candidates(
    candidates: Vec<CompletionItem>,
    projection: &crate::ir_template::ConsumptionProjection,
    point: &crate::ir_template::ConsumedPosition,
    validator: &crate::ir_template::ConsumptionEditValidator<'_>,
    cancellation: &CancellationToken,
    max_workers: usize,
    incomplete: Option<&AtomicBool>,
) -> Result<Analysis<Vec<CompletionItem>>, Cancelled> {
    let work = |candidates: Vec<CompletionItem>,
                validator: &mut crate::ir_template::ConsumptionEditValidator<'_>| {
        let mut coverage = AnalysisCoverage::default();
        let mut items = Vec::new();
        for mut item in candidates {
            let Some((range, text)) = projection.edit(
                point,
                item.replacement_range,
                &item.insert_text,
                item.is_snippet,
            ) else {
                continue;
            };
            item.replacement_range = range;
            item.insert_text = text;
            let mut interpretations = Vec::new();
            let checked = if incomplete.is_some_and(|known| known.load(Ordering::Acquire)) {
                validator.validate_with_known_frontier(&item, &mut interpretations, cancellation)?
            } else {
                validator.validate(&item, &mut interpretations, cancellation)?
            };
            if !checked.coverage.is_complete()
                && let Some(known) = incomplete
            {
                known.store(true, Ordering::Release);
            }
            coverage.merge(&checked.coverage);
            if checked.value == hir::analysis::Validation::Invalid {
                continue;
            }
            item.template_evidence = Some(crate::types::TemplateCompletionEvidence {
                validation: checked.value,
                witness: Default::default(),
                interpretations,
            });
            items.push(item);
        }
        Ok::<_, Cancelled>(Analysis {
            value: items,
            coverage,
        })
    };
    let desired = (candidates.len() / 128).min(max_workers).max(1);
    let permits = (1..desired)
        .map_while(|_| ValidationWorkerPermit::acquire())
        .collect::<Vec<_>>();
    if permits.is_empty() {
        return work(candidates, &mut validator.clone());
    }
    let mut source = candidates.into_iter();
    let mut chunks: VecDeque<(usize, Vec<CompletionItem>)> = VecDeque::new();
    while source.len() > 0 {
        chunks.push_back((chunks.len(), source.by_ref().take(32).collect()));
    }
    // Expansions discover actual frontiers early. Output still uses original
    // chunk ordinals, so scheduling cannot change ordering or first-wins data.
    let (mut priority, remaining): (VecDeque<_>, VecDeque<_>) =
        chunks.into_iter().partition(|(_, chunk)| {
            chunk
                .iter()
                .any(|item: &CompletionItem| item.kind == CompletionKind::DynamicDefinition)
        });
    priority.extend(remaining);
    let queue = Mutex::new(priority);
    let worker = || {
        let mut validator = validator.clone();
        let mut results = Vec::new();
        loop {
            let next = queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .pop_front();
            let Some((ordinal, chunk)) = next else {
                break;
            };
            results.push((ordinal, work(chunk, &mut validator)?));
        }
        Ok::<_, Cancelled>(results)
    };
    let results = std::thread::scope(|scope| {
        let handles = permits
            .into_iter()
            .map(|permit| {
                let worker = &worker;
                scope.spawn(move || {
                    let _permit = permit;
                    worker()
                })
            })
            .collect::<Vec<_>>();
        let mut results = vec![worker()];
        for handle in handles {
            results.push(
                handle
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
            );
        }
        results
    });
    let mut batches = Vec::new();
    for result in results {
        batches.extend(result?);
    }
    batches.sort_unstable_by_key(|(ordinal, _)| *ordinal);
    let mut merged = Analysis {
        value: Vec::new(),
        coverage: AnalysisCoverage::default(),
    };
    // Ordered batches preserve the original candidate order,
    // including first-wins deduplication and the evidence attached to each item.
    for (_, result) in batches {
        merged.coverage.merge(&result.coverage);
        merged.value.extend(result.value);
    }
    Ok(merged)
}

fn try_ir_completion_inner(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    position: TextSize,
    cancellation: &CancellationToken,
    depth: usize,
    coverage: &mut AnalysisCoverage,
) -> Result<Option<Vec<CompletionItem>>, Cancelled> {
    cancellation.checkpoint()?;
    if depth >= 8 {
        coverage.limits.insert(AnalysisLimit::ConsumptionDepth);
        return Ok(Some(Vec::new()));
    }
    if !ir_semantic::has_ir_schema(snapshot, input) {
        return Ok(None);
    }
    let Some(hir) = input.hir.as_deref() else {
        return Ok(None);
    };
    let ir = snapshot.ir();
    if let Some(items) = path_value_completion(snapshot, input, hir, position, cancellation)? {
        return Ok(Some(items));
    }
    let local_source = input.source.to_string();
    let local_position = position;
    let local_replacement = word_range(&local_source, local_position);
    let prefix = input.source_text(local_replacement).unwrap_or_default();
    let replacement_range = local_replacement;
    let cursor_schema = schema_fact_at_cursor(hir, position);
    // A projected fragment retains the original CST and its outer properties.
    // Only keys inside the active container can own the scalar being edited;
    // an enclosing block outside the fragment is not a scalar value context.
    let value_property = hir
        .properties()
        .iter()
        .filter(|property| {
            cursor_schema.is_none_or(|schema| {
                schema.range.start() <= property.key_range.start()
                    && property.key_range.end() <= schema.range.end()
            })
        })
        .find(|property| {
            position > property.key_range.end()
                && (position <= property.range.end()
                    || (property.value_range.is_none()
                        && input
                            .source
                            .get(property.range.end() as usize..position as usize)
                            .is_some_and(|gap| gap.trim().is_empty())))
                && property.operator.is_some()
                && !cursor_schema.is_some_and(|active| {
                    hir.field_fact_at(property.key_range).is_some_and(|field| {
                        !hir.schema_facts().iter().any(|parent| {
                            parent.schema == field.schema && parent.range == active.range
                        })
                    })
                })
                && !property.value_range.is_some_and(|range| {
                    !range.is_empty() && hir.schema_facts().iter().any(|fact| fact.range == range)
                })
        });
    let mut items = Vec::new();
    if let Some((invocation, summary)) = template_invocation_at(ir, snapshot, hir, position)
        && let Some(property) = value_property.filter(|property| {
            property.path.len() == invocation.path.len() + 1
                && property.path.starts_with(&invocation.path)
                && summary
                    .parameters
                    .iter()
                    .any(|parameter| parameter.name == property.key)
        })
    {
        let constraints = crate::ir_template::parameter_sites_at(
            snapshot,
            hir,
            invocation,
            &summary.kind,
            &summary.name,
            &property.key,
            cancellation,
        )?;
        {
            coverage.merge(&constraints.coverage);
            append_template_value_items(
                snapshot,
                &constraints,
                hir,
                invocation,
                &summary,
                coverage,
                replacement_range,
                prefix,
                &property.key,
                cancellation,
                &mut items,
            )?;
            for item in &mut items {
                item.insert_text = scalar_insert_text(
                    &item.insert_text,
                    property.scalar.as_ref().is_some_and(|scalar| scalar.quoted),
                );
            }
            return Ok(Some(items));
        }
    }
    if value_property.is_none()
        && let Some((_, summary)) = template_invocation_at(ir, snapshot, hir, position)
    {
        for parameter in &summary.parameters {
            cancellation.checkpoint()?;
            if !parameter
                .name
                .to_ascii_lowercase()
                .starts_with(&prefix.to_ascii_lowercase())
            {
                continue;
            }
            items.push(CompletionItem {
                is_snippet: false,
                template_evidence: None,
                label: parameter.name.clone(),
                kind: CompletionKind::DynamicParameter,
                detail: "parameter".into(),
                documentation: ir
                    .parameter_doc(&summary.kind, &summary.name, &parameter.name, None)
                    .map(str::to_owned),
                replacement_range,
                insert_text: format!("{} = ", parameter.name),
                sort_score: u32::from(!parameter.required),
                deprecated: false,
                resolve_data: None,
            });
        }
        items.sort_by(|a, b| {
            a.sort_score
                .cmp(&b.sort_score)
                .then_with(|| crate::support::ascii_case_cmp(&a.label, &b.label))
        });
        return Ok(Some(items));
    }
    let mut scope_state = schema_fact_at_cursor(hir, position).map(|fact| fact.state.clone());
    if let Some(state) = &mut scope_state
        && state.current.first().is_none_or(|current| matches!(current, hir::ScopeValue::Unknown)
            || matches!(current, hir::ScopeValue::Known(scopes) if scopes.iter().all(|scope| scope.eq_ignore_ascii_case("any"))))
        && let Some(owner) = hir.definitions().iter().find(|definition| contains(definition.range, position)
            && crate::semantic::dynamic_definition_type(snapshot, &definition.kind))
    {
        crate::template_contracts::seed_definition_scope(
            snapshot, &owner.kind, &owner.name, state, cancellation,
        )?;
    }
    if let Some(property) = value_property {
        let Some(fact) = hir.field_fact_at(property.key_range) else {
            return Ok(Some(items));
        };
        let facts = WorkspaceFacts { snapshot };
        let query_context =
            hir::query::PropertyQueryContext::for_property(hir.properties(), property)
                .defer_templates(
                    hir.parameter_references()
                        .iter()
                        .any(|reference| contains(reference.owner_range, position)),
                );
        let mut candidates = hir::checking::field_candidates_with_context(
            ir,
            fact.schema,
            &property.key,
            Shape::Scalar,
            &facts,
            &query_context,
        );
        if candidates
            .iter()
            .any(|field| matches!(ir.matcher(ir.field(*field).key), Matcher::Literal(_)))
        {
            candidates
                .retain(|field| matches!(ir.matcher(ir.field(*field).key), Matcher::Literal(_)));
        }
        candidates.retain(|field_id| {
            ir.field(*field_id).scope.as_ref().is_none_or(|scope| {
                scope.scopes_in.is_empty()
                    || scope_state
                        .as_ref()
                        .and_then(|state| state.current.first())
                        .is_none_or(|current| {
                            ir_semantic::scope_allows(ir, current, &scope.scopes_in)
                        })
            })
        });
        if candidates.iter().any(|id| matches!(ir.field(*id).value, FieldValue::Scalar(matcher) if matches!(ir.matcher(matcher), Matcher::Scalar | Matcher::Opaque)))
            && let Some(schema) = schema_fact_at_cursor(hir, position)
            && let Some((on, mut query)) = legacy_switch_query(ir, hir, schema.range)
            && property.key.eq_ignore_ascii_case(ir.strings().resolve(on))
        {
            query.projection = rules::ir::QueryProjection::Keys;
            query.selector = None;
            for (label, source) in ir_semantic::query_spellings(ir, &query, snapshot, prefix, scope_state.as_ref(), &query_context) {
                let Some(rank) = prefix_rank(&label, prefix) else { continue; };
                let field = ir.field(source);
                items.push(CompletionItem {
                    is_snippet: false, template_evidence: None, label: label.clone(), kind: CompletionKind::Key,
                    detail: ir_semantic::field_context(ir, query.schema, source),
                    documentation: super::field_documentation(ir, field, true, &label).map(str::to_owned),
                    replacement_range, insert_text: label, sort_score: rank, deprecated: field.deprecated,
                    resolve_data: Some(format!("ir-field:{}:{}", snapshot.ir_fingerprint(), source.index())),
                });
            }
        }
        // A quoted multi-word option or a selector with colons must be
        // replaced as a unit. Keep delimiters outside the edit and avoid
        // crossing script boundaries in embedded or multi-line text.
        let (replacement_range, prefix) = property
            .scalar
            .as_ref()
            .and_then(|scalar| {
                if !contains(scalar.range, position)
                    || !(scalar.quoted || scalar.value.contains(':'))
                    || scalar.value.contains(['\n', '\r', '$'])
                {
                    return None;
                }
                let raw = input.source_text(scalar.range)?;
                let start = scalar.range.start() + u32::from(raw.starts_with('"'));
                let end = scalar.range.end() - u32::from(raw.len() > 1 && raw.ends_with('"'));
                let range = TextRange::new(start, end)?;
                if position > end {
                    return None;
                }
                // Text after the cursor may name a deleted or renamed symbol.
                let typed = input.source_text(TextRange::new(start, position)?)?;
                Some((range, typed))
            })
            .unwrap_or((replacement_range, prefix));
        // The current token may be incomplete or belong to another overload.
        // Offer every scalar overload available in the current scope.
        for field_id in candidates.iter().copied() {
            let field = ir.field(field_id);
            if let FieldValue::Scalar(matcher) = field.value {
                append_value_items(
                    snapshot,
                    ir,
                    matcher,
                    field_id,
                    field.deprecated,
                    field.doc,
                    replacement_range,
                    prefix,
                    scope_state.as_ref(),
                    &query_context,
                    cancellation,
                    &mut items,
                )?;
            }
        }
        if candidates.is_empty() {
            for field_id in ir.lookup(fact.schema, &property.key, Shape::Block) {
                let field = ir.field(field_id);
                let FieldValue::Block(schema) = field.value else {
                    continue;
                };
                let Some(matcher) = ir.schema(schema).items else {
                    continue;
                };
                let start = items.len();
                append_value_items(
                    snapshot,
                    ir,
                    matcher,
                    field_id,
                    field.deprecated,
                    field.doc,
                    replacement_range,
                    prefix,
                    scope_state.as_ref(),
                    &query_context,
                    cancellation,
                    &mut items,
                )?;
                for item in &mut items[start..] {
                    item.insert_text = format!("{{ {} }}", item.insert_text);
                }
            }
        }
    } else {
        let Some(schema_fact) = schema_fact_at_cursor(hir, position) else {
            return Ok(Some(items));
        };
        let state = scope_state.as_ref().expect("schema fact at cursor");
        let query_context =
            hir::query::PropertyQueryContext::in_container(hir.properties(), schema_fact.range)
                .defer_templates(
                    hir.parameter_references()
                        .iter()
                        .any(|reference| contains(reference.owner_range, position)),
                );
        if let Some(matcher) = ir.schema(schema_fact.schema).items {
            for label in ir_semantic::spellings_with_context(
                ir,
                matcher,
                snapshot,
                prefix,
                Some(state),
                &query_context,
            ) {
                cancellation.checkpoint()?;
                let Some(rank) = prefix_rank(&label, prefix) else {
                    continue;
                };
                items.push(CompletionItem {
                    is_snippet: false,
                    template_evidence: None,
                    label: label.clone(),
                    kind: matcher_kind(ir.matcher(matcher)),
                    detail: ir_semantic::describe(ir, matcher),
                    documentation: ir.member_doc(matcher, &label).map(str::to_owned),
                    replacement_range,
                    insert_text: label,
                    sort_score: rank,
                    deprecated: false,
                    resolve_data: None,
                });
            }
        }
        let current_property = hir
            .properties()
            .iter()
            .find(|property| contains(property.key_range, position));
        // Cardinality only matters for bounded fields. Count the existing
        // (key, shape) pairs once instead of walking the document per candidate.
        let mut existing_counts = rustc_hash::FxHashMap::default();
        if ir
            .fields(schema_fact.schema)
            .iter()
            .any(|id| ir.field(*id).card.max.is_some())
        {
            for property in hir.properties().iter().filter(|property| {
                current_property.is_none_or(|current| current.key_range != property.key_range)
                    && crate::support::contains(schema_fact.range, property.key_range.start())
            }) {
                let Some(fact) = hir
                    .field_fact_at(property.key_range)
                    .filter(|fact| fact.schema == schema_fact.schema)
                else {
                    continue;
                };
                for shape in [None, Some(Shape::Scalar), Some(Shape::Block)] {
                    if fact.fields.iter().any(|id| ir.shape(*id) == shape) {
                        *existing_counts
                            .entry((property.key.to_ascii_lowercase(), shape))
                            .or_insert(0_u32) += 1;
                    }
                }
            }
        }
        // A schema's own keys__ bundle ranks like local declarations. Other
        // schemas borrowing the same bundle still prefer their local fields.
        let schema_name = ir.strings().resolve(ir.schema(schema_fact.schema).name);
        let preview = std::cell::LazyCell::new(|| {
            hir::checking::display_ranges(ir, hir).contains_descendant(TextRange::empty(position))
        });
        let local_fields = format!("/schemas/{schema_name}/fields/");
        let own_bundle = format!("/mixins/keys__{schema_name}/fields/");
        for field_id in ir.fields(schema_fact.schema) {
            cancellation.checkpoint()?;
            let field = ir.field(field_id);
            if field.scope.as_ref().is_some_and(|scope| {
                !scope.scopes_in.is_empty()
                    && state.current.first().is_some_and(|current| {
                        !ir_semantic::scope_allows(ir, current, &scope.scopes_in)
                    })
            }) && !*preview
            {
                continue;
            }
            let matcher = field.key;
            let compatibility = matches!(ir.matcher(matcher), Matcher::Scalar | Matcher::Opaque)
                .then(|| legacy_switch_query(ir, hir, schema_fact.range))
                .flatten();
            let compatibility_spellings = compatibility.as_ref().map(|(_, query)| {
                ir_semantic::query_spellings(
                    ir,
                    query,
                    snapshot,
                    prefix,
                    Some(state),
                    &query_context,
                )
            });
            let labels = compatibility_spellings.as_ref().map_or_else(
                || {
                    ir_semantic::spellings_with_context(
                        ir,
                        matcher,
                        snapshot,
                        prefix,
                        Some(state),
                        &query_context,
                    )
                },
                |items| items.iter().map(|(label, _)| label.clone()).collect(),
            );
            let template_kind = crate::ir_template::template_kind(ir, matcher);
            let detail = if let Matcher::Enum { id: enum_id } = ir.matcher(matcher) {
                ir.strings()
                    .resolve(ir.enums[enum_id.index()].name)
                    .to_owned()
            } else {
                ir_semantic::field_context(ir, schema_fact.schema, field_id)
            };
            let provenance_rank = 100
                * u32::from(ir.provenance_of(field_id).is_some_and(|origin| {
                    let pointer = ir.strings().resolve(origin.pointer);
                    !pointer.starts_with(&local_fields) && !pointer.starts_with(&own_bundle)
                }));
            for label in labels {
                cancellation.checkpoint()?;
                let Some(rank) = prefix_rank(&label, prefix) else {
                    continue;
                };
                if let Some(kind) = &template_kind
                    && !*preview
                    && !crate::template_contracts::allows_call(
                        snapshot,
                        kind,
                        &label,
                        state,
                        cancellation,
                    )?
                {
                    continue;
                }
                if field.card.max.is_some_and(|max| {
                    existing_counts
                        .get(&(label.to_ascii_lowercase(), ir.shape(field_id)))
                        .copied()
                        .unwrap_or(0)
                        >= max
                }) {
                    continue;
                }
                let assignment =
                    current_property.is_none_or(|property| property.operator.is_none());
                let label_text = key_insert_text(
                    snapshot,
                    ir,
                    matcher,
                    ir.shape(field_id),
                    &label,
                    assignment,
                );
                let label_text = if assignment
                    && matches!(field.value, FieldValue::Scalar(value) if matches!(ir.matcher(value), Matcher::Path(_)))
                {
                    format!("{} = \"$0\"", crate::insertion::snippet_literal(&label))
                } else {
                    label_text
                };
                let source_field_id = compatibility_spellings
                    .as_ref()
                    .and_then(|items| {
                        items
                            .iter()
                            .find(|(candidate, _)| candidate.eq_ignore_ascii_case(&label))
                            .map(|(_, field)| *field)
                    })
                    .or_else(|| {
                        ir_semantic::projected_source(ir, matcher, &label, snapshot, &query_context)
                    })
                    .unwrap_or(field_id);
                let source_field = ir.field(source_field_id);
                items.push(CompletionItem {
                    is_snippet: assignment
                        && (ir.shape(field_id) == Some(Shape::Block) || label_text.contains("$0")),
                    template_evidence: None,
                    label: label.clone(),
                    kind: if template_kind.is_some() {
                        CompletionKind::DynamicDefinition
                    } else if matches!(ir.matcher(matcher), Matcher::Literal(_)) {
                        CompletionKind::Key
                    } else {
                        matcher_kind(ir.matcher(matcher))
                    },
                    detail: detail.clone(),
                    documentation: super::field_documentation(ir, source_field, true, &label)
                        .map(str::to_owned),
                    replacement_range,
                    insert_text: label_text,
                    sort_score: rank
                        + 1000 * u32::from(field.deprecated || source_field.deprecated)
                        + provenance_rank,
                    deprecated: field.deprecated || source_field.deprecated,
                    resolve_data: Some(format!(
                        "ir-field:{}:{}",
                        snapshot.ir_fingerprint(),
                        source_field_id.index()
                    )),
                });
            }
        }
    }
    if let Some(property) = value_property.filter(|property| {
        property.scalar.is_some()
            || hir.field_fact_at(property.key_range).is_some_and(|field| {
                !hir::checking::field_candidates_with_context(
                    ir,
                    field.schema,
                    &property.key,
                    Shape::Scalar,
                    &WorkspaceFacts { snapshot },
                    &hir::query::PropertyQueryContext::for_property(hir.properties(), property),
                )
                .is_empty()
            })
    }) {
        for item in &mut items {
            if !item.is_snippet {
                item.insert_text = scalar_insert_text(
                    &item.insert_text,
                    property.scalar.as_ref().is_some_and(|scalar| scalar.quoted),
                );
            }
        }
    }
    items.sort_by_cached_key(|item| (item.sort_score, item.label.to_ascii_lowercase()));
    // Retain order is observable; the sets are only membership probes.
    let mut seen = rustc_hash::FxHashSet::default();
    let mut exact_labels = rustc_hash::FxHashSet::default();
    items.retain(|item| {
        let block = item
            .insert_text
            .split_once('=')
            .is_some_and(|(_, value)| value.trim_start().starts_with('{'));
        exact_labels.insert(item.label.clone())
            && seen.insert((item.label.to_ascii_lowercase(), block))
    });
    Ok(Some(items))
}

/// Legacy control metadata projects the same domains as authored field queries.
fn legacy_switch_query(
    ir: &rules::ir::RulesIr,
    hir: &hir::HirFile,
    container: TextRange,
) -> Option<(rules::ir::Symbol, rules::ir::FieldQuery)> {
    let parent = hir
        .properties()
        .iter()
        .find(|property| property.value_range == Some(container))?;
    let control = hir
        .field_fact_at(parent.key_range)?
        .fields
        .iter()
        .filter_map(|id| ir.field(*id).control.as_ref())
        .find(|control| control.kind == rules::source::ControlKind::Switch)?;
    let on = control.on?;
    let mut query =
        rules::ir::FieldQuery::new(control.selector_schema?, rules::ir::QueryProjection::Values);
    query.shape = Some(Shape::Scalar);
    query.call_args_none = true;
    query.selector = Some(rules::ir::QuerySelector::Sibling(on));
    Some((on, query))
}

#[allow(clippy::too_many_arguments)]
fn append_template_value_items(
    snapshot: &AnalysisSnapshot,
    sites: &[crate::ir_template::ParameterSite],
    source: &hir::HirFile,
    invocation: &hir::HirProperty,
    summary: &engine::DynamicDefinitionSummary,
    coverage: &mut AnalysisCoverage,
    replacement_range: TextRange,
    prefix: &str,
    parameter: &str,
    cancellation: &CancellationToken,
    items: &mut Vec<CompletionItem>,
) -> Result<(), Cancelled> {
    let mut connected = sites.to_vec();
    let mut inputs = crate::ir_template::invocation_inputs(source, invocation);
    inputs.values.remove(parameter);
    for related in summary
        .parameters
        .iter()
        .filter(|related| related.name != parameter && !inputs.values.contains_key(&related.name))
    {
        let other = crate::ir_template::parameter_sites_for_inputs(
            snapshot,
            &summary.kind,
            &summary.name,
            &related.name,
            &inputs,
            crate::ir_template::invocation_state(source, invocation),
            cancellation,
        )?;
        coverage.merge(&other.coverage);
        connected.extend(other.value);
    }
    let sites = connected.as_slice();
    let relations = crate::ir_template::relational_candidates(
        snapshot,
        sites,
        parameter,
        prefix,
        cancellation,
    )?;
    coverage.merge(&relations.coverage);
    let mut emitted = BTreeSet::new();
    for mut witness in relations {
        cancellation.checkpoint()?;
        let Some(label) = witness.get(parameter).cloned() else {
            continue;
        };
        let Some(rank) = prefix_rank(&label, prefix) else {
            continue;
        };
        let mut checked = crate::ir_template::validate_candidate(
            snapshot,
            source,
            invocation,
            summary,
            parameter,
            &witness,
            cancellation,
        )?;
        let scalar_unknown = sites.iter().any(|site| {
            !matches!(site.domain, crate::ir_template::Domain::Template { .. })
                && site.witness_validation(snapshot, &witness) == hir::analysis::Validation::Unknown
        });
        if scalar_unknown && checked.value == hir::analysis::Validation::Valid {
            checked.value = hir::analysis::Validation::Unknown;
            checked
                .coverage
                .residuals
                .insert(hir::analysis::ResidualReason::Binding);
        }
        coverage.merge(&checked.coverage);
        if checked.value == hir::analysis::Validation::Invalid {
            continue;
        }
        let interpretations = crate::ir_template::candidate_interpretations(
            snapshot,
            source,
            invocation,
            summary,
            &witness,
            parameter,
            cancellation,
        )?;
        let query_sources = crate::ir_template::candidate_query_fields(
            snapshot,
            source,
            invocation,
            summary,
            &witness,
            parameter,
            cancellation,
        )?;
        let mut query_docs = query_sources
            .iter()
            .filter_map(|field| {
                super::field_documentation(snapshot.ir(), snapshot.ir().field(*field), true, &label)
            })
            .collect::<Vec<_>>();
        let parameter_doc =
            snapshot
                .ir()
                .parameter_doc(&summary.kind, &summary.name, parameter, Some(&label));
        query_docs.extend(parameter_doc);
        query_docs.sort();
        query_docs.dedup();
        witness.remove(parameter);
        if !emitted.insert((label.clone(), witness.clone())) {
            continue;
        }
        let conditions = witness
            .iter()
            .map(|(name, value)| format!("`{name}` = `{value}`"))
            .collect::<Vec<_>>()
            .join(", ");
        let detail = if !conditions.is_empty() {
            format!("requires {conditions}")
        } else if checked.value == hir::analysis::Validation::Unknown {
            format!("unresolved value for Template parameter `{parameter}`")
        } else {
            format!("value for Template parameter `{parameter}`")
        };
        items.push(CompletionItem {
            is_snippet: false,
            template_evidence: Some(crate::types::TemplateCompletionEvidence {
                validation: checked.value,
                witness,
                interpretations,
            }),
            label: label.clone(),
            kind: CompletionKind::Value,
            detail,
            documentation: (!query_docs.is_empty()).then(|| query_docs.join("\n\n")),
            replacement_range,
            insert_text: if label.is_empty() {
                "\"\"".to_owned()
            } else {
                label
            },
            sort_score: rank,
            deprecated: query_sources
                .iter()
                .any(|field| snapshot.ir().field(*field).deprecated),
            resolve_data: query_sources
                .first()
                .filter(|_| parameter_doc.is_none())
                .map(|field| format!("ir-field:{}:{}", snapshot.ir_fingerprint(), field.index())),
        });
    }
    Ok(())
}

fn template_invocation_at<'a>(
    ir: &rules::ir::RulesIr,
    snapshot: &AnalysisSnapshot,
    hir: &'a hir::HirFile,
    position: TextSize,
) -> Option<(&'a hir::HirProperty, engine::DynamicDefinitionSummary)> {
    let template = ir.trait_by_name("Template")?;
    hir.properties()
        .iter()
        .filter(|property| property.scalar.is_none() && contains(property.range, position))
        .filter_map(|property| {
            let fact = hir.field_fact_at(property.key_range)?;
            let kind = fact.fields.iter().find_map(|field_id| {
                let field = ir.field(*field_id);
                let rules::ir::Matcher::Ref(RefTarget::Type { type_id, .. }) =
                    ir.matcher(field.key)
                else {
                    return None;
                };
                let info = ir.type_info(*type_id);
                (info
                    .trait_impls
                    .iter()
                    .any(|implementation| implementation.trait_id == template))
                .then(|| ir.strings().resolve(info.name).to_owned())
            })?;
            if hir.definitions().iter().any(|definition| {
                definition.kind.eq_ignore_ascii_case(&kind)
                    && crate::resolution::same_symbol_name(
                        snapshot,
                        &kind,
                        &definition.name,
                        &property.key,
                    )
                    && definition.range.start() <= property.range.start()
                    && property.range.end() <= definition.range.end()
            }) {
                return None;
            }
            let summary =
                crate::semantic::dynamic_definition_summary(snapshot, &kind, &property.key)?;
            Some((property, summary))
        })
        .min_by_key(|(property, _)| property.range.len())
}

fn path_value_completion(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    hir: &hir::HirFile,
    position: TextSize,
    cancellation: &CancellationToken,
) -> Result<Option<Vec<CompletionItem>>, Cancelled> {
    let ir = snapshot.ir();
    let Some((scalar, field, category)) = hir.properties().iter().find_map(|property| {
        let scalar = property.scalar.as_ref()?;
        if !contains(scalar.range, position) {
            return None;
        }
        let fact = hir.field_fact_at(property.key_range)?;
        fact.fields.iter().find_map(|id| {
            let field = ir.field(*id);
            let FieldValue::Scalar(matcher) = field.value else {
                return None;
            };
            let Matcher::Path(Some(category)) = ir.matcher(matcher) else {
                return None;
            };
            let category = ir.strings().resolve(*category);
            ir.game
                .profile
                .is_asset_category(category)
                .then_some((scalar, field, category))
        })
    }) else {
        return Ok(None);
    };
    let start = scalar.range.start() + u32::from(scalar.quoted);
    let Some(range) = TextRange::new(start, position) else {
        return Ok(Some(Vec::new()));
    };
    let prefix = input.source_text(range).unwrap_or_default();
    let rewrite = ir.game.profile.asset_path_rewrites.get(category);
    let prefix = ir.game.profile.asset_path(category, prefix);
    let children = snapshot.texture_catalog().children_with_prefix(&prefix);
    let mut items = Vec::new();
    for (labels, kind, detail) in [
        (children.directories, CompletionKind::Folder, "directory"),
        (
            children.files,
            CompletionKind::Value,
            if rewrite.is_some() {
                "asset path"
            } else {
                "texture path"
            },
        ),
    ] {
        for label in labels {
            cancellation.checkpoint()?;
            if kind == CompletionKind::Value
                && rewrite.is_some_and(|rule| !label.ends_with(rule.to.as_str()))
            {
                continue;
            }
            items.push(CompletionItem {
                is_snippet: false,
                template_evidence: None,
                insert_text: label.to_owned(),
                label: label.to_owned(),
                kind,
                detail: detail.into(),
                documentation: field.doc.map(|id| ir.strings().resolve(id).to_owned()),
                replacement_range: range,
                sort_score: u32::from(kind != CompletionKind::Folder),
                deprecated: field.deprecated,
                resolve_data: None,
            });
        }
    }
    Ok(Some(items))
}

#[allow(clippy::too_many_arguments)]
fn append_value_items(
    snapshot: &AnalysisSnapshot,
    ir: &rules::ir::RulesIr,
    matcher: MatcherId,
    field_id: FieldId,
    deprecated: bool,
    doc: Option<rules::ir::Symbol>,
    replacement_range: TextRange,
    prefix: &str,
    scope_state: Option<&hir::ScopeState>,
    query_context: &impl rules::query::QueryContext,
    cancellation: &CancellationToken,
    items: &mut Vec<CompletionItem>,
) -> Result<(), Cancelled> {
    // The name before `@` is supplied by the author. Complete the suffix
    // from this reader's matcher and keep the name in the actual edit.
    let suffix = ir.field(field_id).at_suffix.and_then(|matcher| {
        let (name, tail) = prefix.split_once('@')?;
        (!name.is_empty() && !tail.contains('@')).then_some((matcher, name, tail))
    });
    let (matcher, prefix) = suffix.map_or((matcher, prefix), |(id, _, tail)| (id, tail));
    for mut label in ir_semantic::spellings_with_context(
        ir,
        matcher,
        snapshot,
        prefix,
        scope_state,
        query_context,
    ) {
        cancellation.checkpoint()?;
        let Some(rank) = prefix_rank(&label, prefix) else {
            continue;
        };
        if let Some((_, name, _)) = suffix {
            label = format!("{name}@{label}");
        }
        let source_field_id =
            ir_semantic::projected_source(ir, matcher, &label, snapshot, query_context)
                .unwrap_or(field_id);
        let source_field = ir.field(source_field_id);
        let deprecated = deprecated || source_field.deprecated;
        items.push(CompletionItem {
            is_snippet: false,
            template_evidence: None,
            label: label.clone(),
            kind: matcher_kind(ir.matcher(matcher)),
            detail: if let Matcher::Ref(RefTarget::Type { type_id, .. }) = ir.matcher(matcher)
                && ir.is_builtin_member(*type_id, &label)
            {
                format!(
                    "built-in {}",
                    ir.strings().resolve(ir.type_info(*type_id).name)
                )
            } else {
                ir_semantic::describe(ir, matcher)
            },
            documentation: super::field_documentation(ir, source_field, false, &label)
                .or_else(|| doc.map(|doc| ir.strings().resolve(doc)))
                .map(str::to_owned),
            replacement_range,
            insert_text: label,
            sort_score: rank + 1000 * u32::from(deprecated),
            deprecated,
            resolve_data: Some(format!(
                "ir-value:{}:{}",
                snapshot.ir_fingerprint(),
                source_field_id.index()
            )),
        });
    }
    Ok(())
}

fn scalar_insert_text(text: &str, quoted: bool) -> String {
    if quoted {
        return parser::encode_quoted_script_text(text);
    }
    if text.is_empty()
        || text
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '"' | '#' | '{' | '}' | '='))
    {
        format!("\"{}\"", parser::encode_quoted_script_text(text))
    } else {
        text.to_owned()
    }
}

fn matcher_kind(matcher: &Matcher) -> CompletionKind {
    match matcher {
        Matcher::Enum { .. } => CompletionKind::EnumMember,
        Matcher::Scope(_) | Matcher::ScopedEnum { .. } | Matcher::Link => CompletionKind::Scope,
        Matcher::Ref(RefTarget::Type { .. }) | Matcher::Def { .. } => CompletionKind::Symbol,
        _ => CompletionKind::Value,
    }
}

fn prefix_rank(label: &str, prefix: &str) -> Option<u32> {
    if label
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
    {
        Some(0)
    } else if crate::support::ascii_case_contains(label, prefix) {
        Some(100)
    } else {
        None
    }
}

fn key_insert_text(
    snapshot: &AnalysisSnapshot,
    ir: &rules::ir::RulesIr,
    matcher: MatcherId,
    shape: Option<Shape>,
    label: &str,
    assignment: bool,
) -> String {
    if !assignment {
        return label.to_owned();
    }
    match shape {
        Some(Shape::Block) => template_snippet(snapshot, ir, matcher, label).unwrap_or_else(|| {
            format!(
                "{} = {{\n\t$0\n}}",
                crate::insertion::snippet_literal(label)
            )
        }),
        Some(Shape::Scalar) => template_snippet(snapshot, ir, matcher, label)
            .unwrap_or_else(|| format!("{} = $0", crate::insertion::snippet_literal(label))),
        None => format!("{label} = "),
    }
}

fn template_snippet(
    snapshot: &AnalysisSnapshot,
    ir: &rules::ir::RulesIr,
    matcher: MatcherId,
    name: &str,
) -> Option<String> {
    let rules::ir::Matcher::Ref(RefTarget::Type { type_id, .. }) = ir.matcher(matcher) else {
        return None;
    };
    let template = ir.trait_by_name("Template")?;
    let info = ir.type_info(*type_id);
    if !info
        .trait_impls
        .iter()
        .any(|implementation| implementation.trait_id == template)
    {
        return None;
    }
    let kind = ir.strings().resolve(info.name);
    crate::semantic::definition_snippet_if_present(snapshot, kind, name)
}

fn contains(range: TextRange, position: TextSize) -> bool {
    if range.is_empty() {
        range.start() == position
    } else {
        position >= range.start() && position <= range.end()
    }
}

fn schema_fact_at_cursor(hir: &hir::HirFile, position: TextSize) -> Option<&hir::SchemaFact> {
    hir.schema_facts()
        .iter()
        .filter(|fact| {
            crate::support::contains(fact.range, position) || fact.range.end() == position
        })
        .min_by_key(|fact| fact.range.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine::DocumentId;

    #[test]
    fn parallel_consumption_completion_preserves_order_proofs_and_coverage() {
        let mut host = engine::AnalysisHost::with_ir(
            game::eu4::runtime_rules().unwrap(),
            game::eu4::profile(),
            game::eu4::first_party_ir().unwrap(),
        );
        host.open_document(
            DocumentId::new("file:///parallel/common/scripted_effects/definitions.txt"),
            1,
            "cycle = { cycle = yes } embedded = { $BODY$ } both_scopes = { $BODY$ capital_scope = { $BODY$ } } prefix_shared = { set_variable = { which = counter value = 1 } while = { limit = { check_variable = { which = counter value = 1 } } $BODY$ subtract_variable = { which = counter value = 1 } } }".to_owned(),
            None,
        )
        .unwrap();
        for (index, call) in [
            "embedded = { BODY = \"@ \" }",
            "embedded = { BODY = \"add_@\" BODY = \"add_stability = 1\" }",
            "embedded = { BODY = \"add_stability = 1\" BODY = \"add_@\" }",
            "both_scopes = { BODY = \"add_@\" }",
            "prefix_shared = { BODY = \"random_owned_province = { limit = { religion = shiite } @ }\" }",
            "prefix_shared = { BODY = \"random_owned_province = { limit = { religion = shiite } @ = { type = religious_rebels size = 1 } }\" }",
        ]
        .into_iter()
        .enumerate()
        {
            let source = format!("# 中文😀\r\ncountry_event = {{ immediate = {{ {call} }} }}");
            let position = source.find('@').unwrap() as u32;
            let id = DocumentId::new(format!("file:///parallel/events/{index}.txt"));
            host.open_document(id.clone(), 1, source.replace('@', ""), None)
                .unwrap();
            let snapshot = host.snapshot();
            let input = crate::support::input_for_document(&snapshot, &id).unwrap();
            let sequential = projected_consumption_completion_with_workers(
                &snapshot,
                &input,
                position,
                &CancellationToken::new(),
                1,
            )
            .unwrap();
            let parallel = projected_consumption_completion_with_workers(
                &snapshot,
                &input,
                position,
                &CancellationToken::new(),
                4,
            )
            .unwrap();
            if index == 2 {
                // The second binding is never projected into the definition.
                assert!(sequential.is_none() && parallel.is_none());
                continue;
            }
            let sequential = sequential.unwrap();
            let parallel = parallel.unwrap();
            if index == 0 {
                assert!(sequential.value.len() > 512);
                let projection = crate::ir_template::consumption_at(&snapshot, &input, position, &CancellationToken::new()).unwrap().unwrap();
                assert!(crate::ir_template::ConsumptionEditValidator::new(&snapshot, &input, &projection).has_render_plan());
            }
            let reference = crate::ir_template::with_full_template_rendering(|| {
                projected_consumption_completion_with_workers(&snapshot, &input, position, &CancellationToken::new(), 1)
            }).unwrap().unwrap();
            assert_eq!(sequential.value, reference.value, "full render candidate proofs: case {index}");
            assert_eq!(sequential.coverage, reference.coverage, "full render coverage: case {index}");
            let protocol=projected_consumption_completion_goal(&snapshot,&input,position,&CancellationToken::new(),4,true).unwrap().unwrap();
            assert_eq!(protocol.value,reference.value,"protocol item proofs: case {index}");
            assert_eq!(protocol.coverage.is_complete(),reference.coverage.is_complete(),"protocol incomplete flag: case {index}");
            assert_eq!(
                parallel.value, sequential.value,
                "candidate order and proofs: case {index}"
            );
            assert_eq!(
                parallel.coverage, sequential.coverage,
                "coverage: case {index}"
            );
            let cancelled = CancellationToken::new();
            cancelled.cancel();
            assert!(
                projected_consumption_completion_with_workers(
                    &snapshot, &input, position, &cancelled, 4,
                )
                .is_err()
            );
        }
    }

    #[test]
    fn matcher_kind_covers_ir_value_families() {
        assert_eq!(matcher_kind(&Matcher::Bool), CompletionKind::Value);
        assert_eq!(matcher_kind(&Matcher::Scope(None)), CompletionKind::Scope);
    }
}
