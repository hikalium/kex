//! Which chunk files the published commits still need, so that the rest
//! can be deleted. `docs/retention.md` describes the rules.
//!
//! Source (files, listings and directory tables) stays published for good:
//! a permalink to any published commit keeps showing the same lines. The
//! indexes of a commit are kept while the commit is among the newest of
//! its series, or while a kept index is built on them. [`Writer::index`]
//! puts indexes in chunk files of their own and lists those files in
//! [`RECORD`]; [`plan`] finds the listed files that no kept index reaches.
//!
//! [`Writer::index`]: crate::Writer::index

use crate::{Error, Result, Site, history, lines, mail, text, uses};
use kex_format::checked;
use kex_format::site::{self, Location, Releases};
use kex_format::{defs, kbuild};
use std::collections::{BTreeSet, HashMap};

/// Key of the builder's record of the chunk files that hold indexes and
/// nothing else. A chunk file that is not listed is never deleted.
pub const RECORD: &str = "build/index";

const HEADER: &str = "kex-index 1";

/// How many index tables one commit may chain through its bases.
const MAX_CHAIN: usize = 8;

/// More index chunks than any site has: a record that names more is damaged.
const MAX_CHUNKS: u64 = 1 << 24;

/// Reads [`RECORD`]: the numbers of the index chunks. `None` unless the
/// rows are well formed, ascending and apart.
///
/// ```text
/// kex-index 1
/// <first chunk> <count>
/// ```
pub fn parse_record(bytes: &[u8]) -> Option<BTreeSet<u64>> {
    let mut rows = std::str::from_utf8(bytes).ok()?.lines();
    if rows.next()? != HEADER {
        return None;
    }
    let mut chunks = BTreeSet::new();
    let mut next = 0;
    for row in rows {
        let (first, count) = row.split_once(' ')?;
        let (first, count) = (crate::number(first)?, crate::number(count)?);
        // A run starts after a gap, or it would be part of the run before.
        if count == 0 || first < next || (first == next && next != 0) {
            return None;
        }
        next = first.checked_add(count)?;
        // A damaged count must not fill the memory.
        if chunks.len() as u64 + count > MAX_CHUNKS {
            return None;
        }
        chunks.extend(first..next);
    }
    Some(chunks)
}

/// Writes the record that [`parse_record`] reads.
pub fn format_record(chunks: &BTreeSet<u64>) -> String {
    let mut out = format!("{HEADER}\n");
    let mut run: Option<(u64, u64)> = None;
    for &chunk in chunks {
        run = match run {
            Some((first, count)) if first + count == chunk => Some((first, count + 1)),
            Some((first, count)) => {
                out.push_str(&format!("{first} {count}\n"));
                Some((chunk, 1))
            }
            None => Some((chunk, 1)),
        };
    }
    if let Some((first, count)) = run {
        out.push_str(&format!("{first} {count}\n"));
    }
    out
}

/// The chunk files that hold the `len` bytes at `offset`, found with the
/// same steps of [`checked::first_piece`] by which [`Site::read`] fetches
/// them: these are exactly the files a reader asks for.
fn chunks_of(offset: u64, len: u64, chunk: u64) -> impl Iterator<Item = u64> {
    let mut left = (offset, len);
    std::iter::from_fn(move || {
        let piece = checked::first_piece(left.0, left.1, chunk)?;
        left = (left.0 + piece.take, left.1 - piece.take);
        Some(piece.chunk)
    })
}

/// The part of a tag before its first `.`: the index the tag belongs to.
/// The tags of one index are kept or removed together.
pub fn family(tag: &str) -> &str {
    tag.split('.').next().unwrap_or(tag)
}

/// Bytes of the pack as offset and length.
type Bytes = Vec<(u64, u64)>;

fn whole(at: Location) -> (u64, u64) {
    (at.offset, at.packed)
}

/// Reads the table of an index: the first name and the location of each
/// bucket.
type ParseTable = fn(&str) -> Option<Vec<(&str, Location)>>;

/// Reads the root of an index whose shards lie right before it: the length
/// of the shards and the commit of the base release.
type ParseRoot<'a> = &'a dyn Fn(Vec<u8>, &str) -> Result<(u64, Option<String>)>;

/// A table of an index and the buckets it names.
fn table(site: &Site, at: Location, what: &str, parse: ParseTable, out: &mut Bytes) -> Result<()> {
    let text = site.text(at, what)?;
    let rows = parse(&text).ok_or_else(|| Error::Data(format!("malformed {what}")))?;
    out.push(whole(at));
    out.extend(rows.iter().map(|row| whole(row.1)));
    Ok(())
}

/// An index whose shards lie right before its root, and the same of the
/// release it continues into, as `History::of` and `Lines::of` read it.
fn chain(
    site: &Site,
    row: &site::Release,
    tag: &str,
    parse: ParseRoot,
    out: &mut Bytes,
) -> Result<()> {
    let mut next = Some(row);
    let mut seen: Vec<&str> = Vec::new();
    while let Some(row) = next {
        let Some((_, at)) = row.extra.iter().find(|e| e.0 == tag) else {
            break;
        };
        let what = format!("{}: {tag} of {}", row.name, row.commit);
        if seen.len() == MAX_CHAIN || seen.contains(&row.commit.as_str()) {
            return Err(Error::Data(format!("{what}: too many bases")));
        }
        seen.push(&row.commit);
        let (shards, base) = parse(site.read(*at, &what)?, &row.name)?;
        let first = (at.offset)
            .checked_sub(shards)
            .ok_or_else(|| Error::Data(format!("{what}: longer than the pack")))?;
        out.push((first, at.offset - first + at.packed));
        next = base.and_then(|base| site.releases().iter().find(|r| r.commit == base));
    }
    Ok(())
}

/// Every byte of the pack that a reader of the index `family` of `row` may
/// ask for. Fails on a tag without a rule here: add the rule together with
/// the tag, or nothing can be deleted safely.
fn reach(site: &Site, row: &site::Release, family_name: &str) -> Result<Bytes> {
    let mut out = Bytes::new();
    for (tag, at) in row.extra.iter().filter(|e| family(&e.0) == family_name) {
        let what = format!("{}: {tag} of {}", row.name, row.commit);
        match tag.as_str() {
            defs::TAG | defs::DELTA_TAG | kex_uses::TAG | kex_uses::DELTA_TAG => {
                table(site, *at, &what, defs::parse_table, &mut out)?
            }
            kbuild::TAG => table(site, *at, &what, kbuild::parse_table, &mut out)?,
            kex_uses::PATHS_TAG | kex_uses::DELTA_PATHS_TAG => {
                let (_, parts) = uses::parse_paths(&site.text(*at, &what)?)
                    .ok_or_else(|| Error::Data(format!("malformed {what}")))?;
                out.push(whole(*at));
                out.extend(parts.into_iter().map(whole));
            }
            defs::GONE_TAG | kex_uses::DELTA_FILES_TAG => out.push(whole(*at)),
            text::TAG | text::DELTA_TAG => {
                let first = text::start(site, *at, &what)?;
                if first > at.offset {
                    return Err(Error::Data(format!("malformed {what}")));
                }
                out.push((first, at.offset - first + at.packed));
            }
            text::DELTA_FILES_TAG => out.push(whole(*at)),
            // The path search index is written with the source, one text
            // per tag, so that searching paths works for every commit.
            _ if family(tag) == "paths" => out.push(whole(*at)),
            history::TAG => {
                let parse = |bytes, name: &str| {
                    let root = history::parse_root(bytes, name)?;
                    Ok((root.pack_len() as u64, root.base))
                };
                chain(site, row, tag, &parse, &mut out)?
            }
            lines::TAG => {
                let parse = |bytes, name: &str| {
                    let root = lines::parse_root(bytes, name)?;
                    Ok((root.pack_len() as u64, root.base))
                };
                chain(site, row, tag, &parse, &mut out)?
            }
            // The mail index: the shards right before the root. It has no
            // base.
            mail::TAG => {
                let root = mail::parse_root(site.read(*at, &what)?)?;
                let first = (at.offset)
                    .checked_sub(root.pack_len())
                    .ok_or_else(|| Error::Data(format!("{what}: longer than the pack")))?;
                out.push((first, at.offset - first + at.packed));
            }
            _ => {
                return Err(Error::Data(format!(
                    "{what}: no rule says which chunks the tag needs"
                )));
            }
        }
    }
    Ok(out)
}

fn families(row: &site::Release) -> Vec<&str> {
    let mut names: Vec<&str> = row.extra.iter().map(|e| family(&e.0)).collect();
    names.sort_unstable();
    names.dedup();
    names
}

/// What to change so that only needed index chunks stay published.
#[derive(Debug, PartialEq, Eq)]
pub struct Plan {
    /// The release list to publish: the old one without the tags of
    /// indexes that lose a chunk. No row is removed and no directory table
    /// moves, so every published commit still shows its files.
    pub list: Releases,
    /// The chunk files to delete, ascending: index chunks that no kept
    /// index reaches. Delete them after the new list is published.
    pub delete: Vec<u64>,
    /// The index chunks that stay: the new content of [`RECORD`].
    pub index: BTreeSet<u64>,
    /// The tags removed from the list, as commit and tag.
    pub dropped: Vec<(String, String)>,
}

impl Plan {
    /// True when the plan deletes a chunk file that holds some of the
    /// `packed` bytes at `offset`. Callers check the locations of source
    /// they know with this before they delete anything.
    pub fn deletes(&self, offset: u64, packed: u64) -> bool {
        let chunk = self.list.chunk;
        (self.delete.iter()).any(|&gone| checked::range_touches(offset, packed, chunk, gone))
    }
}

/// Marks the rows that keep every index: the newest `count` commits of
/// each series for which `tracked` holds. Rows are in the order of the
/// release list, the latest of a series first.
pub fn newest(rows: &[site::Release], count: usize, tracked: impl Fn(&str) -> bool) -> Vec<bool> {
    let mut seen: HashMap<&str, usize> = HashMap::new();
    rows.iter()
        .map(|row| {
            let n = seen.entry(&row.name).or_default();
            *n += 1;
            *n <= count && tracked(&row.name)
        })
        .collect()
}

/// Decides which of the index chunks `index` (the content of [`RECORD`])
/// can go.
///
/// `kept` says for each row of the release list whether the commit keeps
/// all its indexes (see [`newest`]). Whatever those indexes are built on
/// stays as well: the full index under an index of differences, the
/// history of the base release under the history of a stable series.
/// Another commit keeps an index only while every chunk of it stays for
/// that reason; otherwise the index's tags leave the release list and
/// readers report the commit as having no such index.
///
/// Reads the tables that the tags name through `site`, so the chunk files
/// holding them must be at hand (see [`roots`]); the rest of the pack is
/// not read. Fails, changing nothing, when a table of a kept commit cannot
/// be read, when a kept commit has a tag without a rule, or when a
/// directory table lies in a chunk that would be deleted.
pub fn plan(site: &Site, index: &BTreeSet<u64>, kept: &[bool]) -> Result<Plan> {
    let chunk = site.chunk();
    let rows = site.releases();
    if kept.len() != rows.len() {
        return Err(Error::Data(
            "one mark per published commit is needed".into(),
        ));
    }
    let chunks = |bytes: &Bytes| -> BTreeSet<u64> {
        bytes
            .iter()
            .flat_map(|&(offset, len)| chunks_of(offset, len, chunk))
            .collect()
    };
    let mut needed = Bytes::new();
    for (row, _) in rows.iter().zip(kept).filter(|(_, kept)| **kept) {
        for name in families(row) {
            needed.extend(reach(site, row, name)?);
        }
    }
    // A chunk goes only when `range_touches` is false for every range a
    // kept index may read; `Spec.lean` proves that this never takes a chunk
    // a reader of such a range asks for. `live` only spares the chunks
    // that are needed for sure from being checked against every range.
    let live = chunks(&needed);
    let free = |gone: u64| {
        let touches =
            |&(offset, len): &(u64, u64)| checked::range_touches(offset, len, chunk, gone);
        !needed.iter().any(touches)
    };
    let delete: BTreeSet<u64> = (index.difference(&live).copied())
        .filter(|&gone| free(gone))
        .collect();
    let deletes = |bytes: &Bytes| {
        let hit = |&(offset, len): &(u64, u64)| {
            (delete.iter()).any(|&gone| checked::range_touches(offset, len, chunk, gone))
        };
        bytes.iter().any(hit)
    };
    let mut list = Releases {
        chunk,
        rows: rows.to_vec(),
    };
    let mut dropped = Vec::new();
    for ((row, kept), new) in rows.iter().zip(kept).zip(&mut list.rows) {
        if deletes(&vec![whole(row.dirs)]) {
            return Err(Error::Data(format!(
                "the directory table of {} is in an index chunk",
                row.commit
            )));
        }
        if *kept {
            continue;
        }
        for name in families(row) {
            // An index that cannot be traced is not known to be whole.
            let whole = reach(site, row, name).is_ok_and(|bytes| !deletes(&bytes));
            if !whole {
                new.extra.retain(|(tag, _)| {
                    let goes = family(tag) == name;
                    if goes {
                        dropped.push((row.commit.clone(), tag.clone()));
                    }
                    !goes
                });
            }
        }
    }
    Ok(Plan {
        list,
        index: index.difference(&delete).copied().collect(),
        delete: delete.into_iter().collect(),
        dropped,
    })
}

/// The chunk files that hold the objects the tags of `list` name. With
/// these at hand [`plan`] can run; a build that has only the release list
/// and the builder's records fetches them first. The path search index is
/// left out: [`plan`] does not read it.
pub fn roots(list: &Releases) -> BTreeSet<u64> {
    list.rows
        .iter()
        .flat_map(|row| &row.extra)
        .filter(|(tag, _)| family(tag) != "paths")
        .flat_map(|(_, at)| chunks_of(at.offset, at.packed, list.chunk))
        .collect()
}

/// True for a builder's record under `build/` that no later build reads:
/// `build/uses/<commit>` or `build/defs/<commit>` of a commit that has no
/// full index of that kind in `list` (any more), which `kex-build` would
/// not lay another index over.
pub fn stale_record(key: &str, list: &Releases) -> bool {
    let full = |commit: &str, tag: &str, over: &[&str]| {
        list.rows.iter().any(|row| {
            let has = |tag: &str| row.extra.iter().any(|e| e.0 == tag);
            row.commit == commit && has(tag) && !over.iter().any(|tag| has(tag))
        })
    };
    if let Some(commit) = key.strip_prefix("build/uses/") {
        !full(commit, kex_uses::TAG, &[kex_uses::DELTA_FILES_TAG])
    } else if let Some(commit) = key.strip_prefix("build/defs/") {
        !full(commit, defs::TAG, &[defs::DELTA_TAG, defs::GONE_TAG])
    } else if let Some(commit) = key.strip_prefix("build/text/") {
        !full(commit, text::TAG, &[text::DELTA_FILES_TAG])
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Entry, Memory, Sink, Store, Writer};
    use kex_history::index::{Commit, Touch};
    use kex_lines::index::{Blamed, By};
    use std::collections::BTreeMap;

    const CHUNK: u64 = 64;
    /// Series `m`: A is the older commit and B the latest.
    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    /// Series `r`: R is the release that the history of A and B continues
    /// into, and R2 the latest commit.
    const R: &str = "1111111111111111111111111111111111111111";
    const R2: &str = "2222222222222222222222222222222222222222";

    type Tree = &'static [(&'static str, &'static str)];
    const OLD: Tree = &[
        ("a.c", "int alpha(void)\n{\n\treturn beta;\n}\n"),
        ("b.c", "int beta;\nint gamma = beta;\n"),
        ("d/c.h", "#define gamma delta\n"),
    ];
    const NEW: Tree = &[
        ("a.c", "int alpha(void)\n{\n\treturn beta + gamma;\n}\n"),
        ("b.c", "int beta;\nint gamma = beta;\n"),
        ("d/c.h", "#define gamma delta\n"),
        ("e.c", "int epsilon = alpha;\n"),
    ];

    /// Publishes `files` as the latest commit of `name` with a definition
    /// index and an index of uses: a full one, or one based on `base`.
    fn publish(
        writer: &mut Writer<Memory>,
        stored: &mut BTreeMap<&'static str, Location>,
        name: &str,
        commit: &str,
        files: Tree,
        base: Option<(&str, Tree)>,
    ) {
        let mut entries = Vec::new();
        let (mut full, mut changed) = (kex_uses::Builder::new(), kex_uses::Builder::new());
        let mut delta = kex_uses::Delta::default();
        for (path, text) in files {
            let at = match stored.get(text) {
                Some(at) => *at,
                None => writer.append(text.as_bytes()).unwrap(),
            };
            stored.insert(text, at);
            let (kind, lines) = kex_format::text::classify(text.as_bytes(), false);
            entries.push(Entry {
                path: path.to_string(),
                at,
                lines,
                kind,
            });
            assert!(full.add(path, &kex_uses::count(text.as_bytes())));
            if let Some((_, old)) = base
                && !old.contains(&(*path, *text))
            {
                assert!(changed.add(path, &kex_uses::count(text.as_bytes())));
                let rank = old.iter().filter(|o| o.0 < *path).count();
                delta.ranks.push(rank as u32);
            }
        }
        // The definitions of the files that the base does not have as they are.
        let define = |files: Tree| -> Vec<defs::Def<'static>> {
            let all = files.iter().enumerate().map(|(i, (path, text))| {
                let old = base.is_some_and(|(_, old)| old.contains(&(*path, *text)));
                (!old).then_some(defs::Def {
                    name: ["alpha", "beta", "gamma", "epsilon"][i % 4],
                    path,
                    line: 1,
                    kind: "variable",
                    condition: "",
                })
            });
            let mut defined: Vec<defs::Def> = all.flatten().collect();
            defined.sort();
            defined
        };
        let mut extra = match base {
            None => vec![(defs::TAG, writer.definitions(define(files)).unwrap())],
            Some((base, old)) => {
                let row = writer.releases().iter().find(|r| r.commit == base).unwrap();
                let table = row.extra.iter().find(|e| e.0 == defs::TAG).unwrap().1;
                // The rows of files that changed or went away are void.
                let gone: Vec<&str> = (old.iter())
                    .filter(|file| !files.contains(file))
                    .map(|file| file.0)
                    .collect();
                (writer.definitions_over(table, &gone, define(files))).unwrap()
            }
        };
        let rules = files.iter().map(|(path, _)| kbuild::Rule {
            path,
            arch: kbuild::EVERY_ARCH,
            condition: "1",
            makefile: "Makefile",
            line: 1,
        });
        extra.push((kbuild::TAG, writer.build_rules(rules).unwrap()));
        extra.extend(match base {
            None => writer.uses(&full.finish()).unwrap(),
            Some((base, old)) => {
                delta.base_files = old.len() as u32;
                delta.gone = (0..old.len() as u32)
                    .filter(|&i| !files.contains(&old[i as usize]))
                    .collect();
                writer.uses_delta(base, &delta, &changed.finish()).unwrap()
            }
        });
        writer.release(name, commit, &entries, &extra).unwrap();
    }

    fn change(n: u8, path: &str) -> Commit {
        Commit {
            id: format!("{n:02x}").repeat(20),
            time: i64::from(n) * 86400,
            author: format!("Author {n}"),
            subject: format!("subject {n}"),
            paths: vec![Touch {
                status: 'M',
                path: path.to_string(),
            }],
            ..Default::default()
        }
    }

    fn blamed(path: &str, n: u8) -> Blamed {
        Blamed {
            path: path.into(),
            runs: vec![(1, By::Commit(format!("{n:02x}").repeat(20)))],
        }
    }

    /// R with full indexes; A with full indexes of definitions and uses;
    /// R2 without history and line index; B with definitions and uses laid
    /// over those of A. The history and the line index of A and of B
    /// continue into those of R.
    fn store() -> Memory {
        let mut stored = BTreeMap::new();
        let mut writer = Writer::create(Memory::default(), CHUNK).unwrap();
        publish(&mut writer, &mut stored, "r", R, OLD, None);
        publish(&mut writer, &mut stored, "m", A, OLD, None);
        let mut m = writer.finish().unwrap();
        m.pack_history(R, None, vec![change(3, "b.c"), change(2, "a.c")]);
        m.pack_history(A, Some(R), vec![change(5, "a.c")]);
        m.pack_lines(R, None, vec![blamed("a.c", 2), blamed("b.c", 3)]);
        m.pack_lines(A, Some(R), vec![blamed("a.c", 5)]);
        let end = m.objects.keys().filter(|k| k.starts_with("pack/")).count() as u64 * CHUNK;
        let list = site::parse_releases(std::str::from_utf8(&m.get("releases").unwrap()).unwrap());
        let mut writer = Writer::resume(m, list.unwrap(), end).unwrap();
        publish(&mut writer, &mut stored, "r", R2, NEW, None);
        publish(&mut writer, &mut stored, "m", B, NEW, Some((A, OLD)));
        let mut m = writer.finish().unwrap();
        m.pack_history(B, Some(R), vec![change(7, "e.c"), change(5, "a.c")]);
        m.pack_lines(B, Some(R), vec![blamed("a.c", 5), blamed("e.c", 7)]);
        m
    }

    /// The plan that keeps the indexes of the newest `count` commits of
    /// every series.
    fn plan_newest(m: &Memory, count: usize) -> Result<Plan> {
        let site = Site::open(m)?;
        plan(&site, &record(m), &newest(site.releases(), count, |_| true))
    }

    fn record(m: &Memory) -> BTreeSet<u64> {
        parse_record(&m.get(RECORD).unwrap()).unwrap()
    }

    /// Every file of every published commit: commit, path, lines and bytes.
    fn source(m: &Memory) -> Vec<(String, String, u64, Vec<u8>)> {
        let site = Site::open(m).unwrap();
        let mut all = Vec::new();
        for row in site.releases() {
            // By commit ID, as a permalink names it.
            let release = site.release(&row.commit).unwrap();
            for file in release.walk("").unwrap() {
                let bytes = release.bytes(&file).unwrap();
                assert_eq!(release.text(&file).unwrap().len() as u64, file.lines);
                all.push((row.commit.clone(), file.path, file.lines, bytes));
            }
        }
        all
    }

    /// What the indexes of `commit` answer, or which of them are missing.
    fn answers(m: &Memory, commit: &str) -> Vec<String> {
        let site = Site::open(m).unwrap();
        let release = site.release(commit).unwrap();
        let mut out = Vec::new();
        for name in ["alpha", "beta", "gamma", "epsilon", "nothing"] {
            out.push(match release.definitions(name) {
                Ok(found) => format!("def {name} {found:?}"),
                Err(e) => format!("def {e}"),
            });
            out.push(match release.uses() {
                Ok(uses) => {
                    let found = uses.find(name).unwrap();
                    let paths: Vec<String> =
                        found.iter().map(|u| uses.path(u.file).unwrap()).collect();
                    format!("uses {name} {found:?} {paths:?}")
                }
                Err(e) => format!("uses {e}"),
            });
        }
        out.push(match release.build_rules().unwrap() {
            Some(rules) => format!("kbuild {:?}", rules.of("a.c").unwrap()),
            None => "no kbuild".into(),
        });
        let row = site.releases().iter().find(|r| r.commit == commit).unwrap();
        if row.extra.iter().any(|e| e.0 == history::TAG) {
            let h = history::History::of(&site, m, row).unwrap();
            for path in ["a.c", "b.c", "e.c"] {
                out.push(format!("log {path} {:?}", h.log(path)));
            }
        } else {
            out.push("no history".into());
        }
        if row.extra.iter().any(|e| e.0 == lines::TAG) {
            let l = lines::Lines::of(&site, m, row).unwrap();
            for path in ["a.c", "b.c", "e.c"] {
                out.push(format!("blame {path} {:?}", l.changed_by(path, 1, 1)));
            }
        } else {
            out.push("no lines".into());
        }
        out
    }

    /// Publishes the plan's list and record and deletes its chunk files.
    fn apply(m: &mut Memory, plan: &Plan) {
        m.put("releases", site::format_releases(&plan.list).as_bytes())
            .unwrap();
        m.put(RECORD, format_record(&plan.index).as_bytes())
            .unwrap();
        for n in &plan.delete {
            assert!(m.objects.remove(&site::chunk_key(*n)).is_some());
        }
    }

    fn tags(m: &Memory, commit: &str) -> Vec<String> {
        let site = Site::open(m).unwrap();
        let row = site.releases().iter().find(|r| r.commit == commit).unwrap();
        row.extra.iter().map(|e| e.0.clone()).collect()
    }

    #[test]
    fn the_record_survives_a_round_trip_and_rejects_damage() {
        let chunks: BTreeSet<u64> = [0, 1, 2, 7, 9, 10].into();
        let text = format_record(&chunks);
        assert_eq!(text, "kex-index 1\n0 3\n7 1\n9 2\n");
        assert_eq!(parse_record(text.as_bytes()), Some(chunks));
        assert_eq!(format_record(&BTreeSet::new()), "kex-index 1\n");
        assert_eq!(parse_record(b"kex-index 1\n"), Some(BTreeSet::new()));
        for bad in [
            "",
            "kex-index 2\n",
            "kex-index 1\n3\n",
            "kex-index 1\n3 0\n",
            "kex-index 1\n3 2\n4 1\n",
            "kex-index 1\n3 2\n5 1\n",
            "kex-index 1\n5 1\n3 1\n",
            "kex-index 1\n03 1\n",
            "kex-index 1\n3 1 1\n",
            "kex-index 1\n18446744073709551615 1\n",
        ] {
            assert_eq!(parse_record(bad.as_bytes()), None, "{bad:?}");
        }
    }

    #[test]
    fn index_chunks_hold_no_source() {
        let m = store();
        let index = record(&m);
        assert!(!index.is_empty());
        let site = Site::open(&m).unwrap();
        let apart = |at: Location, what: &str| {
            assert!(
                chunks_of(at.offset, at.packed, CHUNK).all(|n| !index.contains(&n)),
                "{what} shares a chunk file with an index"
            );
        };
        for row in site.releases() {
            apart(row.dirs, "a directory table");
            let dirs = site.text(row.dirs, "directory table").unwrap();
            for (_, at) in site::parse_dirs(&dirs).unwrap() {
                apart(at, "a listing");
            }
            for file in site.release(&row.commit).unwrap().walk("").unwrap() {
                apart(file.at, &file.path);
            }
            // And everything a tag leads to is in an index chunk.
            for name in families(row) {
                for (offset, len) in reach(&site, row, name).unwrap() {
                    assert!(chunks_of(offset, len, CHUNK).all(|n| index.contains(&n)));
                }
            }
        }
    }

    #[test]
    fn old_commits_keep_their_source_and_lose_unreachable_indexes() {
        let mut m = store();
        let before = source(&m);
        assert_eq!(before.iter().filter(|f| f.0 == A).count(), OLD.len());
        let latest = [answers(&m, B), answers(&m, R2)];
        let only = |answers: Vec<String>, kinds: &[&str]| -> Vec<String> {
            let kept = |a: &String| kinds.iter().any(|kind| a.starts_with(kind));
            answers.into_iter().filter(kept).collect()
        };
        let base_of_b = only(answers(&m, A), &["def", "uses"]);
        let base_of_stable = only(answers(&m, R), &["log", "blame"]);

        let plan = plan_newest(&m, 1).unwrap();
        assert!(!plan.delete.is_empty());
        assert!(plan.delete.iter().all(|n| record(&m).contains(n)));
        assert_eq!(plan.list.rows.len(), 4);
        apply(&mut m, &plan);

        // Every permalink shows the same bytes as before.
        assert_eq!(source(&m), before);
        // The latest commits answer as before.
        assert_eq!([answers(&m, B), answers(&m, R2)], latest);
        // A keeps the indexes that those of B are laid over. Its history
        // and line index, which B replaced, are gone. (Its small Kbuild
        // index stays as well: it lies in chunks that stay anyway.)
        assert_eq!(tags(&m, A), ["defs", "kbuild", "uses", "uses.paths"]);
        let after = answers(&m, A);
        for gone in ["no history", "no lines"] {
            assert!(after.contains(&gone.to_string()), "{gone}: {after:?}");
        }
        assert_eq!(only(after, &["def", "uses"]), base_of_b);
        // R keeps the indexes that those of B continue into.
        assert_eq!(tags(&m, R), ["history", "lines"]);
        let after = answers(&m, R);
        assert!(after.contains(&"def not found: definition index of r".to_string()));
        assert!(after.contains(&"uses not found: index of uses of r".to_string()));
        assert_eq!(only(after, &["log", "blame"]), base_of_stable);
        // No tag left in the list names a deleted chunk.
        let list = Site::open(&m).unwrap();
        assert!(roots(&plan.list).iter().all(|n| !plan.delete.contains(n)));
        for row in list.releases() {
            for name in families(row) {
                for (offset, len) in reach(&list, row, name).unwrap() {
                    assert!(!plan.deletes(offset, len), "{} {name}", row.commit);
                }
            }
        }

        // A second run finds nothing more to do.
        let again = plan_newest(&m, 1).unwrap();
        assert_eq!(again.delete, []);
        assert_eq!(again.dropped, []);
        assert_eq!(again.list, plan.list);
        assert_eq!(again.index, plan.index);
    }

    /// Searches the text index of `commit` and counts the lines found.
    fn found(m: &Memory, commit: &str, needle: &str) -> Result<usize> {
        let site = Site::open(m)?;
        let release = site.release(commit)?;
        let page = release.text_index()?.search(needle.as_bytes(), None, 10)?;
        Ok(page.hits.len())
    }

    fn text_built(bodies: &[&str]) -> kex_text::Built {
        kex_text::index(kex_text::Options::default(), |add| {
            bodies.iter().for_each(|body| add(body.as_bytes()));
            Ok::<(), ()>(())
        })
        .unwrap()
    }

    fn text_entry(writer: &mut Writer<Memory>, path: &str, body: &str) -> Entry {
        Entry {
            path: path.into(),
            at: writer.append(body.as_bytes()).unwrap(),
            lines: 1,
            kind: "text",
        }
    }

    #[test]
    fn the_text_index_of_an_older_commit_goes_and_the_latest_one_answers() {
        let mut writer = Writer::create(Memory::default(), CHUNK).unwrap();
        for (commit, body) in [(A, "int older_name;\n"), (B, "int latest_name;\n")] {
            let entries = vec![text_entry(&mut writer, "a.c", body)];
            let extra = writer.text(commit, &entries, &text_built(&[body])).unwrap();
            writer.release("m", commit, &entries, &extra).unwrap();
        }
        let mut m = writer.finish().unwrap();
        let before = source(&m);
        assert_eq!(found(&m, A, "older_name").unwrap(), 1);

        let plan = plan_newest(&m, 1).unwrap();
        assert!(!plan.delete.is_empty());
        assert_eq!(plan.dropped, [(A.to_string(), "text".to_string())]);
        apply(&mut m, &plan);
        assert_eq!(source(&m), before);
        assert_eq!(tags(&m, A), Vec::<String>::new());
        assert_eq!(tags(&m, B), ["text"]);
        assert!(matches!(
            found(&m, A, "older_name"),
            Err(Error::NotFound(_))
        ));
        assert_eq!(found(&m, B, "latest_name").unwrap(), 1);
        assert_eq!(found(&m, B, "older_name").unwrap(), 0);
        assert!(stale_record(&format!("build/text/{A}"), &plan.list));
        assert!(!stale_record(&format!("build/text/{B}"), &plan.list));
    }

    #[test]
    fn a_text_index_stays_while_a_kept_commit_is_laid_over_it() {
        // A has a full index. B and then R2 change b.c and share the rest
        // with A.
        let mut writer = Writer::create(Memory::default(), CHUNK).unwrap();
        let shared = text_entry(&mut writer, "a.c", "int shared_name;\n");
        let first = text_entry(&mut writer, "b.c", "int first_name;\n");
        let entries = vec![shared.clone(), first];
        let built = text_built(&["int shared_name;\n", "int first_name;\n"]);
        let extra = writer.text(A, &entries, &built).unwrap();
        writer.release("m", A, &entries, &extra).unwrap();
        for (commit, body) in [(B, "int second_name;\n"), (R2, "int third_name;\n")] {
            let changed = vec![text_entry(&mut writer, "b.c", body)];
            let entries = vec![shared.clone(), changed[0].clone()];
            let (delta, files) = text::Delta::between(
                &[("1", "a.c"), ("2", "b.c")],
                &[("1", "a.c"), (commit, "b.c")],
            );
            assert_eq!(files, [1]);
            let extra = writer
                .text_delta(A, commit, &delta, &changed, &text_built(&[body]))
                .unwrap();
            writer.release("m", commit, &entries, &extra).unwrap();
        }
        let mut m = writer.finish().unwrap();
        let before = source(&m);
        assert_eq!(found(&m, B, "second_name").unwrap(), 1);

        let plan = plan_newest(&m, 1).unwrap();
        assert!(!plan.delete.is_empty());
        apply(&mut m, &plan);
        assert_eq!(source(&m), before);
        // The latest commit answers from both indexes.
        assert_eq!(tags(&m, R2), ["text", "text.d.files", "text.d"]);
        assert_eq!(found(&m, R2, "shared_name").unwrap(), 1);
        assert_eq!(found(&m, R2, "third_name").unwrap(), 1);
        assert_eq!(found(&m, R2, "first_name").unwrap(), 0);
        // The index under it stays whole, and the one between them goes.
        assert_eq!(tags(&m, A), ["text"]);
        assert_eq!(found(&m, A, "first_name").unwrap(), 1);
        assert_eq!(tags(&m, B), Vec::<String>::new());
        assert!(!stale_record(&format!("build/text/{A}"), &plan.list));
    }

    fn letter(time: i64, id: &str, parent: Option<&str>) -> kex_mail::index::Record {
        kex_mail::index::Record {
            time,
            id: id.into(),
            parent: parent.map(str::to_string),
            from: "A <a@example.org>".into(),
            subject: "[PATCH] thing".into(),
        }
    }

    #[test]
    fn the_mail_index_stays_on_the_latest_commit_and_goes_from_an_older_one() {
        let mut m = store();
        // Far more than a chunk, so that the old index has chunks of its own.
        let old: Vec<_> = (0..400)
            .map(|n| letter(n * 86_400, &format!("old{n}@example.org"), None))
            .collect();
        m.pack_mail(A, old);
        m.pack_mail(
            B,
            vec![
                letter(1, "new@example.org", None),
                letter(2, "re@example.org", Some("new@example.org")),
            ],
        );
        let before = source(&m);
        let thread = |m: &Memory| {
            let site = Site::open(m).unwrap();
            let index = mail::Mail::of(&site, m).unwrap();
            index.thread("re@example.org").unwrap()
        };
        // B is first in the list, so its index is the one of the site.
        let asked = thread(&m);
        assert_eq!(asked.len(), 2);

        let plan = plan_newest(&m, 1).unwrap();
        assert!(
            plan.dropped
                .contains(&(A.to_string(), mail::TAG.to_string()))
        );
        assert!(!plan.delete.is_empty());
        apply(&mut m, &plan);
        assert_eq!(source(&m), before);
        assert!(tags(&m, B).contains(&mail::TAG.to_string()));
        assert!(!tags(&m, A).contains(&mail::TAG.to_string()));
        assert_eq!(thread(&m), asked);
        let again = plan_newest(&m, 1).unwrap();
        assert_eq!((again.delete, again.dropped), (vec![], vec![]));
    }

    #[test]
    fn the_newest_commits_of_a_series_keep_every_index() {
        let mut m = store();
        let all = [
            answers(&m, A),
            answers(&m, B),
            answers(&m, R),
            answers(&m, R2),
        ];
        let before = source(&m);
        let plan = plan_newest(&m, 2).unwrap();
        assert_eq!(plan.dropped, []);
        apply(&mut m, &plan);
        assert_eq!(source(&m), before);
        assert_eq!(
            [
                answers(&m, A),
                answers(&m, B),
                answers(&m, R),
                answers(&m, R2)
            ],
            all
        );
    }

    #[test]
    fn a_series_that_is_not_tracked_keeps_only_what_others_are_built_on() {
        let mut m = store();
        let before = source(&m);
        let latest = answers(&m, B);
        let site = Site::open(&m).unwrap();
        let kept = newest(site.releases(), 1, |name| name != "r");
        assert_eq!(kept, [true, false, false, false]);
        let plan = plan(&site, &record(&m), &kept).unwrap();
        apply(&mut m, &plan);
        assert_eq!(source(&m), before);
        assert_eq!(answers(&m, B), latest);
        // The latest commit of the series has nothing anyone is built on.
        assert_eq!(tags(&m, R2), Vec::<String>::new());
        assert_eq!(tags(&m, R), ["history", "lines"]);
        assert_eq!(tags(&m, A), ["defs", "kbuild", "uses", "uses.paths"]);
    }

    #[test]
    fn nothing_is_deleted_without_a_record_of_index_chunks() {
        let m = store();
        let site = Site::open(&m).unwrap();
        let all = newest(site.releases(), 1, |_| true);
        let plan = plan(&site, &BTreeSet::new(), &all).unwrap();
        assert_eq!(plan.delete, []);
        assert_eq!(plan.dropped, []);
        assert_eq!(plan.list.rows, site.releases());
    }

    #[test]
    fn a_tag_without_a_rule_stops_the_plan_for_a_kept_commit() {
        let mut m = store();
        let retag = |m: &mut Memory, commit: &str| {
            let text = String::from_utf8(m.get("releases").unwrap()).unwrap();
            let mut list = site::parse_releases(&text).unwrap();
            let row = list.rows.iter_mut().find(|r| r.commit == commit).unwrap();
            let at = row.dirs;
            row.extra.push(("future.index".into(), at));
            m.put("releases", site::format_releases(&list).as_bytes())
                .unwrap();
        };
        // On an old commit the unknown index is dropped with the others.
        retag(&mut m, A);
        let old = plan_newest(&m, 1).unwrap();
        assert!(
            old.dropped
                .contains(&(A.to_string(), "future.index".to_string()))
        );
        // On the latest commit nobody can tell what it needs.
        retag(&mut m, B);
        let failed = plan_newest(&m, 1).unwrap_err();
        assert!(matches!(failed, Error::Data(text) if text.contains("future.index")));
    }

    #[test]
    fn a_kept_index_that_cannot_be_read_stops_the_plan() {
        let mut m = store();
        let site = Site::open(&m).unwrap();
        let root = site.releases().iter().find(|r| r.commit == B).unwrap();
        let at = root.extra.iter().find(|e| e.0 == defs::TAG).unwrap().1;
        m.objects.remove(&site::chunk_key(at.offset / CHUNK));
        assert!(plan_newest(&m, 1).is_err());
    }

    #[test]
    fn stale_records_are_those_of_commits_without_a_full_index() {
        let mut m = store();
        let list = |m: &Memory| Site::open(m).unwrap().list.clone();
        for kind in ["uses", "defs"] {
            let key = |commit: &str| format!("build/{kind}/{commit}");
            assert!(!stale_record(&key(A), &list(&m)));
            // The index of B is laid over that of A, so nothing is laid
            // over the index of B.
            assert!(stale_record(&key(B), &list(&m)));
            assert!(stale_record(&key(&"9".repeat(40)), &list(&m)));
        }
        assert!(!stale_record("build/blobs", &list(&m)));
        assert!(!stale_record(RECORD, &list(&m)));
        let plan = plan_newest(&m, 1).unwrap();
        apply(&mut m, &plan);
        for kind in ["uses", "defs"] {
            let key = |commit: &str| format!("build/{kind}/{commit}");
            assert!(!stale_record(&key(A), &list(&m)));
            assert!(stale_record(&key(R), &list(&m)));
            assert!(!stale_record(&key(R2), &list(&m)));
        }
    }
}
