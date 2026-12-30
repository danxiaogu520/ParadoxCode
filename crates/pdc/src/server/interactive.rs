//! Reuse idle threads for short requests without queuing interactive work
//! behind a slow parse, a semantic-token request, or another document.
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::thread::Scope;
use std::time::Duration;

type Job = Box<dyn FnOnce() + Send>;

// Bound retained stacks and thread-local snapshot views. A quiet session
// releases them even if the transport stays open.
const MAX_REUSABLE: usize = 4;
const IDLE_TIMEOUT: Duration = Duration::from_secs(1);

/// A disk worker can advance the shared cache before its commit reaches the
/// event loop. Superseded snapshots cannot publish reusable work. Continuing
/// would rebuild the same missing lookup for every template.
pub(super) fn prepare_completion(
    snapshot: &engine::AnalysisSnapshot,
    cancellation: &engine::WorkspaceScanToken,
) -> Result<usize, engine::WorkspaceError> {
    let check_revision = || {
        cancellation.checkpoint()?;
        if snapshot
            .query_cache()
            .is_superseded(engine::CacheDomain::Index, snapshot.revision())
        {
            return Err(engine::WorkspaceError::Cancelled);
        }
        Ok(())
    };
    check_revision()?;
    // Explicit cancellation is cheap and checked on every node. Sample the
    // shared revision lock to avoid contending across workers on every edge.
    let mut until_revision = 0u8;
    let prepared = ide::prewarm_completion_parallel(snapshot, move || {
        cancellation.checkpoint()?;
        if until_revision == 0 {
            check_revision()?;
            until_revision = 63;
        } else {
            until_revision -= 1;
        }
        Ok(())
    })?;
    check_revision()?;
    Ok(prepared)
}

pub(super) struct InteractiveWorkers<'scope, 'env> {
    scope: &'scope Scope<'scope, 'env>,
    workers: Vec<SyncSender<Job>>,
}

impl<'scope, 'env> InteractiveWorkers<'scope, 'env> {
    pub(super) fn new(scope: &'scope Scope<'scope, 'env>) -> Self {
        Self {
            scope,
            workers: Vec::new(),
        }
    }

    pub(super) fn spawn(&mut self, task: impl FnOnce() + Send + 'static) {
        let mut job: Job = Box::new(task);
        let mut index = 0;
        while index < self.workers.len() {
            // Zero capacity makes a successful hand-off proof that the
            // receiver is already waiting. Never block the transport.
            match self.workers[index].try_send(job) {
                Ok(()) => return,
                Err(TrySendError::Full(task)) => {
                    job = task;
                    index += 1;
                }
                Err(TrySendError::Disconnected(task)) => {
                    job = task;
                    self.workers.swap_remove(index);
                }
            }
        }
        if self.workers.len() == MAX_REUSABLE {
            self.scope.spawn(job);
            return;
        }

        let (sender, receiver) = sync_channel::<Job>(0);
        self.workers.push(sender);
        self.scope.spawn(move || {
            job();
            ide::release_worker_views();
            while let Ok(job) = receiver.recv_timeout(IDLE_TIMEOUT) {
                job();
                ide::release_worker_views();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn preparation_stops_when_a_disk_candidate_supersedes_the_index() {
        let host = crate::tests::first_party_host();
        let previous = host.snapshot();
        let cancellation = engine::WorkspaceScanToken::new();
        let mut candidate = host.clone();
        candidate.apply_change(engine::WorkspaceChange::SetSourceRoots(Vec::new()));
        assert_eq!(host.snapshot().revision(), previous.revision());
        assert!(matches!(
            prepare_completion(&previous, &cancellation),
            Err(engine::WorkspaceError::Cancelled)
        ));
        assert_eq!(
            prepare_completion(&candidate.snapshot(), &cancellation).unwrap(),
            0
        );
        cancellation.cancel();
        assert!(matches!(
            prepare_completion(&candidate.snapshot(), &cancellation),
            Err(engine::WorkspaceError::Cancelled)
        ));
    }

    #[test]
    fn busy_workers_do_not_delay_new_requests_or_shutdown() {
        std::thread::scope(|scope| {
            let mut workers = InteractiveWorkers::new(scope);
            let mut releases = Vec::new();
            for _ in 0..MAX_REUSABLE {
                let (send, receive) = channel::<()>();
                releases.push(send);
                workers.spawn(move || {
                    let _ = receive.recv();
                });
            }
            let (send, receive) = channel();
            workers.spawn(move || send.send(()).unwrap());
            receive
                .recv_timeout(Duration::from_secs(5))
                .expect("request ran immediately");
            assert_eq!(workers.workers.len(), MAX_REUSABLE);
            drop(releases);
        });
    }

    #[test]
    fn idle_worker_can_run_a_second_job_on_the_same_thread() {
        std::thread::scope(|scope| {
            let mut workers = InteractiveWorkers::new(scope);
            let (send, receive) = channel();
            let first = send.clone();
            workers.spawn(move || first.send(std::thread::current().id()).unwrap());
            // Block only in the test, so the second job reaches the exact
            // receiver even if the first thread has not finished starting.
            workers.workers[0]
                .send(Box::new(move || {
                    send.send(std::thread::current().id()).unwrap();
                }))
                .unwrap();
            assert_eq!(receive.recv().unwrap(), receive.recv().unwrap());
        });
    }

    #[test]
    fn expired_worker_is_replaced_without_losing_the_job() {
        std::thread::scope(|scope| {
            let mut workers = InteractiveWorkers::new(scope);
            let (expired, receiver) = sync_channel(0);
            drop(receiver);
            workers.workers.push(expired);
            let (send, receive) = channel();
            workers.spawn(move || send.send(42).unwrap());
            assert_eq!(receive.recv_timeout(Duration::from_secs(5)).unwrap(), 42);
            assert_eq!(workers.workers.len(), 1);
        });
    }
}
