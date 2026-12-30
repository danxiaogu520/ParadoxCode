//! Keep only one document revision's bounded, fully rendered disk diagnostics.
//! The unfiltered IDE cache cannot reuse the conversion of ranges, related
//! locations, fixes, suppression directives or the truncation marker.

use super::{CacheDomain, RpcError, SnapshotRequestContext, SourceFileId, cancelled_error};
use ide::source_file_diagnostics_with_cancellation;
use serde_json::value::{RawValue, to_raw_value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, OnceLock, RwLock};

// Large event scripts expand substantially into syntax trees, HIR and fixes.
// Bound concurrent input bytes while always admitting one file by itself.
const PARALLEL_SOURCE_BYTES: usize = 384 * 1024;
const MAX_FILES: usize = 4096;
const MAX_BYTES: usize = 4 * 1024 * 1024;

pub(super) struct RenderedDiagnostics(RwLock<Entries>);

struct Entries {
    generation: u64,
    ignored: Arc<HashSet<String>>,
    overrides: Arc<BTreeMap<String, Option<ide::Severity>>>,
    bytes: usize,
    files: HashMap<SourceFileId, Arc<RawValue>>,
}

impl Entries {
    fn new(query: &SnapshotRequestContext) -> Self {
        Self {
            generation: query.snapshot.texture_catalog_generation(),
            ignored: Arc::clone(&query.ignored_diagnostic_codes),
            overrides: Arc::clone(&query.diagnostic_severity_overrides),
            bytes: 0,
            files: HashMap::new(),
        }
    }

    fn matches(&self, query: &SnapshotRequestContext) -> bool {
        self.generation == query.snapshot.texture_catalog_generation()
            && self.ignored == query.ignored_diagnostic_codes
            && self.overrides == query.diagnostic_severity_overrides
    }

    fn remember(&mut self, file: SourceFileId, payload: &Arc<RawValue>) {
        let bytes = payload.get().len();
        if self.files.len() >= MAX_FILES || bytes > MAX_BYTES - self.bytes {
            return;
        }
        if let std::collections::hash_map::Entry::Vacant(slot) = self.files.entry(file) {
            slot.insert(Arc::clone(payload));
            self.bytes += bytes;
        }
    }
}

impl RenderedDiagnostics {
    pub(super) fn for_query(query: &SnapshotRequestContext) -> Arc<Self> {
        const KEY: &str = "workspace-diagnostics:rendered";
        let revision = query.snapshot.revision();
        let cache = query.snapshot.query_cache();
        if let Some(view) = cache.get(revision, KEY) {
            return view;
        }
        let view = Arc::new(Self(RwLock::new(Entries::new(query))));
        cache.insert(
            revision,
            CacheDomain::Documents,
            KEY.to_owned(),
            Arc::clone(&view),
        );
        cache.get(revision, KEY).unwrap_or(view)
    }

    pub(super) fn page(
        &self,
        query: &SnapshotRequestContext,
        files: &[SourceFileId],
    ) -> Result<Vec<Arc<RawValue>>, RpcError> {
        let mut slots = Vec::with_capacity(files.len());
        let mut pending = Vec::new();
        let mut total = 0usize;
        {
            let entries = self.0.read().expect("rendered diagnostics lock");
            let valid = entries.matches(query);
            for (index, &file) in files.iter().enumerate() {
                if valid && let Some(payload) = entries.files.get(&file) {
                    slots.push(OnceLock::from(Arc::clone(payload)));
                } else {
                    let source = query
                        .snapshot
                        .source_text(file)
                        .expect("filtered diagnostic source");
                    slots.push(OnceLock::new());
                    pending.push((index, file, source));
                    total = total.saturating_add(source.len());
                }
            }
        }

        // Small pages rarely justify worker startup. Limit the number of
        // simultaneous large parses and start the longest files first.
        let workers = if pending.len() > 1 && total >= 64 * 1024 {
            pending.sort_unstable_by_key(|(_, _, source)| std::cmp::Reverse(source.len()));
            let max_workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
            (PARALLEL_SOURCE_BYTES / pending[0].2.len()).clamp(1, max_workers)
        } else {
            1
        };
        crate::validation_workers::run(&pending, workers, |&(index, file, source)| {
            query.ensure_active()?;
            let diagnostics = source_file_diagnostics_with_cancellation(
                &query.snapshot,
                file,
                &query.cancellation,
            )
            .map_err(cancelled_error)?;
            let values = query.diagnostics_for_text(diagnostics, source);
            let payload = to_raw_value(&values)
                .map_err(|error| RpcError::new(crate::INTERNAL_ERROR, error.to_string()))?;
            assert!(
                slots[index].set(Arc::from(payload)).is_ok(),
                "unique diagnostic slot"
            );
            Ok::<_, RpcError>(())
        })?;
        query.ensure_active()?;
        let page = slots
            .into_iter()
            .map(|slot| slot.into_inner().expect("completed diagnostic slot"))
            .collect::<Vec<_>>();
        // Admit results in file order even when workers finished out of order.
        if !pending.is_empty() {
            let mut entries = self.0.write().expect("rendered diagnostics lock");
            if entries.generation <= query.snapshot.texture_catalog_generation() {
                if !entries.matches(query) {
                    *entries = Entries::new(query);
                }
                for (&file, payload) in files.iter().zip(&page) {
                    entries.remember(file, payload);
                }
            }
        }
        Ok(page)
    }
}

#[test]
fn payload_limits_count_each_file_once() {
    let mut entries = Entries {
        generation: 0,
        ignored: Arc::default(),
        overrides: Arc::default(),
        bytes: 0,
        files: HashMap::new(),
    };
    let pair: Arc<RawValue> = to_raw_value(&[0]).unwrap().into();
    let first = SourceFileId::new(1);
    entries.remember(first, &pair);
    entries.remember(first, &pair);
    assert_eq!(entries.bytes, 3);
    let full: Arc<RawValue> = to_raw_value(&".".repeat(MAX_BYTES - 5)).unwrap().into();
    entries.remember(SourceFileId::new(2), &full);
    assert_eq!(entries.bytes, MAX_BYTES);
    entries.remember(SourceFileId::new(3), &pair);
    assert_eq!(entries.files.len(), 2);
    entries.bytes = 0;
    entries.files.clear();
    for id in 0..=MAX_FILES {
        entries.remember(SourceFileId::new(id as u64), &pair);
    }
    assert_eq!(entries.files.len(), MAX_FILES);
    assert_eq!(entries.bytes, MAX_FILES * 3);
}
