//! Bound validation work across files. Keep result slots in request order.

use std::sync::atomic::{AtomicUsize, Ordering};

pub(crate) fn run<T: Sync, E: Send>(
    pending: &[T],
    limit: usize,
    process: impl Fn(&T) -> Result<(), E> + Sync,
) -> Result<(), E> {
    let limit = pending.len().min(limit);
    if limit <= 1 {
        return pending.iter().try_for_each(process);
    }
    let workers = std::env::var("PDC_VALIDATION_WORKERS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(crate::DEFAULT_WORKSPACE_VALIDATION_WORKERS)
        .clamp(1, crate::MAX_WORKSPACE_VALIDATION_WORKERS)
        .min(limit);
    if workers == 1 {
        return pending.iter().try_for_each(process);
    }
    let next = AtomicUsize::new(0);
    let worker = || {
        while let Some(item) = pending.get(next.fetch_add(1, Ordering::Relaxed)) {
            if let Err(error) = process(item) {
                next.store(pending.len(), Ordering::Relaxed);
                return Err(error);
            }
        }
        Ok(())
    };
    std::thread::scope(|scope| {
        let others = (1..workers)
            .map(|_| scope.spawn(worker))
            .collect::<Vec<_>>();
        worker()?;
        for handle in others {
            handle.join().expect("validation worker")?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serial_and_parallel_passes_stop_on_failure_and_claim_each_slot_once() {
        for limit in [1, 4] {
            let slots = (0..128).map(|_| AtomicUsize::new(0)).collect::<Vec<_>>();
            run(&slots, limit, |slot| {
                slot.fetch_add(1, Ordering::Relaxed);
                Ok::<_, ()>(())
            })
            .unwrap();
            assert!(slots.iter().all(|slot| slot.load(Ordering::Relaxed) == 1));
            let visited = AtomicUsize::new(0);
            let result = run(&slots, limit, |_| {
                visited.fetch_add(1, Ordering::Relaxed);
                Err("cancelled")
            });
            assert_eq!(result, Err("cancelled"));
            assert!((1..=limit).contains(&visited.load(Ordering::Relaxed)));
        }
    }
}
