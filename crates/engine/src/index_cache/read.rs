//! Read, validate, and decode Vanilla cache databases.

mod navigation;
mod symbols;
mod template_batch;

use navigation::{load_definitions, load_flag_writes, load_navigation_positions, load_references};
use symbols::{load_definition_attributes, load_dynamic_definitions, load_localisation_previews};

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::{Connection, OpenFlags, OptionalExtension};
use text::{AbsPath, LogicalPath};

use crate::{SourceFile, SourceRoot, SourceRootId, WorkspaceScanToken};
use index::{FileIndexShard, WorkspaceIndex};
use vfs::scan::stable_file_id;

use super::codec::{decode_file_id, decode_path, decode_range, parse_resolution};
use super::positions;
use super::templates;
use super::{
    APPLICATION_ID, IndexCache, IndexCacheError, IndexCacheMetadata, LoadedIndex, MAX_CACHE_BYTES,
    MAX_CACHE_FILES, MAX_CACHE_SYMBOLS, MAX_POSITION_PAYLOAD_BYTES, MAX_TEXT_FIELD_BYTES,
    parse_root_kind,
};

// Only borrow a SQLite column while the row is current. Report the same
// column index, type and UTF-8 errors as Row::get::<String/Vec<u8>>.
fn invalid_column(
    row: &rusqlite::Row<'_>,
    index: usize,
    value: rusqlite::types::ValueRef<'_>,
) -> rusqlite::Error {
    rusqlite::Error::InvalidColumnType(
        index,
        row.as_ref()
            .column_name(index)
            .unwrap_or_default()
            .to_owned(),
        value.data_type(),
    )
}

fn text_column<'a>(row: &'a rusqlite::Row<'_>, index: usize) -> rusqlite::Result<&'a str> {
    match row.get_ref(index)? {
        rusqlite::types::ValueRef::Text(bytes) => {
            std::str::from_utf8(bytes).map_err(|error| rusqlite::Error::Utf8Error(index, error))
        }
        value => Err(invalid_column(row, index, value)),
    }
}

/// Match SQLite length(TEXT), including its handling of non-ASCII values
/// and embedded NUL. Normal symbol names need only the cheap byte test.
fn check_text_limit(value: &str) -> Result<(), IndexCacheError> {
    if value.len() > MAX_TEXT_FIELD_BYTES
        && value
            .split_once('\0')
            .map_or(value, |(prefix, _)| prefix)
            .chars()
            .count()
            > MAX_TEXT_FIELD_BYTES
    {
        return Err(IndexCacheError::LimitExceeded(
            "text field byte",
            MAX_TEXT_FIELD_BYTES,
        ));
    }
    Ok(())
}

fn blob_column<'a>(row: &'a rusqlite::Row<'_>, index: usize) -> rusqlite::Result<&'a [u8]> {
    match row.get_ref(index)? {
        rusqlite::types::ValueRef::Blob(bytes) => Ok(bytes),
        value => Err(invalid_column(row, index, value)),
    }
}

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
    let sql_cancellation = cancellation.clone();
    connection.progress_handler(1_000, Some(move || sql_cancellation.is_cancelled()))?;
    // Keep validation, index discovery and all subsequent reads on one
    // SQLite snapshot, including the separate seeks for reference kinds.
    let view = connection.transaction()?;
    load_connection(
        &view,
        cancellation,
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
    cancellation: &WorkspaceScanToken,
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
    let table_counts = validate_table_limits(connection, rules.is_some())?;
    // Include the cross-table ownership checks in the work estimate. The
    // symbol groups for each file are now visited alongside its rows.
    let [
        files,
        definitions,
        references,
        dynamic_definitions,
        definition_attributes,
        dynamic_parameters,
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
        cancellation,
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
    cancellation: &'a WorkspaceScanToken,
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

fn validate_table_limits(
    connection: &Connection,
    lazy: bool,
) -> Result<[usize; 8], IndexCacheError> {
    // Count every row, including in single-column tables. A byte-length
    // probe can rule out oversized values without decoding text. On large
    // values retain SQLite length() semantics for existing multibyte caches.
    let mut counts = [0usize; 8];
    for (index, &(table, limit, fields)) in TABLE_LIMITS.iter().enumerate() {
        // A bare COUNT(*) can count B-tree entries without decoding every
        // column. Tables read in full below check these fields before copying
        // them. Lazy reference and preview loads must check skipped rows too.
        let checked_on_read = matches!(
            table,
            "definitions" | "definition_attributes" | "dynamic_definitions" | "dynamic_parameters"
        ) || (!lazy
            && matches!(table, "symbol_references" | "localisation_previews"));
        let (count, oversized) = if fields.is_empty() || checked_on_read {
            let count =
                connection.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                    row.get::<_, i64>(0)
                })?;
            (count, false)
        } else {
            let checks = fields
                .split(", ")
                .map(|field| format!("(octet_length({field}) > ?1 AND length({field}) > ?1)"))
                .collect::<Vec<_>>()
                .join(" OR ");
            let sql = format!("SELECT count(*), COUNT(*) FILTER (WHERE {checks}) FROM {table}");
            let max_length = i64::try_from(MAX_TEXT_FIELD_BYTES).expect("text limit fits SQLite");
            connection.query_row(&sql, [max_length], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)? != 0))
            })?
        };
        let count =
            usize::try_from(count).map_err(|_| IndexCacheError::LimitExceeded(table, limit))?;
        if count > limit {
            return Err(IndexCacheError::LimitExceeded(table, limit));
        }
        counts[index] = count;
        if oversized {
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
    let dynamic_count = load_dynamic_definitions(connection, &mut shards, progress.cancellation)?;
    progress.report(dynamic_count);
    let attribute_count = load_definition_attributes(connection, &mut shards)?;
    progress.report(attribute_count);
    let reference_count = load_references(connection, &mut shards, rules)?;
    progress.report(reference_count);
    let flag_write_count = load_flag_writes(connection, &mut shards)?;
    progress.report(flag_write_count);
    // Keep reporting the same progress milestones as older caches. Range
    // validation uses the shard vectors directly at the following two stages.
    progress.report(definition_count.saturating_add(reference_count));
    let localisation_previews =
        load_localisation_previews(connection, &shards, rules, preferred_localisation_languages)?;
    progress.report(localisation_previews.len());
    let positions = load_navigation_positions(connection)?;
    progress.report(positions.len());
    // Lazy installation omits non-dynamic references, so only strict loads
    // can validate navigation ownership. Position order is always checked.
    let mut known = super::ranges::RangeCursor::default();
    for (file_id, positions) in positions.file_groups() {
        if rules.is_none() {
            known.navigation(shards.get(&file_id).map(Arc::as_ref));
        }
        for &(range, position) in positions {
            if rules.is_none() && !known.contains_sorted(range) {
                return Err(IndexCacheError::InvalidData(format!(
                    "navigation position references unknown range {}..{}",
                    range.start(),
                    range.end()
                )));
            }
            if position.start > position.end {
                return Err(IndexCacheError::InvalidData(
                    "navigation position end precedes start".to_owned(),
                ));
            }
        }
    }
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
