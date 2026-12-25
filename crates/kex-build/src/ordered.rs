//! Work on a stream on several threads, with the results kept in order.

use crate::Failure;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, mpsc};

/// Hands every item that `produce` emits to `work` on `threads` threads,
/// and the results to `consume` on the calling thread in the order the
/// items were emitted. `produce` runs on a thread of its own, so reading
/// the next item does not wait for the work on the ones before.
///
/// Few items are in flight at once: `produce` waits when the workers fall
/// behind, and the workers wait for `consume`. The first failure of
/// `consume` or `produce` ends the run and is returned.
pub fn ordered<T: Send, R: Send>(
    threads: usize,
    produce: impl FnOnce(&mut dyn FnMut(T) -> Result<(), Failure>) -> Result<(), Failure> + Send,
    work: impl Fn(T) -> R + Sync,
    mut consume: impl FnMut(R) -> Result<(), Failure>,
) -> Result<(), Failure> {
    let threads = threads.max(1);
    let (items, queue) = mpsc::sync_channel::<(usize, T)>(4 * threads);
    // The workers own the queue, so that `produce` fails instead of
    // waiting once they are gone.
    let queue = Arc::new(Mutex::new(queue));
    let (done, results) = mpsc::sync_channel::<(usize, R)>(4 * threads);
    // One slot per item between `produce` and `consume`: results that wait
    // for a slow one before them are held, and must not pile up.
    let (taken, slots) = mpsc::sync_channel::<()>(64 * threads);
    std::thread::scope(|scope| {
        let producer = scope.spawn(move || {
            let mut emitted = 0;
            // A failure crosses the thread as text.
            produce(&mut |item| {
                taken.send(()).map_err(|_| "the work stopped early")?;
                items
                    .send((emitted, item))
                    .map_err(|_| "the work stopped early")?;
                emitted += 1;
                Ok(())
            })
            .map_err(|e| e.to_string())
        });
        for _ in 0..threads {
            let (queue, done, work) = (queue.clone(), done.clone(), &work);
            scope.spawn(move || {
                loop {
                    let next = queue.lock().expect("no worker panics").recv();
                    let Ok((n, item)) = next else { break };
                    if done.send((n, work(item))).is_err() {
                        break;
                    }
                }
            });
        }
        drop((queue, done));
        let mut early = BTreeMap::new();
        let mut next = 0;
        let mut consumed = Ok(());
        'results: for (n, result) in &results {
            early.insert(n, result);
            while let Some(result) = early.remove(&next) {
                next += 1;
                let _ = slots.try_recv();
                consumed = consume(result);
                if consumed.is_err() {
                    break 'results;
                }
            }
        }
        drop((results, slots));
        let produced = producer.join().expect("the producer does not panic");
        consumed.and(produced.map_err(Failure::from))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_order_and_reports_the_first_failure() {
        for threads in [1, 3] {
            let mut seen = Vec::new();
            let run = ordered(
                threads,
                |emit| (0..1000u64).try_for_each(emit),
                |n| {
                    // Later items finish first.
                    std::thread::sleep(std::time::Duration::from_micros(1000 - n));
                    n * 2
                },
                |n| {
                    seen.push(n);
                    Ok(())
                },
            );
            assert!(run.is_ok());
            assert!(seen.iter().copied().eq((0..1000).map(|n| n * 2)));
        }
        let consume = |n: u64| if n < 7 { Ok(()) } else { Err("seven".into()) };
        let stopped = ordered(2, |emit| (0..100_000u64).try_for_each(emit), |n| n, consume);
        assert_eq!(stopped.unwrap_err().to_string(), "seven");
        let unread = ordered(
            2,
            |emit| emit(1u8).and_then(|()| Err("unreadable".into())),
            |n| n,
            |_| Ok(()),
        );
        assert_eq!(unread.unwrap_err().to_string(), "unreadable");
    }
}
