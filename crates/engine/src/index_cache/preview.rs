//! Bounded localisation previews retained by Vanilla cache.

use std::collections::BTreeMap;

use super::IndexCacheError;
use crate::{AnalysisSnapshot, LocalisationPreviewMap, ParsedSource};

pub(super) fn collect_localisation_previews(
    snapshot: &AnalysisSnapshot,
) -> Result<LocalisationPreviewMap, IndexCacheError> {
    let mut previews = BTreeMap::new();
    for (file_id, file) in snapshot.source_files() {
        let state = snapshot.file_state(*file_id).ok_or_else(|| {
            IndexCacheError::InvalidData(format!(
                "Vanilla file {} has no materialized file state",
                file.logical_path.as_str()
            ))
        })?;
        // Use one decoder and truncation policy for cached, scanned, and
        // evicted frontends, including release files with encoded characters.
        let fresh;
        let entries = if let Some(entries) = state.cached_localisation_previews() {
            entries
        } else if let Some(ParsedSource::Text(parsed)) = state.parsed() {
            fresh = vfs::localisation_previews_from_parsed(parsed);
            &fresh
        } else {
            continue;
        };
        for (range, preview) in entries {
            if previews
                .insert((*file_id, *range), preview.clone())
                .is_some()
            {
                return Err(IndexCacheError::InvalidData(format!(
                    "duplicate localisation preview in {}",
                    file.logical_path.as_str()
                )));
            }
        }
    }
    Ok(LocalisationPreviewMap::from(previews))
}
