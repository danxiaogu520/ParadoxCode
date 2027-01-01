//! Definition-side projection of shared Template traversal coverage.
//! A repeated binding/scope state is unfinished analysis, not a game-runtime assertion.
use crate::diagnostics::{Finding, Reason};
use crate::semantic::dynamic_definition_type;
use crate::support::ParsedInput;
use crate::{CancellationToken, Cancelled, DiagnosticCertainty, DiagnosticCode};
use engine::AnalysisSnapshot;
use hir::analysis::AnalysisLimit;
use std::{collections::BTreeMap, sync::Arc};

pub(crate) fn template_recursion_diagnostics(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    cancellation: &CancellationToken,
) -> Result<Vec<Finding>, Cancelled> {
    let Some(hir) = input.hir.as_deref() else {
        return Ok(Vec::new());
    };
    if !hir
        .definitions()
        .iter()
        .any(|definition| dynamic_definition_type(snapshot, &definition.kind))
    {
        return Ok(Vec::new());
    }
    let mut diagnostics = Vec::new();
    for definition in hir
        .definitions()
        .iter()
        .filter(|definition| dynamic_definition_type(snapshot, &definition.kind))
    {
        if has_cycle(snapshot, &definition.kind, &definition.name, cancellation)?
            && crate::semantic::owns_template_diagnostic(snapshot, input, definition)
        {
            diagnostics.push(
                Finding::new(
                    DiagnosticCode::DynamicDefinitionCycle,
                    crate::Severity::Information,
                    definition.selection_range,
                    Reason::Recursion {
                        name: definition.name.to_string(),
                    },
                )
                .with_certainty(DiagnosticCertainty::Unresolved),
            );
        }
    }
    Ok(diagnostics)
}

fn has_cycle(
    snapshot: &AnalysisSnapshot,
    kind: &str,
    name: &str,
    cancellation: &CancellationToken,
) -> Result<bool, Cancelled> {
    cancellation.checkpoint()?;
    let key = format!(
        "template:recursion-coverage:{}:{}",
        kind.to_ascii_lowercase(),
        name
    );
    if let Some(cyclic) = snapshot
        .query_cache()
        .get::<bool>(snapshot.revision(), &key)
    {
        return Ok(*cyclic);
    }
    let analysed = crate::ir::template::missing_parameters(
        snapshot,
        kind,
        name,
        &BTreeMap::new(),
        hir::ScopeState::initial(hir::ScopeValue::Unknown),
        cancellation,
    )?;
    let cyclic = analysed
        .coverage
        .limits
        .contains(&AnalysisLimit::RecursiveState);
    snapshot.query_cache().insert(
        snapshot.revision(),
        engine::CacheDomain::Documents,
        key,
        Arc::new(cyclic),
    );
    Ok(cyclic)
}
