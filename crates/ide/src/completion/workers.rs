//! Shared limit for template preparation and interactive completion validation.
use std::sync::atomic::{AtomicUsize, Ordering};

// Extra workers are shared by concurrent requests. The caller also validates
// one chunk, so a typing burst cannot multiply the helper-thread budget.
pub(super) fn validation_workers() -> usize {
    std::thread::available_parallelism()
        .map_or(1, usize::from)
        .saturating_sub(1)
        .clamp(1, 6)
}
fn extra_validation_workers() -> &'static AtomicUsize {
    static WORKERS: std::sync::OnceLock<AtomicUsize> = std::sync::OnceLock::new();
    WORKERS.get_or_init(|| AtomicUsize::new(validation_workers() - 1))
}

struct ValidationWorkerPermit;
impl ValidationWorkerPermit {
    fn acquire() -> Option<Self> {
        let mut free = extra_validation_workers().load(Ordering::Relaxed);
        while free > 0 {
            match extra_validation_workers().compare_exchange_weak(
                free,
                free - 1,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => return Some(Self),
                Err(current) => free = current,
            }
        }
        None
    }
}
impl Drop for ValidationWorkerPermit {
    fn drop(&mut self) {
        extra_validation_workers().fetch_add(1, Ordering::Release);
    }
}

pub(super) struct Helpers(Vec<ValidationWorkerPermit>);

impl Helpers {
    pub(super) fn for_total(desired: usize) -> Self {
        Self(
            (1..desired)
                .map_while(|_| ValidationWorkerPermit::acquire())
                .collect(),
        )
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Workers claim units from a shared queue. The caller always participates,
    /// even on a single core or if the OS cannot start another thread.
    pub(super) fn run<T: Send>(self, worker: impl Fn() -> T + Sync) -> Vec<T> {
        std::thread::scope(|scope| {
            let handles = self
                .0
                .into_iter()
                .filter_map(|permit| {
                    let worker = &worker;
                    std::thread::Builder::new()
                        .spawn_scoped(scope, move || {
                            let _permit = permit;
                            worker()
                        })
                        .ok()
                })
                .collect::<Vec<_>>();
            let mut results = vec![worker()];
            for handle in handles {
                results.push(
                    handle
                        .join()
                        .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
                );
            }
            results
        })
    }
}
