//! Builds the indexes of one commit that come from scanning its sources:
//! the definition index and the Kbuild index (see `docs/format.md`).
//!
//! The scans read the commit from Git on their own, so they can run on
//! other threads while the files of the commit are stored.

use crate::{BlobKey, Failure, read_blobs};
use kex_data::{Sink, Writer};
use kex_format::defs::{self, Def};
use kex_format::kbuild;
use kex_format::site::Location;
use kex_scan::{FileScan, Language};
use std::collections::HashMap;
use std::sync::{Mutex, mpsc};

/// An error of a scan, as text so that it can leave its thread.
type Scanned<T> = Result<T, String>;

/// The scans of every C and assembly file of a tree.
pub struct Definitions<'a> {
    /// Path of each source and the place of its scan in `scans`. A blob is
    /// scanned once per language, however many paths share it.
    sources: Vec<(&'a str, usize)>,
    scans: Vec<FileScan>,
}

/// Scans every C and assembly file of `tree`, reading the blobs from Git
/// and scanning them on `threads` threads.
pub fn scan<'a>(
    git_dir: &str,
    tree: &'a [(&'a str, BlobKey)],
    threads: usize,
) -> Scanned<Definitions<'a>> {
    let mut wanted: Vec<&BlobKey> = Vec::new();
    let mut languages: Vec<Language> = Vec::new();
    let mut slots: HashMap<(&BlobKey, bool), usize> = HashMap::new();
    let mut sources = Vec::new();
    for (path, key) in tree {
        // Symbolic links are not followed: their targets are scanned under
        // their own paths.
        let Some(language) = kex_scan::language(path).filter(|_| !key.1) else {
            continue;
        };
        let next = wanted.len();
        let slot = *slots.entry((key, language == Language::C)).or_insert(next);
        if slot == next {
            wanted.push(key);
            languages.push(language);
        }
        sources.push((*path, slot));
    }
    let mut scans: Vec<Option<FileScan>> = Vec::new();
    scans.resize_with(wanted.len(), || None);
    // The reader hands each blob to the scanning threads and waits when
    // they fall behind, so few blobs are in memory at once.
    let (work, queue) = mpsc::sync_channel::<(usize, Vec<u8>)>(4 * threads.max(1));
    let queue = Mutex::new(queue);
    let (done, results) = mpsc::channel::<(usize, FileScan)>();
    let read = std::thread::scope(|scope| {
        for _ in 0..threads.max(1) {
            let (queue, done, languages) = (&queue, done.clone(), &languages);
            scope.spawn(move || {
                loop {
                    let next = queue.lock().expect("no scan panics").recv();
                    let Ok((slot, raw)) = next else { break };
                    let scan = kex_scan::scan(languages[slot], &raw);
                    if done.send((slot, scan)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(done);
        let mut slot = 0;
        let read = read_blobs(git_dir, &wanted, |_, raw| {
            work.send((slot, raw.to_vec()))?;
            slot += 1;
            Ok(())
        })
        .map_err(|e| e.to_string());
        drop(work);
        for (slot, scan) in results {
            scans[slot] = Some(scan);
        }
        read
    });
    read?;
    let scans: Option<Vec<FileScan>> = scans.into_iter().collect();
    let scans = scans.ok_or("a file was not scanned")?;
    Ok(Definitions { sources, scans })
}

/// What [`Definitions::write`] wrote.
pub struct Written {
    /// Location of the definition table.
    pub table: Location,
    pub definitions: usize,
    /// Candidates left out because the format cannot carry their name or
    /// condition.
    pub skipped: usize,
}

impl Definitions<'_> {
    /// Appends the definition index to the pack. `None` when the tree
    /// defines nothing.
    pub fn write<S: Sink>(&self, writer: &mut Writer<S>) -> Result<Option<Written>, Failure> {
        let mut skipped = 0;
        let mut rows: Vec<Def> = Vec::new();
        for (path, slot) in &self.sources {
            let scan = &self.scans[*slot];
            for def in &scan.defs {
                let condition = scan.conds[def.cond as usize].as_str();
                let kind = def.kind.as_str();
                let kind = defs::KINDS.iter().find(|k| **k == kind);
                match kind {
                    Some(kind)
                        if defs::valid_name(&def.name) && defs::valid_condition(condition) =>
                    {
                        rows.push(Def {
                            name: &def.name,
                            path,
                            line: u64::from(def.line),
                            kind,
                            condition,
                        });
                    }
                    _ => skipped += 1,
                }
            }
        }
        if rows.is_empty() {
            return Ok(None);
        }
        // Sorts parts on every processor; the sort of the whole then only
        // merges them.
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
        let part = rows.len().div_ceil(threads);
        std::thread::scope(|scope| {
            for part in rows.chunks_mut(part) {
                scope.spawn(|| part.sort_unstable());
            }
        });
        rows.sort();
        rows.dedup();
        let definitions = rows.len();
        let table = writer.definitions(rows)?;
        Ok(Some(Written {
            table,
            definitions,
            skipped,
        }))
    }
}

/// One rule of the Kbuild index, owned.
pub struct BuildRule {
    path: String,
    arch: &'static str,
    condition: String,
    makefile: String,
    line: u64,
}

/// Reads the Makefiles of `commit` for every architecture of the index and
/// returns the rules of its source files, in the order of the index.
pub fn build_rules(git_dir: &str, commit: &str) -> Scanned<Vec<BuildRule>> {
    let tree = kex_kbuild::Tree::from_git(std::path::Path::new(git_dir), commit)
        .map_err(|e| format!("cannot read the Makefiles of {commit}: {e}"))?;
    let index = kex_kbuild::scan(&tree, &kex_kbuild::Arch::ALL);
    let mut rules = Vec::new();
    for (path, of_path) in index.iter() {
        for rule in of_path {
            let arch = rule.arch.map_or(kbuild::EVERY_ARCH, |arch| arch.name());
            let arch = kbuild::arch(arch).ok_or_else(|| format!("unknown architecture {arch}"))?;
            rules.push(BuildRule {
                path: path.to_string(),
                arch,
                condition: rule.cond.to_string(),
                makefile: rule.makefile.clone(),
                line: u64::from(rule.line),
            });
        }
    }
    Ok(rules)
}

/// Appends the Kbuild index to the pack and returns the location of its
/// table. `None` when no Makefile compiles anything.
pub fn write_build_rules<S: Sink>(
    rules: &[BuildRule],
    writer: &mut Writer<S>,
) -> Result<Option<Location>, Failure> {
    let mut rows: Vec<kbuild::Rule> = rules
        .iter()
        .map(|rule| kbuild::Rule {
            path: &rule.path,
            arch: rule.arch,
            condition: &rule.condition,
            makefile: &rule.makefile,
            line: rule.line,
        })
        .collect();
    if rows.is_empty() {
        return Ok(None);
    }
    rows.sort_unstable();
    rows.dedup();
    Ok(Some(writer.build_rules(rows)?))
}
