//! Decode independent dynamic templates off the SQLite reader in bounded batches.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;
use std::thread;

use super::{IndexCacheError, WorkspaceScanToken, templates};
use crate::SourceFileId;
use index::FileIndexShard;

type Shards = BTreeMap<SourceFileId, Arc<FileIndexShard>>;

const BATCH_BYTES: usize = 4 * 1024 * 1024;
const BATCH_ROWS: usize = 1024;

#[derive(Default)]
pub(super) struct TemplateBatch {
    bytes: Vec<u8>,
    jobs: Vec<Job>,
}

struct Job {
    file_id: SourceFileId,
    ordinal: usize,
    payload: Range<usize>,
    decoded: Option<Arc<hir::Template>>,
}

impl TemplateBatch {
    pub(super) fn would_overflow(&self, payload: &[u8]) -> bool {
        self.jobs.len() >= BATCH_ROWS || self.bytes.len() + payload.len() > BATCH_BYTES
    }

    /// The caller decodes unusually large payloads directly from the row.
    pub(super) fn queue(&mut self, file_id: SourceFileId, ordinal: usize, payload: &[u8]) -> bool {
        if payload.len() > 512 * 1024 {
            return false;
        }
        let start = self.bytes.len();
        self.bytes.extend_from_slice(payload);
        self.jobs.push(Job {
            file_id,
            ordinal,
            payload: start..self.bytes.len(),
            decoded: None,
        });
        true
    }

    pub(super) fn flush(
        &mut self,
        shards: &mut Shards,
        cancellation: &WorkspaceScanToken,
    ) -> Result<(), IndexCacheError> {
        if cancellation.is_cancelled() {
            return Err(IndexCacheError::Cancelled);
        }
        let bytes = self.bytes.as_slice();
        let workers = if bytes.len() >= 128 * 1024 && self.jobs.len() >= 8 {
            thread::available_parallelism().map_or(1, |n| n.get().min(4))
        } else {
            1
        };
        if workers == 1 {
            decode(&mut self.jobs, bytes, shards, cancellation)?;
        } else {
            let owners = &*shards;
            thread::scope(|scope| {
                let mut tasks = Vec::with_capacity(workers - 1);
                let mut remaining = self.jobs.as_mut_slice();
                // Split on bytes, since large scripted effects cost much more
                // than the adjacent one-line templates. Keep SQLite on this thread.
                for worker in 1..workers {
                    let end = worker * bytes.len() / workers;
                    let count = remaining.partition_point(|job| job.payload.start < end);
                    if count == 0 {
                        continue;
                    }
                    let (group, rest) = remaining.split_at_mut(count);
                    remaining = rest;
                    tasks.push(
                        thread::Builder::new().spawn_scoped(scope, move || {
                            decode(group, bytes, owners, cancellation)
                        })?,
                    );
                }
                let last = decode(remaining, bytes, owners, cancellation);
                for task in tasks {
                    task.join()
                        .map_err(|_| std::io::Error::other("template decoder panicked"))??;
                }
                last
            })?;
        }
        if cancellation.is_cancelled() {
            return Err(IndexCacheError::Cancelled);
        }
        // Owners and contiguous ordinals were validated when the rows were
        // read. Only publish the batch after every decoder has succeeded.
        for job in self.jobs.drain(..) {
            let shard = shards
                .get_mut(&job.file_id)
                .expect("validated template owner");
            Arc::make_mut(shard).dynamic_definitions[job.ordinal].template = job.decoded;
        }
        self.bytes.clear();
        Ok(())
    }
}

fn decode(
    jobs: &mut [Job],
    bytes: &[u8],
    shards: &Shards,
    cancellation: &WorkspaceScanToken,
) -> Result<(), IndexCacheError> {
    for job in jobs {
        if cancellation.is_cancelled() {
            return Err(IndexCacheError::Cancelled);
        }
        let owner = &shards[&job.file_id].dynamic_definitions[job.ordinal];
        job.decoded = Some(Arc::new(templates::decode(
            &bytes[job.payload.clone()],
            &owner.kind,
            &owner.name,
            owner.definition_range,
        )?));
    }
    Ok(())
}
