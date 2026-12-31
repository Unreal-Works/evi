//! Spreading work over all cores.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

/// What the main thread usually has. Threads get 2 MiB by default, which
/// deeply nested code could overflow while it's being formatted.
const STACK_SIZE: usize = 8 * 1024 * 1024;

/// How many things evi does at a time.
fn cores() -> usize {
    thread::available_parallelism().map_or(1, |count| count.get())
}

/// Run `main` while `work` runs on a thread for each core. `work` has to return
/// once `main` is done.
pub fn alongside<R>(work: impl Fn() + Sync, main: impl FnOnce() -> R) -> R {
    thread::scope(|scope| {
        for started in 0..cores() {
            let spawned = thread::Builder::new()
                .stack_size(STACK_SIZE)
                .spawn_scoped(scope, &work);
            // Panicking later than for the first would wait for the others forever.
            if started > 0 && spawned.is_err() {
                break;
            }
            spawned.expect("failed to spawn a worker thread");
        }
        main()
    })
}

/// Do `work` for every item on all cores. The results are in the same order.
pub fn map<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let results: Vec<Mutex<Option<R>>> = items.iter().map(|_| Mutex::new(None)).collect();
    thread::scope(|scope| {
        for _ in 0..cores().min(items.len()) {
            thread::Builder::new()
                .stack_size(STACK_SIZE)
                .spawn_scoped(scope, || {
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = items.get(index) else {
                            break;
                        };
                        *results[index].lock().unwrap() = Some(work(item));
                    }
                })
                .expect("failed to spawn a worker thread");
        }
    });
    results
        .into_iter()
        .map(|result| result.into_inner().unwrap().expect("every item was done"))
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn keeps_the_order() {
        let items: Vec<usize> = (0..1000).collect();
        let doubled: Vec<usize> = items.iter().map(|item| item * 2).collect();
        assert_eq!(super::map(&items, |item| item * 2), doubled);
        assert!(super::map(&[] as &[usize], |item| *item).is_empty());
    }
}
