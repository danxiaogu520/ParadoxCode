//! Read, validate, and decode Vanilla cache databases.

use rustc_hash::FxHashSet;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::{Connection, OpenFlags, OptionalExtension};
use text::{AbsPath, LogicalPath, PositionRange, TextRange};

use crate::{SourceFile, SourceFileId, SourceRoot, SourceRootId, WorkspaceScanToken};
use hir::DefinitionAttributes;
use index::{
    Definition, DynamicDefinitionSummary, DynamicParameterSignature, FileIndexShard, FlagWrite,
    LocalisationPreviewMap, PositionMap, Reference, WorkspaceIndex,
};
use vfs::LocalisationPreview;
use vfs::scan::stable_file_id;

use super::codec::{decode_file_id, decode_path, decode_range, parse_resolution};
use super::position_codec;
use super::template_codec;
use super::{
    APPLICATION_ID, IndexCache, IndexCacheError, IndexCacheMetadata, LoadedIndex, MAX_CACHE_BYTES,
    MAX_CACHE_FILES, MAX_CACHE_SYMBOLS, MAX_POSITION_PAYLOAD_BYTES, MAX_TEXT_FIELD_BYTES,
    parse_root_kind,
};

/// Row-count and text-length limits per table, in validation order.
const TABLE_LIMITS: [(&str, usize, &str); 8] = [
    (
        "source_files",
        MAX_CACHE_FILES,
        "logical_path, category_id, resolution, fingerprint, metadata_fingerprint",
    ),
    ("definitions", MAX_CACHE_SYMBOLS, "kind, name"),
    ("symbol_references", MAX_CACHE_SYMBOLS, "kind, name"),
    ("dynamic_definitions", MAX_CACHE_SYMBOLS, "kind, name"),
    (
        "definition_attributes",
        MAX_CACHE_SYMBOLS,
        "kind, name, attribute_keys, subtypes",
    ),
    ("dynamic_parameters", MAX_CACHE_SYMBOLS, "name"),
    // Position payloads have their own byte budget below; the row count is per file.
    ("navigation_positions", MAX_CACHE_FILES, ""),
    (
        "localisation_previews",
        MAX_CACHE_SYMBOLS,
        "range_start, range_end, language, value",
    ),
];

pub(super) fn load_cancellable(
    path: &Path,
    cancellation: &WorkspaceScanToken,
) -> Result<IndexCache, IndexCacheError> {
    load_cancellable_with(path, cancellation, true, None, None, &[])
}

/// Loads a cache while skipping the derivation of symbol lookup maps.
///
/// The returned cache is only suitable for immediate installation: `install_index_cache`
/// merges the shards with the workspace and rebuilds the maps once, so the maps derived here
/// would be discarded. Validation is identical to [`load_cancellable`].
pub(super) fn load_cancellable_for_install(
    path: &Path,
    cancellation: &WorkspaceScanToken,
) -> Result<IndexCache, IndexCacheError> {
    load_cancellable_with(path, cancellation, false, None, None, &[])
}

/// [`load_cancellable_for_install`] with `(done, total)` row-level progress reports.
///
/// Totals are derived from the table-limit validation pass, so the first report fires
/// before any row is materialized and the final report lands after cross-table validation.
/// Passing `rules` opts into lazy symbol references: only dynamic-definition-kind
/// references are materialized, and the cache records its path so installed hosts
/// can serve the remaining kinds on demand via `ReferenceIndexStore`.
pub(super) fn load_cancellable_for_install_with_progress(
    path: &Path,
    cancellation: &WorkspaceScanToken,
    progress: Option<&(dyn Fn(usize, usize) + Sync)>,
    rules: Option<&rules::RuleSet>,
    preferred_localisation_languages: &[String],
) -> Result<IndexCache, IndexCacheError> {
    load_cancellable_with(
        path,
        cancellation,
        false,
        progress,
        rules,
        preferred_localisation_languages,
    )
}

#[allow(clippy::too_many_arguments)]
fn load_cancellable_with(
    path: &Path,
    cancellation: &WorkspaceScanToken,
    build_lookup_maps: bool,
    progress: Option<&(dyn Fn(usize, usize) + Sync)>,
    rules: Option<&rules::RuleSet>,
    preferred_localisation_languages: &[String],
) -> Result<IndexCache, IndexCacheError> {
    if cancellation.is_cancelled() {
        return Err(IndexCacheError::Cancelled);
    }
    let mut connection = open_connection(path)?;
    let cancellation = cancellation.clone();
    connection.progress_handler(1_000, Some(move || cancellation.is_cancelled()))?;
    load_connection(
        &connection,
        build_lookup_maps,
        progress,
        rules,
        preferred_localisation_languages,
    )
    .map_err(map_interrupted)
}

fn open_connection(path: &Path) -> Result<Connection, IndexCacheError> {
    let metadata = fs::metadata(path)?;
    if !metadata.is_file() {
        return Err(IndexCacheError::InvalidData(format!(
            "cache is not a regular file: {}",
            path.display()
        )));
    }
    if metadata.len() > MAX_CACHE_BYTES {
        return Err(IndexCacheError::LimitExceeded(
            "cache byte",
            usize::try_from(MAX_CACHE_BYTES).unwrap_or(usize::MAX),
        ));
    }
    Ok(Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?)
}

pub(super) fn recorded_source_root(path: &Path) -> Result<SourceRoot, IndexCacheError> {
    let connection = open_connection(path)?;
    validate_database_identity(&connection)?;
    read_source_root(&connection)
}

fn read_source_root(connection: &Connection) -> Result<SourceRoot, IndexCacheError> {
    let source_root = decode_path(
        &metadata_blob(connection, "source_root")?,
        &metadata_text(connection, "path_encoding")?,
    )?;
    let root_id = u32::from_le_bytes(
        metadata_blob(connection, "root_id")?
            .try_into()
            .map_err(|_| IndexCacheError::InvalidMetadata("root_id"))?,
    );
    Ok(SourceRoot::new(
        SourceRootId::new(root_id),
        parse_root_kind(&metadata_text(connection, "root_kind")?)?,
        AbsPath::normalize(&source_root),
    ))
}

#[allow(clippy::too_many_arguments)]
fn load_connection(
    connection: &Connection,
    build_lookup_maps: bool,
    progress: Option<&(dyn Fn(usize, usize) + Sync)>,
    rules: Option<&rules::RuleSet>,
    preferred_localisation_languages: &[String],
) -> Result<IndexCache, IndexCacheError> {
    validate_database_identity(connection)?;
    let lsp_version = metadata_text(connection, "lsp_version")?;
    if lsp_version != crate::LSP_VERSION {
        return Err(IndexCacheError::LspVersionMismatch {
            cached: lsp_version,
            active: crate::LSP_VERSION.to_owned(),
        });
    }
    let table_counts = validate_table_limits(connection)?;
    // Every loaded row plus the derived cross-table validation work: the known-range set
    // holds one entry per definition and reference, and every navigation position and
    // localisation preview is checked once against it.
    let [
        files,
        definitions,
        references,
        dynamic_definitions,
        dynamic_parameters,
        definition_attributes,
        positions,
        previews,
    ] = table_counts;
    let total = files
        + definitions
        + references
        + dynamic_definitions
        + dynamic_parameters
        + definition_attributes
        + positions
        + previews
        + definitions
        + references
        + positions
        + previews;
    let mut progress = LoadProgress {
        callback: progress,
        total,
        done: 0,
    };
    progress.report(0);
    let root = read_source_root(connection)?;
    let replacement_paths = match metadata_blob(connection, "replacement_paths") {
        Ok(bytes) => serde_json::from_slice::<Vec<String>>(&bytes)
            .map_err(|_| IndexCacheError::InvalidMetadata("replacement_paths"))?,
        Err(IndexCacheError::InvalidMetadata("replacement_paths")) => Vec::new(),
        Err(err) => return Err(err),
    };
    let game_id = metadata_text(connection, "game_id")?;
    let rule_hash = metadata_text(connection, "rule_hash")?;
    let ir_hash = metadata_text(connection, "ir_hash")?;
    let source_identity = metadata_text(connection, "source_identity")?;
    let source_fingerprint = metadata_text(connection, "source_fingerprint")?;
    let created_unix_seconds = metadata_text(connection, "created_unix_seconds")?
        .parse::<u64>()
        .map_err(|_| IndexCacheError::InvalidMetadata("created_unix_seconds"))?;
    let indexed_files = metadata_text(connection, "indexed_files")?
        .parse::<usize>()
        .map_err(|_| IndexCacheError::InvalidMetadata("indexed_files"))?;
    let (
        source_files,
        index,
        positions,
        localisation_previews,
        file_fingerprints,
        file_metadata_fingerprints,
    ) = load_index(
        connection,
        &root,
        build_lookup_maps,
        &mut progress,
        rules,
        preferred_localisation_languages,
    )?;
    if indexed_files != source_files.len() {
        return Err(IndexCacheError::InvalidData(format!(
            "metadata records {indexed_files} files but cache contains {}",
            source_files.len()
        )));
    }
    let mut index = index;
    index.replace_all_position_ranges(positions);
    Ok(IndexCache {
        metadata: IndexCacheMetadata {
            lsp_version,
            game_id,
            rule_hash,
            ir_hash,
            source_identity,
            source_fingerprint,
            created_unix_seconds,
            indexed_files,
        },
        root,
        replacement_paths,
        source_files,
        index,
        localisation_previews,
        // Lazy-reference mode: non-dynamic references were skipped, so record
        // where the on-demand store should read them from.
        reference_source: rules.map(|_| connection.path().map_or_else(PathBuf::new, PathBuf::from)),
        file_fingerprints,
        file_metadata_fingerprints,
    })
}

fn map_interrupted(error: IndexCacheError) -> IndexCacheError {
    match error {
        IndexCacheError::Sql(ref sqlite)
            if sqlite.sqlite_error_code() == Some(rusqlite::ErrorCode::OperationInterrupted) =>
        {
            IndexCacheError::Cancelled
        }
        error => error,
    }
}

pub(super) fn validate_database_identity(connection: &Connection) -> Result<(), IndexCacheError> {
    let application_id =
        connection.pragma_query_value(None, "application_id", |row| row.get::<_, i32>(0))?;
    if application_id != APPLICATION_ID {
        return Err(IndexCacheError::NotIndexCache);
    }
    Ok(())
}

fn metadata_blob(connection: &Connection, key: &'static str) -> Result<Vec<u8>, IndexCacheError> {
    let length = connection
        .query_row(
            "SELECT length(value) FROM metadata WHERE key = ?1",
            [key],
            |row| row.get::<_, i64>(0),
        )
        .optional()?
        .ok_or(IndexCacheError::InvalidMetadata(key))?;
    if length < 0 || usize::try_from(length).map_or(true, |length| length > MAX_TEXT_FIELD_BYTES) {
        return Err(IndexCacheError::LimitExceeded(
            "metadata field byte",
            MAX_TEXT_FIELD_BYTES,
        ));
    }
    connection
        .query_row("SELECT value FROM metadata WHERE key = ?1", [key], |row| {
            row.get(0)
        })
        .optional()?
        .ok_or(IndexCacheError::InvalidMetadata(key))
}

fn metadata_text(connection: &Connection, key: &'static str) -> Result<String, IndexCacheError> {
    let bytes = metadata_blob(connection, key)?;
    String::from_utf8(bytes).map_err(|_| IndexCacheError::InvalidMetadata(key))
}

/// Shared row-progress accounting for one cache load.
struct LoadProgress<'a> {
    callback: Option<&'a (dyn Fn(usize, usize) + Sync)>,
    total: usize,
    done: usize,
}

impl LoadProgress<'_> {
    /// Adds completed work units and forwards a `(done, total)` report.
    fn report(&mut self, added: usize) {
        self.done = self.done.saturating_add(added);
        if let Some(callback) = self.callback {
            callback(self.done, self.total);
        }
    }
}

fn validate_table_limits(connection: &Connection) -> Result<[usize; 8], IndexCacheError> {
    // One scan per table returns both the row count and the longest text field, so the
    // bounds checks never rescan a table. The order matches TABLE_LIMITS so failures can
    // name the offending table statically. Navigation payloads have their own budget.
    let mut counts = [0usize; 8];
    for (index, (table, limit, fields)) in TABLE_LIMITS.iter().enumerate() {
        let (count, max) = if fields.is_empty() {
            let count =
                connection.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                    row.get::<_, i64>(0)
                })?;
            (count, 0i64)
        } else {
            let fields = fields
                .split(", ")
                .map(|field| format!("COALESCE(length({field}), 0)"))
                .collect::<Vec<_>>()
                .join(", ");
            let query = format!(
                "SELECT count(*), COALESCE(MAX(max_length), 0) FROM (SELECT max({fields}) AS max_length FROM {table})"
            );
            connection.query_row(&query, [], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
            })?
        };
        let limit = *limit;
        if count < 0 || usize::try_from(count).map_or(true, |count| count > limit) {
            return Err(IndexCacheError::LimitExceeded(TABLE_LIMITS[index].0, limit));
        }
        counts[index] = usize::try_from(count).map_err(|_| {
            IndexCacheError::InvalidData("table row count exceeds platform usize".to_owned())
        })?;
        if max < 0 || usize::try_from(max).map_or(true, |max| max > MAX_TEXT_FIELD_BYTES) {
            return Err(IndexCacheError::LimitExceeded(
                "text field byte",
                MAX_TEXT_FIELD_BYTES,
            ));
        }
    }
    let max_template = connection.query_row(
        "SELECT COALESCE(MAX(length(template_payload)), 0) FROM dynamic_definitions",
        [],
        |row| row.get::<_, i64>(0),
    )?;
    if max_template < 0
        || usize::try_from(max_template).map_or(true, |max| max > super::MAX_TEMPLATE_BYTES)
    {
        return Err(IndexCacheError::LimitExceeded(
            "dynamic template byte",
            super::MAX_TEMPLATE_BYTES,
        ));
    }
    let max_position_payload = connection.query_row(
        "SELECT COALESCE(MAX(length(payload)), 0) FROM navigation_positions",
        [],
        |row| row.get::<_, i64>(0),
    )?;
    if max_position_payload < 0
        || u64::try_from(max_position_payload)
            .map_or(true, |bytes| bytes > MAX_POSITION_PAYLOAD_BYTES)
    {
        return Err(IndexCacheError::LimitExceeded(
            "navigation position payload byte",
            usize::try_from(MAX_POSITION_PAYLOAD_BYTES).unwrap_or(usize::MAX),
        ));
    }
    Ok(counts)
}

#[allow(clippy::too_many_arguments)]
fn load_index(
    connection: &Connection,
    root: &SourceRoot,
    build_lookup_maps: bool,
    progress: &mut LoadProgress<'_>,
    rules: Option<&rules::RuleSet>,
    preferred_localisation_languages: &[String],
) -> Result<LoadedIndex, IndexCacheError> {
    let mut source_files = BTreeMap::new();
    let mut shards = BTreeMap::new();
    let mut file_fingerprints = BTreeMap::new();
    let mut file_metadata_fingerprints = BTreeMap::new();
    let has_dispatches: bool = connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM pragma_table_info('source_files') WHERE name = 'scope_dispatches')",
        [], |row| row.get(0))?;
    let dispatches = if has_dispatches {
        "scope_dispatches"
    } else {
        "NULL"
    };
    let mut statement = connection.prepare(&format!(
        "SELECT file_id, logical_path, category_id, resolution, syntax_error_count, fingerprint, metadata_fingerprint, reference_coverage_known, {dispatches}
         FROM source_files ORDER BY file_id"
    ))?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, Vec<u8>>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, i64>(4)?,
            row.get::<_, String>(5)?,
            row.get::<_, Option<String>>(6)?,
            row.get::<_, bool>(7)?,
            row.get::<_, Option<String>>(8)?,
        ))
    })?;
    for row in rows {
        let (
            id,
            logical_path,
            category_id,
            resolution,
            syntax_error_count,
            fingerprint,
            metadata_fingerprint,
            reference_coverage_known,
            dispatches,
        ) = row?;
        let scope_dispatches = dispatches
            .as_deref()
            .map(serde_json::from_str::<Box<[rules::ir::ScopeDispatch]>>)
            .transpose()
            .map_err(|_| {
                IndexCacheError::InvalidData("scope dispatches are not decodable".into())
            })?;
        if scope_dispatches.iter().flatten().any(|site| {
            site.target.0.is_empty()
                || site.target.1.is_empty()
                || site.subtype.as_ref().is_some_and(String::is_empty)
                || match &site.root {
                    rules::ir::CallerRoot::Unknown => false,
                    rules::ir::CallerRoot::Known(root) => root.is_empty(),
                    rules::ir::CallerRoot::Template(kind, name) => {
                        kind.is_empty() || name.is_empty()
                    }
                }
        }) {
            return Err(IndexCacheError::InvalidData(
                "empty scope dispatch field".into(),
            ));
        }
        let id = decode_file_id(&id)?;
        if fingerprint.len() != 64 {
            return Err(IndexCacheError::InvalidData(format!(
                "file {} has a malformed fingerprint",
                id.get()
            )));
        }
        if metadata_fingerprint
            .as_ref()
            .is_some_and(|fingerprint| fingerprint.len() != 64)
        {
            return Err(IndexCacheError::InvalidData(format!(
                "file {} has a malformed metadata fingerprint",
                id.get()
            )));
        }
        let logical_path = LogicalPath::parse(&logical_path)
            .map_err(|error| IndexCacheError::InvalidData(error.to_string()))?;
        if stable_file_id(root.id, &logical_path) != id.get() {
            return Err(IndexCacheError::InvalidData(format!(
                "file id does not match logical path {}",
                logical_path.as_str()
            )));
        }
        let syntax_error_count = usize::try_from(syntax_error_count)
            .map_err(|_| IndexCacheError::InvalidData("negative syntax error count".to_owned()))?;
        let file = SourceFile {
            id,
            root_id: root.id,
            physical_path: root.path.join_logical(&logical_path),
            logical_path,
            category_id,
            resolution: parse_resolution(&resolution)?,
        };
        if source_files.insert(id, file).is_some() {
            return Err(IndexCacheError::InvalidData(format!(
                "duplicate source file id {}",
                id.get()
            )));
        }
        if file_fingerprints.insert(id, fingerprint).is_some() {
            return Err(IndexCacheError::InvalidData(format!(
                "duplicate source file fingerprint for {}",
                id.get()
            )));
        }
        if file_metadata_fingerprints
            .insert(id, metadata_fingerprint)
            .is_some()
        {
            return Err(IndexCacheError::InvalidData(format!(
                "duplicate source file metadata fingerprint for {}",
                id.get()
            )));
        }
        shards.insert(
            id,
            Arc::new(FileIndexShard {
                file_id: id,
                definitions: Vec::new(),
                references: Vec::new(),
                dynamic_definitions: Vec::new(),
                definition_attributes: Vec::new(),
                scope_dispatches,
                flag_writes: Vec::new(),
                syntax_error_count,
                reference_coverage_known,
            }),
        );
    }
    progress.report(source_files.len());
    let definition_count = load_definitions(connection, &mut shards)?;
    progress.report(definition_count);
    let dynamic_count = load_dynamic_definitions(connection, &mut shards)?;
    progress.report(dynamic_count);
    let attribute_count = load_definition_attributes(connection, &mut shards)?;
    progress.report(attribute_count);
    let reference_count = load_references(connection, &mut shards, rules)?;
    progress.report(reference_count);
    let flag_write_count = load_flag_writes(connection, &mut shards)?;
    progress.report(flag_write_count);
    // Membership sets replace per-position linear scans of a shard's symbol vectors, which
    // are quadratic for files with tens of thousands of symbols (the EU4 localisation
    // files). Validation semantics are identical: a position range must belong to a
    // definition or reference of the same file, and a preview range must belong to a
    // localisation definition of the same file.
    // Lazy-reference installation cannot validate position membership because
    // it intentionally omits most reference rows. Do not construct or probe
    // the million-entry strict-validation set in that mode.
    let mut known_ranges = FxHashSet::default();
    if rules.is_none() {
        known_ranges.reserve(definition_count.saturating_add(reference_count));
    }
    let mut localisation_ranges =
        FxHashSet::with_capacity_and_hasher(definition_count, Default::default());
    for shard in shards.values() {
        for definition in &shard.definitions {
            if rules.is_none() {
                known_ranges.insert((definition.file_id, definition.range));
            }
            if definition.kind.eq_ignore_ascii_case("localisation") {
                localisation_ranges.insert((definition.file_id, definition.range));
            }
        }
        if rules.is_none() {
            for reference in &shard.references {
                known_ranges.insert((shard.file_id, reference.range));
            }
        }
    }
    progress.report(definition_count.saturating_add(reference_count));
    let localisation_previews = load_localisation_previews(
        connection,
        &shards,
        &localisation_ranges,
        rules,
        preferred_localisation_languages,
    )?;
    drop(localisation_ranges);
    progress.report(localisation_previews.len());
    let positions = load_navigation_positions(connection)?;
    progress.report(positions.len());
    for ((file_id, range), position) in &positions {
        if rules.is_none() && !known_ranges.contains(&(file_id, range)) {
            return Err(IndexCacheError::InvalidData(format!(
                "navigation position references unknown range {}..{}",
                range.start(),
                range.end()
            )));
            // Lazy-reference mode deliberately skips this membership check:
            // the non-dynamic reference rows the position may belong to were
            // not materialized, and the cache was validated strictly at
            // build time.
        }
        if position.start > position.end {
            return Err(IndexCacheError::InvalidData(
                "navigation position end precedes start".to_owned(),
            ));
        }
    }
    drop(known_ranges);
    progress.report(positions.len());
    // The loaded shard vectors stay resident for the session; exact-fit them
    // so row-push growth doubling does not leave ~2x slack per file.
    for shard in shards.values_mut() {
        if let Some(shard) = std::sync::Arc::get_mut(shard) {
            shard.definitions.shrink_to_fit();
            shard.references.shrink_to_fit();
            shard.dynamic_definitions.shrink_to_fit();
            shard.definition_attributes.shrink_to_fit();
        }
    }
    let index = if build_lookup_maps {
        WorkspaceIndex::from_shards_in_layers(
            shards.into_values(),
            super::cache_listing(root, &source_files),
            &WorkspaceScanToken::new(),
        )
        .expect("an uncancelled index build cannot fail")
    } else {
        // Installation merges the shards and derives the multi-root maps once.
        let mut index = WorkspaceIndex::empty();
        index.shards = shards;
        index
    };
    Ok((
        source_files,
        index,
        positions,
        localisation_previews,
        file_fingerprints,
        file_metadata_fingerprints,
    ))
}

fn load_definition_attributes(
    connection: &Connection,
    shards: &mut BTreeMap<SourceFileId, Arc<FileIndexShard>>,
) -> Result<usize, IndexCacheError> {
    let mut rows_loaded = 0usize;
    // Old development caches have no handoff evidence. Leave these saves
    // untyped until the source is reindexed.
    let has_captures: bool = connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM pragma_table_info('definition_attributes') WHERE name = 'scope_capture')",
        [], |row| row.get(0))?;
    let captures = if has_captures {
        "scope_capture"
    } else {
        "NULL"
    };
    let mut statement = connection.prepare(&format!(
        "SELECT file_id, ordinal, kind, name, definition_range_start, definition_range_end, attribute_keys, subtypes, {captures}
         FROM definition_attributes ORDER BY file_id, ordinal"
    ))?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, Vec<u8>>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, i64>(4)?,
            row.get::<_, i64>(5)?,
            row.get::<_, String>(6)?,
            row.get::<_, String>(7)?,
            row.get::<_, Option<String>>(8)?,
        ))
    })?;
    for row in rows {
        let (file_id, ordinal, kind, name, start, end, keys_payload, subtypes_payload, capture) =
            row?;
        let file_id = decode_file_id(&file_id)?;
        let ordinal = usize::try_from(ordinal).map_err(|_| {
            IndexCacheError::InvalidData("negative attribute summary ordinal".to_owned())
        })?;
        let definition_range = decode_range(start, end)?;
        let shard = shards.get_mut(&file_id).map(Arc::make_mut).ok_or_else(|| {
            IndexCacheError::InvalidData(format!(
                "attribute summary references unknown file {}",
                file_id.get()
            ))
        })?;
        if ordinal != shard.definition_attributes.len() {
            return Err(IndexCacheError::InvalidData(
                "attribute summary ordinals are not contiguous".to_owned(),
            ));
        }
        if shard.definition_attributes.iter().any(|summary| {
            summary.kind.eq_ignore_ascii_case(&kind)
                && summary.name.eq_ignore_ascii_case(&name)
                && summary.definition_range == definition_range
        }) {
            return Err(IndexCacheError::InvalidData(format!(
                "duplicate attribute summary {kind} `{name}`"
            )));
        }
        if !shard.definitions.iter().any(|definition| {
            definition.kind.eq_ignore_ascii_case(&kind)
                && definition.name.eq_ignore_ascii_case(&name)
                && definition.range == definition_range
        }) {
            return Err(IndexCacheError::InvalidData(format!(
                "attribute summary {kind} `{name}` has no matching definition"
            )));
        }
        let attribute_keys: Vec<String> = serde_json::from_str(&keys_payload).map_err(|_| {
            IndexCacheError::InvalidData("attribute keys are not decodable".to_owned())
        })?;
        if attribute_keys.iter().any(|key| key.is_empty()) {
            return Err(IndexCacheError::InvalidData(format!(
                "attribute summary {kind} `{name}` retains an empty key"
            )));
        }
        let subtypes: Vec<String> = serde_json::from_str(&subtypes_payload).map_err(|_| {
            IndexCacheError::InvalidData("attribute subtypes are not decodable".to_owned())
        })?;
        if subtypes.iter().enumerate().any(|(index, subtype)| {
            subtype.is_empty()
                || subtypes[..index]
                    .iter()
                    .any(|candidate| candidate.eq_ignore_ascii_case(subtype))
        }) {
            return Err(IndexCacheError::InvalidData(format!(
                "attribute summary {kind} `{name}` contains an empty or duplicate subtype"
            )));
        }
        let capture = capture
            .as_deref()
            .map(serde_json::from_str::<rules::ir::ScopeCapture>)
            .transpose()
            .map_err(|_| IndexCacheError::InvalidData("scope capture is not decodable".into()))?;
        if capture.as_ref().is_some_and(|site| {
            site.scope.is_empty()
                || site
                    .receiver
                    .as_ref()
                    .is_some_and(|(kind, id)| kind.is_empty() || id.is_empty())
        }) {
            return Err(IndexCacheError::InvalidData(
                "empty scope capture field".into(),
            ));
        }
        shard.definition_attributes.push(DefinitionAttributes {
            capture: capture.map(Arc::new),
            kind: vfs::intern_shard_string(&kind),
            name,
            definition_range,
            attribute_keys: attribute_keys
                .into_iter()
                .map(|key| vfs::intern_shard_string(&key))
                .collect(),
            subtypes: subtypes
                .into_iter()
                .map(|subtype| vfs::intern_shard_string(&subtype))
                .collect(),
        });
        rows_loaded = rows_loaded.saturating_add(1);
    }
    Ok(rows_loaded)
}

fn load_dynamic_definitions(
    connection: &Connection,
    shards: &mut BTreeMap<SourceFileId, Arc<FileIndexShard>>,
) -> Result<usize, IndexCacheError> {
    let mut rows_loaded = 0usize;
    let mut statement = connection.prepare(
        "SELECT file_id, ordinal, kind, name, definition_range_start, definition_range_end, template_payload
         FROM dynamic_definitions ORDER BY file_id, ordinal",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, Vec<u8>>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, i64>(4)?,
            row.get::<_, i64>(5)?,
            row.get::<_, Option<Vec<u8>>>(6)?,
        ))
    })?;
    for row in rows {
        let (file_id, ordinal, kind, name, start, end, template_payload) = row?;
        let file_id = decode_file_id(&file_id)?;
        let ordinal = usize::try_from(ordinal)
            .map_err(|_| IndexCacheError::InvalidData("negative dynamic ordinal".to_owned()))?;
        let definition_range = decode_range(start, end)?;
        let shard = shards.get_mut(&file_id).map(Arc::make_mut).ok_or_else(|| {
            IndexCacheError::InvalidData(format!(
                "dynamic definition references unknown file {}",
                file_id.get()
            ))
        })?;
        if ordinal != shard.dynamic_definitions.len() {
            return Err(IndexCacheError::InvalidData(
                "dynamic definition ordinals are not contiguous".to_owned(),
            ));
        }
        if shard.dynamic_definitions.iter().any(|summary| {
            summary.kind.eq_ignore_ascii_case(&kind)
                && summary.name.eq_ignore_ascii_case(&name)
                && summary.definition_range == definition_range
        }) {
            return Err(IndexCacheError::InvalidData(format!(
                "duplicate dynamic definition summary {kind} `{name}`"
            )));
        }
        if !shard.definitions.iter().any(|definition| {
            definition.kind.eq_ignore_ascii_case(&kind)
                && definition.name.eq_ignore_ascii_case(&name)
                && definition.range == definition_range
        }) {
            return Err(IndexCacheError::InvalidData(format!(
                "dynamic definition summary {kind} `{name}` has no matching definition"
            )));
        }
        let template = template_payload
            .as_deref()
            .map(|payload| template_codec::decode(payload, &kind, &name, definition_range))
            .transpose()?;
        shard.dynamic_definitions.push(DynamicDefinitionSummary {
            kind: vfs::intern_shard_string(&kind),
            name,
            definition_range,
            parameters: Vec::new(),
            template: template.map(Arc::new),
        });
        rows_loaded = rows_loaded.saturating_add(1);
    }
    drop(statement);

    let mut statement = connection.prepare(
        "SELECT file_id, dynamic_ordinal, ordinal, name, required
         FROM dynamic_parameters ORDER BY file_id, dynamic_ordinal, ordinal",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, Vec<u8>>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, i64>(4)?,
        ))
    })?;
    for row in rows {
        let (file_id, dynamic_ordinal, ordinal, name, required) = row?;
        let file_id = decode_file_id(&file_id)?;
        let dynamic_ordinal = usize::try_from(dynamic_ordinal)
            .map_err(|_| IndexCacheError::InvalidData("negative dynamic ordinal".to_owned()))?;
        let ordinal = usize::try_from(ordinal).map_err(|_| {
            IndexCacheError::InvalidData("negative dynamic parameter ordinal".to_owned())
        })?;
        let required = match required {
            0 => false,
            1 => true,
            _ => {
                return Err(IndexCacheError::InvalidData(
                    "dynamic parameter required flag is not boolean".to_owned(),
                ));
            }
        };
        let summary = shards
            .get_mut(&file_id)
            .and_then(|shard| {
                Arc::make_mut(shard)
                    .dynamic_definitions
                    .get_mut(dynamic_ordinal)
            })
            .ok_or_else(|| {
                IndexCacheError::InvalidData("dynamic parameter has no owner".to_owned())
            })?;
        if ordinal != summary.parameters.len() {
            return Err(IndexCacheError::InvalidData(
                "dynamic parameter ordinals are not contiguous".to_owned(),
            ));
        }
        if name.is_empty()
            || summary
                .parameters
                .iter()
                .any(|parameter| parameter.name.eq_ignore_ascii_case(&name))
        {
            return Err(IndexCacheError::InvalidData(
                "dynamic parameter name is empty or duplicated".to_owned(),
            ));
        }
        summary
            .parameters
            .push(DynamicParameterSignature { name, required });
        rows_loaded = rows_loaded.saturating_add(1);
    }
    Ok(rows_loaded)
}

fn load_localisation_previews(
    connection: &Connection,
    shards: &BTreeMap<SourceFileId, Arc<FileIndexShard>>,
    localisation_ranges: &FxHashSet<(SourceFileId, TextRange)>,
    rules: Option<&rules::RuleSet>,
    preferred_localisation_languages: &[String],
) -> Result<LocalisationPreviewMap, IndexCacheError> {
    let lazy_mode = rules.is_some();
    // In lazy mode the target-language filter the install would apply anyway
    // moves into SQL, so every other language's rows (EU4 vanilla stores four
    // languages) are never read — only the first configured preference loads,
    // English by default. Row languages are the YAML headers verbatim
    // (`l_english`); strip the prefix for comparison.
    let kept_languages: Vec<String> = if lazy_mode {
        vec![
            crate::snapshot::localisation_preview_target_language(preferred_localisation_languages)
                .to_ascii_lowercase(),
        ]
    } else {
        Vec::new()
    };
    let sql = if lazy_mode {
        let placeholders = kept_languages
            .iter()
            .map(|_| "?")
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "SELECT file_id, range_start, range_end, language, value
             FROM localisation_previews
             WHERE language IS NULL OR language = ''
                OR substr(language, 1, 2) <> 'l_'
                OR lower(substr(language, 3)) IN ({placeholders})
             ORDER BY file_id, range_start, range_end"
        )
    } else {
        "SELECT file_id, range_start, range_end, language, value
         FROM localisation_previews ORDER BY file_id, range_start, range_end"
            .to_owned()
    };
    let mut statement = connection.prepare(&sql)?;
    let rows = statement.query_map(rusqlite::params_from_iter(kept_languages.iter()), |row| {
        Ok((
            row.get::<_, Vec<u8>>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, String>(4)?,
        ))
    })?;
    let mut grouped = BTreeMap::<SourceFileId, Vec<(TextRange, LocalisationPreview)>>::new();
    let mut rows_loaded = 0usize;
    for row in rows {
        let (file_id, start, end, language, value) = row?;
        let file_id = decode_file_id(&file_id)?;
        let range = decode_range(start, end)?;
        if shards.get(&file_id).is_none() {
            return Err(IndexCacheError::InvalidData(format!(
                "localisation preview references unknown file {}",
                file_id.get()
            )));
        }
        if !localisation_ranges.contains(&(file_id, range)) {
            return Err(IndexCacheError::InvalidData(format!(
                "localisation preview range {}..{} is not a localisation definition",
                range.start(),
                range.end()
            )));
        }
        if value.is_empty() {
            return Err(IndexCacheError::InvalidData(
                "localisation preview value is empty".to_owned(),
            ));
        }
        grouped
            .entry(file_id)
            .or_default()
            .push((range, LocalisationPreview { language, value }));
        rows_loaded = rows_loaded.saturating_add(1);
    }
    let mut previews = LocalisationPreviewMap::from_grouped(grouped);
    if previews.len() != rows_loaded {
        return Err(IndexCacheError::InvalidData(
            "duplicate localisation preview".to_owned(),
        ));
    }
    // The primary key allows a few exact lookups for translated commands without
    // loading all the other languages into a single-language preview cache.
    if let Some(rules) = rules {
        let mut lookup = connection.prepare(
            "SELECT language, value FROM localisation_previews
             WHERE file_id = ?1 AND range_start = ?2 AND range_end = ?3",
        )?;
        let mut extra = Vec::new();
        for (file, range) in super::command_name_ranges(shards, rules) {
            let key = (file, range);
            if previews.get(key).is_some() {
                continue;
            }
            let params = rusqlite::params![
                super::codec::encode_file_id(file),
                range.start(),
                range.end()
            ];
            if let Some(preview) = lookup
                .query_row(params, |row| {
                    Ok(LocalisationPreview {
                        language: row.get(0)?,
                        value: row.get(1)?,
                    })
                })
                .optional()?
            {
                if preview.value.is_empty() {
                    return Err(IndexCacheError::InvalidData(
                        "localisation preview value is empty".to_owned(),
                    ));
                }
                extra.push((key, preview));
            }
        }
        previews.extend(extra);
    }
    Ok(previews)
}

fn load_definitions(
    connection: &Connection,
    shards: &mut BTreeMap<SourceFileId, Arc<FileIndexShard>>,
) -> Result<usize, IndexCacheError> {
    let mut rows_loaded = 0usize;
    let mut statement = connection.prepare(
        "SELECT file_id, kind, name, range_start, range_end, selection_start, selection_end, active
         FROM definitions ORDER BY file_id, ordinal",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, Vec<u8>>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, i64>(4)?,
            row.get::<_, i64>(5)?,
            row.get::<_, i64>(6)?,
            row.get::<_, i64>(7)?,
        ))
    })?;
    for row in rows {
        let (file_id, kind, name, start, end, selection_start, selection_end, active) = row?;
        let file_id = decode_file_id(&file_id)?;
        let range = decode_range(start, end)?;
        let selection_range = decode_range(selection_start, selection_end)?;
        let active = match active {
            0 => false,
            1 => true,
            _ => {
                return Err(IndexCacheError::InvalidData(
                    "definition active flag is not boolean".to_owned(),
                ));
            }
        };
        shards
            .get_mut(&file_id)
            .ok_or_else(|| {
                IndexCacheError::InvalidData(format!(
                    "definition references unknown file {}",
                    file_id.get()
                ))
            })
            .map(Arc::make_mut)?
            .definitions
            .push(Definition {
                kind: vfs::intern_shard_string(&kind),
                name: vfs::intern_shard_string(&name),
                file_id,
                range,
                selection_range,
                active,
            });
        rows_loaded = rows_loaded.saturating_add(1);
    }
    Ok(rows_loaded)
}

fn load_references(
    connection: &Connection,
    shards: &mut BTreeMap<SourceFileId, Arc<FileIndexShard>>,
    rules: Option<&rules::RuleSet>,
) -> Result<usize, IndexCacheError> {
    // With rules available, only dynamic-definition-kind references are
    // loaded: the dynamic call graph consumes exactly those, and every other
    // kind is served lazily from the cache file by `ReferenceIndexStore`.
    // Without rules (build-tool verification) everything loads as before.
    let dynamic_kinds: Option<Vec<String>> = match rules {
        Some(rules) => {
            let mut kinds: Vec<String> = Vec::new();
            for kind in connection
                .prepare("SELECT DISTINCT kind FROM symbol_references")?
                .query_map([], |row| row.get::<_, String>(0))?
            {
                let kind = kind?;
                if rules.dynamic_definition_context(&kind).is_some() {
                    kinds.push(kind);
                }
            }
            Some(kinds)
        }
        None => None,
    };
    let mut rows_loaded = 0usize;
    type ReferenceRow = Result<(Vec<u8>, String, String, i64, i64), rusqlite::Error>;
    let rows: Box<dyn Iterator<Item = ReferenceRow>> = match &dynamic_kinds {
        Some(kinds) if kinds.is_empty() => return Ok(0),
        Some(kinds) => {
            let placeholders = kinds.iter().map(|_| "?").collect::<Vec<_>>().join(", ");
            let sql = format!(
                "SELECT file_id, kind, name, range_start, range_end
                     FROM symbol_references WHERE kind IN ({placeholders})
                     ORDER BY file_id, ordinal"
            );
            let mut statement = connection.prepare(&sql)?;
            let mapped = statement
                .query_map(rusqlite::params_from_iter(kinds.iter()), |row| {
                    Ok((
                        row.get::<_, Vec<u8>>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, i64>(4)?,
                    ))
                })?
                .collect::<Vec<_>>()
                .into_iter();
            Box::new(mapped)
        }
        None => {
            let mut statement = connection.prepare(
                "SELECT file_id, kind, name, range_start, range_end
                     FROM symbol_references ORDER BY file_id, ordinal",
            )?;
            let mapped = statement
                .query_map([], |row| {
                    Ok((
                        row.get::<_, Vec<u8>>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, i64>(4)?,
                    ))
                })?
                .collect::<Vec<_>>()
                .into_iter();
            Box::new(mapped)
        }
    };
    for row in rows {
        let (file_id, kind, name, start, end) = row?;
        let file_id = decode_file_id(&file_id)?;
        let range = decode_range(start, end)?;
        shards
            .get_mut(&file_id)
            .ok_or_else(|| {
                IndexCacheError::InvalidData(format!(
                    "reference targets unknown file {}",
                    file_id.get()
                ))
            })
            .map(Arc::make_mut)?
            .references
            .push(Reference {
                kind: vfs::intern_shard_string(&kind),
                name: vfs::intern_shard_string(&name),
                range,
            });
        rows_loaded = rows_loaded.saturating_add(1);
    }
    Ok(rows_loaded)
}

fn load_flag_writes(
    connection: &Connection,
    shards: &mut BTreeMap<SourceFileId, Arc<FileIndexShard>>,
) -> Result<usize, IndexCacheError> {
    let mut rows_loaded = 0usize;
    let mut statement = connection.prepare(
        "SELECT file_id, kind, name, range_start, range_end
         FROM flag_writes ORDER BY file_id, ordinal",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, Vec<u8>>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, i64>(4)?,
        ))
    })?;
    for row in rows {
        let (file_id, kind, name, start, end) = row?;
        let file_id = decode_file_id(&file_id)?;
        let range = decode_range(start, end)?;
        shards
            .get_mut(&file_id)
            .ok_or_else(|| {
                IndexCacheError::InvalidData(format!(
                    "flag write targets unknown file {}",
                    file_id.get()
                ))
            })
            .map(Arc::make_mut)?
            .flag_writes
            .push(FlagWrite {
                kind: vfs::intern_shard_string(&kind),
                name: vfs::intern_shard_string(&name),
                range,
            });
        rows_loaded = rows_loaded.saturating_add(1);
    }
    Ok(rows_loaded)
}

fn load_navigation_positions(connection: &Connection) -> Result<PositionMap, IndexCacheError> {
    let mut statement =
        connection.prepare("SELECT file_id, payload FROM navigation_positions ORDER BY file_id")?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?))
    })?;
    let mut grouped = BTreeMap::<SourceFileId, Vec<(TextRange, PositionRange)>>::new();
    for row in rows {
        let (file_id, payload) = row?;
        let file_id = decode_file_id(&file_id)?;
        grouped
            .entry(file_id)
            .or_default()
            .extend(position_codec::decode(&payload)?);
    }
    let expected = grouped.values().map(Vec::len).sum::<usize>();
    let positions = PositionMap::from_grouped(grouped);
    // `PositionMap` keeps the last value when a duplicate range is supplied. A duplicate is
    // malformed cache data, so compare the compacted count with the decoded row count.
    if positions.len() != expected {
        return Err(IndexCacheError::InvalidData(
            "duplicate navigation position".to_owned(),
        ));
    }
    Ok(positions)
}
