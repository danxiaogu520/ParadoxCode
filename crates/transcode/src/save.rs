//! Preserve original spellings and per-entry exceptions when saving a localisation view.

use crate::escape::encode_text_into;
use crate::{EncodeError, EscapeSet, FileConversionError, read_localisation_view};

/// An existing exception belongs to one localisation entry. Match a damaged
/// marker together with its potential payload, never just the control byte.
fn exceptions(text: &str) -> impl Iterator<Item = (usize, &str, &str)> {
    let mut base = 0;
    text.split_inclusive('\n').flat_map(move |line| {
        let start = base;
        base += line.len();
        let line = line.trim_end_matches(['\r', '\n']);
        let entry = line.trim_start_matches('\u{feff}').trim_start();
        let key = if entry.starts_with('#') {
            "#"
        } else {
            entry.split_once(':').map_or("", |(name, _)| name)
        };
        line.char_indices().filter_map(move |(i, ch)| {
            let width = if matches!(ch, '\x10'..='\x13') {
                line[i..]
                    .char_indices()
                    .nth(3)
                    .map_or(line.len() - i, |(n, _)| n)
            } else if crate::unencodable_kind(u32::from(ch)).is_some() {
                ch.len_utf8()
            } else {
                return None;
            };
            Some((start + i, key, &line[i..i + width]))
        })
    })
}

/// A match must consume a complete line, including its line ending.
/// An empty slice represents an insertion or deletion.
fn contains_line(text: &str, line: &str) -> bool {
    if line.is_empty() {
        return false;
    }
    if !line.ends_with('\n') {
        return text.rsplit('\n').next() == Some(line);
    }
    text.match_indices(line)
        .any(|(index, _)| index == 0 || text.as_bytes()[index - 1] == b'\n')
}

/// Re-encode a few changed lines without building the full
/// original-line map. Common prefix lines have already used their matching
/// occurrences in order. Only take this path when no changed line could
/// claim bytes from an unchanged line or vice versa.
fn save_local_edit(original: &[u8], old: &str, edited: &str) -> Option<Vec<u8>> {
    let mut raw_start = 0;
    let mut start = 0;
    let lines = old.split_inclusive('\n').zip(edited.split_inclusive('\n'));
    for ((before, after), raw) in lines.zip(original.split_inclusive(|&byte| byte == b'\n')) {
        if before != after {
            break;
        }
        raw_start += raw.len();
        start += before.len();
    }
    let old = &old[start..];
    let edited = &edited[start..];
    let same_end: usize = old
        .split_inclusive('\n')
        .rev()
        .zip(edited.split_inclusive('\n').rev())
        .take_while(|(before, after)| before == after)
        .map(|(line, _)| line.len())
        .sum();
    let before = &old[..old.len() - same_end];
    let after = &edited[..edited.len() - same_end];

    // Zip the changed window by line. Insertions/deletions on either side
    // are represented by empty slices. LF is never consumed by an escape,
    // even during recovery, so the raw line locations stay in sync.
    const MAX_EDITS: usize = 4;
    let mut pending = Vec::new();
    let mut raw_lines = original[raw_start..].split_inclusive(|&byte| byte == b'\n');
    let mut old_lines = before.split_inclusive('\n');
    let mut new_lines = after.split_inclusive('\n');
    loop {
        let left = old_lines.next().unwrap_or_default();
        let right = new_lines.next().unwrap_or_default();
        if left.is_empty() && right.is_empty() {
            break;
        }
        let len = if left.is_empty() {
            0
        } else {
            raw_lines.next()?.len()
        };
        if left != right {
            if pending.len() == MAX_EDITS {
                return None;
            }
            pending.push((raw_start..raw_start + len, left, right));
        }
        raw_start += len;
    }

    if pending.iter().any(|(_, left, right)| {
        contains_line(edited, left)
            || contains_line(old, right)
            || exceptions(right).next().is_some()
    }) {
        return None;
    }
    let mut out = Vec::with_capacity(original.len());
    let mut cursor = 0;
    for (range, _, line) in pending {
        let encoded = crate::encode_text(line, EscapeSet::Paratranz).ok()?;
        if read_localisation_view(encoded.as_bytes()).ok()? != line.as_bytes() {
            return None;
        }
        out.extend_from_slice(&original[cursor..range.start]);
        out.extend_from_slice(encoded.as_bytes());
        cursor = range.end;
    }
    out.extend_from_slice(&original[cursor..]);
    Some(out)
}

/// Encode each run once and copy exception tokens literally. A token can
/// overlap the previous damaged marker. Count it, but emit its bytes only
/// once. Both original and edited views use the same per-line spelling.
fn encode_view<'a>(
    text: &'a str,
    output: &mut String,
    mut check: impl FnMut(usize, &'a str, &'a str) -> Result<(), FileConversionError>,
) -> Result<Option<usize>, FileConversionError> {
    let mut cursor = 0;
    let mut marker = None;
    let encode = |start, end, out: &mut String| {
        encode_text_into(&text[start..end], EscapeSet::Paratranz, out, start)
            .map_err(|error| FileConversionError::Unencodable { error })
    };
    for (index, key, token) in exceptions(text) {
        check(index, key, token)?;
        if matches!(token.as_bytes()[0], 0x10..=0x13) {
            marker.get_or_insert(index);
        }
        if index >= cursor {
            encode(cursor, index, output)?;
            output.push_str(token);
            cursor = index + token.len();
        }
    }
    encode(cursor, text.len(), output)?;
    Ok(marker)
}

/// Save an edited transparent view, retaining only exceptions already present
/// in the backing file. The ordinary whole-file encoder remains strict.
///
/// # Errors
/// Rejects invalid UTF-8, new exceptions and edits that change how a damaged
/// marker would be interpreted when the saved file is opened again.
pub fn save_localisation_view(
    original: &[u8],
    edited: &[u8],
) -> Result<Vec<u8>, FileConversionError> {
    let old = read_localisation_view(original)?;
    if old == edited {
        return Ok(original.to_vec());
    }
    let old = std::str::from_utf8(&old).map_err(|_| FileConversionError::InvalidUtf8)?;
    let text = std::str::from_utf8(edited).map_err(|_| FileConversionError::InvalidUtf8)?;
    if let Some(saved) = save_local_edit(original, old, text) {
        return Ok(saved);
    }
    let mut remaining = std::collections::HashMap::new();
    let mut output = String::with_capacity(original.len());
    encode_view(old, &mut output, |_, key, token| {
        *remaining.entry((key, token)).or_insert(0usize) += 1;
        Ok(())
    })?;
    // If the original view round-trips, unchanged lines are already
    // identical, including any duplicates. No line map is needed.
    let canonical = output.as_bytes() == original;
    output.clear();
    let marker = encode_view(text, &mut output, |index, key, token| {
        let count = remaining.entry((key, token)).or_default();
        let damaged = matches!(token.as_bytes()[0], 0x10..=0x13);
        if *count == 0 {
            if damaged {
                return Err(FileConversionError::BrokenEscape { byte_index: index });
            }
            let code_point = u32::from(token.chars().next().expect("nonempty exception"));
            return Err(FileConversionError::Unencodable {
                error: EncodeError {
                    unencodable: vec![crate::UnencodableCodePoint {
                        byte_index: index,
                        code_point,
                        kind: crate::unencodable_kind(code_point).expect("unencodable scalar"),
                    }],
                },
            });
        }
        *count -= 1;
        Ok(())
    })?;
    let output = output.into_bytes();
    if canonical {
        return verify_save(output, edited, marker);
    }
    // Avoid normalising unrelated EDG escape variants or raw comment text
    // when editing a file with exceptions. Escapes never span an LF.
    let mut unchanged = std::collections::HashMap::new();
    for (line, raw) in old
        .split_inclusive('\n')
        .zip(original.split_inclusive(|&b| b == b'\n'))
    {
        unchanged
            .entry(line)
            .or_insert_with(std::collections::VecDeque::new)
            .push_back(raw);
    }
    let mut preserved = Vec::with_capacity(output.len());
    for (line, encoded) in text
        .split_inclusive('\n')
        .zip(output.split_inclusive(|&b| b == b'\n'))
    {
        let raw = unchanged.get_mut(line).and_then(|lines| lines.pop_front());
        preserved.extend_from_slice(raw.unwrap_or(encoded));
    }
    verify_save(preserved, edited, marker)
}

fn verify_save(
    preserved: Vec<u8>,
    edited: &[u8],
    marker: Option<usize>,
) -> Result<Vec<u8>, FileConversionError> {
    if read_localisation_view(&preserved)? != edited {
        return Err(FileConversionError::BrokenEscape {
            byte_index: marker.unwrap_or(0),
        });
    }
    Ok(preserved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Profile, decode_buffer};

    #[test]
    fn view_recovers_around_damage_and_retains_only_existing_exceptions() {
        let original = "\u{feff}a: \"\x10/f\x12 T\x12TR˜\"\r\n# ˜\r\n";
        let view = "\u{feff}a: \"是\x12 T孔˜\"\r\n# ˜\r\n";
        assert!(decode_buffer(original.as_bytes(), Profile::Localisation).is_err());
        assert_eq!(
            read_localisation_view(original.as_bytes()).unwrap(),
            view.as_bytes()
        );
        let edited = view.replace('是', "新增");
        let saved = save_localisation_view(original.as_bytes(), edited.as_bytes()).unwrap();
        assert!(saved.windows(3).any(|bytes| bytes == b"\x12 T"));
        assert_eq!(read_localisation_view(&saved).unwrap(), edited.as_bytes());
        for bad in [
            view.replace("孔", "孔˜"),
            view.replace("a:", "b:"),
            view.replace(" T", " X"),
            view.replace("# ", "# 😀"),
        ] {
            assert!(save_localisation_view(original.as_bytes(), bad.as_bytes()).is_err());
        }
        let clean = "a: \"修复\"\n";
        let fixed = save_localisation_view(original.as_bytes(), clean.as_bytes()).unwrap();
        assert_eq!(
            decode_buffer(&fixed, Profile::Localisation).unwrap(),
            clean.as_bytes()
        );
    }

    #[test]
    fn exceptional_saves_preserve_unchanged_lines_even_with_duplicate_display_text() {
        let raw = "# ˜\r\na: \x10/f\r\na: \x11=f\r\n";
        let view = read_localisation_view(raw.as_bytes()).unwrap();
        assert_eq!(
            save_localisation_view(raw.as_bytes(), &view).unwrap(),
            raw.as_bytes()
        );
        let edited = [view.as_slice(), b"# edit\r\n"].concat();
        let saved = save_localisation_view(raw.as_bytes(), &edited).unwrap();
        assert_eq!(saved, format!("{raw}# edit\r\n").as_bytes());
    }

    #[test]
    fn single_line_saves_keep_disk_spellings_and_duplicate_order() {
        // Both escape spellings decode to the same character.
        let raw = "# \x10\r\na: \x10/f\r\nb: \x11=f\r\nlast: \x10/f";
        let old = String::from_utf8(read_localisation_view(raw.as_bytes()).unwrap()).unwrap();
        for (before, after) in [("a: 是", "a: 新"), ("last: 是", "last: 文")] {
            let edited = old.replace(before, after);
            let saved = save_local_edit(raw.as_bytes(), &old, &edited).unwrap();
            assert_eq!(read_localisation_view(&saved).unwrap(), edited.as_bytes());
            assert!(saved.starts_with(b"# \x10\r\n"));
            assert!(saved.windows(6).any(|w| w == b"b: \x11=f"));
        }

        let duplicates = "a: \x10/f\na: \x11=f\n";
        let save = |disk: &str, view: &str| {
            save_localisation_view(disk.as_bytes(), view.as_bytes()).unwrap()
        };
        // Removing the first of two spellings makes the second occurrence
        // reuse the first byte sequence.
        assert_eq!(save(duplicates, "a: new\na: 是\n"), b"a: new\na: \x10/f\n");
        // Introducing a duplicate uses the existing bytes first and encodes
        // the second occurrence using the canonical spelling.
        assert_eq!(
            save("a: old\na: \x10/f\n", "a: 是\na: 是\n"),
            duplicates.as_bytes()
        );
    }

    #[test]
    fn separated_edits_match_whole_lines_including_the_final_newline() {
        let raw = "line\nsame: \x10/f\nline";
        let old = "line\nsame: 是\nline";
        let edited = "new_line\nsame: 是\nnew_line";
        assert_eq!(
            save_local_edit(raw.as_bytes(), old, edited).unwrap(),
            b"new_line\nsame: \x10/f\nnew_line"
        );
        assert!(!contains_line(old, "same: 是"));
        assert!(contains_line(old, "same: 是\n"));
        assert!(contains_line(old, "line"));
        assert!(!contains_line(edited, "line"));
    }

    #[test]
    fn local_edits_preserve_both_sides_of_insertions_and_deletions() {
        let raw = "a: \x10/f\r\nb: \x11=f\r\nc: \x10/f";
        let old = "a: 是\r\nb: 是\r\nc: 是";
        for (removed, inserted) in [
            ("", "extra\n"),
            ("b: 是\r\n", ""),
            ("b: 是\r\n", "1\n2: 文\r\n"),
            ("c: 是", "3\n4\n"),
        ] {
            let before = "a: 是\r\n".len();
            let mut edited = old.to_owned();
            let start = if removed.is_empty() {
                before
            } else {
                old.find(removed).unwrap()
            };
            edited.replace_range(start..start + removed.len(), inserted);
            let saved = save_local_edit(raw.as_bytes(), old, &edited).unwrap();
            assert!(saved.starts_with(b"a: \x10/f\r\n"));
            if !removed.starts_with('c') {
                assert!(saved.ends_with(b"c: \x10/f"));
            }
            assert_eq!(read_localisation_view(&saved).unwrap(), edited.as_bytes());
        }
    }

    #[test]
    fn recovery_never_consumes_a_line_break_or_accepts_invalid_utf8() {
        let original = b"# \x10\r\n\x10/f\n\x11";
        let view = read_localisation_view(original).unwrap();
        assert_eq!(view, "# \x10\r\n是\n\x11".as_bytes());
        let saved = save_localisation_view(original, &view).unwrap();
        assert_eq!(read_localisation_view(&saved).unwrap(), view);
        assert_eq!(
            read_localisation_view(b"\x10\xff"),
            Err(FileConversionError::InvalidUtf8)
        );
        assert!(save_localisation_view(b"", b"\x10/f").is_err());
        let err = save_localisation_view("a: ˜".as_bytes(), "a: ˜😀".as_bytes()).unwrap_err();
        let FileConversionError::Unencodable { error } = err else {
            panic!("expected refusal")
        };
        assert_eq!(error.unencodable[0].byte_index, "a: ˜".len());
    }
}
