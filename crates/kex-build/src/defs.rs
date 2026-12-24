//! Builds the indexes of one commit that come from scanning its sources:
//! the definition index and the Kbuild index (see `docs/format.md`).
//!
//! The scans read the commit from Git on their own, so they can run on
//! other threads while the files of the commit are stored.

use crate::{BlobKey, Failure, read_blobs};
use kex_data::{Sink, Store, Writer};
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

/// A source file of a tree: its path and blob.
type Source<'a> = (&'a str, &'a BlobKey);

/// Which files of a commit to scan for its definition index.
pub struct Plan<'a> {
    /// Every C and assembly file of the tree, in path order.
    sources: Vec<Source<'a>>,
    /// The published commit whose index the new one is laid over, if any.
    base: Option<Base<'a>>,
}

struct Base<'a> {
    commit: String,
    /// The definition table of the base.
    table: Location,
    /// Paths of the base whose files changed or are gone, ascending.
    gone: Vec<String>,
    /// The sources that changed or were added.
    changed: Vec<Source<'a>>,
}

/// An index is laid over another commit's when at most one in this many of
/// its sources differ from that commit's.
const REBASE: usize = 8;

/// Key of the builder's record of a commit with a full definition index:
/// the blob ID and path of every scanned source, in path order.
fn record_key(commit: &str) -> String {
    format!("build/defs/{commit}")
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

/// How `sources` differ from a recorded base: the base paths that changed
/// or are gone, and the sources that changed or were added.
fn compare<'a>(base: &[(&str, &str)], sources: &[Source<'a>]) -> (Vec<String>, Vec<Source<'a>>) {
    let (mut gone, mut changed) = (Vec::new(), Vec::new());
    let (mut b, mut s) = (0, 0);
    while b < base.len() || s < sources.len() {
        let order = match (base.get(b), sources.get(s)) {
            (Some(old), Some(new)) => old.1.as_bytes().cmp(new.0.as_bytes()),
            (Some(_), None) => std::cmp::Ordering::Less,
            _ => std::cmp::Ordering::Greater,
        };
        let same = order.is_eq() && base[b].0 == sources[s].1.0;
        if order.is_le() && !same {
            gone.push(base[b].1.to_string());
        }
        if order.is_ge() && !same {
            changed.push(sources[s]);
        }
        b += usize::from(order.is_le());
        s += usize::from(order.is_ge());
    }
    (gone, changed)
}

/// Chooses what to scan for the definition index of `tree`. When a
/// published commit with a full index has nearly the same sources, only
/// the sources that differ are scanned and the rest of the index is shared
/// with that commit; `records` holds what the builder recorded of such
/// commits.
pub fn plan<'a>(
    records: &impl Store,
    releases: &[kex_format::site::Release],
    tree: &'a [(&'a str, BlobKey)],
) -> Result<Plan<'a>, Failure> {
    // Symbolic links are not followed: their targets are scanned under
    // their own paths.
    let mut sources: Vec<Source> = tree
        .iter()
        .filter(|(path, key)| !key.1 && kex_scan::language(path).is_some())
        .map(|(path, key)| (*path, key))
        .collect();
    sources.sort_unstable_by_key(|(path, _)| path.as_bytes());
    let mut best: Option<Base> = None;
    for row in releases {
        let tag = |tag: &str| row.extra.iter().find(|e| e.0 == tag).map(|e| e.1);
        let Some(table) = tag(defs::TAG) else {
            continue;
        };
        if tag(defs::DELTA_TAG).is_some() || tag(defs::GONE_TAG).is_some() {
            continue;
        }
        // Without its record the commit cannot be a base.
        let Ok(record) = records.get(&record_key(&row.commit)) else {
            continue;
        };
        let record = String::from_utf8(record)?;
        let base = parse_record(&record)
            .ok_or_else(|| format!("malformed {}", record_key(&row.commit)))?;
        let (gone, changed) = compare(&base, &sources);
        if best
            .as_ref()
            .is_none_or(|b| changed.len() + gone.len() < b.changed.len() + b.gone.len())
        {
            best = Some(Base {
                commit: row.commit.clone(),
                table,
                gone,
                changed,
            });
        }
    }
    let base = best.filter(|b| (b.changed.len() + b.gone.len()) * REBASE <= sources.len());
    Ok(Plan { sources, base })
}

/// Scans the sources that `plan` chose, reading the blobs from Git and
/// scanning them on `threads` threads.
pub fn scan<'a>(git_dir: &str, plan: &Plan<'a>, threads: usize) -> Scanned<Definitions<'a>> {
    let files = match &plan.base {
        Some(base) => &base.changed,
        None => &plan.sources,
    };
    let mut wanted: Vec<&BlobKey> = Vec::new();
    let mut languages: Vec<Language> = Vec::new();
    let mut slots: HashMap<(&BlobKey, bool), usize> = HashMap::new();
    let mut sources = Vec::new();
    for (path, key) in files {
        let Some(language) = kex_scan::language(path) else {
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
    /// The tags of the index for the release list.
    pub tags: Vec<(&'static str, Location)>,
    /// The commit whose index this one is laid over, with the number of
    /// sources that changed or were added and of base paths that are void.
    pub base: Option<(String, usize, usize)>,
    /// Definitions written: all of them, or with a base those of the
    /// sources that changed or were added.
    pub definitions: usize,
    /// Candidates left out because the format cannot carry their name or
    /// condition.
    pub skipped: usize,
}

impl Definitions<'_> {
    /// Appends the definition index of `commit` to the pack: a full index
    /// with its record for later commits, or what lays it over the base of
    /// `plan`. `None` when the tree defines nothing.
    pub fn write<S: Sink>(
        &self,
        plan: &Plan,
        commit: &str,
        writer: &mut Writer<S>,
    ) -> Result<Option<Written>, Failure> {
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
        if rows.is_empty() && plan.base.is_none() {
            return Ok(None);
        }
        // Sorts parts on every processor; the sort of the whole then only
        // merges them.
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
        let part = rows.len().div_ceil(threads).max(1);
        std::thread::scope(|scope| {
            for part in rows.chunks_mut(part) {
                scope.spawn(|| part.sort_unstable());
            }
        });
        rows.sort();
        rows.dedup();
        let definitions = rows.len();
        let (tags, base) = match &plan.base {
            Some(base) => {
                let gone: Vec<&str> = base.gone.iter().map(String::as_str).collect();
                (
                    writer.definitions_over(base.table, &gone, rows)?,
                    Some((base.commit.clone(), base.changed.len(), gone.len())),
                )
            }
            None => {
                let table = writer.definitions(rows)?;
                let record: String = plan
                    .sources
                    .iter()
                    .map(|(path, key)| format!("{}\t{path}\n", key.0))
                    .collect();
                writer.sink().put(&record_key(commit), record.as_bytes())?;
                (vec![(defs::TAG, table)], None)
            }
        };
        Ok(Some(Written {
            tags,
            base,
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
    for dir in index.incomplete() {
        eprintln!(
            "kex-build: warning: {commit}: the Makefiles of {dir} were not read to the end; files below it may lack Kbuild rules"
        );
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_sources_with_a_recorded_base() {
        let key = |id: &str| (id.to_string(), false);
        let (a, b, c, d) = (key("1"), key("2"), key("3"), key("4"));
        let base = parse_record("1\ta.c\n2\tb.c\n3\tc.c\n4\te.c\n").unwrap();
        assert_eq!(parse_record("1\tb.c\n2\ta.c\n"), None);
        assert_eq!(parse_record("1 a.c\n"), None);
        let same = [("a.c", &a), ("b.c", &b), ("c.c", &c), ("e.c", &d)];
        assert_eq!(compare(&base, &same), (vec![], vec![]));
        // 0.c added, b.c changed, c.c removed, f.c added.
        let new = [
            ("0.c", &d),
            ("a.c", &a),
            ("b.c", &c),
            ("e.c", &d),
            ("f.c", &b),
        ];
        let (gone, changed) = compare(&base, &new);
        assert_eq!(gone, ["b.c", "c.c"]);
        let changed: Vec<&str> = changed.iter().map(|source| source.0).collect();
        assert_eq!(changed, ["0.c", "b.c", "f.c"]);
    }
}
