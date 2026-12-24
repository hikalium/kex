//! Builds the text index of one commit (see `docs/text-index.md`).

use crate::{BlobKey, Failure, read_blobs};
use kex_data::text::{Options, index, searched};
use kex_data::{Entry, Sink, Writer};
use kex_format::site::Location;
use std::time::Instant;

/// Indexes every file of `tree` and appends the index. `entries` are the
/// same files as they are published, in the same order. Git is read once
/// per pass of the indexer.
pub(crate) fn add<S: Sink>(
    git_dir: &str,
    name: &str,
    commit: &str,
    tree: &[(&str, BlobKey)],
    entries: &[Entry],
    writer: &mut Writer<S>,
) -> Result<Vec<(&'static str, Location)>, Failure> {
    let start = Instant::now();
    let before = writer.end();
    let ids: Vec<&BlobKey> = tree.iter().map(|(_, key)| key).collect();
    let built = index(Options::default(), |add| {
        let mut files = entries.iter();
        read_blobs(git_dir, &ids, |_, raw| {
            let file = files.next().expect("one blob per file");
            add(if searched(file.kind) { raw } else { &[] });
            Ok(())
        })
    })?;
    let tags = writer.text(commit, entries, &built)?;
    println!(
        "{name}: text index of {} grams and {} postings in {} bytes, {:.1}s",
        built.grams,
        built.postings,
        writer.end() - before,
        start.elapsed().as_secs_f64()
    );
    Ok(tags)
}
