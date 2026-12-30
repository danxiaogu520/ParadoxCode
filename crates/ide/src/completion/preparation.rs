//! Prepare dynamic completions from a single immutable workspace snapshot.
use super::workers::{Helpers, validation_workers};
use crate::{ir, resolution, semantic};
use engine::AnalysisSnapshot;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

type Name = (String, String);

fn dynamic_names<E>(
    snapshot: &AnalysisSnapshot,
    checkpoint: &mut impl FnMut() -> Result<(), E>,
) -> Result<Vec<Name>, E> {
    let mut definitions = BTreeSet::new();
    for kind in snapshot.index().definition_kinds() {
        checkpoint()?;
        if !semantic::dynamic_definition_type(snapshot, kind) {
            continue;
        }
        for definition in snapshot.index().definitions_for_kind(kind) {
            checkpoint()?;
            definitions.insert(resolution::symbol_key(
                snapshot,
                &definition.kind,
                &definition.name,
            ));
        }
    }
    Ok(definitions.into_iter().collect())
}

fn entry<E>(
    snapshot: &AnalysisSnapshot,
    (kind, name): &Name,
    checkpoint: &mut impl FnMut() -> Result<(), E>,
) -> Result<(), E> {
    let facts = ir::semantic::WorkspaceFacts { snapshot };
    hir::template_scope::entry_scopes(snapshot.ir(), &facts, kind, name, checkpoint)?;
    Ok(())
}

fn render<E>(
    snapshot: &AnalysisSnapshot,
    (kind, name): &Name,
    checkpoint: &mut impl FnMut() -> Result<(), E>,
) -> Result<(), E> {
    ir::template::prewarm_template_boundary(snapshot, kind, name, checkpoint)?;
    semantic::prewarm_definition_snippet(snapshot, kind, name);
    Ok(())
}

fn serial<E>(
    snapshot: &AnalysisSnapshot,
    definitions: &[Name],
    checkpoint: &mut impl FnMut() -> Result<(), E>,
) -> Result<usize, E> {
    for definition in definitions {
        checkpoint()?;
        entry(snapshot, definition, checkpoint)?;
        render(snapshot, definition, checkpoint)?;
    }
    Ok(definitions.len())
}

/// Compiles entry constraints while the workspace is being prepared. Later
/// edits validate each cached result's positive and negative fact receipts.
pub fn prewarm_completion<E>(
    snapshot: &AnalysisSnapshot,
    checkpoint: &mut impl FnMut() -> Result<(), E>,
) -> Result<usize, E> {
    let definitions = dynamic_names(snapshot, checkpoint)?;
    serial(snapshot, &definitions, checkpoint)
}

/// Prepare independent entry scopes on bounded helpers for a large index.
/// Each worker gets its own checkpoint counter and the same cancellation
/// source. Nested rendering remains in stable order with its original budget.
pub fn prewarm_completion_parallel<E: Send>(
    snapshot: &AnalysisSnapshot,
    mut checkpoint: impl FnMut() -> Result<(), E> + Clone + Sync,
) -> Result<usize, E> {
    let definitions = dynamic_names(snapshot, &mut checkpoint)?;
    let helpers = Helpers::for_total((definitions.len() / 128).min(validation_workers()));
    if helpers.is_empty() {
        return serial(snapshot, &definitions, &mut checkpoint);
    }
    // A small number of scripts can account for most of the work. Claim one
    // at a time so long-running templates do not block a whole chunk.
    let next = AtomicUsize::new(0);
    let stopped = AtomicBool::new(false);
    let results = helpers.run(|| {
        let mut check = checkpoint.clone();
        while !stopped.load(Ordering::Relaxed) {
            let i = next.fetch_add(1, Ordering::Relaxed);
            let Some(definition) = definitions.get(i) else {
                break;
            };
            if let Err(e) = entry(snapshot, definition, &mut check) {
                stopped.store(true, Ordering::Relaxed);
                return Err(e);
            }
        }
        Ok(())
    });
    for result in results {
        result?;
    }
    for definition in &definitions {
        checkpoint()?;
        render(snapshot, definition, &mut checkpoint)?;
    }
    Ok(definitions.len())
}
