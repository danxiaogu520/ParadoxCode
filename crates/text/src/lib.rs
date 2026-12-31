//! Editor-neutral text primitives.
//!
//! This crate deliberately has no dependency on an editor protocol or EU4 semantic rules. It is
//! the lowest layer in the `ParadoxCode` dependency graph.

mod absolute;
mod language;

pub use language::UiLanguage;

pub use absolute::AbsPath;

use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

/// Number of equal leading bytes, possibly ending inside a UTF-8 scalar.
/// Compare full chunks first so scanning a large unchanged prefix does
/// not need a branch for each byte.
#[must_use]
pub fn common_prefix_bytes(a: &str, b: &str) -> usize {
    const CHUNK: usize = 64;
    let a = a.as_bytes();
    let b = b.as_bytes();
    let matched = a
        .as_chunks::<CHUNK>()
        .0
        .iter()
        .zip(b.as_chunks::<CHUNK>().0)
        .take_while(|(left, right)| left == right)
        .count()
        * CHUNK;
    matched
        + a[matched..]
            .iter()
            .zip(&b[matched..])
            .take_while(|(left, right)| left == right)
            .count()
}

/// A UTF-8 byte offset into a source document.
pub type TextSize = u32;

/// A half-open UTF-8 byte range in a source document.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub struct TextRange {
    start: TextSize,
    end: TextSize,
}

impl TextRange {
    /// Creates a range. Returns `None` when the end precedes the start.
    #[must_use]
    pub const fn new(start: TextSize, end: TextSize) -> Option<Self> {
        if end < start {
            None
        } else {
            Some(Self { start, end })
        }
    }

    /// Creates an empty range at an offset.
    #[must_use]
    pub const fn empty(offset: TextSize) -> Self {
        Self {
            start: offset,
            end: offset,
        }
    }

    /// Returns the start offset.
    #[must_use]
    pub const fn start(self) -> TextSize {
        self.start
    }

    /// Returns the end offset.
    #[must_use]
    pub const fn end(self) -> TextSize {
        self.end
    }

    /// Returns the byte length.
    #[must_use]
    pub const fn len(self) -> TextSize {
        self.end - self.start
    }

    /// Returns whether the range is empty.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.start == self.end
    }
}

/// A zero-based editor position. `character` is measured in UTF-16 code units.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Position {
    /// Zero-based line number.
    pub line: u32,
    /// Zero-based UTF-16 character offset within the line.
    pub character: u32,
}

impl Position {
    /// Creates a position.
    #[must_use]
    pub const fn new(line: u32, character: u32) -> Self {
        Self { line, character }
    }
}

/// A half-open editor position range measured in UTF-16 code units.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct PositionRange {
    /// Start position.
    pub start: Position,
    /// End position.
    pub end: Position,
}

impl PositionRange {
    /// Creates a position range.
    #[must_use]
    pub const fn new(start: Position, end: Position) -> Self {
        Self { start, end }
    }
}

/// Converts between UTF-8 byte offsets and UTF-16 editor positions.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LineIndex {
    // Snapshot copies can retain both tables. Only the document that
    // receives an incremental edit needs to detach them.
    data: Arc<LineData>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct LineData {
    line_starts: Vec<TextSize>,
    text_len: TextSize,
    columns: Vec<ColumnCheckpoint>,
}

// Dense generated script can put thousands of references on one line.
// Bound the prefix decoded per position without indexing every character.
const COLUMN_STRIDE: u32 = 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ColumnCheckpoint {
    byte: TextSize,
    utf16: u32,
}

fn utf16_len(text: &str) -> u32 {
    (if text.is_ascii() {
        text.len()
    } else {
        text.encode_utf16().count()
    }) as u32
}

fn index_columns(
    text: &str,
    mut start: TextSize,
    end: TextSize,
    points: &mut Vec<ColumnCheckpoint>,
) {
    let mut utf16 = 0;
    while end - start > COLUMN_STRIDE {
        let mut next = start + COLUMN_STRIDE;
        while !text.is_char_boundary(next as usize) {
            next -= 1;
        }
        utf16 += utf16_len(&text[start as usize..next as usize]);
        points.push(ColumnCheckpoint { byte: next, utf16 });
        start = next;
    }
}

impl LineIndex {
    /// Builds an index for `text`.
    #[must_use]
    pub fn new(text: &str) -> Self {
        let mut line_starts = vec![0];
        let mut columns = Vec::new();
        let mut start = 0;
        for (offset, _) in text.match_indices('\n') {
            if let Ok(next) = TextSize::try_from(offset + 1) {
                if next - start > COLUMN_STRIDE {
                    index_columns(text, start, next, &mut columns);
                }
                line_starts.push(next);
                start = next;
            }
        }
        let text_len = TextSize::try_from(text.len()).unwrap_or(TextSize::MAX);
        index_columns(text, start, text_len, &mut columns);
        Self {
            data: Arc::new(LineData {
                line_starts,
                text_len,
                columns,
            }),
        }
    }

    /// Updates the index for one validated edit. The range refers to the old
    /// document and `text` is the whole document after the edit.
    /// Out-of-bounds or unrepresentable changes leave the index unchanged.
    pub fn apply_edit(&mut self, range: TextRange, text: &str) -> Option<()> {
        let new_len = TextSize::try_from(text.len()).ok()?;
        let unchanged_tail = self.data.text_len.checked_sub(range.end())?;
        let new_end = new_len.checked_sub(unchanged_tail)?;
        let replacement = text.get(range.start() as usize..new_end as usize)?;
        let data = Arc::make_mut(&mut self.data);
        let inserted = new_end - range.start();
        let first = data
            .line_starts
            .partition_point(|&start| start <= range.start());
        let after =
            first + data.line_starts[first..].partition_point(|&start| start <= range.end());
        let affected_start = data.line_starts[first - 1];
        let affected_end = data
            .line_starts
            .get(after)
            .copied()
            .unwrap_or(data.text_len);
        let shifted_end = affected_end - range.len() + inserted;
        let following_lines = data.line_starts.len() - after;
        if inserted != range.len() {
            for start in &mut data.line_starts[after..] {
                *start = *start - range.len() + inserted;
            }
        }
        // Each line start belongs to the newline immediately preceding it.
        data.line_starts.splice(
            first..after,
            replacement
                .match_indices('\n')
                .map(|(offset, _)| range.start() + (offset + 1) as TextSize),
        );
        if !data.columns.is_empty() || shifted_end - affected_start > COLUMN_STRIDE {
            // Only the edited lines may have a different UTF-16 prefix.
            let from = data
                .columns
                .partition_point(|point| point.byte < affected_start);
            let to = data
                .columns
                .partition_point(|point| point.byte < affected_end);
            if inserted != range.len() {
                for point in &mut data.columns[to..] {
                    point.byte = point.byte - range.len() + inserted;
                }
            }
            let mut updated = Vec::new();
            for line in first - 1..data.line_starts.len() - following_lines {
                let start = data.line_starts[line];
                let end = data.line_starts.get(line + 1).copied().unwrap_or(new_len);
                index_columns(text, start, end, &mut updated);
            }
            data.columns.splice(from..to, updated);
        }
        data.text_len = new_len;
        Some(())
    }

    /// Returns the byte offset for an editor position, if it is on a UTF-8 boundary.
    #[must_use]
    pub fn offset(&self, text: &str, position: Position) -> Option<TextSize> {
        let line = usize::try_from(position.line).ok()?;
        let mut start = *self.data.line_starts.get(line)?;
        let end = self
            .data
            .line_starts
            .get(line.saturating_add(1))
            .copied()
            .unwrap_or(self.data.text_len);
        let mut utf16 = 0;
        if end - start > COLUMN_STRIDE {
            let before = self.data.columns.partition_point(|point| {
                point.byte < start || (point.byte < end && point.utf16 <= position.character)
            });
            if let Some(point) = self.data.columns[..before]
                .last()
                .filter(|point| point.byte >= start)
            {
                start = point.byte;
                utf16 = point.utf16;
            }
        }
        let start = start as usize;
        let end = end as usize;
        let line = text.get(start..end)?;
        let column = usize::try_from(position.character - utf16).ok()?;
        if line.as_bytes().get(..column)?.is_ascii() {
            return TextSize::try_from(start + column).ok();
        }
        for (byte_offset, character) in line.char_indices() {
            if utf16 == position.character {
                return TextSize::try_from(start + byte_offset).ok();
            }
            utf16 = utf16.checked_add(u32::try_from(character.len_utf16()).ok()?)?;
            if utf16 > position.character {
                return None;
            }
        }
        (utf16 == position.character)
            .then_some(start + line.len())
            .and_then(|offset| TextSize::try_from(offset).ok())
    }

    /// Returns the editor position for a UTF-8 byte offset.
    #[must_use]
    pub fn position(&self, text: &str, offset: TextSize) -> Option<Position> {
        if offset > self.data.text_len {
            return None;
        }
        let line = self
            .data
            .line_starts
            .partition_point(|&start| start <= offset)
            .saturating_sub(1);
        let mut start = *self.data.line_starts.get(line)?;
        let mut character = 0;
        if offset - start >= COLUMN_STRIDE {
            let before = self
                .data
                .columns
                .partition_point(|point| point.byte <= offset);
            if let Some(point) = self.data.columns[..before]
                .last()
                .filter(|point| point.byte >= start)
            {
                start = point.byte;
                character = point.utf16;
            }
        }
        character += utf16_len(text.get(start as usize..offset as usize)?);
        Some(Position::new(u32::try_from(line).ok()?, character))
    }

    /// Returns the UTF-16 editor range corresponding to a UTF-8 byte range.
    #[must_use]
    pub fn position_range(&self, text: &str, range: TextRange) -> Option<PositionRange> {
        Some(PositionRange::new(
            self.position(text, range.start())?,
            self.position(text, range.end())?,
        ))
    }

    /// Returns the number of indexed lines.
    #[must_use]
    pub fn line_count(&self) -> usize {
        self.data.line_starts.len()
    }
}

/// A normalized logical path relative to an EU4 workspace root.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct LogicalPath(Arc<str>);

impl LogicalPath {
    /// Parses and validates an EU4 logical path.
    pub fn parse(path: &str) -> Result<Self, LogicalPathError> {
        // Paths read from an index or a directory listing are usually
        // normalized already. Keep a single spelling shared by file metadata,
        // ownership tables and their snapshots.
        if !path.contains(['\\', '\0'])
            && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
        {
            return Ok(Self(Arc::from(path)));
        }
        let mut components = Vec::new();
        for component in path.split(['/', '\\']) {
            match component {
                "" | "." => {}
                ".." => {
                    if components.pop().is_none() {
                        return Err(LogicalPathError::EscapesRoot(path.to_owned()));
                    }
                }
                value => components.push(value),
            }
        }
        if components.iter().any(|component| component.contains('\0')) {
            return Err(LogicalPathError::Nul(path.to_owned()));
        }
        Ok(Self(components.join("/").into()))
    }

    /// Returns the normalized path.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A logical path that cannot be represented safely inside a workspace root.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LogicalPathError {
    /// `..` would escape the logical root.
    EscapesRoot(String),
    /// NUL is not valid in a filesystem path.
    Nul(String),
}

impl fmt::Display for LogicalPathError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EscapesRoot(path) => write!(formatter, "logical path escapes root: {path}"),
            Self::Nul(path) => write!(formatter, "logical path contains NUL: {path}"),
        }
    }
}

impl std::error::Error for LogicalPathError {}

impl fmt::Display for LogicalPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::{LineIndex, LogicalPath, Position, TextRange};

    #[test]
    fn shared_prefix_is_byte_exact_across_chunks_and_multibyte_edits() {
        for size in 0..257 {
            let prefix = "x".repeat(size);
            for (tail, other) in [
                ("", "xyz"),
                ("a", "a"),
                ("中", "串"),
                ("😀", "🚀"),
                ("abcdefgh", "abc"),
            ] {
                let a = format!("{prefix}{tail}");
                let b = format!("{prefix}{other}");
                let expected = a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count();
                assert_eq!(super::common_prefix_bytes(&a, &b), expected);
                assert_eq!(super::common_prefix_bytes(&b, &a), expected);
            }
        }
    }

    #[test]
    fn range_rejects_reversed_bounds() {
        assert!(TextRange::new(4, 3).is_none());
        assert_eq!(TextRange::new(3, 4).map(TextRange::len), Some(1));
    }

    #[test]
    fn line_index_round_trips_utf16_positions() {
        let text = "a\n汉😀z";
        let index = LineIndex::new(text);
        let position = Position::new(1, 3);
        let offset = index.offset(text, position).expect("valid position");
        assert_eq!(index.position(text, offset), Some(position));
    }

    #[test]
    fn line_index_matches_utf16_counts_at_every_character_boundary() {
        let text = "ascii only\r\nabc🙂é中z\n😀\n";
        let index = LineIndex::new(text);
        for offset in 0..=text.len() {
            let position = index.position(text, offset as u32);
            let Some(prefix) = text.get(..offset) else {
                assert!(position.is_none());
                continue;
            };
            let line = prefix.bytes().filter(|b| *b == b'\n').count();
            let column = prefix.rsplit('\n').next().unwrap().encode_utf16().count();
            let expected = Position::new(line as u32, column as u32);
            assert_eq!(position, Some(expected));
            assert_eq!(index.offset(text, expected), Some(offset as u32));
        }
        assert_eq!(index.offset(text, Position::new(1, u32::MAX)), None);
    }

    #[test]
    fn updated_line_starts_match_a_fresh_index_for_every_edit_boundary() {
        for source in ["", "\n", "\r\n\r\n", "abc\n中🙂e\u{301}\r\nlast"] {
            let boundaries = source
                .char_indices()
                .map(|(i, _)| i)
                .chain([source.len()])
                .collect::<Vec<_>>();
            for (i, &start) in boundaries.iter().enumerate() {
                for &end in &boundaries[i..] {
                    for replacement in ["", "\n", "a", "🙂\n终\r\n", "x\ny\nz"] {
                        let mut text = source.to_owned();
                        let mut index = LineIndex::new(source);
                        let range = TextRange::new(start as u32, end as u32).unwrap();
                        text.replace_range(start..end, replacement);
                        index.apply_edit(range, &text).unwrap();
                        assert_eq!(
                            index,
                            LineIndex::new(&text),
                            "{source:?} {range:?} {replacement:?}"
                        );
                    }
                }
            }
        }
        let mut index = LineIndex::new("one");
        assert_eq!(index.apply_edit(TextRange::empty(4), "x"), None);
        assert_eq!(index, LineIndex::new("one"));
    }

    #[test]
    fn snapshot_edits_detach_both_utf16_columns_and_line_starts() {
        let source = format!("head\r\n{}\nend", "中🙂".repeat(650));
        let original = LineIndex::new(&source);
        let mut edited = original.clone();
        assert!(std::sync::Arc::ptr_eq(&original.data, &edited.data));
        assert_eq!(edited.apply_edit(TextRange::empty(u32::MAX), ""), None);
        assert!(std::sync::Arc::ptr_eq(&original.data, &edited.data));
        let start = source.find('🙂').unwrap();
        let mut changed = source.clone();
        changed.insert_str(start, "\nnew\r\n");
        edited
            .apply_edit(TextRange::empty(start as u32), &changed)
            .unwrap();
        assert_eq!(original, LineIndex::new(&source));
        assert_eq!(edited, LineIndex::new(&changed));
        assert_eq!(
            original.position(&source, start as u32),
            Some(Position::new(1, 1))
        );
        assert_eq!(
            edited.position(&changed, start as u32 + 6),
            Some(Position::new(3, 0))
        );
    }

    #[test]
    fn long_line_columns_round_trip_after_edits_and_line_joins() {
        let long = format!("{}🙂{}", "a".repeat(1023), "中🙂e\u{301}".repeat(470));
        let mut text = format!("{long}\r\nmiddle\n{long}\n{long}");
        let mut index = LineIndex::new(&text);
        let check = |index: &LineIndex, text: &str| {
            assert_eq!(index, &LineIndex::new(text));
            let mut expected = Position::new(0, 0);
            for (byte, ch) in text.char_indices() {
                let byte = byte as u32;
                assert_eq!(index.position(text, byte), Some(expected));
                assert_eq!(index.offset(text, expected), Some(byte));
                if ch.len_utf8() > 1 {
                    assert_eq!(index.position(text, byte + 1), None);
                }
                if ch.len_utf16() == 2 {
                    assert_eq!(
                        index.offset(text, Position::new(expected.line, expected.character + 1)),
                        None
                    );
                }
                if ch == '\n' {
                    expected = Position::new(expected.line + 1, 0);
                } else {
                    expected.character += ch.len_utf16() as u32;
                }
            }
            assert_eq!(index.position(text, text.len() as u32), Some(expected));
            assert_eq!(index.offset(text, expected), Some(text.len() as u32));
        };
        check(&index, &text);
        for (find, replacement) in [
            ("\r\nmiddle\n", "🙂"),
            ("🙂中", "\n"),
            ("\n🙂", "\nextra\r\n中"),
            ("aaaa", "🙂"),
            ("\nextra", long.as_str()),
        ] {
            let start = text.find(find).unwrap();
            let end = start + find.len();
            text.replace_range(start..end, replacement);
            index
                .apply_edit(TextRange::new(start as u32, end as u32).unwrap(), &text)
                .unwrap();
            check(&index, &text);
        }
    }

    #[test]
    fn line_index_handles_crlf_emoji_and_combining_characters() {
        let text = "head\r\n汉😀e\u{301}\r\ntail";
        let index = LineIndex::new(text);
        let start_of_second_line = Position::new(1, 0);
        let second_line_offset = index
            .offset(text, start_of_second_line)
            .expect("line start");
        assert_eq!(
            index.position(text, second_line_offset),
            Some(start_of_second_line)
        );

        let after_combining_mark = Position::new(1, 5);
        let offset = index
            .offset(text, after_combining_mark)
            .expect("valid UTF-16 position");
        assert_eq!(index.position(text, offset), Some(after_combining_mark));
        assert!(
            index.offset(text, Position::new(1, 2)).is_none(),
            "must reject half an emoji"
        );
    }

    #[test]
    fn line_index_converts_ranges_to_utf16_positions() {
        let text = "head\r\n汉😀e\u{301}\r\ntail";
        let index = LineIndex::new(text);
        let start = u32::try_from(text.find("😀").expect("emoji")).expect("offset");
        let range = TextRange::new(start, start + 4).expect("emoji range");
        assert_eq!(
            index.position_range(text, range),
            Some(super::PositionRange::new(
                Position::new(1, 1),
                Position::new(1, 3),
            ))
        );
    }

    #[test]
    fn logical_path_normalizes_separators() {
        assert_eq!(
            LogicalPath::parse("\\common\\events\\x.txt")
                .expect("normalized path")
                .as_str(),
            "common/events/x.txt"
        );
    }

    #[test]
    fn normalized_and_folded_logical_paths_preserve_spelling_and_order() {
        let key = LogicalPath::parse("common/地图/À.txt").unwrap();
        let equivalent = LogicalPath::parse(r"/common\./地图//a/../À.txt/").unwrap();
        assert_eq!(key, equivalent);
        assert!(std::sync::Arc::ptr_eq(&key.0, &key.clone().0));
        assert!(key < LogicalPath::parse("common/地图/🙂.txt").unwrap());
        assert_eq!(LogicalPath::parse("").unwrap().as_str(), "");
        assert_eq!(LogicalPath::parse("a/..").unwrap().as_str(), "");
        assert!(LogicalPath::parse("a/\0.txt").is_err());
        assert_eq!(LogicalPath::parse("a/\0/../b").unwrap().as_str(), "a/b");
    }

    #[test]
    fn logical_path_rejects_escape_and_normalizes_dots() {
        assert_eq!(
            LogicalPath::parse("common/./events/../events/x.txt")
                .unwrap()
                .as_str(),
            "common/events/x.txt"
        );
        assert!(LogicalPath::parse("../../x.txt").is_err());
    }
}
