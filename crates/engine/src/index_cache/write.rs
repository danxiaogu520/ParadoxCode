//! Transactional Vanilla cache writes.

use std::fs;
use std::path::Path;

use rusqlite::{Connection, Transaction, params};

use super::codec::{encode_file_id, encode_path, resolution_name};
use super::{APPLICATION_ID, IndexCache, IndexCacheError};
use super::{positions, read::validate_database_identity, templates};

mod bulk;
use bulk::FileInsert;

pub(super) fn save(cache: &IndexCache, path: &Path) -> Result<(), IndexCacheError> {
    save_with_progress(cache, path, None)
}

/// [`save`] with per-source-file `(done, total)` progress reports.
///
/// The total is the cached source-file count, matching the scan progress that precedes the
/// save during a background rebuild; the position and preview tables are written after the
/// final report.
pub(super) fn save_with_progress(
    cache: &IndexCache,
    path: &Path,
    progress: Option<&(dyn Fn(usize, usize) + Sync)>,
) -> Result<(), IndexCacheError> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    let existed = path.exists();
    let existing_len = if existed {
        fs::metadata(path)?.len()
    } else {
        0
    };
    let mut connection = Connection::open(path)?;
    if existed && existing_len > 0 {
        validate_database_identity(&connection)?;
    } else {
        // Large symbol tables are read and written in file order. Larger
        // pages reduce page traffic without growing small dependency caches
        // or changing the page format of existing files.
        if cache.index.position_ranges().len() >= 64 * 1024 {
            connection.pragma_update(None, "page_size", 16 * 1024)?;
        }
        // Fresh databases are created in incremental auto-vacuum mode so repeated rebuilds
        // reclaim dropped pages with a cheap `incremental_vacuum` instead of growing the file.
        connection.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
    }
    let transaction = connection.transaction()?;
    write_cache(&transaction, cache, progress)?;
    transaction.commit()?;
    trim_free_pages(&connection)?;
    Ok(())
}

/// Reclaims free pages left behind by the DROP-and-rebuild transaction.
///
/// Dropped pages that the rebuild cannot reuse are scattered through the file, so only a full
/// `VACUUM` (which also converts the database to incremental auto-vacuum for later rebuilds)
/// actually shrinks it; it runs only when the freelist is large enough to matter. This is
/// best-effort after the commit: a failed trim must not report a successful save as failed,
/// the file is still complete and valid.
fn trim_free_pages(connection: &Connection) -> Result<(), IndexCacheError> {
    let freelist: i64 = connection.query_row("PRAGMA freelist_count", [], |row| row.get(0))?;
    if freelist <= 0 {
        return Ok(());
    }
    let page_count: i64 = connection.query_row("PRAGMA page_count", [], |row| row.get(0))?;
    let page_size: i64 = connection.query_row("PRAGMA page_size", [], |row| row.get(0))?;
    let bytes = freelist.saturating_mul(page_size);
    let percent = freelist.saturating_mul(100) / page_count.max(1);
    if bytes >= super::FREELIST_TRIM_THRESHOLD_BYTES && percent >= super::FREELIST_TRIM_MIN_PERCENT
    {
        // `VACUUM` honors the current auto-vacuum setting, so legacy databases are
        // converted to incremental mode while being compacted.
        let _ = connection.pragma_update(None, "auto_vacuum", "INCREMENTAL");
        let _ = connection.execute_batch("VACUUM");
    }
    Ok(())
}

fn write_cache(
    transaction: &Transaction<'_>,
    cache: &IndexCache,
    progress: Option<&(dyn Fn(usize, usize) + Sync)>,
) -> Result<(), IndexCacheError> {
    // The high-volume tables are inserted and consumed in primary-key
    // order. Store their data in that tree instead of keeping a duplicate
    // row-id tree. Existing row-id caches use the same columns and queries.
    transaction.execute_batch(
        "DROP TABLE IF EXISTS dynamic_parameters;
         DROP TABLE IF EXISTS definition_attributes;
         DROP TABLE IF EXISTS dynamic_definitions;
         DROP TABLE IF EXISTS symbol_references;
         DROP TABLE IF EXISTS flag_writes;
         DROP TABLE IF EXISTS navigation_positions;
         DROP TABLE IF EXISTS definitions;
         DROP TABLE IF EXISTS localisation_previews;
         DROP TABLE IF EXISTS source_files;
         DROP TABLE IF EXISTS metadata;
         -- Text values; platform path bytes may still be stored as BLOBs, which TEXT affinity preserves.
         CREATE TABLE metadata(key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE source_files(
             file_id BLOB PRIMARY KEY CHECK(length(file_id) = 8),
             logical_path TEXT NOT NULL,
             category_id TEXT,
             resolution TEXT NOT NULL,
             syntax_error_count INTEGER NOT NULL CHECK(syntax_error_count >= 0),
             reference_coverage_known INTEGER NOT NULL CHECK(reference_coverage_known IN (0, 1)),
             scope_dispatches TEXT,
             fingerprint TEXT NOT NULL CHECK(length(fingerprint) = 64),
             metadata_fingerprint TEXT CHECK(metadata_fingerprint IS NULL OR length(metadata_fingerprint) = 64)
         );
         CREATE TABLE definitions(
             file_id BLOB NOT NULL REFERENCES source_files(file_id),
             ordinal INTEGER NOT NULL,
             kind TEXT NOT NULL,
             name TEXT NOT NULL,
             range_start INTEGER NOT NULL,
             range_end INTEGER NOT NULL,
             selection_start INTEGER NOT NULL,
             selection_end INTEGER NOT NULL,
             active INTEGER NOT NULL CHECK(active IN (0, 1)),
             PRIMARY KEY(file_id, ordinal)
         ) WITHOUT ROWID;
         CREATE TABLE flag_writes(
             file_id BLOB NOT NULL REFERENCES source_files(file_id),
             ordinal INTEGER NOT NULL,
             kind TEXT NOT NULL,
             name TEXT NOT NULL,
             range_start INTEGER NOT NULL,
             range_end INTEGER NOT NULL,
             PRIMARY KEY(file_id, ordinal)
         ) WITHOUT ROWID;
        CREATE TABLE dynamic_definitions(
             file_id BLOB NOT NULL REFERENCES source_files(file_id),
             ordinal INTEGER NOT NULL,
             kind TEXT NOT NULL,
             name TEXT NOT NULL,
             definition_range_start INTEGER NOT NULL,
             definition_range_end INTEGER NOT NULL,
             template_payload BLOB,
             PRIMARY KEY(file_id, ordinal)
         );
         CREATE TABLE dynamic_parameters(
             file_id BLOB NOT NULL,
             dynamic_ordinal INTEGER NOT NULL,
             ordinal INTEGER NOT NULL,
             name TEXT NOT NULL,
             required INTEGER NOT NULL CHECK(required IN (0, 1)),
             PRIMARY KEY(file_id, dynamic_ordinal, ordinal),
             FOREIGN KEY(file_id, dynamic_ordinal)
                 REFERENCES dynamic_definitions(file_id, ordinal)
         ) WITHOUT ROWID;
         CREATE TABLE definition_attributes(
            file_id BLOB NOT NULL REFERENCES source_files(file_id),
            ordinal INTEGER NOT NULL,
            kind TEXT NOT NULL,
            name TEXT NOT NULL,
            definition_range_start INTEGER NOT NULL,
            definition_range_end INTEGER NOT NULL,
            attribute_keys TEXT NOT NULL,
            subtypes TEXT NOT NULL,
            scope_capture TEXT,
            PRIMARY KEY(file_id, ordinal)
        ) WITHOUT ROWID;
        CREATE TABLE symbol_references(
             file_id BLOB NOT NULL REFERENCES source_files(file_id),
             ordinal INTEGER NOT NULL,
             kind TEXT NOT NULL,
             name TEXT NOT NULL,
             range_start INTEGER NOT NULL,
             range_end INTEGER NOT NULL,
             PRIMARY KEY(file_id, ordinal)
         ) WITHOUT ROWID;
         CREATE TABLE navigation_positions(
             file_id BLOB PRIMARY KEY REFERENCES source_files(file_id),
             payload BLOB NOT NULL
         );
         CREATE TABLE localisation_previews(
             file_id BLOB NOT NULL REFERENCES source_files(file_id),
             range_start INTEGER NOT NULL,
             range_end INTEGER NOT NULL,
             language TEXT,
             value TEXT NOT NULL,
             PRIMARY KEY(file_id, range_start, range_end)
         ) WITHOUT ROWID;",
    )?;
    transaction.pragma_update(None, "application_id", APPLICATION_ID)?;
    // Clear the retired schema counter when replacing an older cache.
    transaction.pragma_update(None, "user_version", 0)?;
    let (path_encoding, source_root) = encode_path(&cache.root.path)?;
    // Values are written as byte strings; path data (Windows UTF-16) can be non-UTF-8.
    // The column is declared TEXT for intent, and TEXT affinity preserves binary values.
    for (key, value) in [
        (
            "lsp_version",
            cache.metadata.lsp_version.clone().into_bytes(),
        ),
        ("game_id", cache.metadata.game_id.clone().into_bytes()),
        ("rule_hash", cache.metadata.rule_hash.clone().into_bytes()),
        ("ir_hash", cache.metadata.ir_hash.clone().into_bytes()),
        (
            "source_identity",
            cache.metadata.source_identity.clone().into_bytes(),
        ),
        (
            "source_fingerprint",
            cache.metadata.source_fingerprint.clone().into_bytes(),
        ),
        (
            "created_unix_seconds",
            cache.metadata.created_unix_seconds.to_string().into_bytes(),
        ),
        (
            "indexed_files",
            cache.metadata.indexed_files.to_string().into_bytes(),
        ),
        ("root_id", cache.root.id.get().to_le_bytes().to_vec()),
        (
            "root_kind",
            super::root_kind_name(cache.root.kind)
                .to_owned()
                .into_bytes(),
        ),
        ("path_encoding", path_encoding.to_owned().into_bytes()),
        ("source_root", source_root),
        (
            "replacement_paths",
            serde_json::to_vec(&cache.replacement_paths)
                .map_err(|_| IndexCacheError::InvalidMetadata("replacement_paths"))?,
        ),
    ] {
        transaction.execute(
            "INSERT INTO metadata(key, value) VALUES (?1, ?2)",
            params![key, value],
        )?;
    }
    let mut insert_source_file = transaction.prepare(
        "INSERT INTO source_files(file_id, logical_path, category_id, resolution, syntax_error_count, fingerprint, metadata_fingerprint, reference_coverage_known, scope_dispatches)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )?;
    let bulk = cache.index.position_ranges().len() >= 4096;
    let mut insert_definition = FileInsert::<8>::prepare(
        transaction,
        "INSERT INTO definitions(file_id, ordinal, kind, name, range_start, range_end, selection_start, selection_end, active)",
        bulk,
    )?;
    let mut insert_reference = FileInsert::<5>::prepare(
        transaction,
        "INSERT INTO symbol_references(file_id, ordinal, kind, name, range_start, range_end)",
        bulk,
    )?;
    let mut insert_flag_write = transaction.prepare(
        "INSERT INTO flag_writes(file_id, ordinal, kind, name, range_start, range_end)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    let mut insert_dynamic = transaction.prepare(
        "INSERT INTO dynamic_definitions(file_id, ordinal, kind, name, definition_range_start, definition_range_end, template_payload)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?;
    let mut insert_definition_attributes = transaction.prepare(
        "INSERT INTO definition_attributes(file_id, ordinal, kind, name, definition_range_start, definition_range_end, attribute_keys, subtypes, scope_capture)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )?;
    let mut insert_dynamic_parameter = transaction.prepare(
        "INSERT INTO dynamic_parameters(file_id, dynamic_ordinal, ordinal, name, required)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    let mut files_written = 0usize;
    let mut owners = super::summaries::SummaryOwners::default();
    for (id, file) in &cache.source_files {
        let shard = cache.index.shard(*id).ok_or_else(|| {
            IndexCacheError::InvalidData(format!(
                "source file {} has no index shard",
                file.logical_path.as_str()
            ))
        })?;
        files_written = files_written.saturating_add(1);
        let metadata_fingerprint = cache.file_metadata_fingerprints.get(id).ok_or_else(|| {
            IndexCacheError::InvalidData(format!(
                "no metadata fingerprint recorded for file {}",
                file.logical_path.as_str()
            ))
        })?;
        insert_source_file.execute(params![
            encode_file_id(*id),
            file.logical_path.as_str(),
            file.category_id,
            resolution_name(file.resolution),
            i64::try_from(shard.syntax_error_count).map_err(|_| {
                IndexCacheError::InvalidData("syntax error count exceeds SQLite range".into())
            })?,
            cache.file_fingerprints.get(id).ok_or_else(|| {
                IndexCacheError::InvalidData(format!(
                    "no content fingerprint recorded for file {}",
                    file.logical_path.as_str()
                ))
            })?,
            metadata_fingerprint.as_deref(),
            shard.reference_coverage_known,
            shard
                .scope_dispatches
                .as_deref()
                .map(serde_json::to_string)
                .transpose()
                .map_err(|_| IndexCacheError::InvalidData(
                    "scope dispatches are not encodable".into()
                ))?,
        ])?;
        insert_definition.write(
            encode_file_id(*id),
            &shard.definitions,
            |symbol| symbol.kind.len() + symbol.name.len(),
            |ordinal, definition| {
                [
                    i64::try_from(ordinal).unwrap_or(i64::MAX).into(),
                    definition.kind.as_ref().into(),
                    definition.name.as_ref().into(),
                    definition.range.start().into(),
                    definition.range.end().into(),
                    definition.selection_range.start().into(),
                    definition.selection_range.end().into(),
                    definition.active.into(),
                ]
            },
        )?;
        insert_reference.write(
            encode_file_id(*id),
            &shard.references,
            |symbol| symbol.kind.len() + symbol.name.len(),
            |ordinal, reference| {
                [
                    i64::try_from(ordinal).unwrap_or(i64::MAX).into(),
                    reference.kind.as_ref().into(),
                    reference.name.as_ref().into(),
                    reference.range.start().into(),
                    reference.range.end().into(),
                ]
            },
        )?;
        for (ordinal, write) in shard.flag_writes.iter().enumerate() {
            insert_flag_write.execute(params![
                encode_file_id(*id),
                i64::try_from(ordinal).unwrap_or(i64::MAX),
                write.kind,
                write.name,
                i64::from(write.range.start()),
                i64::from(write.range.end())
            ])?;
        }
        if !shard.definition_attributes.is_empty() || !shard.dynamic_definitions.is_empty() {
            owners.reset(&shard.definitions);
        }
        for (ordinal, attributes) in shard.definition_attributes.iter().enumerate() {
            if owners
                .owner(
                    &shard.definitions,
                    attributes.definition_range,
                    &attributes.kind,
                    &attributes.name,
                )
                .is_none()
            {
                return Err(IndexCacheError::InvalidData(format!(
                    "attribute summary {} `{}` has no matching definition",
                    attributes.kind, attributes.name
                )));
            }
            if attributes.attribute_keys.iter().any(|key| key.is_empty()) {
                return Err(IndexCacheError::InvalidData(format!(
                    "attribute summary {} `{}` retains an empty key",
                    attributes.kind, attributes.name
                )));
            }
            // Serialize through `&str` so the payload does not depend on
            // serde's opt-in `rc` feature reaching this crate by feature
            // unification.
            let keys: Vec<&str> = attributes
                .attribute_keys
                .iter()
                .map(|key| key.as_ref())
                .collect();
            let keys_payload = serde_json::to_string(&keys).map_err(|_| {
                IndexCacheError::InvalidData("attribute keys are not encodable".into())
            })?;
            let subtypes: Vec<&str> = attributes
                .subtypes
                .iter()
                .map(|subtype| subtype.as_ref())
                .collect();
            if subtypes.iter().enumerate().any(|(index, subtype)| {
                subtype.is_empty()
                    || subtypes[..index]
                        .iter()
                        .any(|candidate| candidate.eq_ignore_ascii_case(subtype))
            }) {
                return Err(IndexCacheError::InvalidData(format!(
                    "attribute summary {} `{}` contains an empty or duplicate subtype",
                    attributes.kind, attributes.name
                )));
            }
            let subtypes_payload = serde_json::to_string(&subtypes).map_err(|_| {
                IndexCacheError::InvalidData("attribute subtypes are not encodable".into())
            })?;
            insert_definition_attributes.execute(params![
                encode_file_id(*id),
                i64::try_from(ordinal).unwrap_or(i64::MAX),
                attributes.kind,
                attributes.name,
                i64::from(attributes.definition_range.start()),
                i64::from(attributes.definition_range.end()),
                keys_payload,
                subtypes_payload,
                attributes
                    .capture
                    .as_deref()
                    .map(serde_json::to_string)
                    .transpose()
                    .map_err(|_| {
                        IndexCacheError::InvalidData("scope capture is not encodable".into())
                    })?,
            ])?;
        }
        for (dynamic_ordinal, summary) in shard.dynamic_definitions.iter().enumerate() {
            owners.validate(
                &shard.definitions,
                summary.definition_range,
                &summary.kind,
                &summary.name,
                "dynamic definition",
            )?;
            let template_payload = summary
                .template
                .as_ref()
                .map(|template| {
                    if !template.kind.eq_ignore_ascii_case(&summary.kind)
                        || !template.name.eq_ignore_ascii_case(&summary.name)
                        || template.definition_range != summary.definition_range
                    {
                        return Err(IndexCacheError::InvalidData(format!(
                            "dynamic template identity does not match {} `{}`",
                            summary.kind, summary.name
                        )));
                    }
                    templates::encode(template)
                })
                .transpose()?;
            insert_dynamic.execute(params![
                encode_file_id(*id),
                i64::try_from(dynamic_ordinal).unwrap_or(i64::MAX),
                summary.kind,
                summary.name,
                i64::from(summary.definition_range.start()),
                i64::from(summary.definition_range.end()),
                template_payload,
            ])?;
            for (ordinal, parameter) in summary.parameters.iter().enumerate() {
                if parameter.name.is_empty()
                    || summary.parameters[..ordinal]
                        .iter()
                        .any(|candidate| candidate.name.eq_ignore_ascii_case(&parameter.name))
                {
                    return Err(IndexCacheError::InvalidData(format!(
                        "dynamic parameter name in {} `{}` is empty or duplicated",
                        summary.kind, summary.name
                    )));
                }
                insert_dynamic_parameter.execute(params![
                    encode_file_id(*id),
                    i64::try_from(dynamic_ordinal).unwrap_or(i64::MAX),
                    i64::try_from(ordinal).unwrap_or(i64::MAX),
                    parameter.name,
                    i64::from(parameter.required),
                ])?;
            }
        }
        if let Some(progress) = progress {
            progress(files_written, cache.source_files.len());
        }
    }
    drop(insert_source_file);
    drop(insert_definition);
    drop(insert_reference);
    drop(insert_dynamic);
    drop(insert_dynamic_parameter);
    drop(insert_flag_write);
    drop(insert_definition_attributes);
    let mut insert_position = transaction
        .prepare("INSERT INTO navigation_positions(file_id, payload) VALUES (?1, ?2)")?;
    for (file_id, entries) in cache.index.position_ranges().file_groups() {
        if !cache.source_files.contains_key(&file_id) {
            return Err(IndexCacheError::InvalidData(format!(
                "navigation position references unknown file {}",
                file_id.get()
            )));
        }
        insert_position.execute(params![
            encode_file_id(file_id),
            positions::encode(entries)?
        ])?;
    }
    drop(insert_position);
    let mut insert_preview = transaction.prepare(
        "INSERT INTO localisation_previews(file_id, range_start, range_end, language, value)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    let mut ranges = super::ranges::RangeCursor::default();
    for (file_id, previews) in cache.localisation_previews.file_groups() {
        let Some(file) = cache.source_files.get(&file_id) else {
            return Err(IndexCacheError::InvalidData(format!(
                "localisation preview references unknown file {}",
                file_id.get()
            )));
        };
        let Some(shard) = cache.index.shard(file_id) else {
            return Err(IndexCacheError::InvalidData(format!(
                "localisation preview file {} has no index shard",
                file.logical_path.as_str()
            )));
        };
        ranges.localisation(shard);
        let encoded = encode_file_id(file_id);
        for (range, preview) in previews {
            if !ranges.contains_sorted(*range) {
                return Err(IndexCacheError::InvalidData(
                    "localisation preview range is not a localisation definition".to_owned(),
                ));
            }
            insert_preview.execute(params![
                encoded,
                i64::from(range.start()),
                i64::from(range.end()),
                preview.language,
                preview.value,
            ])?;
        }
    }
    drop(insert_preview);
    // Installed caches are read-only. Build the lookup after bulk insertion
    // so a first find-references request can use the index immediately.
    transaction.execute_batch(
        "CREATE INDEX idx_symbol_references_kind_name
         ON symbol_references(kind COLLATE NOCASE, name COLLATE NOCASE);",
    )?;
    Ok(())
}
