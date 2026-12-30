//! Validate completion candidates in the instantiated template that consumes them.

use super::{contains, try_ir_completion_inner};
use crate::completion::workers::{Helpers, validation_workers};
use crate::ir::semantic::WorkspaceFacts;
use crate::support::{ParsedContent, ParsedInput};
use crate::types::{CancellationToken, Cancelled, CompletionItem, CompletionKind};
use engine::AnalysisSnapshot;
use hir::analysis::{Analysis, AnalysisCoverage};
use std::collections::{BTreeSet, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use text::TextSize;

pub(super) fn projected_consumption_completion(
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
pub(super) fn projected_consumption_completion_with_workers(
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
pub(super) fn projected_consumption_completion_goal(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    position: TextSize,
    cancellation: &CancellationToken,
    max_workers: usize,
    protocol: bool,
) -> Result<Option<Analysis<Vec<CompletionItem>>>, Cancelled> {
    let Some(projection) =
        crate::ir::template::consumption_at(snapshot, input, position, cancellation)?
    else {
        return Ok(None);
    };
    let mut coverage = projection.body.coverage.clone();
    let incomplete = AtomicBool::new(!coverage.is_complete());
    let validator =
        crate::ir::template::ConsumptionEditValidator::new(snapshot, input, &projection);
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

fn validate_projected_candidates(
    candidates: Vec<CompletionItem>,
    projection: &crate::ir::template::ConsumptionProjection,
    point: &crate::ir::template::ConsumedPosition,
    validator: &crate::ir::template::ConsumptionEditValidator<'_>,
    cancellation: &CancellationToken,
    max_workers: usize,
    incomplete: Option<&AtomicBool>,
) -> Result<Analysis<Vec<CompletionItem>>, Cancelled> {
    let work = |candidates: Vec<CompletionItem>,
                validator: &mut crate::ir::template::ConsumptionEditValidator<'_>| {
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
    let helpers = Helpers::for_total(desired);
    if helpers.is_empty() {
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
    let results = helpers.run(worker);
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
