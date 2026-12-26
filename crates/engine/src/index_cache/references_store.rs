//! Lazy symbol-reference store over an installed index cache file.
//!
//! Cache installs materialize only dynamic-definition-kind references (the
//! dynamic call graph needs those eagerly). Every other kind — path maps,
//! localisation keys, province ids and the like, ~three quarters of the
//! reference rows on EU4 vanilla — is served on demand from the SQLite file
//! with a small bounded memo, keeping the resident set bounded while
//! find-references/rename answers stay identical.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::{Reference, SourceFileId};

impl std::fmt::Debug for ReferenceIndexStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReferenceIndexStore")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

/// Maximum memoized `(kind, name)` lookups; exceeding it drops the memo
/// wholesale — reference queries are interactive, so a rare rebuild beats an
/// LRU's bookkeeping.
const MEMO_CAP: usize = 4096;

/// Memo value: all references for one `(kind, name)` pair, with file ids.
type MemoEntry = Arc<Vec<(SourceFileId, Reference)>>;
type MemoKey = (Box<str>, Box<str>);

pub struct ReferenceIndexStore {
    path: PathBuf,
    memo: Mutex<HashMap<MemoKey, MemoEntry>>,
    attached_stamp: Option<(u64, std::time::SystemTime)>,
}

impl ReferenceIndexStore {
    /// Attaches a store to a cache file, creating the `(kind, name)` index
    /// once if the cache predates it. Errors are deferred to queries so a
    /// read-only cache location never blocks installation.
    #[must_use]
    pub fn new(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
            memo: Mutex::new(HashMap::new()),
            attached_stamp: cache_stamp(path),
        }
    }

    pub(crate) fn availability_issue(&self) -> Option<String> {
        let stamp = cache_stamp(&self.path);
        if stamp.is_none() {
            return Some(format!(
                "{}: reference cache is unavailable; restore or reload the index",
                self.path.display()
            ));
        }
        if stamp != self.attached_stamp {
            return Some(format!(
                "{}: reference cache changed after loading; reload the index",
                self.path.display()
            ));
        }
        let readable = rusqlite::Connection::open_with_flags(
            &self.path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .and_then(|connection| {
            connection
                .prepare("SELECT file_id FROM symbol_references LIMIT 0")
                .map(|_| ())
        });
        readable.err().map(|error| {
            format!(
                "{}: reference cache cannot be read: {error}",
                self.path.display()
            )
        })
    }

    // A hover reads only the requested definition and its translations. Avoid
    // mixing an old semantic snapshot with a replaced or removed cache.
    fn preview_connection(&self) -> Option<rusqlite::Connection> {
        if cache_stamp(&self.path)? != self.attached_stamp? {
            return None;
        }
        rusqlite::Connection::open_with_flags(
            &self.path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .ok()
    }

    pub(crate) fn localisation_references(
        &self,
        file: SourceFileId,
        range: text::TextRange,
        limit: usize,
    ) -> Option<Vec<(String, text::TextRange)>> {
        let connection = self.preview_connection()?;
        let mut statement = connection
            .prepare(
                "SELECT name, range_start, range_end FROM symbol_references
             WHERE file_id = ? AND kind = 'localisation'
               AND range_start >= ? AND range_end <= ?
             ORDER BY range_start, range_end LIMIT ?",
            )
            .ok()?;
        let rows = statement
            .query_map(
                rusqlite::params![
                    super::codec::encode_file_id(file),
                    range.start(),
                    range.end(),
                    i64::try_from(limit).ok()?
                ],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .ok()?;
        rows.map(|row| {
            let (name, start, end) = row.ok()?;
            Some((name, super::codec::decode_range(start, end).ok()?))
        })
        .collect()
    }

    pub(crate) fn localisation_preview(
        &self,
        file: SourceFileId,
        range: text::TextRange,
    ) -> Option<vfs::LocalisationPreview> {
        self.preview_connection()?
            .query_row(
                "SELECT language, value FROM localisation_previews
             WHERE file_id = ? AND range_start = ? AND range_end = ?",
                rusqlite::params![
                    super::codec::encode_file_id(file),
                    range.start(),
                    range.end()
                ],
                |row| {
                    Ok(vfs::LocalisationPreview {
                        language: row.get(0)?,
                        value: row.get(1)?,
                    })
                },
            )
            .ok()
    }

    /// All references for one `(kind, name)` pair, case-insensitive, each
    /// paired with its referencing file id (the row carries it; materialized
    /// references derive it from the owning shard instead).
    pub fn references_for(&self, kind: &str, name: &str) -> Arc<Vec<(SourceFileId, Reference)>> {
        let key = (
            kind.to_ascii_lowercase().into_boxed_str(),
            name.to_ascii_lowercase().into_boxed_str(),
        );
        if let Some(hit) = self.memo.lock().expect("reference store lock").get(&key) {
            return Arc::clone(hit);
        }
        let loaded = Arc::new(self.query(&key.0, &key.1));
        let mut memo = self.memo.lock().expect("reference store lock");
        if memo.len() >= MEMO_CAP {
            memo.clear();
        }
        memo.insert(key, Arc::clone(&loaded));
        loaded
    }

    fn query(&self, kind: &str, name: &str) -> Vec<(SourceFileId, Reference)> {
        let Ok(connection) = rusqlite::Connection::open_with_flags(
            &self.path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        ) else {
            return Vec::new();
        };
        // Best-effort index backfill for caches written before it existed;
        // failures simply fall back to a full scan inside SQLite.
        let _ = connection.execute(
            "CREATE INDEX IF NOT EXISTS idx_symbol_references_kind_name
             ON symbol_references(kind COLLATE NOCASE, name COLLATE NOCASE)",
            [],
        );
        let Ok(mut statement) = connection.prepare(
            "SELECT file_id, kind, name, range_start, range_end
             FROM symbol_references
             WHERE kind = ? COLLATE NOCASE AND name = ? COLLATE NOCASE
             ORDER BY file_id, ordinal",
        ) else {
            return Vec::new();
        };
        let Ok(rows) = statement.query_map([kind, name], |row| {
            Ok((
                row.get::<_, Vec<u8>>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
            ))
        }) else {
            return Vec::new();
        };
        let mut references = Vec::new();
        for row in rows.flatten() {
            let (file_id, ref_kind, ref_name, start, end) = row;
            // Undecodable rows are skipped rather than failing the query;
            // the cache reader enforces strict validation at install time.
            let Ok(file) = super::codec::decode_file_id(&file_id) else {
                continue;
            };
            let Ok(range) = super::codec::decode_range(start, end) else {
                continue;
            };
            references.push((
                file,
                Reference {
                    kind: vfs::intern_shard_string(&ref_kind),
                    name: vfs::intern_shard_string(&ref_name),
                    range,
                },
            ));
        }
        references
    }
}

fn cache_stamp(path: &Path) -> Option<(u64, std::time::SystemTime)> {
    let metadata = std::fs::metadata(path).ok()?;
    Some((metadata.len(), metadata.modified().ok()?))
}
