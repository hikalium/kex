//! Work spread over the processors of the machine, for the builders. In
//! the browser everything runs on the calling thread.

/// How many threads to use: one per processor, or one where that is
/// unknown, as in the browser.
pub fn threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

/// `make(i)` for every `i` below `count`, in order, computed on every
/// processor.
pub fn map<T: Send>(count: usize, make: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let threads = threads().min(count);
    if threads < 2 {
        return (0..count).map(make).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut made: Vec<Option<T>> = Vec::new();
    made.resize_with(count, || None);
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if i >= count {
                            break done;
                        }
                        done.push((i, make(i)));
                    }
                })
            })
            .collect();
        for worker in workers {
            for (i, result) in worker.join().expect("the work does not panic") {
                made[i] = Some(result);
            }
        }
    });
    made.into_iter()
        .map(|result| result.expect("every index is taken once"))
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn maps_every_index_in_order() {
        for count in [0, 1, 2, 1000] {
            let squares = super::map(count, |i| i * i);
            assert!(squares.into_iter().eq((0..count).map(|i| i * i)));
        }
    }
}
