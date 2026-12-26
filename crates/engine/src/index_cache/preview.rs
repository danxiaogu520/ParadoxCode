//! Bounded localisation previews retained by Vanilla cache.

use std::collections::BTreeMap;

use super::IndexCacheError;
use crate::{AnalysisSnapshot, LocalisationPreviewMap, ParsedSource, SourceFileId};
use index::FileIndexShard;
use std::sync::Arc;
use text::TextRange;

/// Retain translations used by name commands. A fully materialised in-memory
/// install also needs the output keys of scripted text. A lazy install has
/// no such references here and looks them up on demand in the cache.
pub(crate) fn command_name_ranges(
    shards: &BTreeMap<SourceFileId, Arc<FileIndexShard>>,
    rules: &rules::RuleSet,
) -> Vec<(SourceFileId, TextRange)> {
    let families = rules.localisation_name_kinds();
    let definitions = || shards.values().flat_map(|shard| &shard.definitions);
    let mut keys = definitions()
        .filter(|d| families.iter().any(|f| f.as_ref() == d.kind.as_ref()))
        .map(|d| d.name.as_ref())
        .collect::<rustc_hash::FxHashSet<_>>();
    for shard in shards.values().filter(|s| {
        !s.references.is_empty()
            && s.definitions
                .iter()
                .any(|d| d.kind.as_ref() == "defined_text")
    }) {
        keys.extend(
            shard
                .references
                .iter()
                .filter(|r| r.kind.as_ref() == "localisation")
                .map(|r| r.name.as_ref()),
        );
    }
    if keys.is_empty() {
        return Vec::new();
    }
    definitions()
        .filter(|d| d.kind.as_ref() == "localisation" && keys.contains(d.name.as_ref()))
        .map(|d| (d.file_id, d.range))
        .collect()
}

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
