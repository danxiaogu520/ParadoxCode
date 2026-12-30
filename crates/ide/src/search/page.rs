//! Count all matching localisation groups in source-index order, retaining
//! versions only for the requested page.

use super::{EditorLocalisationEntry, EditorLocalisations, LOCALISATION_BYTES, LocalisationQuery};
use crate::{CancellationToken, Cancelled};
use std::ops::Range;

pub struct EditorLocalisationGroup<'a> {
    pub key: &'a str,
    pub language: &'a str,
    pub versions: Vec<&'a EditorLocalisationEntry>,
}

#[derive(Default)]
pub struct EditorLocalisationPage<'a> {
    pub total_groups: usize,
    pub total_matches: usize,
    pub groups: Vec<EditorLocalisationGroup<'a>>,
}

/// Consecutive language variants normally share one key. Store its searchable
/// spelling once, with offsets into the spelling buffer and the entry table.
#[derive(Debug, Default)]
pub(super) struct KeySearch {
    text: String,
    starts: Vec<(u32, u32)>,
}

impl KeySearch {
    fn build(
        data: &EditorLocalisations,
        cancellation: &CancellationToken,
    ) -> Result<Option<Self>, Cancelled> {
        let available = LOCALISATION_BYTES
            .saturating_sub(data.retained_bytes)
            .saturating_sub(data.value_order_bytes());
        if available < std::mem::size_of::<(u32, u32)>() {
            return Ok(None);
        }
        let mut keys = Self::default();
        let mut previous = None;
        for (index, entry) in data.entries.iter().enumerate() {
            cancellation.checkpoint()?;
            let key = entry.normalised_key();
            let identity = if key.is_ascii() { key } else { entry.key() };
            if previous == Some(identity) {
                continue;
            }
            previous = Some(identity);
            // The containing corpus has a 256 MiB bound, so both offsets fit.
            keys.starts.push((keys.text.len() as u32, index as u32));
            if key.is_ascii() {
                keys.text.push_str(key);
            } else {
                keys.text.push_str(&identity.to_lowercase());
            }
            if keys.text.capacity()
                + (keys.starts.capacity() + 1) * std::mem::size_of::<(u32, u32)>()
                > available
            {
                return Ok(None);
            }
        }
        keys.starts
            .push((keys.text.len() as u32, data.entries.len() as u32));
        keys.starts.shrink_to_fit();
        keys.text.shrink_to_fit();
        Ok(Some(keys))
    }
}

impl EditorLocalisations {
    /// Entries are ordered by normalised key and header language before
    /// filtering. Skip whole families when the query only targets key names.
    pub fn search_page<'a>(
        &'a self,
        query: &LocalisationQuery,
        keys: bool,
        page: Range<usize>,
        accept: impl Fn(&EditorLocalisationEntry) -> bool,
        cancellation: &CancellationToken,
    ) -> Result<EditorLocalisationPage<'a>, Cancelled> {
        cancellation.checkpoint()?;
        let mut result = EditorLocalisationPage::default();
        let mut previous = None;
        let mut retain = |entry: &'a EditorLocalisationEntry| {
            let pair = (entry.normalised_key(), entry.language());
            if previous != Some(pair) {
                previous = Some(pair);
                if page.contains(&result.total_groups) {
                    result.groups.push(EditorLocalisationGroup {
                        key: pair.0,
                        language: pair.1,
                        versions: Vec::new(),
                    });
                }
                result.total_groups += 1;
            }
            result.total_matches += 1;
            if page.contains(&(result.total_groups - 1)) {
                result
                    .groups
                    .last_mut()
                    .expect("current page group")
                    .versions
                    .push(entry);
            }
        };

        if keys && self.key_search.get().is_none() {
            let _ = self.key_search.set(KeySearch::build(self, cancellation)?);
        }
        if keys && let Some(Some(search)) = self.key_search.get() {
            for bounds in search.starts.windows(2) {
                cancellation.checkpoint()?;
                let (start, first) = bounds[0];
                let (end, limit) = bounds[1];
                if !query.matches_folded(&search.text[start as usize..end as usize]) {
                    continue;
                }
                for entry in &self.entries[first as usize..limit as usize] {
                    cancellation.checkpoint()?;
                    if accept(entry) {
                        retain(entry);
                    }
                }
            }
        } else if !keys && let Some(matches) = self.match_values(query, &accept, cancellation)? {
            for index in memchr::memchr_iter(1, &matches) {
                cancellation.checkpoint()?;
                retain(&self.entries[index]);
            }
        } else {
            // A nearly full corpus can still be searched without any auxiliary index.
            for entry in &self.entries {
                cancellation.checkpoint()?;
                if accept(entry) && query.matches(if keys { entry.key() } else { entry.value() }) {
                    retain(entry);
                }
            }
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_search_budget_fallback_keeps_key_and_value_pages() {
        let ir = game::eu4::first_party_ir().unwrap();
        let rules = rules::RuleSet::from_ir_catalog(&ir);
        let mut host = engine::AnalysisHost::with_ir(rules, game::eu4::profile(), ir);
        let source =
            "l_english:\nA_key:0 \"one word\"\na_KEY:0 \"two words\"\nb_key:0 \"Word three\"\n";
        host.open_document(
            engine::DocumentId::new("file:///project/localisation/test_l_english.yml"),
            1,
            source.into(),
            None,
        )
        .unwrap();
        let token = CancellationToken::new();
        let data = crate::search::editor_localisations(&host.snapshot(), &token).unwrap();
        assert_eq!(data.entries.len(), 3);
        let full = EditorLocalisations {
            entries: data.entries.clone(),
            retained_bytes: LOCALISATION_BYTES,
            ..Default::default()
        };
        for (keys, term) in [(true, "KEY"), (false, "word")] {
            let query = LocalisationQuery::new(term);
            let collect = |corpus: &EditorLocalisations| {
                let page = corpus
                    .search_page(&query, keys, 0..1, |_| true, &token)
                    .unwrap();
                (
                    page.total_groups,
                    page.total_matches,
                    page.groups
                        .into_iter()
                        .flat_map(|group| {
                            group
                                .versions
                                .into_iter()
                                .map(EditorLocalisationEntry::location)
                        })
                        .collect::<Vec<_>>(),
                )
            };
            assert_eq!(collect(&full), collect(&data));
        }
        assert!(matches!(full.key_search.get(), Some(None)));
        assert!(full.value_order.get().is_none());
    }
}
