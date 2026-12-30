//! Transaction-local proofs for the most expensive discovery readers.
use super::{BTreeMap, SourceFileId, SymbolFacts, WorkspaceError};
use hir::{HirFile, SymbolReadSnapshot};
use std::sync::Mutex;
use vfs::WorkspaceScanToken;

// A short script can expand to megabytes of nested calls. Count actual
// semantic queries, including repeats, instead of ranking by source length.
const MIN_LOOKUPS: usize = 32 * 1024;
const MAX_BYTES: usize = 32 * 1024 * 1024;

#[derive(Default)]
struct Retained {
    bytes: usize,
    reads: BTreeMap<SourceFileId, (usize, SymbolReadSnapshot)>,
}

#[derive(Default)]
pub(crate) struct ReplayCache(Mutex<Retained>);

impl ReplayCache {
    pub(crate) fn matches(
        &self,
        id: SourceFileId,
        facts: &dyn SymbolFacts,
        cancellation: &WorkspaceScanToken,
    ) -> Result<bool, WorkspaceError> {
        // Other workers may publish proofs for different files in parallel.
        // Check answers outside the lock, against the immutable round input.
        let saved = self
            .0
            .lock()
            .expect("discovery cache poisoned")
            .reads
            .get(&id)
            .cloned();
        match saved {
            Some((_, reads)) => reads.matches(facts, &mut || cancellation.checkpoint()),
            None => Ok(false),
        }
    }

    pub(crate) fn record(&self, id: SourceFileId, hir: Option<&HirFile>) {
        let candidate = hir
            .and_then(|h| h.symbol_read_snapshot(MIN_LOOKUPS))
            .map(|reads| (reads.retained_bytes(), reads));
        let mut retained = self.0.lock().expect("discovery cache poisoned");
        // An older proof belongs to the previous shard, even if the new
        // lowering is too small or otherwise ineligible for reuse.
        if let Some((old, _)) = retained.reads.remove(&id) {
            retained.bytes -= old;
        }
        if let Some((bytes, reads)) = candidate
            && bytes <= MAX_BYTES - retained.bytes
        {
            retained.bytes += bytes;
            retained.reads.insert(id, (bytes, reads));
        }
    }
}
