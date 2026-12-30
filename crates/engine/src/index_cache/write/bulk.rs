//! Bounded inserts into the file-ordered symbol tables.

use rusqlite::types::ToSqlOutput;
use rusqlite::{Connection, Statement, params_from_iter};

// Even the wider definition table uses only 1 + 96 * 8 parameter slots.
// Keep bound text at most 384 KiB per batch, including on unusual inputs.
const ROWS: usize = 96;
const MAX_ROW_TEXT: usize = 4096;

pub(super) struct FileInsert<'db, const FIELDS: usize> {
    single: Statement<'db>,
    batch: Option<Statement<'db>>,
}

impl<'db, const FIELDS: usize> FileInsert<'db, FIELDS> {
    pub(super) fn prepare(
        connection: &'db Connection,
        sql: &str,
        bulk: bool,
    ) -> rusqlite::Result<Self> {
        // Parameter 1 is the file id shared by every row. SQLite allocates
        // each unnamed parameter after the highest index seen so far.
        let row = format!("(?1{})", ", ?".repeat(FIELDS));
        let single = connection.prepare(&format!("{sql} VALUES {row}"))?;
        let batch = if bulk {
            let rows = std::iter::repeat_n(row.as_str(), ROWS)
                .collect::<Vec<_>>()
                .join(", ");
            Some(connection.prepare(&format!("{sql} VALUES {rows}"))?)
        } else {
            None
        };
        Ok(Self { single, batch })
    }

    pub(super) fn write<'a, T>(
        &mut self,
        file: [u8; 8],
        values: &'a [T],
        text_bytes: impl Fn(&T) -> usize,
        fields: impl Fn(usize, &'a T) -> [ToSqlOutput<'a>; FIELDS],
    ) -> rusqlite::Result<()> {
        for (group, chunk) in values.chunks(ROWS).enumerate() {
            let batch = self.batch.as_mut().filter(|_| {
                chunk.len() == ROWS && chunk.iter().all(|value| text_bytes(value) <= MAX_ROW_TEXT)
            });
            let (statement, width) = match batch {
                Some(statement) => (statement, ROWS),
                None => (&mut self.single, 1),
            };
            for (part, rows) in chunk.chunks(width).enumerate() {
                let start = group * ROWS + part * width;
                let columns = rows
                    .iter()
                    .enumerate()
                    .flat_map(|(i, value)| fields(start + i, value));
                let id = std::iter::once(ToSqlOutput::from(file.as_slice()));
                statement.execute(params_from_iter(id.chain(columns)))?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_id_and_ordinals_survive_batch_boundaries_large_values_and_tails() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE entries (file BLOB, ordinal INTEGER, value TEXT, PRIMARY KEY(file, ordinal)) WITHOUT ROWID;"
        ).unwrap();
        let mut insert =
            FileInsert::<2>::prepare(&db, "INSERT INTO entries(file, ordinal, value)", true)
                .unwrap();
        for (file, count) in [0, 1, ROWS - 1, ROWS, ROWS + 1, ROWS * 3 + 7]
            .into_iter()
            .enumerate()
        {
            let id = (file as u64).to_be_bytes();
            let values = (0..count)
                .map(|i| {
                    if i == ROWS + 2 {
                        "中".repeat(MAX_ROW_TEXT)
                    } else {
                        format!("{file} key {i}")
                    }
                })
                .collect::<Vec<_>>();
            insert
                .write(id, &values, String::len, |ordinal, value| {
                    [(ordinal as i64).into(), value.as_str().into()]
                })
                .unwrap();
            let mut statement = db
                .prepare("SELECT ordinal, value FROM entries WHERE file = ?1 ORDER BY ordinal")
                .unwrap();
            let actual = statement
                .query_map([id], |row| {
                    Ok((row.get::<_, u32>(0)? as usize, row.get::<_, String>(1)?))
                })
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap();
            assert_eq!(actual, values.into_iter().enumerate().collect::<Vec<_>>());
        }
    }
}
