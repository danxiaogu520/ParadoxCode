//! Scripted text is evaluated by the game. Show its possible output keys in
//! source order, with the translation being edited taking priority.
use super::{LocalisationPreviewRow, localisation_preview};
use crate::resolution::{
    ResolutionDefinition, definition_selection_location, localisation_language, order_localisation,
    sorted_symbol_candidates,
};
use crate::support::{input_for_document, input_for_source_file};
use crate::types::{CancellationToken, Cancelled};
use engine::AnalysisSnapshot;
use std::collections::BTreeSet;

// Some scripts have thousands of alternative branches. Bound both the cache
// read and the number of translation lookups per hover.
const MAX_BRANCH_REFERENCES: usize = 64;

pub(crate) fn previews(
    snapshot: &AnalysisSnapshot,
    definition: &ResolutionDefinition,
    language: &str,
    cancellation: &CancellationToken,
) -> Result<(Vec<LocalisationPreviewRow>, bool), Cancelled> {
    let location = &definition.location;
    let input = location
        .document
        .as_ref()
        .and_then(|doc| input_for_document(snapshot, doc))
        .or_else(|| {
            location
                .file
                .and_then(|id| input_for_source_file(snapshot, id))
        });
    let keys = if let Some(hir) = input.as_ref().and_then(|input| input.hir.as_ref()) {
        // A branch can refer to a missing key. The navigation view suppresses
        // unresolved optional references, so read the source-ordered HIR facts.
        let refs = hir.references();
        let offset = refs.partition_point(|r| r.range.start() < location.range.start());
        refs[offset..]
            .iter()
            .take_while(|r| r.range.start() < location.range.end())
            .filter(|r| {
                r.range.end() <= location.range.end()
                    && r.kind.as_ref() == "localisation"
                    && r.origin == hir::HirReferenceOrigin::OptionalLocalisation
            })
            .take(MAX_BRANCH_REFERENCES + 1)
            .map(|r| (r.name.clone(), r.range))
            .collect()
    } else if let Some(file) = location.file {
        snapshot.cached_localisation_references(file, location.range, MAX_BRANCH_REFERENCES + 1)
    } else {
        Vec::new()
    };
    let mut seen = BTreeSet::new();
    let mut rows = Vec::new();
    let mut truncated = keys.len() > MAX_BRANCH_REFERENCES;
    for (key, _) in keys.into_iter().take(MAX_BRANCH_REFERENCES) {
        cancellation.checkpoint()?;
        if !seen.insert(key.clone()) {
            continue;
        }
        if rows.len() == super::MAX_PREVIEW_FIELD_GROUPS {
            truncated = true;
            break;
        }
        rows.push(branch(snapshot, &key, language, cancellation)?);
    }
    Ok((rows, truncated))
}

fn branch(
    snapshot: &AnalysisSnapshot,
    key: &str,
    language: &str,
    cancellation: &CancellationToken,
) -> Result<LocalisationPreviewRow, Cancelled> {
    let mut candidates = sorted_symbol_candidates(snapshot, "localisation", key, cancellation)?;
    order_localisation(snapshot, &mut candidates);
    let preferred = snapshot.localisation_preview_language();
    let mut result = LocalisationPreviewRow {
        label: Some(key.to_owned()),
        key: key.to_owned(),
        value: if candidates.is_empty() {
            "Missing localisation".to_owned()
        } else {
            format!("No {language} translation")
        },
        location: None,
    };
    // Effective definitions come last, including replace/ overrides. Preserve
    // the first fallback while looking for a match in the document language.
    for candidate in candidates.iter().rev() {
        cancellation.checkpoint()?;
        let location = &candidate.location;
        let translation = localisation_preview(snapshot, candidate).or_else(|| {
            if location.document.is_some() {
                return None;
            }
            let preview = snapshot.lazy_localisation_preview(location.file?, location.range)?;
            Some((
                preview.language.as_deref().map(str::to_owned),
                preview.value,
            ))
        });
        let (header, text) = translation.map_or_else(
            || (localisation_language(location.path.as_ref()), None),
            |(lang, text)| (lang, Some(text)),
        );
        let matches = vfs::preview_language_is_target(header.as_deref(), language);
        if !matches {
            if result.location.is_some()
                || !vfs::preview_language_is_target(header.as_deref(), preferred)
            {
                continue;
            }
            result.label = Some(format!("{key} ({preferred})"));
        } else {
            result.label = Some(key.to_owned());
        }
        result.location = Some(definition_selection_location(candidate));
        result.value = match text {
            Some(s) if s.is_empty() => "“” (empty)".to_owned(),
            Some(s) => s,
            None => "No stored text".to_owned(),
        };
        if matches {
            break;
        }
    }
    Ok(result)
}
