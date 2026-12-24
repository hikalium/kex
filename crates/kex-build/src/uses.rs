//! Builds the index of uses of one commit (see `docs/uses.md`).

use crate::{BlobKey, Failure, read_blobs};
use kex_data::{Directory, Sink, Store, Writer};
use kex_format::site::Location;
use std::time::Instant;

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

/// A file to index: its path and the blob it holds.
type Indexed<'a> = (&'a str, &'a BlobKey);

/// The index of `files`, which must be sorted by path.
fn scan_files(git_dir: &str, files: &[Indexed]) -> Result<kex_uses::Index, Failure> {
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

/// Key of the builder's record of a commit with a full index: the blob ID
/// and path of every indexed file, in path order. A later commit is
/// compared with it to index only the files that differ.
fn record_key(commit: &str) -> String {
    format!("build/uses/{commit}")
}

fn format_record(files: &[Indexed]) -> String {
    files
        .iter()
        .map(|(path, key)| format!("{}\t{path}\n", key.0))
        .collect()
}

/// Reads a record as blob ID and path. `None` unless the paths ascend.
fn parse_record(text: &str) -> Option<Vec<(&str, &str)>> {
    let rows: Vec<(&str, &str)> = text
        .lines()
        .map(|row| row.split_once('\t'))
        .collect::<Option<_>>()?;
    rows.windows(2)
        .all(|pair| pair[0].1.as_bytes() < pair[1].1.as_bytes())
        .then_some(rows)
}

/// How `files` differ from the files of a base: the delta, and the files
/// that changed or were added.
fn compare<'a>(
    base: &[(&str, &str)],
    files: &[Indexed<'a>],
) -> (kex_uses::Delta, Vec<Indexed<'a>>) {
    let mut delta = kex_uses::Delta {
        base_files: base.len() as u32,
        ..Default::default()
    };
    let mut changed = Vec::new();
    let (mut b, mut f) = (0, 0);
    while b < base.len() || f < files.len() {
        let order = match (base.get(b), files.get(f)) {
            (Some(old), Some(new)) => old.1.as_bytes().cmp(new.0.as_bytes()),
            (Some(_), None) => std::cmp::Ordering::Less,
            _ => std::cmp::Ordering::Greater,
        };
        let same = order.is_eq() && base[b].0 == files[f].1.0;
        if order.is_le() && !same {
            delta.gone.push(b as u32);
        }
        if order.is_ge() && !same {
            delta.ranks.push(b as u32);
            changed.push(files[f]);
        }
        b += usize::from(order.is_le());
        f += usize::from(order.is_ge());
    }
    (delta, changed)
}

/// An index is based on another commit when at most one in this many of
/// its files differ from that commit's.
const REBASE: usize = 8;

/// Appends the index of uses of a tree and returns its tags for the
/// release list. `shown_as` tells how a blob is shown; only C and assembly
/// sources shown as text are indexed, so that the lines a reader finds are
/// the lines it shows.
///
/// When a published commit with a full index has nearly the same files,
/// only the files that differ are indexed and the rest is shared with that
/// commit. Otherwise the index is full, and the files are recorded under
/// `build/uses/<commit>` for later commits to compare with.
pub fn add(
    git_dir: &str,
    out: &str,
    name: &str,
    commit: &str,
    tree: &[(&str, BlobKey)],
    shown_as: impl Fn(&BlobKey) -> &'static str,
    writer: &mut Writer<Directory>,
) -> Result<Vec<(&'static str, Location)>, Failure> {
    let start = Instant::now();
    let before = writer.end();
    let mut files: Vec<Indexed> = tree
        .iter()
        .filter(|(path, key)| {
            !key.1 && kex_uses::indexed(path) && matches!(shown_as(key), "text" | "bytes")
        })
        .map(|(path, key)| (*path, key))
        .collect();
    files.sort_unstable_by_key(|(path, _)| path.as_bytes());

    let records = Directory(out.into());
    let mut best: Option<(String, kex_uses::Delta, Vec<Indexed>)> = None;
    for row in writer.releases() {
        let has = |tag: &str| row.extra.iter().any(|e| e.0 == tag);
        if !has(kex_uses::TAG) || has(kex_uses::DELTA_FILES_TAG) {
            continue;
        }
        let Ok(record) = records.get(&record_key(&row.commit)) else {
            continue;
        };
        let record = String::from_utf8(record)?;
        let base = parse_record(&record)
            .ok_or_else(|| format!("malformed {}", record_key(&row.commit)))?;
        let (delta, changed) = compare(&base, &files);
        if best.as_ref().is_none_or(|b| changed.len() < b.2.len()) {
            best = Some((row.commit.clone(), delta, changed));
        }
    }
    if let Some((base, delta, changed)) = best
        && changed.len() * REBASE <= files.len()
    {
        let index = scan_files(git_dir, &changed)?;
        // Changed files without a single name cannot be published as an
        // index of their own; such a commit gets a full index below.
        if changed.is_empty() || index.names != 0 {
            let tags = writer.uses_delta(&base, &delta, &index)?;
            println!(
                "{name}: uses based on {base}: {} of {} files differ ({} gone), {} names, {} name-file pairs, {} bytes, built in {:.1}s",
                changed.len(),
                files.len(),
                delta.gone.len(),
                index.names,
                index.pairs,
                writer.end() - before,
                start.elapsed().as_secs_f64()
            );
            return Ok(tags);
        }
    }
    let index = scan_files(git_dir, &files)?;
    let tags = writer.uses(&index)?;
    writer
        .sink()
        .put(&record_key(commit), format_record(&files).as_bytes())?;
    println!(
        "{name}: uses of {} names in {} files, {} name-file pairs, {} lines, {} bytes in {} shards, built in {:.1}s",
        index.names,
        index.files,
        index.pairs,
        index.lines,
        writer.end() - before,
        index.shards.len(),
        start.elapsed().as_secs_f64()
    );
    Ok(tags)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_a_tree_with_a_recorded_base() {
        let key = |id: &str| (id.to_string(), false);
        let (a, b, c, d, e) = (key("1"), key("2"), key("3"), key("4"), key("5"));
        let old = [("a.c", &a), ("b.c", &b), ("c.c", &c), ("e.c", &e)];
        let record = format_record(&old);
        assert_eq!(record, "1\ta.c\n2\tb.c\n3\tc.c\n5\te.c\n");
        let base = parse_record(&record).unwrap();
        assert_eq!(parse_record("1\tb\n2\ta\n"), None);
        assert_eq!(parse_record("1 a\n"), None);

        let (delta, changed) = compare(&base, &old);
        assert_eq!(
            (delta.ranks.len(), delta.gone.len(), changed.len()),
            (0, 0, 0)
        );

        // 0.c added, b.c changed, c.c removed, d.c and f.c added.
        let new = [
            ("0.c", &d),
            ("a.c", &a),
            ("b.c", &c),
            ("d.c", &d),
            ("e.c", &e),
            ("f.c", &b),
        ];
        let (delta, changed) = compare(&base, &new);
        assert_eq!(delta.base_files, 4);
        assert_eq!(delta.ranks, [0, 1, 3, 4]);
        assert_eq!(delta.gone, [1, 2]);
        let paths: Vec<&str> = changed.iter().map(|f| f.0).collect();
        assert_eq!(paths, ["0.c", "b.c", "d.c", "f.c"]);
        assert_eq!(kex_uses::Delta::parse(&delta.format()), Some(delta));
    }
}
