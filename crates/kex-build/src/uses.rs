//! Builds the index of uses of one commit (see `docs/uses.md`).

use crate::{BlobKey, Failure, read_blobs};

/// Bytes of source that are read before they are scanned together.
const BATCH: usize = 64 << 20;

/// Scans the files of one batch on all processors and adds them in order.
fn scan(builder: &mut kex_uses::Builder, batch: &[(&str, Vec<u8>)]) -> Result<(), Failure> {
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get());
    let share = batch.len().div_ceil(workers).max(1);
    let counted: Vec<Vec<Vec<(&str, u32)>>> = std::thread::scope(|scope| {
        let handles: Vec<_> = batch
            .chunks(share)
            .map(|files| {
                scope.spawn(move || {
                    files
                        .iter()
                        .map(|(_, bytes)| kex_uses::count(bytes))
                        .collect()
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().expect("scanner thread"))
            .collect()
    });
    for ((path, _), names) in batch.iter().zip(counted.iter().flatten()) {
        if !builder.add(path, names) {
            return Err(format!("{path}: cannot be added to the index of uses").into());
        }
    }
    Ok(())
}

/// The index of uses of a tree. `shown_as` tells how a blob is shown; only
/// C and assembly sources shown as text are indexed, so that the lines a
/// reader finds are the lines it shows.
pub fn index(
    git_dir: &str,
    tree: &[(&str, BlobKey)],
    shown_as: impl Fn(&BlobKey) -> &'static str,
) -> Result<kex_uses::Index, Failure> {
    let mut files: Vec<(&str, &BlobKey)> = tree
        .iter()
        .filter(|(path, key)| {
            !key.1 && kex_uses::indexed(path) && matches!(shown_as(key), "text" | "bytes")
        })
        .map(|(path, key)| (*path, key))
        .collect();
    files.sort_unstable_by_key(|(path, _)| path.as_bytes());
    let ids: Vec<&BlobKey> = files.iter().map(|(_, key)| *key).collect();
    let mut builder = kex_uses::Builder::new();
    let mut batch: Vec<(&str, Vec<u8>)> = Vec::new();
    let mut held = 0;
    let mut next = 0;
    read_blobs(git_dir, &ids, |_, raw| {
        batch.push((files[next].0, raw.to_vec()));
        next += 1;
        held += raw.len();
        if held >= BATCH {
            scan(&mut builder, &batch)?;
            batch.clear();
            held = 0;
        }
        Ok(())
    })?;
    scan(&mut builder, &batch)?;
    Ok(builder.finish())
}
