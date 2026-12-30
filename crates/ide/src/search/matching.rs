//! Match localisation queries and resolve their language and source locations.

use super::{EditorLocalisationEntry, EditorLocalisations};
use crate::Location;
use engine::{AnalysisSnapshot, DocumentSource};
use memchr::memmem::Finder;
use std::collections::BTreeSet;

/// Query words are normalised once; ASCII values require no temporary folded string.
pub struct LocalisationQuery {
    words: Vec<Finder<'static>>,
}

impl LocalisationQuery {
    pub fn new(query: &str) -> Self {
        Self {
            words: query
                .split_whitespace()
                .map(|word| Finder::new(&word.to_lowercase()).into_owned())
                .collect(),
        }
    }

    pub fn matches(&self, value: &str) -> bool {
        if self.words.is_empty() {
            return false;
        }
        if !value.is_ascii() {
            return self.matches_folded(&value.to_lowercase());
        }
        self.words.iter().all(|word| {
            let needle = word.needle();
            if needle.len() > value.len() || !needle.is_ascii() {
                return false;
            }
            let bytes = value.as_bytes();
            let starts = &bytes[..=bytes.len() - needle.len()];
            memchr::memchr2_iter(needle[0], needle[0].to_ascii_uppercase(), starts)
                .any(|at| bytes[at..at + needle.len()].eq_ignore_ascii_case(needle))
        })
    }

    pub(super) fn words(&self) -> &[Finder<'static>] {
        &self.words
    }

    pub(super) fn matches_folded(&self, value: &str) -> bool {
        !self.words.is_empty()
            && self
                .words
                .iter()
                .all(|word| word.find(value.as_bytes()).is_some())
    }
}

/// Multi-keyword matching searches the complete readable value, never a preview.
#[must_use]
pub fn localisation_matches(value: &str, query: &str) -> bool {
    LocalisationQuery::new(query).matches(value)
}

/// Known language identities come from entry headers, rather than path or glyph guesses.
#[must_use]
pub fn editor_localisation_languages(data: &EditorLocalisations) -> Vec<String> {
    data.languages.clone()
}

/// Locate the first query word in the readable value and map it to the original document,
/// including display controls and EU4dll escape triples crossed by the match.
#[must_use]
pub fn editor_localisation_match_location(
    entry: &EditorLocalisationEntry,
    query: &str,
) -> Option<Location> {
    let raw_start = entry.value_range().start() as usize;
    let raw_end = entry.value_range().end() as usize;
    let raw = entry.source().get(raw_start..raw_end)?;
    let quoted = raw.starts_with('"');
    let start = raw_start + usize::from(quoted);
    let end = raw_end - usize::from(quoted && raw.ends_with('"'));
    let raw = entry.source().get(start..end)?;
    if entry.record().readable.is_none() && raw.is_ascii() {
        let word = query.split_whitespace().next()?.to_lowercase();
        let offset = raw.to_ascii_lowercase().find(&word)?;
        return Some(Location {
            range: text::TextRange::new(
                u32::try_from(start + offset).ok()?,
                u32::try_from(start + offset + word.len()).ok()?,
            )?,
            ..entry.location()
        });
    }
    let mut units = Vec::new();
    let mut chars = raw.char_indices().peekable();
    while let Some((offset, character)) = chars.next() {
        let mut end = offset + character.len_utf8();
        let decoded = if (0x10..=0x13).contains(&u32::from(character)) {
            for _ in 0..2 {
                if let Some((next, character)) = chars.next() {
                    end = next + character.len_utf8();
                }
            }
            transcode::decode_value(raw.get(offset..end)?)
        } else {
            character.to_string()
        };
        for character in decoded.chars() {
            units.push((character, start + offset, start + end));
        }
    }
    let mut folded = String::new();
    let mut positions = Vec::new();
    let mut index = 0;
    while index < units.len() {
        let (character, begin, end) = units[index];
        if character == '§'
            && units
                .get(index + 1)
                .is_some_and(|(next, _, _)| next.is_ascii_alphanumeric() || *next == '!')
        {
            index += 2;
            continue;
        }
        let (character, end) = if character == '\\'
            && units
                .get(index + 1)
                .is_some_and(|(next, _, _)| *next == 'n')
        {
            index += 1;
            ('\n', units[index].2)
        } else {
            (character, end)
        };
        let folded_character = character.to_lowercase().collect::<String>();
        for _ in 0..folded_character.len() {
            positions.push((begin, end));
        }
        folded.push_str(&folded_character);
        index += 1;
    }
    let word = query.split_whitespace().next()?.to_lowercase();
    let offset = folded.find(&word)?;
    let begin = positions.get(offset)?.0;
    let end = positions.get(offset + word.len() - 1)?.1;
    let range = text::TextRange::new(u32::try_from(begin).ok()?, u32::try_from(end).ok()?)?;
    Some(Location {
        range,
        ..entry.location()
    })
}

/// Cheap language choices from already loaded headers. Opening an empty panel never
/// materializes the full-value corpus or reads source roots from disk.
#[must_use]
pub fn editor_known_localisation_languages(snapshot: &AnalysisSnapshot) -> Vec<String> {
    let key = format!("editor-localisations:{}:0", snapshot.revision());
    if let Some(data) = snapshot
        .query_cache()
        .get::<EditorLocalisations>(snapshot.revision(), &key)
    {
        return editor_localisation_languages(&data);
    }
    let mut languages = BTreeSet::new();
    let hidden = crate::support::overlay_file_ids(snapshot);
    let suppressed = snapshot.suppressed_overlay_documents();
    for id in snapshot
        .source_files()
        .keys()
        .filter(|id| !hidden.contains(id))
    {
        if let Some((_, preview)) = snapshot.localisation_previews().file_entries(*id).first()
            && let Some(language) = preview.language.as_deref()
        {
            languages.insert(
                language
                    .strip_prefix("l_")
                    .unwrap_or(language)
                    .to_ascii_lowercase(),
            );
        }
    }
    for source in snapshot
        .source_files()
        .keys()
        .filter(|id| !hidden.contains(id))
        .filter_map(|id| snapshot.source_text(*id))
        .chain(
            snapshot
                .documents()
                .values()
                .filter(|document| {
                    document.source() == DocumentSource::Overlay
                        && !suppressed.contains(document.id())
                })
                .map(|document| document.text()),
        )
    {
        for line in source.lines() {
            let line = line.trim().trim_start_matches('\u{feff}');
            if let Some(language) = line
                .strip_prefix("l_")
                .and_then(|line| line.strip_suffix(':'))
                && language
                    .chars()
                    .all(|character| character.is_ascii_alphanumeric() || character == '_')
            {
                languages.insert(language.to_ascii_lowercase());
            }
        }
    }
    languages.into_iter().collect()
}
