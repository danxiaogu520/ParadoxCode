//! Restore symbol locations, references and flag writes from the cache.

use super::{IndexCacheError, blob_column, decode_file_id, decode_range, positions, text_column};
use crate::SourceFileId;
use index::{Definition, FileIndexShard, FlagWrite, PositionMap, Reference};
use rusqlite::Connection;
use std::collections::BTreeMap;
use std::sync::Arc;
use text::{PositionRange, TextRange};

struct SymbolRow {
    kind: Arc<str>,
    name: Arc<str>,
    range: TextRange,
}

/// All three tables start with the same columns and are ordered by file and
/// ordinal. Keep one writable shard per contiguous run. The cursor only holds
/// the current row, even for a strict load of all non-dynamic references.
fn read_symbols(
    mut rows: rusqlite::Rows<'_>,
    shards: &mut BTreeMap<SourceFileId, Arc<FileIndexShard>>,
    unknown_file: &str,
    check_text: bool,
    mut push: impl FnMut(
        &mut FileIndexShard,
        SymbolRow,
        &rusqlite::Row<'_>,
    ) -> Result<(), IndexCacheError>,
) -> Result<usize, IndexCacheError> {
    let Some(mut row) = rows.next()? else {
        return Ok(0);
    };
    let mut file_id = decode_file_id(blob_column(row, 0)?)?;
    let mut previous_kind: Option<Arc<str>> = None;
    let mut count = 0usize;
    loop {
        let shard = shards.get_mut(&file_id).ok_or_else(|| {
            IndexCacheError::InvalidData(format!("{unknown_file} {}", file_id.get()))
        })?;
        let shard = Arc::make_mut(shard);
        loop {
            let spelling = text_column(row, 1)?;
            let name = text_column(row, 2)?;
            if check_text {
                super::check_text_limit(spelling)?;
                super::check_text_limit(name)?;
            }
            let kind = match &previous_kind {
                Some(kind) if kind.as_ref() == spelling => kind.clone(),
                _ => {
                    let kind = vfs::intern_shard_string(spelling);
                    previous_kind = Some(kind.clone());
                    kind
                }
            };
            let symbol = SymbolRow {
                kind,
                name: vfs::intern_shard_string(name),
                range: decode_range(row.get(3)?, row.get(4)?)?,
            };
            push(shard, symbol, row)?;
            count += 1;
            let Some(next) = rows.next()? else {
                return Ok(count);
            };
            row = next;
            let next_id = decode_file_id(blob_column(row, 0)?)?;
            if next_id != file_id {
                file_id = next_id;
                break;
            }
        }
    }
}

pub(super) fn load_definitions(
    connection: &Connection,
    shards: &mut BTreeMap<SourceFileId, Arc<FileIndexShard>>,
) -> Result<usize, IndexCacheError> {
    let mut statement = connection.prepare(
        "SELECT file_id, kind, name, range_start, range_end, selection_start, selection_end, active
         FROM definitions ORDER BY file_id, ordinal",
    )?;
    read_symbols(
        statement.query([])?,
        shards,
        "definition references unknown file",
        true,
        |shard, symbol, row| {
            let selection_range = decode_range(row.get(5)?, row.get(6)?)?;
            let active = match row.get::<_, i64>(7)? {
                0 => false,
                1 => true,
                _ => {
                    return Err(IndexCacheError::InvalidData(
                        "definition active flag is not boolean".to_owned(),
                    ));
                }
            };
            shard.definitions.push(Definition {
                kind: symbol.kind,
                name: symbol.name,
                file_id: shard.file_id,
                range: symbol.range,
                selection_range,
                active,
            });
            Ok(())
        },
    )
}

/// The reference index orders a small number of kinds before hundreds of
/// thousands of names. Seek past each group instead of visiting every row
/// to discover the kinds. Only this discovery step uses the secondary index.
fn indexed_dynamic_kinds(
    connection: &Connection,
    rules: &rules::RuleSet,
) -> Result<Option<Vec<String>>, IndexCacheError> {
    use rusqlite::OptionalExtension;
    let indexed: bool = connection.query_row(
        "SELECT EXISTS (
            SELECT 1 FROM pragma_index_list('symbol_references') i
            JOIN pragma_index_xinfo(i.name) x
            WHERE i.name = 'idx_symbol_references_kind_name' AND i.partial = 0
              AND x.seqno = 0 AND x.name = 'kind' AND x.coll = 'NOCASE'
        )",
        [],
        |row| row.get(0),
    )?;
    if !indexed {
        return Ok(None);
    }
    let mut next = connection.prepare(
        "SELECT kind FROM symbol_references INDEXED BY idx_symbol_references_kind_name
         WHERE kind COLLATE NOCASE > ?1 ORDER BY kind COLLATE NOCASE LIMIT 1",
    )?;
    let mut current = connection
        .query_row(
            "SELECT kind FROM symbol_references INDEXED BY idx_symbol_references_kind_name
         ORDER BY kind COLLATE NOCASE LIMIT 1",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    let mut kinds = Vec::new();
    // Bound the number of separate seeks for unusual/high-cardinality
    // databases. NOCASE can collapse different suffixes after an embedded
    // NUL, so leave those to the original exact-spelling check.
    for _ in 0..1024 {
        let Some(kind) = current else {
            return Ok(Some(kinds));
        };
        if kind.contains('\0') {
            return Ok(None);
        }
        current = next.query_row([&kind], |row| row.get(0)).optional()?;
        if rules.dynamic_definition_context(&kind).is_some() {
            kinds.push(kind);
        }
    }
    Ok(None)
}

fn dynamic_reference_filter(
    connection: &Connection,
    rules: &rules::RuleSet,
) -> Result<(&'static str, Vec<String>), IndexCacheError> {
    if let Some(kinds) = indexed_dynamic_kinds(connection, rules)? {
        // Read in file/ordinal order. Unary + keeps SQLite from sorting
        // thousands of random table lookups through the kind/name index.
        return Ok(("+kind COLLATE NOCASE", kinds));
    }
    let mut kinds = Vec::new();
    for kind in connection
        .prepare("SELECT DISTINCT kind FROM symbol_references")?
        .query_map([], |row| row.get::<_, String>(0))?
    {
        let kind = kind?;
        if rules.dynamic_definition_context(&kind).is_some() {
            kinds.push(kind);
        }
    }
    Ok(("kind", kinds))
}

pub(super) fn load_references(
    connection: &Connection,
    shards: &mut BTreeMap<SourceFileId, Arc<FileIndexShard>>,
    rules: Option<&rules::RuleSet>,
) -> Result<usize, IndexCacheError> {
    // With rules available, only dynamic-definition-kind references are
    // loaded: the dynamic call graph consumes exactly those, and every other
    // kind is served lazily from the cache file by `ReferenceIndexStore`.
    // Without rules (build-tool verification) everything loads as before.
    let (filter, kinds) = if let Some(rules) = rules {
        let (column, kinds) = dynamic_reference_filter(connection, rules)?;
        if kinds.is_empty() {
            return Ok(0);
        }
        let placeholders = kinds.iter().map(|_| "?").collect::<Vec<_>>().join(", ");
        (format!(" WHERE {column} IN ({placeholders})"), kinds)
    } else {
        (String::new(), Vec::new())
    };
    let mut statement = connection.prepare(&format!(
        "SELECT file_id, kind, name, range_start, range_end
         FROM symbol_references{filter} ORDER BY file_id, ordinal"
    ))?;
    let rows = statement.query(rusqlite::params_from_iter(&kinds))?;
    read_symbols(
        rows,
        shards,
        "reference targets unknown file",
        rules.is_none(),
        |shard, symbol, _| {
            shard.references.push(Reference {
                kind: symbol.kind,
                name: symbol.name,
                range: symbol.range,
            });
            Ok(())
        },
    )
}

pub(super) fn load_flag_writes(
    connection: &Connection,
    shards: &mut BTreeMap<SourceFileId, Arc<FileIndexShard>>,
) -> Result<usize, IndexCacheError> {
    let mut statement = connection.prepare(
        "SELECT file_id, kind, name, range_start, range_end
         FROM flag_writes ORDER BY file_id, ordinal",
    )?;
    read_symbols(
        statement.query([])?,
        shards,
        "flag write targets unknown file",
        false,
        |shard, symbol, _| {
            shard.flag_writes.push(FlagWrite {
                kind: symbol.kind,
                name: symbol.name,
                range: symbol.range,
            });
            Ok(())
        },
    )
}

pub(super) fn load_navigation_positions(
    connection: &Connection,
) -> Result<PositionMap, IndexCacheError> {
    let mut statement =
        connection.prepare("SELECT file_id, payload FROM navigation_positions ORDER BY file_id")?;
    let mut rows = statement.query([])?;
    let mut grouped = BTreeMap::<SourceFileId, Vec<(TextRange, PositionRange)>>::new();
    while let Some(row) = rows.next()? {
        let file_id = decode_file_id(blob_column(row, 0)?)?;
        let decoded = positions::decode(blob_column(row, 1)?)?;
        match grouped.entry(file_id) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(decoded);
            }
            std::collections::btree_map::Entry::Occupied(mut entry) => {
                entry.get_mut().extend(decoded);
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_seeks_match_exact_filtering_and_keep_file_order() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE symbol_references(
                file_id BLOB, ordinal INTEGER, kind TEXT, name TEXT, range_start INTEGER, range_end INTEGER,
                PRIMARY KEY(file_id,ordinal)) WITHOUT ROWID;
             INSERT INTO symbol_references VALUES
                (X'0000000000000007', 1, 'Scripted_Effect', 'z', 0, 1),
                (X'0000000000000007', 2, 'localisation', 'unused', 2, 8),
                (X'0000000000000007', 3, 'scripted_trigger', 'x', 9, 10),
                (X'0000000000000007', 4, 'scripted_effect', 'a', 11, 12);"
        ).unwrap();
        let ir = game::eu4::first_party_ir().unwrap();
        let rules = rules::RuleSet::from_ir_catalog(&ir);
        let selected = || {
            let id = SourceFileId::new(7);
            let mut shards = BTreeMap::from([(
                id,
                Arc::new(FileIndexShard {
                    file_id: id,
                    definitions: Vec::new(),
                    references: Vec::new(),
                    dynamic_definitions: Vec::new(),
                    definition_attributes: Vec::new(),
                    scope_dispatches: None,
                    flag_writes: Vec::new(),
                    syntax_error_count: 0,
                    reference_coverage_known: true,
                }),
            )]);
            assert_eq!(load_references(&db, &mut shards, Some(&rules)).unwrap(), 3);
            shards[&id].references.clone()
        };
        let indexed = || indexed_dynamic_kinds(&db, &rules).unwrap();
        let expected = selected();
        assert!(indexed().is_none());
        assert_eq!(
            expected.iter().map(|r| r.name.as_ref()).collect::<Vec<_>>(),
            ["z", "x", "a"]
        );
        db.execute_batch(
            "CREATE INDEX idx_symbol_references_kind_name ON symbol_references(kind,name);",
        )
        .unwrap();
        assert!(indexed().is_none());
        db.execute_batch(
            "DROP INDEX idx_symbol_references_kind_name;
             CREATE INDEX idx_symbol_references_kind_name ON symbol_references(kind COLLATE NOCASE,name COLLATE NOCASE);"
        ).unwrap();
        assert_eq!(indexed().unwrap().len(), 2);
        assert_eq!(selected(), expected);
        db.execute(
            "UPDATE symbol_references SET kind = ?1 WHERE ordinal = 2",
            ["other\0kind"],
        )
        .unwrap();
        assert!(indexed().is_none());
        assert_eq!(selected(), expected);
        db.execute(
            "UPDATE symbol_references SET kind = CAST(X'FF' AS TEXT) WHERE ordinal = 2",
            [],
        )
        .unwrap();
        assert!(indexed_dynamic_kinds(&db, &rules).is_err());
        db.execute("DELETE FROM symbol_references", []).unwrap();
        assert_eq!(indexed(), Some(Vec::new()));
        db.execute_batch(
            "WITH RECURSIVE series(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM series WHERE n<1025)
             INSERT INTO symbol_references SELECT X'0000000000000007',n,'unknown_'||n,'x',0,1 FROM series;"
        ).unwrap();
        assert!(indexed().is_none());
        assert!(dynamic_reference_filter(&db, &rules).unwrap().1.is_empty());
    }
}
