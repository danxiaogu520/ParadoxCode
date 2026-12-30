//! Search the ordered, on-disk localisation keys and their bounded preview values.

use std::borrow::Cow;

use engine::{AnalysisSnapshot, SourceFileId};
use memchr::memmem::Finder;
use rustc_hash::FxHashSet;
use text::TextRange;

use crate::resolution::{
    effective_localisation_candidate, localisation_language, symbol_candidates_for_hover,
};
use crate::{CancellationToken, Cancelled};

/// How a localisation key filter is matched against definition names.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LocalisationKeyMatch {
    /// Case-insensitive substring (legacy behaviour).
    #[default]
    Substring,
    /// Case-insensitive search equality. Distinct case-sensitive keys remain separate hits.
    Exact,
    /// Case-insensitive anchored prefix; enumerates one dotted key family.
    Prefix,
}

/// One localisation definition site that matched a search query.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LocalisationSearchHit {
    /// The localisation key (`name: "value"`'s name).
    pub key: String,
    /// The most recent language header preceding the entry, when one was present.
    pub language: Option<String>,
    /// The bounded decoded preview value of this definition site, when retained.
    pub value: Option<String>,
    /// File containing the definition.
    pub file_id: SourceFileId,
    /// Range of the whole localisation entry in the file.
    pub range: TextRange,
}

/// A bounded localisation search result.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LocalisationSearchResult {
    /// Matched definition sites, in deterministic index order.
    pub hits: Vec<LocalisationSearchHit>,
    /// Whether further matches existed beyond the requested limit.
    pub truncated: bool,
}

/// Searches indexed localisation definitions by key and/or value substring.
///
/// The search walks the persisted workspace index (Vanilla, dependency, and project files on
/// disk); open-but-unsaved editor overlays are outside this view, mirroring the on-disk
/// lifetime of a mod under development. One key yields one hit — the index marks
/// every definition in the highest layer active, so keys defined once per
/// language must be deduplicated here — sited at the target language's
/// effective definition (English as the navigation fallback): keys defined
/// only in other languages stay listed so they remain findable, but carry no
/// value. Key matching follows `key_match` (substring by default); value
/// matching runs against the bounded decoded preview, case-insensitively, so
/// it only ever sees the target language.
pub fn localisation_search_with_cancellation(
    snapshot: &AnalysisSnapshot,
    key: Option<&str>,
    value: Option<&str>,
    key_match: LocalisationKeyMatch,
    limit: usize,
    cancellation: &CancellationToken,
) -> Result<LocalisationSearchResult, Cancelled> {
    localisation_search_page_with_cancellation(
        snapshot,
        key,
        value,
        key_match,
        0,
        limit,
        cancellation,
    )
}

/// Searches a deterministic localisation page without materializing the preceding hits.
pub fn localisation_search_page_with_cancellation(
    snapshot: &AnalysisSnapshot,
    key: Option<&str>,
    value: Option<&str>,
    key_match: LocalisationKeyMatch,
    offset: usize,
    limit: usize,
    cancellation: &CancellationToken,
) -> Result<LocalisationSearchResult, Cancelled> {
    let mut matched = 0usize;
    let value_query = value.map(str::to_ascii_lowercase);
    let mut hits = Vec::new();
    let mut seen_keys = FxHashSet::default();
    let mut truncated = false;
    cancellation.checkpoint()?;
    let query = key.unwrap_or_default().to_ascii_lowercase();
    let anchored = key.is_some() && key_match != LocalisationKeyMatch::Substring;
    let substring = (!anchored && !query.is_empty()).then(|| Finder::new(&query));
    let lower = if anchored { query.as_str() } else { "" };
    let index = snapshot.index();
    let preview_keys = match value_query.as_deref() {
        Some(value) if query.is_empty() && !value.is_empty() => {
            matching_preview_keys(snapshot, value, cancellation)?
        }
        _ => None,
    };
    if preview_keys.as_ref().is_some_and(Vec::is_empty) {
        return Ok(LocalisationSearchResult { hits, truncated });
    }
    let search = substring
        .as_ref()
        .map(|_| crate::name_search::SearchNames::for_snapshot(snapshot));
    'groups: for kind in index
        .definition_kinds()
        .filter(|kind| kind.eq_ignore_ascii_case("localisation"))
    {
        let names: Box<dyn Iterator<Item = Result<&str, Cancelled>> + '_> =
            if let Some(search) = &search {
                search.candidates(snapshot, kind, &query, cancellation)
            } else if let Some(keys) = &preview_keys {
                // Value-only searches need lookups for the matching keys alone.
                Box::new(keys.iter().map(|key| Ok(key.as_ref())))
            } else {
                Box::new(index.definition_names_from(kind, lower).map(Ok))
            };
        for name in names {
            let name = name?;
            cancellation.checkpoint()?;
            if anchored
                && (!name.starts_with(lower)
                    || (key_match == LocalisationKeyMatch::Exact && name != lower))
            {
                break;
            }
            if substring
                .as_ref()
                .is_some_and(|pattern| pattern.find(name.as_bytes()).is_none())
            {
                continue;
            }
            for (definition, _) in index.definitions_with_state_iter(kind, name) {
                cancellation.checkpoint()?;
                if !definition.active || !seen_keys.insert(definition.name.as_ref()) {
                    continue;
                }
                let candidates = symbol_candidates_for_hover(
                    snapshot,
                    "localisation",
                    &definition.name,
                    cancellation,
                )?;
                let Some(winner) = effective_localisation_candidate(&candidates) else {
                    continue;
                };
                let Some(file_id) = winner.location.file else {
                    continue;
                };
                let preview = snapshot.localisation_preview(file_id, winner.location.range);
                if let Some(query) = value_query.as_deref() {
                    let Some(preview) = preview else {
                        continue;
                    };
                    if !preview.value.to_ascii_lowercase().contains(query) {
                        continue;
                    }
                }
                matched += 1;
                if matched <= offset {
                    continue;
                }
                if hits.len() == limit {
                    truncated = true;
                    break 'groups;
                }
                let language = preview
                    .and_then(|preview| preview.language.as_deref().map(str::to_owned))
                    .or_else(|| {
                        localisation_language(winner.location.path.as_ref())
                            .map(|language| format!("l_{language}"))
                    });
                hits.push(LocalisationSearchHit {
                    key: definition.name.to_string(),
                    language,
                    value: preview.map(|preview| preview.value.clone()),
                    file_id,
                    range: winner.location.range,
                });
            }
        }
    }
    cancellation.checkpoint()?;
    Ok(LocalisationSearchResult { hits, truncated })
}

/// Narrow a value-only search using the exact same bounded previews that
/// can produce hits. A match in a losing layer is only a candidate: normal
/// language, replacement and overlay resolution still decide the result.
/// For common values, stop collecting and let the page limit end the search.
fn matching_preview_keys<'a>(
    snapshot: &'a AnalysisSnapshot,
    query: &str,
    cancellation: &CancellationToken,
) -> Result<Option<Vec<Cow<'a, str>>>, Cancelled> {
    const MAX_PREVIEWS: usize = 2048;
    let overlay_files = crate::support::overlay_file_ids(snapshot);
    let mut count = 0;
    let mut keys = FxHashSet::default();
    let mut ranges = Vec::new();
    let mut scratch = String::new();
    let substring = Finder::new(query);
    let fold = query.bytes().any(|byte| byte.is_ascii_lowercase());
    for (file, entries) in snapshot.localisation_previews().file_groups() {
        ranges.clear();
        for (range, preview) in entries {
            cancellation.checkpoint()?;
            if preview.value.len() < query.len() {
                continue;
            }
            let value = if fold {
                scratch.clear();
                scratch.push_str(&preview.value);
                scratch.make_ascii_lowercase();
                scratch.as_str()
            } else {
                preview.value.as_str()
            };
            if substring.find(value.as_bytes()).is_some() {
                count += 1;
                if count > MAX_PREVIEWS {
                    return Ok(None);
                }
                ranges.push(*range);
            }
        }
        if ranges.is_empty() {
            continue;
        }
        // An open file's current declarations may differ from its stored ranges.
        if overlay_files.contains(&file) {
            return Ok(None);
        }
        let Some(shard) = snapshot.index().shard(file) else {
            return Ok(None);
        };
        for definition in &shard.definitions {
            cancellation.checkpoint()?;
            if ranges.binary_search(&definition.range).is_ok() {
                keys.insert(snapshot.index().definition_name_key(&definition.name));
            }
        }
    }
    let mut keys: Vec<_> = keys.into_iter().collect();
    keys.sort_unstable();
    Ok(Some(keys))
}
