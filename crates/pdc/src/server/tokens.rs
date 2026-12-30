//! Bound the semantic token history retained for delta requests.

use super::*;
use lsp_types::SemanticTokens;

#[derive(Debug)]
struct Entry {
    revision: u64,
    tokens: Arc<SemanticTokens>,
}

impl Entry {
    fn bytes(&self) -> usize {
        self.tokens.data.capacity() * std::mem::size_of::<lsp_types::SemanticToken>()
    }
}

#[derive(Debug, Default)]
struct History {
    entries: BTreeMap<String, Entry>,
    bytes: usize,
}

impl History {
    fn remove(&mut self, uri: &str) {
        if let Some(entry) = self.entries.remove(uri) {
            self.bytes -= entry.bytes();
        }
    }
}

/// Only an exact client result id for this URI may serve as a delta base.
/// A previous revision still requires fresh classification on the new snapshot.
pub(crate) enum TokenBaseline {
    Unchanged(String),
    Previous(Arc<SemanticTokens>),
    Missing,
}

/// Keep one immutable token vector per URI. Workers return the same vector
/// to the encoder. A late worker cannot overwrite a more recent revision.
#[derive(Debug)]
pub(crate) struct SemanticTokensCache {
    history: std::sync::Mutex<History>,
    next_result_id: AtomicU64,
}

impl SemanticTokensCache {
    pub(crate) const MAX_ENTRIES: usize = 1_024;
    const MAX_BYTES: usize = 32 * 1024 * 1024;

    pub(crate) fn new() -> Self {
        Self {
            history: std::sync::Mutex::new(History::default()),
            next_result_id: AtomicU64::new(0),
        }
    }

    pub(crate) fn next_result_id(&self) -> String {
        self.next_result_id
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1)
            .to_string()
    }

    pub(crate) fn get(&self, uri: &str, revision: u64) -> Option<Arc<SemanticTokens>> {
        self.history
            .lock()
            .expect("semantic token cache lock poisoned")
            .entries
            .get(uri)
            .filter(|entry| entry.revision == revision)
            .map(|entry| Arc::clone(&entry.tokens))
    }

    pub(crate) fn baseline(&self, uri: &str, revision: u64, previous: &str) -> TokenBaseline {
        let mut history = self
            .history
            .lock()
            .expect("semantic token cache lock poisoned");
        let Some(entry) = history.entries.get_mut(uri) else {
            return TokenBaseline::Missing;
        };
        if entry.revision > revision || entry.tokens.result_id.as_deref() != Some(previous) {
            return TokenBaseline::Missing;
        }
        if entry.revision < revision {
            return TokenBaseline::Previous(Arc::clone(&entry.tokens));
        }
        // The matching version is still current. Advance the id atomically.
        // Copy only if another worker is still using the previous response.
        let result_id = self.next_result_id();
        let before = entry.bytes();
        Arc::make_mut(&mut entry.tokens).result_id = Some(result_id.clone());
        let after = entry.bytes();
        history.bytes = history.bytes - before + after;
        TokenBaseline::Unchanged(result_id)
    }

    pub(crate) fn insert(
        &self,
        uri: String,
        revision: u64,
        result_id: String,
        data: Vec<lsp_types::SemanticToken>,
    ) -> Arc<SemanticTokens> {
        let tokens = Arc::new(SemanticTokens {
            result_id: Some(result_id),
            data,
        });
        let mut history = self
            .history
            .lock()
            .expect("semantic token cache lock poisoned");
        if history
            .entries
            .get(&uri)
            .is_some_and(|entry| entry.revision > revision)
        {
            return tokens;
        }
        history.remove(&uri);
        let entry = Entry {
            revision,
            tokens: Arc::clone(&tokens),
        };
        let bytes = entry.bytes();
        if bytes > Self::MAX_BYTES {
            return tokens;
        }
        if history.entries.len() >= Self::MAX_ENTRIES || history.bytes + bytes > Self::MAX_BYTES {
            *history = History::default();
        }
        history.bytes += bytes;
        history.entries.insert(uri, entry);
        tokens
    }

    pub(crate) fn remove(&self, uri: &str) {
        self.history
            .lock()
            .expect("semantic token cache lock poisoned")
            .remove(uri);
    }

    pub(crate) fn clear(&self) {
        *self
            .history
            .lock()
            .expect("semantic token cache lock poisoned") = History::default();
    }
}

impl Default for SemanticTokensCache {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod semantic_tokens_history_tests {
    use super::*;

    #[test]
    fn delta_requires_the_same_uri_and_exact_id_on_a_nonfuture_revision() {
        let cache = SemanticTokensCache::new();
        let full = cache.insert("a".into(), 3, "original".into(), Vec::new());
        assert!(matches!(
            cache.baseline("a", 2, "original"),
            TokenBaseline::Missing
        ));
        assert!(matches!(
            cache.baseline("b", 3, "original"),
            TokenBaseline::Missing
        ));
        assert!(matches!(
            cache.baseline("a", 4, "unknown"),
            TokenBaseline::Missing
        ));
        assert!(cache.get("a", 4).is_none());
        let TokenBaseline::Previous(previous) = cache.baseline("a", 4, "original") else {
            panic!("matching older result must be available for diffing");
        };
        assert!(Arc::ptr_eq(&previous, &full));

        let TokenBaseline::Unchanged(id) = cache.baseline("a", 3, "original") else {
            panic!("same revision should only advance the id");
        };
        assert_eq!(full.result_id.as_deref(), Some("original"));
        assert_eq!(
            cache.get("a", 3).unwrap().result_id.as_deref(),
            Some(id.as_str())
        );
        assert!(matches!(
            cache.baseline("a", 4, "original"),
            TokenBaseline::Missing
        ));
        cache.remove("a");
        assert!(matches!(
            cache.baseline("a", 4, &id),
            TokenBaseline::Missing
        ));
    }

    #[test]
    fn retained_capacity_is_bounded_across_updates_and_evictions() {
        let cache = SemanticTokensCache::new();
        let limit =
            SemanticTokensCache::MAX_BYTES / std::mem::size_of::<lsp_types::SemanticToken>();
        let store = |uri: &str, count| {
            cache.insert(
                uri.to_owned(),
                1,
                cache.next_result_id(),
                Vec::with_capacity(count),
            );
        };
        store("a", limit / 2);
        store("a", 1);
        store("b", limit / 2);
        assert!(cache.get("a", 1).is_some());
        store("c", limit / 2 + 1);
        assert!(cache.get("a", 1).is_none());
        assert!(cache.get("c", 1).is_some());
        store("d", limit + 1);
        assert!(cache.get("d", 1).is_none());
        assert!(cache.get("c", 1).is_some());
        cache.remove("c");
        assert_eq!(cache.history.lock().unwrap().bytes, 0);
    }
}
