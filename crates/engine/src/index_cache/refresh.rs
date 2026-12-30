//! Incremental reindex of a persistent cache against its recorded source directory.
//!
//! `refresh` first compares per-file filesystem metadata fingerprints and falls back to content
//! reads when a stamp is unavailable or changed. The tree fingerprint, shards, positions, and
//! previews of unchanged files are carried over, so a refresh can avoid both I/O and parsing for
//! the common unchanged-source case.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use index::WorkspaceIndex;
use index::{
    SourceLoadContext, SourceReadJob, build_file_state, empty_file_state, load_source_files,
    position_ranges_for_state, stabilize_symbol_dependent_files,
};
use rules::ir::RulesIr;
use rules::{GameProfile, RuleSet};
use sha2::{Digest, Sha256};
use vfs::scan::{collect_whitelisted_files, read_source_file_cancellable, stable_file_id};
use vfs::{
    SourceFile, SourceFileId, WorkspaceError, WorkspaceScanFilters, WorkspaceScanLimits,
    WorkspaceScanReport, WorkspaceScanToken,
};

use super::{
    IndexCache, IndexCacheError, IndexCacheMetadata, MAX_CACHE_FILES, content_fingerprint,
    fingerprint_hex, put_fingerprint_field, source_metadata_fingerprint, validate_cache_limits,
};

mod verify;

fn validate_inputs(
    cache: &IndexCache,
    rules: &RuleSet,
    profile: &GameProfile,
) -> Result<(), IndexCacheError> {
    if cache.metadata.game_id != rules.game_id() || cache.metadata.game_id != profile.game_id {
        return Err(IndexCacheError::GameMismatch {
            expected: profile.game_id.clone(),
            actual: cache.metadata.game_id.clone(),
        });
    }
    if cache.metadata.lsp_version != crate::LSP_VERSION {
        return Err(IndexCacheError::LspVersionMismatch {
            cached: cache.metadata.lsp_version.clone(),
            active: crate::LSP_VERSION.to_owned(),
        });
    }
    if !cache.root.path.is_dir() {
        return Err(IndexCacheError::InvalidData(format!(
            "source directory unavailable: {}",
            cache.root.path.display()
        )));
    }
    Ok(())
}

/// A lazy cache is sufficient for a read-only Vanilla install, but a
/// dependency must retain all references and languages across refreshes.
pub(super) fn refresh_if_changed(
    cache: &mut IndexCache,
    rules: &RuleSet,
    profile: &GameProfile,
    ir: &RulesIr,
    cancellation: &WorkspaceScanToken,
    progress: Option<&(dyn Fn(usize, usize) + Sync)>,
) -> Result<bool, IndexCacheError> {
    validate_inputs(cache, rules, profile)?;
    cancellation.checkpoint().map_err(map_workspace_error)?;
    if cache.reference_source.is_none()
        && !ir.files.is_empty()
        && sources_match(cache, profile, ir, cancellation, progress)?
    {
        return Ok(false);
    }
    *cache = refresh_cancellable(cache, rules, profile, ir, cancellation, progress)?;
    Ok(true)
}

type WalkedSource = (SourceFileId, text::LogicalPath, text::AbsPath);

fn walk_sources(
    cache: &IndexCache,
    profile: &GameProfile,
    limits: WorkspaceScanLimits,
    report: &mut WorkspaceScanReport,
    cancellation: &WorkspaceScanToken,
) -> Result<Vec<WalkedSource>, IndexCacheError> {
    let filters = WorkspaceScanFilters::default();
    let mut walked = Vec::new();
    collect_whitelisted_files(
        &cache.root.path,
        profile,
        &filters,
        limits,
        report,
        &mut walked,
        cancellation,
    )
    .map_err(map_workspace_error)?;
    // Reindex in stable file-id order so the source fingerprint stays byte-identical to a full
    // build, which hashes path + per-file content digest over the same ascending-id sequence.
    let mut items = walked
        .into_iter()
        .map(|(logical, physical)| {
            (
                SourceFileId::new(stable_file_id(cache.root.id, &logical)),
                logical,
                physical,
            )
        })
        .collect::<Vec<_>>();
    items.sort_by_key(|(id, _, _)| *id);
    for pair in items.windows(2) {
        if pair[0].0 == pair[1].0 {
            return Err(IndexCacheError::InvalidData(format!(
                "two walked files produced the same stable file id {}",
                pair[0].0.get()
            )));
        }
    }
    Ok(items)
}

/// Reuse only an entirely unchanged tree. A new or removed declaration can
/// change lowering in other files, including previously unresolved calls.
fn sources_match(
    cache: &mut IndexCache,
    profile: &GameProfile,
    ir: &RulesIr,
    cancellation: &WorkspaceScanToken,
    progress: Option<&(dyn Fn(usize, usize) + Sync)>,
) -> Result<bool, IndexCacheError> {
    let limits = WorkspaceScanLimits::default();
    if cache.replacement_paths != crate::host::read_replacement_paths(&cache.root, profile, limits)
    {
        return Ok(false);
    }
    let mut report = WorkspaceScanReport::default();
    let items = walk_sources(cache, profile, limits, &mut report, cancellation)?;
    let total = items.len();
    let mut checks = Vec::with_capacity(total);
    let mut rebound_paths = Vec::new();
    let mut hasher = Sha256::new();
    hasher.update(b"paradoxcode/vanilla-source/v2\0");
    for (ordinal, (id, logical, physical)) in items.iter().enumerate() {
        cancellation.checkpoint().map_err(map_workspace_error)?;
        let Some((_, rule)) = ir.file_rule(logical) else {
            continue;
        };
        let Some(file) = cache.source_files.get(id) else {
            return Ok(false);
        };
        if file.logical_path != *logical
            || file.category_id.as_deref() != Some(ir.strings.resolve(rule.name))
            || file.resolution != resolution(rule.resolution)
        {
            return Ok(false);
        }
        // The database only stores logical names. Files inside archives
        // and unpacked DLC tiers acquire their physical path during a walk.
        if file.physical_path != *physical {
            rebound_paths.push((*id, physical.clone()));
        }
        let (Some(digest), Some(metadata)) = (
            cache.file_fingerprints.get(id),
            cache.file_metadata_fingerprints.get(id),
        ) else {
            return Ok(false);
        };
        checks.push(verify::Source {
            ordinal: ordinal + 1,
            path: physical,
            digest,
            metadata: metadata.as_deref(),
            asset: matches!(rule.parser, rules::ir::DocumentParser::Asset),
        });
        put_fingerprint_field(&mut hasher, logical.as_str().as_bytes());
        put_fingerprint_field(&mut hasher, digest.as_bytes());
    }
    cancellation.checkpoint().map_err(map_workspace_error)?;
    if checks.len() != cache.source_files.len()
        || fingerprint_hex(hasher.finalize()) != cache.metadata.source_fingerprint
        || !verify::all_match(&checks, total, profile, limits, cancellation, progress)?
    {
        return Ok(false);
    }
    cancellation.checkpoint().map_err(map_workspace_error)?;
    // Publish the new bindings only after the entire scan succeeded.
    for (id, path) in rebound_paths {
        cache
            .source_files
            .get_mut(&id)
            .expect("verified file")
            .physical_path = path;
    }
    Ok(true)
}

fn resolution(policy: rules::ir::FileResolution) -> rules::FileResolutionPolicy {
    match policy {
        rules::ir::FileResolution::ReplaceByPath => {
            rules::FileResolutionPolicy::ReplaceByRelativePath
        }
        rules::ir::FileResolution::Merge => rules::FileResolutionPolicy::Merge,
    }
}

pub(super) fn refresh_cancellable(
    cache: &IndexCache,
    rules: &RuleSet,
    profile: &GameProfile,
    ir: &RulesIr,
    cancellation: &WorkspaceScanToken,
    progress: Option<&(dyn Fn(usize, usize) + Sync)>,
) -> Result<IndexCache, IndexCacheError> {
    validate_inputs(cache, rules, profile)?;
    if !ir.files.is_empty() {
        return refresh_with_ir_full(cache, rules, profile, ir, cancellation, progress);
    }
    let mut report = WorkspaceScanReport::default();
    let limits = WorkspaceScanLimits::default();
    let items = walk_sources(cache, profile, limits, &mut report, cancellation)?;

    let mut files = cache.source_files.clone();
    let mut shards = cache.index.shards.clone();
    let mut positions = cache.index.position_ranges().clone();
    let mut previews = cache.localisation_previews.clone();
    let mut file_fingerprints = cache.file_fingerprints.clone();
    let mut file_metadata_fingerprints = cache.file_metadata_fingerprints.clone();
    let mut hasher = Sha256::new();
    hasher.update(b"paradoxcode/vanilla-source/v2\0");
    let mut retained = BTreeMap::new();
    let total = items.len();
    for (index, (id, logical, physical)) in items.iter().enumerate() {
        cancellation.checkpoint().map_err(map_workspace_error)?;
        let Some(category) = rules.classify(logical) else {
            continue;
        };
        let metadata_fingerprint = source_metadata_fingerprint(physical);
        let unchanged_by_metadata = metadata_fingerprint.as_ref().is_some_and(|metadata| {
            files
                .get(id)
                .is_some_and(|file| file.logical_path == *logical)
                && file_fingerprints.contains_key(id)
                && cache
                    .file_metadata_fingerprints
                    .get(id)
                    .and_then(Option::as_ref)
                    == Some(metadata)
        });
        if unchanged_by_metadata {
            let Some(content_fingerprint) = file_fingerprints.get(id) else {
                continue;
            };
            put_fingerprint_field(&mut hasher, logical.as_str().as_bytes());
            put_fingerprint_field(&mut hasher, content_fingerprint.as_bytes());
            retained.insert(*id, ());
            if let Some(progress) = progress {
                progress(index.saturating_add(1), total);
            }
            continue;
        }
        let Some(source) = read_source_file_cancellable(
            physical,
            limits,
            &mut report,
            cancellation,
            profile.source_encoding,
        )
        .map_err(map_workspace_error)?
        else {
            // Skipped (binary, oversized, unreadable): any cached entry for this file is
            // dropped after the walk.
            continue;
        };
        put_fingerprint_field(&mut hasher, logical.as_str().as_bytes());
        let digest = content_fingerprint(&source);
        put_fingerprint_field(&mut hasher, digest.as_bytes());
        let recorded_metadata_fingerprint =
            source_metadata_fingerprint(physical).or(metadata_fingerprint);
        retained.insert(*id, ());
        let unchanged = files
            .get(id)
            .is_some_and(|file| file.logical_path == *logical)
            && file_fingerprints
                .get(id)
                .is_some_and(|cached| cached == &digest);
        if unchanged {
            file_metadata_fingerprints.insert(*id, recorded_metadata_fingerprint);
            if let Some(progress) = progress {
                progress(index.saturating_add(1), total);
            }
            continue;
        }
        let source_file = SourceFile {
            id: *id,
            root_id: cache.root.id,
            physical_path: physical.clone(),
            logical_path: logical.clone(),
            category_id: Some(category.id.clone()),
            resolution: category.resolution,
        };
        // Revision is irrelevant for cached states; only the shard and previews
        // are retained after `cache_only`; positions recompute from the source.
        let state = build_file_state(&source_file, source, 0, rules, profile);
        let positions_for_file = position_ranges_for_state(&state);
        let state = state.cache_only();
        let shard = state.shard_handle();
        shards.insert(*id, shard);
        positions.replace_file(*id, positions_for_file);
        previews.replace_file_shared(*id, state.cached_localisation_previews);
        files.insert(*id, source_file);
        file_fingerprints.insert(*id, digest);
        file_metadata_fingerprints.insert(*id, recorded_metadata_fingerprint);
        if let Some(progress) = progress {
            progress(index.saturating_add(1), total);
        }
    }
    // Drop cached entries whose files were deleted, skipped, or left the profile whitelist.
    let removed = files
        .keys()
        .copied()
        .filter(|id| !retained.contains_key(id))
        .collect::<Vec<_>>();
    for id in removed {
        files.remove(&id);
        shards.remove(&id);
        positions.remove_file(id);
        previews.remove_file(id);
        file_fingerprints.remove(&id);
        file_metadata_fingerprints.remove(&id);
    }
    if files.len() > MAX_CACHE_FILES {
        return Err(IndexCacheError::LimitExceeded("file", MAX_CACHE_FILES));
    }
    validate_cache_limits(&shards)?;
    let indexed_files = files.len();
    let source_fingerprint: String = fingerprint_hex(hasher.finalize());
    let created_unix_seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| IndexCacheError::InvalidData(error.to_string()))?
        .as_secs();
    let metadata = IndexCacheMetadata {
        lsp_version: cache.metadata.lsp_version.clone(),
        game_id: cache.metadata.game_id.clone(),
        rule_hash: cache.metadata.rule_hash.clone(),
        ir_hash: cache.metadata.ir_hash.clone(),
        source_identity: cache.metadata.source_identity.clone(),
        source_fingerprint,
        created_unix_seconds,
        indexed_files,
    };
    let mut index = WorkspaceIndex::empty();
    index.shards = shards;
    index.replace_all_position_ranges(positions);
    Ok(IndexCache {
        metadata,
        root: cache.root.clone(),
        replacement_paths: crate::host::read_replacement_paths(&cache.root, profile, limits),
        source_files: files,
        index,
        localisation_previews: previews,
        reference_source: None,
        file_fingerprints,
        file_metadata_fingerprints,
    })
}

/// Rebuild until cross-file symbol facts stabilize, including symbols introduced by Template
/// payloads. Unchanged files must not retain references from an earlier candidate index.
fn refresh_with_ir_full(
    cache: &IndexCache,
    rules: &RuleSet,
    profile: &GameProfile,
    ir: &RulesIr,
    cancellation: &WorkspaceScanToken,
    progress: Option<&(dyn Fn(usize, usize) + Sync)>,
) -> Result<IndexCache, IndexCacheError> {
    let limits = WorkspaceScanLimits::default();
    let mut report = WorkspaceScanReport::default();
    let items = walk_sources(cache, profile, limits, &mut report, cancellation)?;
    let mut files = BTreeMap::new();
    let mut states = BTreeMap::new();
    let mut jobs = Vec::with_capacity(items.len());
    for (id, logical, physical) in items {
        cancellation.checkpoint().map_err(map_workspace_error)?;
        let Some((_, rule)) = ir.file_rule(&logical) else {
            continue;
        };
        let file = SourceFile {
            id,
            root_id: cache.root.id,
            physical_path: physical.clone(),
            logical_path: logical,
            category_id: Some(ir.strings.resolve(rule.name).to_owned()),
            resolution: resolution(rule.resolution),
        };
        if matches!(rule.parser, rules::ir::DocumentParser::Asset) {
            states.insert(id, Arc::new(empty_file_state(&file, 0)));
            files.insert(id, file);
        } else {
            jobs.push(SourceReadJob {
                file,
                physical_path: physical,
                retain_frontend: false,
            });
        }
    }
    // Use the same bounded, index-only parsing path as the initial scan.
    // Opaque assets participate in the file listing without any text reads.
    let assets = files.len();
    let report_loaded = |done: usize, total: usize| {
        if let Some(progress) = progress {
            progress(assets + done, assets + total);
        }
    };
    if assets != 0 {
        report_loaded(0, jobs.len());
    }
    let context = SourceLoadContext {
        limits,
        previous_files: &BTreeMap::new(),
        previous_states: &BTreeMap::new(),
        rules,
        profile,
        ir: Some(ir),
        parse_cache: None,
        cancellation,
        progress: progress.map(|_| &report_loaded as &(dyn Fn(usize, usize) + Sync)),
    };
    load_source_files(jobs, &mut files, &mut states, &mut report, &context)
        .map_err(map_workspace_error)?;
    if files.len() > MAX_CACHE_FILES {
        return Err(IndexCacheError::LimitExceeded("file", MAX_CACHE_FILES));
    }
    let mut index = WorkspaceIndex::from_shards_in_layers(
        states.values().map(|state| state.shard_handle()),
        super::cache_listing(&cache.root, &files),
        cancellation,
    )
    .map_err(map_workspace_error)?;
    stabilize_symbol_dependent_files(
        &files,
        &mut states,
        &mut index,
        ir,
        &[],
        &BTreeSet::new(),
        &BTreeMap::new(),
        &context,
        None,
    )
    .map_err(map_workspace_error)?;

    // Replay already updated the candidate's shards and their lookup buckets.
    // Consume states in file-ID order so the digest is independent of worker
    // completion order, releasing the source text as each file is finished.
    validate_cache_limits(&index.shards)?;
    let mut positions = index::PositionMap::new();
    let mut previews = index::LocalisationPreviewMap::new();
    let mut fingerprints = BTreeMap::new();
    let mut metadata_fingerprints = BTreeMap::new();
    let mut hasher = Sha256::new();
    hasher.update(b"paradoxcode/vanilla-source/v2\0");
    for (id, state) in states {
        cancellation.checkpoint().map_err(map_workspace_error)?;
        let file = &files[&id];
        let digest = content_fingerprint(state.source());
        put_fingerprint_field(&mut hasher, file.logical_path.as_str().as_bytes());
        put_fingerprint_field(&mut hasher, digest.as_bytes());
        fingerprints.insert(id, digest);
        metadata_fingerprints.insert(id, source_metadata_fingerprint(&file.physical_path));
        positions.replace_file(id, position_ranges_for_state(&state));
        previews.replace_file_shared(id, state.cached_localisation_previews.clone());
    }
    index.replace_all_position_ranges(positions);
    let source_fingerprint = fingerprint_hex(hasher.finalize());
    let created_unix_seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| IndexCacheError::InvalidData(error.to_string()))?
        .as_secs();
    let metadata = IndexCacheMetadata {
        lsp_version: cache.metadata.lsp_version.clone(),
        game_id: cache.metadata.game_id.clone(),
        rule_hash: cache.metadata.rule_hash.clone(),
        ir_hash: cache.metadata.ir_hash.clone(),
        source_identity: cache.metadata.source_identity.clone(),
        source_fingerprint,
        created_unix_seconds,
        indexed_files: files.len(),
    };
    Ok(IndexCache {
        metadata,
        root: cache.root.clone(),
        replacement_paths: crate::host::read_replacement_paths(&cache.root, profile, limits),
        source_files: files,
        index,
        localisation_previews: previews,
        reference_source: None,
        file_fingerprints: fingerprints,
        file_metadata_fingerprints: metadata_fingerprints,
    })
}

fn map_workspace_error(error: WorkspaceError) -> IndexCacheError {
    match error {
        WorkspaceError::Cancelled => IndexCacheError::Cancelled,
        WorkspaceError::Io(error) => IndexCacheError::Io(error),
        other => IndexCacheError::InvalidData(format!("source refresh failed: {other}")),
    }
}
