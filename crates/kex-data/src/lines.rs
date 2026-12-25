//! The commit that last changed each line of a file, read through a
//! [`Store`].
//!
//! An index is a root and its shards (see `kex_lines::index`). Like the
//! history index it is stored in one of two ways:
//!
//! - in the pack: the shards one after another and the root right after
//!   the last shard, with the root's location in the release list under
//!   the tag [`TAG`];
//! - beside the pack: the root in `<name>/lines.z` and the shards in
//!   `<name>/lines.pack`.
//!
//! The index of a stable release holds only the files changed since its
//! base release, and marks the lines the base already had. [`Lines::of`]
//! also opens the index of the base release and looks those lines up there.

use crate::history::unzip;
use crate::{Error, Memory, Result, Sink, Site, Store, Writer};
use kex_format::site::{self, Location};
use kex_history::index::Span;
use kex_lines::index::{self, Blamed, MAX_SHARD, Root, Shard};
use std::cell::RefCell;
use std::rc::Rc;

/// Tag of the line index root in the release list.
pub const TAG: &str = "lines";

/// Largest decompressed root the reader accepts, in bytes.
const MAX_ROOT: usize = 16 * 1024 * 1024;

/// How many indexes one release may chain through its bases.
const MAX_CHAIN: usize = 8;

/// Where the shards of an index are.
#[derive(Clone, Copy)]
enum Source<'s> {
    /// In `<name>/lines.pack`.
    Files(&'s dyn Store),
    /// In the pack of the site, the first shard at this offset.
    Pack(&'s Site<'s>, u64),
}

/// The line index of one release.
pub struct Lines<'s> {
    source: Source<'s>,
    /// The name the store publishes the release under, such as `v6.12`.
    pub name: String,
    pub root: Root,
    /// The index of the release that [`Root::base`] names.
    base: Option<Box<Lines<'s>>>,
    /// The shard read last: the runs of one file ask for the same one.
    last: RefCell<Option<(usize, Rc<Shard>)>>,
}

/// The lines of a range that one commit changed last.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    /// `None` when the lines are older than the base of the index and no
    /// index of the base says which commit changed them.
    pub commit: Option<String>,
    /// Inclusive line ranges in ascending order, lines counted from 1.
    pub ranges: Vec<(usize, usize)>,
}

pub(crate) fn parse_root(bytes: Vec<u8>, name: &str) -> Result<Root> {
    let text = String::from_utf8(bytes)
        .map_err(|_| Error::Data(format!("{name}: line index is not UTF-8")))?;
    Root::parse(&text).ok_or_else(|| Error::Data(format!("{name}: malformed line index")))
}

/// Adds `range` to the ranges of `commit`.
fn add(changes: &mut Vec<Change>, commit: Option<&str>, range: (usize, usize)) {
    match changes.iter_mut().find(|c| c.commit.as_deref() == commit) {
        Some(change) => change.ranges.push(range),
        None => changes.push(Change {
            commit: commit.map(String::from),
            ranges: vec![range],
        }),
    }
}

impl<'s> Lines<'s> {
    /// Opens the index stored beside the pack for the release called
    /// `name`.
    pub fn open(store: &'s dyn Store, name: &str) -> Result<Self> {
        Self::beside(store, name, store.get(&format!("{name}/lines.z"))?)
    }

    /// [`Lines::open`] with the bytes of the root already read.
    fn beside(store: &'s dyn Store, name: &str, packed: Vec<u8>) -> Result<Self> {
        let root = parse_root(unzip(&packed, MAX_ROOT, "line index")?, name)?;
        Ok(Self {
            source: Source::Files(store),
            name: name.into(),
            root,
            base: None,
            last: RefCell::new(None),
        })
    }

    /// Opens the index stored in the pack with its root at `at`.
    pub fn in_pack(site: &'s Site<'s>, name: &str, at: Location) -> Result<Self> {
        if at.size > MAX_ROOT as u64 {
            return Err(Error::Data(format!(
                "{name}: line index of {} bytes",
                at.size
            )));
        }
        let root = parse_root(site.read(at, &format!("{name}: line index"))?, name)?;
        let first = (at.offset)
            .checked_sub(root.pack_len() as u64)
            .ok_or_else(|| Error::Data(format!("{name}: line index is longer than the pack")))?;
        Ok(Self {
            source: Source::Pack(site, first),
            name: name.into(),
            root,
            base: None,
            last: RefCell::new(None),
        })
    }

    /// The index of one published commit alone, without its base: from the
    /// pack when the release list names one, otherwise from beside the
    /// pack.
    pub fn alone(site: &'s Site<'s>, store: &'s dyn Store, row: &site::Release) -> Result<Self> {
        match Self::found(site, store, row)? {
            Some(lines) => Ok(lines),
            // The error of the store says which file is missing.
            None => Self::open(store, &row.name),
        }
    }

    /// [`Lines::alone`], or `None` when the commit has no index. The root
    /// beside the pack is read once to find that out.
    fn found(
        site: &'s Site<'s>,
        store: &'s dyn Store,
        row: &site::Release,
    ) -> Result<Option<Self>> {
        let tagged = row.extra.iter().find(|(tag, _)| tag == TAG);
        let lines = match tagged {
            Some((_, at)) => Self::in_pack(site, &row.name, *at)?,
            None => match store.get(&format!("{}/lines.z", row.name)) {
                Ok(packed) => Self::beside(store, &row.name, packed)?,
                Err(_) => return Ok(None),
            },
        };
        if lines.root.commit != row.commit {
            return Err(Error::Data(format!(
                "{}: the line index is for commit {}",
                row.name, lines.root.commit
            )));
        }
        Ok(Some(lines))
    }

    /// The index of one published commit, followed by the index of its base
    /// release when the site publishes that commit with an index.
    pub fn of(site: &'s Site<'s>, store: &'s dyn Store, row: &site::Release) -> Result<Self> {
        let mut chain = vec![Self::alone(site, store, row)?];
        while let Some(base) = chain.last().and_then(|l| l.root.base.clone()) {
            if chain.len() == MAX_CHAIN || chain.iter().any(|l| l.root.commit == base) {
                return Err(Error::Data(format!(
                    "{}: the line index has too many bases",
                    row.name
                )));
            }
            let Some(row) = site.releases().iter().find(|r| r.commit == base) else {
                break;
            };
            let Some(lines) = Self::found(site, store, row)? else {
                break;
            };
            chain.push(lines);
        }
        let mut lines = chain.pop().expect("at least one");
        while let Some(mut upper) = chain.pop() {
            upper.base = Some(Box::new(lines));
            lines = upper;
        }
        Ok(lines)
    }

    /// The index of the base release, when [`Lines::of`] found one.
    pub fn base(&self) -> Option<&Lines<'s>> {
        self.base.as_deref()
    }

    /// Names a shard in an error.
    fn what(&self, span: Span) -> String {
        match self.source {
            Source::Files(_) => format!("{}/lines.pack at {}", self.name, span.offset),
            Source::Pack(_, first) => format!(
                "{}: line shard at {}",
                self.name,
                first + span.offset as u64
            ),
        }
    }

    fn shard(&self, span: Span) -> Result<Rc<Shard>> {
        if let Some((offset, shard)) = &*self.last.borrow()
            && *offset == span.offset
        {
            return Ok(shard.clone());
        }
        let what = self.what(span);
        let bytes = match self.source {
            Source::Files(store) => {
                let key = format!("{}/lines.pack", self.name);
                let packed = store.range(&key, span.offset as u64, span.packed as u64)?;
                let bytes = unzip(&packed, span.size.min(MAX_SHARD), &what)?;
                if bytes.len() != span.size {
                    return Err(Error::Data(format!(
                        "{what}: {} bytes, index says {}",
                        bytes.len(),
                        span.size
                    )));
                }
                bytes
            }
            Source::Pack(site, first) => {
                let at = Location {
                    offset: first + span.offset as u64,
                    packed: span.packed as u64,
                    size: span.size as u64,
                };
                site.read(at, &what)?
            }
        };
        let shard = std::str::from_utf8(&bytes)
            .ok()
            .and_then(Shard::parse)
            .ok_or_else(|| Error::Data(format!("{what}: malformed")))?;
        let shard = Rc::new(shard);
        *self.last.borrow_mut() = Some((span.offset, shard.clone()));
        Ok(shard)
    }

    /// Every file of this index alone, without its base, in the order of
    /// the index.
    pub fn files(&self) -> Result<Vec<Blamed>> {
        let mut files = Vec::new();
        for &(_, span) in &self.root.shards {
            let shard = self.shard(span)?;
            files.extend(shard.files.iter().map(|file| shard.blamed(file)));
        }
        Ok(files)
    }

    /// Adds to `changes` who last changed lines `first` to `last` of
    /// `path`, shifting every line number by `shift`: the caller's lines
    /// are the base's lines plus `shift`.
    fn collect(
        &self,
        path: &str,
        (first, last): (usize, usize),
        shift: isize,
        changes: &mut Vec<Change>,
    ) -> Result<()> {
        let missing = || Error::NotFound(format!("line history of {}:{path}", self.name));
        let moved = |n: usize| n.wrapping_add_signed(shift);
        let span = self.root.shard(path);
        let shard = span.map(|span| self.shard(span)).transpose()?;
        let Some((shard, file)) = shard.as_ref().and_then(|s| Some((s, s.file(path)?))) else {
            // An index with a base leaves out the files the base has
            // unchanged, so the base answers for the same lines.
            return match &self.base {
                Some(base) => base.collect(path, (first, last), shift, changes),
                None => Err(missing()),
            };
        };
        let found = shard.changed_by(file, first, last).ok_or_else(|| {
            Error::NotFound(format!(
                "{}:{path}:L{first}-L{last} ({} lines)",
                self.name,
                file.lines()
            ))
        })?;
        for change in &found.changes {
            for &(a, b) in &change.ranges {
                add(changes, Some(change.commit), (moved(a), moved(b)));
            }
        }
        for older in &found.older {
            let unknown = (moved(older.first), moved(older.last));
            // A shard may name any base line, also one with no such range.
            let range = older
                .base_line
                .and_then(|line| Some((line, line.checked_add(older.last - older.first)?)));
            let (Some(base), Some(range)) = (&self.base, range) else {
                add(changes, None, unknown);
                continue;
            };
            let line = range.0;
            // Wraps like `moved`: a shard may name any base line.
            let shift = shift
                .wrapping_add_unsigned(older.first)
                .wrapping_sub_unsigned(line);
            match base.collect(path, range, shift, changes) {
                // The base index does not have these lines after all.
                Err(Error::NotFound(_)) => add(changes, None, unknown),
                other => other?,
            }
        }
        Ok(())
    }

    /// The commits that last changed lines `first` to `last` of `path`, in
    /// the order in which their first line appears. Lines older than the
    /// base are looked up in the index of the base release when
    /// [`Lines::of`] found one.
    pub fn changed_by(&self, path: &str, first: usize, last: usize) -> Result<Vec<Change>> {
        let mut changes = Vec::new();
        self.collect(path, (first, last), 0, &mut changes)?;
        for change in &mut changes {
            change.ranges.sort();
            // Neighbouring pieces of one run that was split on the way.
            let mut joined: Vec<(usize, usize)> = Vec::new();
            for &(a, b) in &change.ranges {
                match joined.last_mut() {
                    Some(last) if last.1.checked_add(1) == Some(a) => last.1 = b,
                    _ => joined.push((a, b)),
                }
            }
            change.ranges = joined;
        }
        changes.sort_by_key(|c| c.ranges[0]);
        Ok(changes)
    }
}

impl<S: Sink> Writer<S> {
    /// Appends a line index to the pack: the shards `texts` in the order of
    /// [`Root::shards`], then the root. Returns the location of the root,
    /// to be stored under the tag [`TAG`]. The spans of `root` are replaced
    /// by where the shards went.
    pub fn lines(&mut self, root: &Root, texts: &[&str]) -> Result<Location> {
        self.index(|writer| writer.lines_in_index(root, texts))
    }

    fn lines_in_index(&mut self, root: &Root, texts: &[&str]) -> Result<Location> {
        if texts.len() != root.shards.len() {
            return Err(Error::Data(format!(
                "a line index of {} shards got {} texts",
                root.shards.len(),
                texts.len()
            )));
        }
        let first = self.end();
        let mut root = root.clone();
        for ((_, span), text) in root.shards.iter_mut().zip(texts) {
            if text.is_empty() || text.len() > MAX_SHARD {
                return Err(Error::Data(format!("a line shard of {} bytes", text.len())));
            }
            let offset = (self.end() - first) as usize;
            let packed = self.append(text.as_bytes())?.packed as usize;
            *span = Span {
                offset,
                packed,
                size: text.len(),
            };
        }
        let text = root
            .write()
            .filter(|text| text.len() <= MAX_ROOT)
            .ok_or_else(|| Error::Data("the line index cannot be published".into()))?;
        let at = self.append(text.as_bytes())?;
        if at.offset - first != root.pack_len() as u64 {
            return Err(Error::Data(
                "the line shards are not next to their index".into(),
            ));
        }
        Ok(at)
    }
}

impl Memory {
    /// Publishes a line index beside the pack for release `name` at
    /// `commit`.
    pub fn publish_lines(
        &mut self,
        name: &str,
        commit: &str,
        base: Option<&str>,
        files: Vec<Blamed>,
    ) {
        let built = index::build(files, 128 * 1024).expect("valid files");
        let mut pack = Vec::new();
        let mut lens = Vec::new();
        for (_, text) in &built.shards {
            let packed = miniz_oxide::deflate::compress_to_vec_zlib(text.as_bytes(), 6);
            lens.push(packed.len());
            pack.extend(packed);
        }
        let root = built
            .root(commit, base, &lens)
            .and_then(|root| root.write())
            .expect("valid root");
        let root = miniz_oxide::deflate::compress_to_vec_zlib(root.as_bytes(), 6);
        self.objects.insert(format!("{name}/lines.z"), root);
        self.objects.insert(format!("{name}/lines.pack"), pack);
    }

    /// Stores a line index for the published commit `commit` in the pack.
    pub fn pack_lines(&mut self, commit: &str, base: Option<&str>, files: Vec<Blamed>) {
        let built = index::build(files, 128 * 1024).expect("valid files");
        let texts: Vec<&str> = built.shards.iter().map(|(_, text)| text.as_str()).collect();
        let root = built
            .root(commit, base, &vec![1; texts.len()])
            .expect("valid root");
        let list = String::from_utf8(self.get(site::RELEASES).expect("release list"));
        let list = site::parse_releases(&list.expect("UTF-8")).expect("valid release list");
        let chunks = self.objects.keys().filter(|k| k.starts_with("pack/"));
        let end = chunks.count() as u64 * list.chunk;
        let mut writer = Writer::resume(std::mem::take(self), list, end).expect("resume");
        let at = writer.lines(&root, &texts).expect("lines");
        writer.attach(commit, TAG, at).expect("attach");
        *self = writer.finish().expect("finish");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kex_lines::index::By;

    const HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const STABLE: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn id(n: u8) -> String {
        format!("{n:02x}").repeat(20)
    }

    fn by(n: u8) -> By<String> {
        By::Commit(id(n))
    }

    fn file(path: &str, runs: &[(usize, By<String>)]) -> Blamed {
        Blamed {
            path: path.into(),
            runs: runs.to_vec(),
        }
    }

    fn change(commit: Option<u8>, ranges: &[(usize, usize)]) -> Change {
        Change {
            commit: commit.map(id),
            ranges: ranges.to_vec(),
        }
    }

    /// `a.c` has six lines and `dir/b.c` three.
    fn files() -> Vec<Blamed> {
        vec![
            file(
                "a.c",
                &[(2, by(1)), (1, By::Older(None)), (2, by(2)), (1, by(1))],
            ),
            file("dir/b.c", &[(3, by(2))]),
        ]
    }

    fn store() -> Memory {
        let mut m = Memory::default();
        m.publish_lines("v1", HEAD, Some(&id(9)), files());
        m
    }

    #[test]
    fn answers_which_commits_changed_a_range() {
        let m = store();
        let lines = Lines::open(&m, "v1").unwrap();
        assert_eq!(lines.root.commit, HEAD);
        assert_eq!(lines.root.base, Some(id(9)));
        assert_eq!((lines.root.files, lines.root.lines), (2, 9));
        assert_eq!(
            lines.changed_by("a.c", 1, 6).unwrap(),
            [
                change(Some(1), &[(1, 2), (6, 6)]),
                change(None, &[(3, 3)]),
                change(Some(2), &[(4, 5)]),
            ]
        );
        assert_eq!(
            lines.changed_by("dir/b.c", 2, 2).unwrap(),
            [change(Some(2), &[(2, 2)])]
        );
        for (path, first, last) in [
            ("a.c", 0, 1),
            ("a.c", 6, 7),
            ("a.c", 3, 2),
            ("a", 1, 1),
            ("dir", 1, 1),
            ("zzz", 1, 1),
            ("", 1, 1),
        ] {
            let got = lines.changed_by(path, first, last);
            assert!(
                matches!(got, Err(Error::NotFound(_))),
                "{path} {first} {last}"
            );
        }
    }

    #[test]
    fn a_missing_or_damaged_index_is_a_data_error() {
        let m = store();
        assert!(matches!(Lines::open(&m, "v2"), Err(Error::Data(_))));

        let mut cut = store();
        cut.objects.get_mut("v1/lines.pack").unwrap().truncate(10);
        let lines = Lines::open(&cut, "v1").unwrap();
        assert!(matches!(lines.changed_by("a.c", 1, 1), Err(Error::Data(_))));

        let mut bad = store();
        bad.objects
            .insert("v1/lines.z".into(), b"not zlib".to_vec());
        assert!(matches!(Lines::open(&bad, "v1"), Err(Error::Data(_))));

        let mut other = store();
        let root = miniz_oxide::deflate::compress_to_vec_zlib(b"kex-lines 2\n", 6);
        other.objects.insert("v1/lines.z".into(), root);
        assert!(matches!(Lines::open(&other, "v1"), Err(Error::Data(_))));
    }

    #[test]
    fn a_root_that_overstates_its_files_still_lists_them() {
        let mut m = store();
        let root = unzip(&m.objects["v1/lines.z"], MAX_ROOT, "root").unwrap();
        let root = String::from_utf8(root).unwrap();
        let root = root.replace("files 2\n", &format!("files {}\n", usize::MAX));
        let root = miniz_oxide::deflate::compress_to_vec_zlib(root.as_bytes(), 6);
        m.objects.insert("v1/lines.z".into(), root);
        let lines = Lines::open(&m, "v1").unwrap();
        assert_eq!(lines.root.files, usize::MAX);
        assert_eq!(lines.files().unwrap(), files());
    }

    /// `v1` at HEAD and `v1.y` at STABLE, which is based on HEAD.
    fn site() -> Memory {
        let text: &[u8] = b"1\n2\n3\n4\n5\n6\n";
        Memory::publish(
            64,
            &[
                (
                    "v1",
                    HEAD,
                    &[("a.c", false, text), ("dir/b.c", false, b"1\n2\n3\n")],
                ),
                (
                    "v1.y",
                    STABLE,
                    &[("a.c", false, text), ("dir/b.c", false, b"1\n2\n3\n")],
                ),
            ],
        )
    }

    /// In the stable release `a.c` got two new lines at the top (commit
    /// 5) and lost its old line 2; then come the base's lines 3 to 6, with
    /// one line by commit 6 before the last of them.
    fn stable_files() -> Vec<Blamed> {
        vec![file(
            "a.c",
            &[
                (2, by(5)),
                (1, By::Older(Some(1))),
                (3, By::Older(Some(3))),
                (1, by(6)),
                (1, By::Older(Some(6))),
                (1, By::Older(None)),
            ],
        )]
    }

    fn row<'a>(site: &'a Site, name: &str) -> &'a site::Release {
        site.releases().iter().find(|r| r.name == name).unwrap()
    }

    #[test]
    fn an_index_in_the_pack_answers_like_one_beside_it() {
        let mut m = site();
        m.pack_lines(HEAD, Some(&id(9)), files());
        let site = Site::open(&m).unwrap();
        let v1 = row(&site, "v1");
        assert!(v1.extra.iter().any(|(tag, _)| tag == TAG));
        let lines = Lines::of(&site, &m, v1).unwrap();
        assert!(lines.base().is_none());
        assert_eq!(
            lines.changed_by("a.c", 2, 4).unwrap(),
            [
                change(Some(1), &[(2, 2)]),
                change(None, &[(3, 3)]),
                change(Some(2), &[(4, 4)]),
            ]
        );
        let none = lines.changed_by("b.c", 1, 1);
        assert!(matches!(none, Err(Error::NotFound(_))));
        // A release without an index is a data error.
        let stable = Lines::of(&site, &m, row(&site, "v1.y"));
        assert!(matches!(stable, Err(Error::Data(_))));

        // The tag wins over files beside the pack.
        let mut both = m;
        both.publish_lines("v1", STABLE, None, files());
        let site = Site::open(&both).unwrap();
        assert!(Lines::of(&site, &both, row(&site, "v1")).is_ok());
        // An index for another commit is refused.
        both.publish_lines("v1.y", HEAD, None, files());
        let site = Site::open(&both).unwrap();
        let wrong = Lines::of(&site, &both, row(&site, "v1.y"));
        assert!(matches!(wrong, Err(Error::Data(_))));
    }

    #[test]
    fn older_lines_are_looked_up_in_the_index_of_the_base_release() {
        let mut m = site();
        m.pack_lines(HEAD, None, files());
        m.pack_lines(STABLE, Some(HEAD), stable_files());
        let site = Site::open(&m).unwrap();
        let stable = row(&site, "v1.y");
        let lines = Lines::of(&site, &m, stable).unwrap();
        assert_eq!(lines.base().unwrap().root.commit, HEAD);
        // Stable lines 3 to 8 are the base's lines 1, 3, 4, 5, (new), 6.
        assert_eq!(
            lines.changed_by("a.c", 1, 9).unwrap(),
            [
                change(Some(5), &[(1, 2)]),
                change(Some(1), &[(3, 3), (8, 8)]),
                change(None, &[(4, 4), (9, 9)]),
                change(Some(2), &[(5, 6)]),
                change(Some(6), &[(7, 7)]),
            ]
        );
        assert_eq!(
            lines.changed_by("a.c", 6, 6).unwrap(),
            [change(Some(2), &[(6, 6)])]
        );
        // A file the stable index leaves out is the base's file.
        assert_eq!(
            lines.changed_by("dir/b.c", 1, 3).unwrap(),
            [change(Some(2), &[(1, 3)])]
        );
        assert!(matches!(
            lines.changed_by("dir/b.c", 1, 4),
            Err(Error::NotFound(_))
        ));
        assert!(matches!(
            lines.changed_by("none", 1, 1),
            Err(Error::NotFound(_))
        ));

        // Without the base's index the older lines stay unnamed.
        let alone = Lines::alone(&site, &m, stable).unwrap();
        assert_eq!(
            alone.changed_by("a.c", 3, 7).unwrap(),
            [change(None, &[(3, 6)]), change(Some(6), &[(7, 7)])]
        );
        assert!(matches!(
            alone.changed_by("dir/b.c", 1, 1),
            Err(Error::NotFound(_))
        ));
    }

    #[test]
    fn a_base_that_lacks_the_lines_leaves_them_unnamed() {
        let mut m = site();
        m.pack_lines(HEAD, None, vec![file("a.c", &[(2, by(1))])]);
        m.pack_lines(STABLE, Some(HEAD), stable_files());
        let site = Site::open(&m).unwrap();
        let stable = row(&site, "v1.y");
        let lines = Lines::of(&site, &m, stable).unwrap();
        assert_eq!(
            lines.changed_by("a.c", 3, 6).unwrap(),
            [change(Some(1), &[(3, 3)]), change(None, &[(4, 6)])]
        );

        // A base line no file can have is not found in the base either.
        let far = 1 << (usize::BITS - 1);
        let mut m = self::site();
        m.pack_lines(HEAD, None, files());
        let runs = [(2, By::Older(Some(far))), (1, by(5))];
        m.pack_lines(STABLE, Some(HEAD), vec![file("a.c", &runs)]);
        let site = Site::open(&m).unwrap();
        let lines = Lines::of(&site, &m, row(&site, "v1.y")).unwrap();
        assert_eq!(
            lines.changed_by("a.c", 2, 3).unwrap(),
            [change(None, &[(2, 2)]), change(Some(5), &[(3, 3)])]
        );

        // An index that names itself as its base is refused.
        let mut circle = self::site();
        circle.publish_lines("v1", HEAD, Some(HEAD), files());
        let site = Site::open(&circle).unwrap();
        let lines = Lines::of(&site, &circle, row(&site, "v1"));
        assert!(matches!(lines, Err(Error::Data(_))));
    }
}
