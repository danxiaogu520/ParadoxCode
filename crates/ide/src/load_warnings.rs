//! Diagnostics which depend on when an object becomes visible to the file reader.

use crate::ir_semantic::WorkspaceFacts;
use crate::resolution::{DirectResolutionContext, Resolution, twin_suppressed_overlays};
use crate::support::{diagnostic_input_for_source_file, input_for_document, overlay_file_ids};
use crate::types::{CancellationToken, Cancelled, Diagnostic, DiagnosticCode, Severity};
use engine::{AnalysisSnapshot, DocumentSource};
use hir::{HirFile, HirProperty};
use rules::ir::{FileRule, LoadWarning, Matcher, RefTarget, RulesIr};
use rules::source::LoadCondition;
use std::collections::BTreeSet;
use text::{LogicalPath, TextRange};
use vfs::ListingPath;

pub(crate) fn check(
    snapshot: &AnalysisSnapshot,
    file_rule: &FileRule,
    path: &LogicalPath,
    hir: &HirFile,
    cancellation: &CancellationToken,
) -> Result<Vec<Diagnostic>, Cancelled> {
    let ir = snapshot.ir();
    let facts = WorkspaceFacts { snapshot };
    let resolution = std::cell::LazyCell::new(|| DirectResolutionContext::new(snapshot));
    let mut result = Vec::new();
    for warning in &file_rule.load_warnings {
        let warn = |range| {
            Diagnostic::new(
                DiagnosticCode::LoadTimeReference,
                Severity::Warning,
                range,
                ir.strings().resolve(warning.message).to_owned(),
            )
        };
        if warning.condition == LoadCondition::RepeatedId {
            let mut seen = previous_ids(snapshot, file_rule, path, warning, cancellation)?;
            visit_ids(hir, warning, &facts, cancellation, |id, range| {
                if !seen.insert(id) {
                    result.push(warn(range));
                }
            })?;
            continue;
        }
        for property in bound_properties(ir, hir, warning) {
            cancellation.checkpoint()?;
            let Some(scalar) = &property.scalar else {
                continue;
            };
            if !recognized(warning, &scalar.value, &facts) {
                continue;
            }
            if warning.condition == LoadCondition::AlreadyLoaded {
                let Matcher::Ref(RefTarget::Type { type_id, .. }) = ir.matcher(warning.target)
                else {
                    continue;
                };
                let kind = ir.strings().resolve(ir.type_info(*type_id).name);
                let Resolution::Unique(definition) = resolution.resolve(kind, &scalar.value) else {
                    continue;
                };
                let Some(target) = definition.location.path.as_ref() else {
                    continue;
                };
                // A name enters the lookup table after its definition has been read.
                if (
                    ListingPath::new(Some(target)),
                    definition.location.range.end(),
                ) > (ListingPath::new(Some(path)), scalar.range.start())
                {
                    continue;
                }
            }
            result.push(warn(scalar.range));
        }
    }
    Ok(result)
}

fn bound_properties<'a>(
    ir: &'a RulesIr,
    hir: &'a HirFile,
    warning: &'a LoadWarning,
) -> impl Iterator<Item = &'a HirProperty> {
    let key = ir.strings().resolve(warning.key);
    hir.properties().iter().filter(move |p| {
        p.key.eq_ignore_ascii_case(key)
            && hir.field_fact_at(p.key_range).is_some_and(|binding| {
                binding.fields.iter().any(|id| {
                    matches!(ir.matcher(ir.field(*id).key),
                Matcher::Literal(name) if ir.strings().resolve(*name).eq_ignore_ascii_case(key))
                })
            })
    })
}

fn recognized(warning: &LoadWarning, value: &str, facts: &WorkspaceFacts<'_>) -> bool {
    let ir = facts.snapshot.ir();
    // Earlier branches of the reader can consume a built-in or a different
    // database entry with the same spelling. Require a conclusive match.
    ir.scalar_outcome(warning.target, value, facts) == Some(true)
        && warning
            .unless
            .is_none_or(|id| ir.scalar_outcome(id, value, facts) == Some(false))
}

fn visit_ids(
    hir: &HirFile,
    warning: &LoadWarning,
    facts: &WorkspaceFacts<'_>,
    cancellation: &CancellationToken,
    mut visit: impl FnMut(i32, TextRange),
) -> Result<(), Cancelled> {
    let values = hir.bare_values();
    for property in bound_properties(facts.snapshot.ir(), hir, warning) {
        cancellation.checkpoint()?;
        let Some(range) = property.value_range else {
            continue;
        };
        let first = values.partition_point(|v| v.range.start() < range.start());
        for v in values[first..]
            .iter()
            .take_while(|v| v.range.end() <= range.end())
        {
            cancellation.checkpoint()?;
            if let Ok(id) = v.value.parse::<i32>()
                && recognized(warning, &v.value, facts)
            {
                visit(id, v.range);
            }
        }
    }
    Ok(())
}

fn previous_ids(
    snapshot: &AnalysisSnapshot,
    file_rule: &FileRule,
    path: &LogicalPath,
    warning: &LoadWarning,
    cancellation: &CancellationToken,
) -> Result<BTreeSet<i32>, Cancelled> {
    let earlier = |other: &LogicalPath| {
        ListingPath::new(Some(other)) < ListingPath::new(Some(path))
            && snapshot
                .ir()
                .file_rule(other)
                .is_some_and(|(_, rule)| rule.name == file_rule.name)
    };
    let mut seen = BTreeSet::new();
    let mut collect = |hir: &HirFile| {
        visit_ids(
            hir,
            warning,
            &WorkspaceFacts { snapshot },
            cancellation,
            |id, _| {
                seen.insert(id);
            },
        )
    };
    let hidden = overlay_file_ids(snapshot);
    for (id, file) in snapshot.source_files() {
        cancellation.checkpoint()?;
        if earlier(&file.logical_path)
            && !hidden.contains(id)
            && snapshot.source_is_effective(None, Some(*id))
            && let Some(input) = diagnostic_input_for_source_file(snapshot, *id)
            && let Some(hir) = input.hir.as_deref()
        {
            collect(hir)?;
        }
    }
    let suppressed = twin_suppressed_overlays(snapshot);
    for document in snapshot.documents().values() {
        cancellation.checkpoint()?;
        if document.source() == DocumentSource::Overlay
            && !suppressed.contains(document.id())
            && snapshot.source_is_effective(Some(document.id()), None)
            && let Some(input) = input_for_document(snapshot, document.id())
            && input.path.as_ref().is_some_and(earlier)
            && let Some(hir) = input.hir.as_deref()
        {
            collect(hir)?;
        }
    }
    Ok(seen)
}
