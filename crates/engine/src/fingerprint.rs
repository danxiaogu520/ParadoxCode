//! Workspace-context fingerprint for the diagnostics cache.
//!
//! A closed file's diagnostics depend on more than its own text: other
//! files' indexed contributions (definitions, dynamic definitions, flag
//! writes), the overlay set (open documents hide their disk entries), the
//! texture catalog, rules, the game profile, root priorities, and the
//! localisation language preference. The fingerprint below hashes all of
//! those into one value; a validation pass may reuse a file's cached
//! diagnostics whenever both its own content hash and this fingerprint are
//! unchanged.
//!
//! Soundness contract: every input family that can alter one file's
//! diagnostics by changing something *outside* that file must be hashed
//! here. Adding a new cross-file input to the analyzer means extending this
//! function (or the per-shard `contribution_fingerprint` it builds on).

use crate::snapshot::AnalysisSnapshot;
use index::{FileIndexShard, ParsedSource};
use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use vfs::DocumentSource;

/// Computes the workspace context fingerprint for one snapshot.
///
/// Open files and disk shards use the same export rules. An unchanged
/// document preserves the fingerprint. Files without resident analysis
/// or a backing source contribute their text instead.
pub fn workspace_context_fingerprint(snapshot: &AnalysisSnapshot) -> u64 {
    const SHARDS: &str = "workspace-context:shard-fingerprints";
    // A texture-only change need not advance the document revision.
    let key = format!(
        "workspace-context:fingerprint:{}",
        snapshot.texture_catalog_generation()
    );
    let cache = snapshot.query_cache();
    let revision = snapshot.revision();
    if let Some(fingerprint) = cache.get::<u64>(revision, &key) {
        return *fingerprint;
    }
    // Shards are immutable for the index generation. Reuse their
    // contributions across edits to avoid rehashing every closed file.
    let contributions = cache
        .get::<Vec<(crate::SourceFileId, u64)>>(revision, SHARDS)
        .unwrap_or_else(|| {
            let contributions = Arc::new(
                snapshot
                    .source_files()
                    .keys()
                    .map(|id| {
                        (
                            *id,
                            snapshot
                                .file_state(*id)
                                .map_or(u64::MAX, |state| state.shard.contribution_fingerprint()),
                        )
                    })
                    .collect::<Vec<_>>(),
            );
            cache.insert(
                revision,
                crate::CacheDomain::Index,
                SHARDS.to_owned(),
                contributions.clone(),
            );
            contributions
        });
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    snapshot.rules().rule_hash().to_hex().hash(&mut hasher);
    snapshot.ir_fingerprint().hash(&mut hasher);
    // The host pins its profile Arc for the whole session, so the allocation
    // address identifies the profile object without ABA risk.
    format!("{:p}", Arc::as_ptr(&snapshot.game_profile_handle())).hash(&mut hasher);
    snapshot.texture_catalog_generation().hash(&mut hasher);
    snapshot.installed_index_revision.hash(&mut hasher);
    snapshot
        .index()
        .directory_overrides()
        .hash_directories(&mut hasher);
    for language in snapshot.preferred_localisation_languages() {
        language.hash(&mut hasher);
    }
    for root in snapshot.source_roots() {
        format!("{root:?}").hash(&mut hasher);
    }

    let mut backed_overlays = BTreeMap::new();
    let mut unbacked_overlays = Vec::new();
    for document in snapshot.documents().values() {
        if document.source() != DocumentSource::Overlay {
            continue;
        }
        match document
            .path()
            .and_then(|path| snapshot.source_file_id_for_path(path))
        {
            Some(file) => {
                backed_overlays.insert(file, document);
            }
            None => unbacked_overlays.push(document.text()),
        }
    }

    // Source IDs follow stable order, including files hidden by overlays.
    for (id, contribution) in contributions.iter() {
        id.hash(&mut hasher);
        if let Some(document) = backed_overlays.get(id) {
            if let (Some(ParsedSource::Text(_)), Some(hir)) = (document.parsed(), document.hir()) {
                FileIndexShard::contribution_from_hir(hir, snapshot.rules()).hash(&mut hasher);
            } else {
                document.text().hash(&mut hasher);
            }
        } else {
            contribution.hash(&mut hasher);
        }
    }
    for text in unbacked_overlays {
        text.hash(&mut hasher);
    }
    let fingerprint = hasher.finish();
    cache.insert(
        revision,
        crate::CacheDomain::Documents,
        key,
        Arc::new(fingerprint),
    );
    fingerprint
}
