//! Builds the text index of one commit (see `docs/text-index.md`).

use crate::ordered::ordered;
use crate::{BlobKey, Failure, read_blobs};
use kex_data::text::{Built, DELTA_FILES_TAG, Delta, Indexer, Options, TAG, searched};
use kex_data::{Directory, Entry, Sink, Store, Writer};
use kex_format::site::Location;
use std::time::Instant;

/// An index is based on another commit when at most one in this many of
/// its files differ from that commit's.
const REBASE: usize = 8;

/// Key of the builder's record of a commit with a full index: the content
/// ID and path of every file, in path order. A later commit is compared
/// with it to index only the files that differ.
fn record_key(commit: &str) -> String {
    format!("build/text/{commit}")
}

/// What tells two files apart: the blob, and whether it is a link.
fn content(key: &BlobKey) -> String {
    format!("{}{}", key.0, if key.1 { "@" } else { "" })
}

/// Reads a record as content ID and path. `None` unless the paths ascend.
fn parse_record(text: &str) -> Option<Vec<(&str, &str)>> {
    let rows: Vec<(&str, &str)> = text
        .lines()
        .map(|row| row.split_once('\t'))
        .collect::<Option<_>>()?;
    rows.windows(2)
        .all(|pair| pair[0].1.as_bytes() < pair[1].1.as_bytes())
        .then_some(rows)
}

/// The index of `files`, each with the way it is published. Git is read
/// once per pass of the indexer, and the files of a pass are read on every
/// processor.
fn scan(git_dir: &str, files: &[(&BlobKey, &Entry)]) -> Result<Built, Failure> {
    let ids: Vec<&BlobKey> = files.iter().map(|f| f.0).collect();
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let mut indexer = Indexer::new(Options::default());
    loop {
        let (pass, found) = indexer.pass();
        let mut kinds = files.iter().map(|f| f.1.kind);
        ordered(
            threads,
            |emit| {
                read_blobs(git_dir, &ids, |_, raw| {
                    let kind = kinds.next().expect("one blob per file");
                    emit(if searched(kind) {
                        raw.to_vec()
                    } else {
                        Vec::new()
                    })
                })
            },
            |raw| pass.grams(&raw),
            |grams| {
                found.add(grams);
                Ok(())
            },
        )?;
        if !indexer.next_pass() {
            return Ok(indexer.finish());
        }
    }
}

/// Appends the text index of a tree and returns its tags for the release
/// list. `entries` are the files of `tree` as they are published, in the
/// same order.
///
/// When a published commit with a full index has nearly the same files,
/// only the files that differ are indexed and the rest is shared with that
/// commit. Otherwise the index is full, and the files are recorded under
/// `build/text/<commit>` for later commits to compare with.
pub(crate) fn add(
    git_dir: &str,
    out: &str,
    name: &str,
    commit: &str,
    tree: &[(&str, BlobKey)],
    entries: &[Entry],
    writer: &mut Writer<Directory>,
) -> Result<Vec<(&'static str, Location)>, Failure> {
    let start = Instant::now();
    let before = writer.end();
    let mut files: Vec<(&BlobKey, &Entry)> = tree.iter().map(|t| &t.1).zip(entries).collect();
    files.sort_unstable_by_key(|f| f.1.path.as_bytes());
    let ids: Vec<String> = files.iter().map(|f| content(f.0)).collect();
    let rows: Vec<(&str, &str)> = ids
        .iter()
        .map(String::as_str)
        .zip(files.iter().map(|f| f.1.path.as_str()))
        .collect();

    let records = Directory(out.into());
    let mut best: Option<(String, Delta, Vec<usize>)> = None;
    for row in writer.releases() {
        let has = |tag: &str| row.extra.iter().any(|e| e.0 == tag);
        if !has(TAG) || has(DELTA_FILES_TAG) {
            continue;
        }
        let Ok(record) = records.get(&record_key(&row.commit)) else {
            continue;
        };
        let record = String::from_utf8(record)?;
        let base = parse_record(&record)
            .ok_or_else(|| format!("malformed {}", record_key(&row.commit)))?;
        let (delta, changed) = Delta::between(&base, &rows);
        if best.as_ref().is_none_or(|b| changed.len() < b.2.len()) {
            best = Some((row.commit.clone(), delta, changed));
        }
    }
    if let Some((base, delta, changed)) = best
        && changed.len() * REBASE <= files.len()
    {
        let changed: Vec<(&BlobKey, &Entry)> = changed.iter().map(|&f| files[f]).collect();
        let built = scan(git_dir, &changed)?;
        let published: Vec<Entry> = changed.iter().map(|f| f.1.clone()).collect();
        let tags = writer.text_delta(&base, commit, &delta, &published, &built)?;
        println!(
            "{name}: text index based on {base}: {} of {} files differ ({} void), {} grams, {} postings, {} bytes, built in {:.1}s",
            changed.len(),
            files.len(),
            delta.gone.len(),
            built.grams,
            built.postings,
            writer.end() - before,
            start.elapsed().as_secs_f64()
        );
        return Ok(tags);
    }
    let built = scan(git_dir, &files)?;
    let published: Vec<Entry> = files.iter().map(|f| f.1.clone()).collect();
    let tags = writer.text(commit, &published, &built)?;
    let record: String = rows
        .iter()
        .map(|(id, path)| format!("{id}\t{path}\n"))
        .collect();
    writer.sink().put(&record_key(commit), record.as_bytes())?;
    println!(
        "{name}: text index of {} grams and {} postings in {} bytes, built in {:.1}s",
        built.grams,
        built.postings,
        writer.end() - before,
        start.elapsed().as_secs_f64()
    );
    Ok(tags)
}
