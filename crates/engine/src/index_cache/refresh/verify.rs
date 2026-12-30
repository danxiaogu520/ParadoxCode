//! Check the physical files of a candidate dependency before reusing its
//! graph. Workers retain only one decoded source each. Only the caller
//! reports progress and publishes any changed physical paths.
use super::{
    GameProfile, IndexCacheError, WorkspaceError, WorkspaceScanLimits, WorkspaceScanReport,
    WorkspaceScanToken, content_fingerprint, map_workspace_error, read_source_file_cancellable,
    source_metadata_fingerprint,
};

pub(super) struct Source<'a> {
    pub ordinal: usize,
    pub path: &'a text::AbsPath,
    pub metadata: Option<&'a str>,
    pub digest: &'a str,
    pub asset: bool,
}

fn matches(
    batch: &[Source<'_>],
    profile: &GameProfile,
    limits: WorkspaceScanLimits,
    cancellation: &WorkspaceScanToken,
) -> Result<bool, WorkspaceError> {
    let mut report = WorkspaceScanReport::default();
    for source in batch {
        cancellation.checkpoint()?;
        if source_metadata_fingerprint(source.path).as_deref() != source.metadata {
            return Ok(false);
        }
        // An edit can preserve size and timestamps. Always compare the
        // decoded input used by the parser, including archived sources.
        let digest = if source.asset {
            content_fingerprint("")
        } else {
            let Some(text) = read_source_file_cancellable(
                source.path,
                limits,
                &mut report,
                cancellation,
                profile.source_encoding,
            )?
            else {
                return Ok(false);
            };
            content_fingerprint(&text)
        };
        if digest != source.digest {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn all_match(
    sources: &[Source<'_>],
    total: usize,
    profile: &GameProfile,
    limits: WorkspaceScanLimits,
    cancellation: &WorkspaceScanToken,
    progress: Option<&(dyn Fn(usize, usize) + Sync)>,
) -> Result<bool, IndexCacheError> {
    let workers = if sources.len() < 64 {
        1
    } else {
        std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .min(limits.max_workers.clamp(1, 4))
    };
    // Joining bounded batches keeps progress notifications ordered and
    // limits extra reads when a changed file calls for a full rebuild.
    let batch_size = if workers == 1 { 1 } else { workers * 256 };
    for batch in sources.chunks(batch_size) {
        let valid = if workers == 1 || batch.len() < workers {
            matches(batch, profile, limits, cancellation)
        } else {
            std::thread::scope(|scope| {
                let mut tasks = Vec::with_capacity(workers);
                for group in batch.chunks(batch.len().div_ceil(workers)) {
                    tasks.push(
                        std::thread::Builder::new()
                            .spawn_scoped(scope, move || {
                                matches(group, profile, limits, cancellation)
                            })
                            .map_err(WorkspaceError::Io)?,
                    );
                }
                let mut valid = true;
                for task in tasks {
                    valid &= task.join().map_err(|_| {
                        WorkspaceError::Io(std::io::Error::other(
                            "source verification worker panicked",
                        ))
                    })??;
                }
                Ok::<_, WorkspaceError>(valid)
            })
        }
        .map_err(map_workspace_error)?;
        if !valid {
            return Ok(false);
        }
        if let Some(progress) = progress {
            for source in batch {
                cancellation.checkpoint().map_err(map_workspace_error)?;
                progress(source.ordinal, total);
            }
        }
    }
    Ok(true)
}
