//! Commit history, mail links and commit relations of one release, read
//! through a [`Store`].
//!
//! An index is a root and its shards (see `kex_history::index`). It is
//! stored in one of two ways:
//!
//! - in the pack: the shards one after another and the root right after
//!   the last shard, with the root's location in the release list under
//!   the tag [`TAG`];
//! - beside the pack: the root in `<name>/history.z` and the shards in
//!   `<name>/history.pack`.
//!
//! The index of a stable release holds only the commits its base release
//! lacks. [`History::of`] also opens the index of the base release, and
//! every question is then answered from both.

use crate::{Error, Memory, Result, Sink, Site, Store, Writer};
use kex_format::site::{self, Location};
use kex_history::build::{self, Options};
use kex_history::index::{Commit, MAX_SHARD, MIN_PREFIX, Root, Shard, Span, find_mail, hex};

/// Tag of the history root in the release list.
pub const TAG: &str = "history";

/// Largest decompressed root the reader accepts, in bytes.
const MAX_ROOT: usize = 16 * 1024 * 1024;

/// How many indexes one release may chain through its bases.
const MAX_CHAIN: usize = 8;

/// Decompresses an object stored beside the pack, of at most `limit` bytes.
pub(crate) fn unzip(bytes: &[u8], limit: usize, what: &str) -> Result<Vec<u8>> {
    miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(bytes, limit)
        .map_err(|e| Error::Data(format!("{what}: {e}")))
}

/// Where the shards of an index are.
#[derive(Clone, Copy)]
enum Source<'s> {
    /// In `<name>/history.pack`.
    Files(&'s dyn Store),
    /// In the pack of the site, the first shard at this offset.
    Pack(&'s Site<'s>, u64),
}

/// The history index of one release.
pub struct History<'s> {
    source: Source<'s>,
    /// The name the store publishes the release under, such as `v6.12`.
    pub name: String,
    pub root: Root,
    /// The index of the release that [`Root::base`] names.
    base: Option<Box<History<'s>>>,
}

/// The commits that changed one file.
#[derive(Debug, PartialEq, Eq)]
pub struct FileLog {
    /// How many indexed commits changed the file.
    pub total: usize,
    /// The newest of them, newest first.
    pub commits: Vec<Commit>,
}

pub(crate) fn parse_root(bytes: Vec<u8>, name: &str) -> Result<Root> {
    let text = String::from_utf8(bytes)
        .map_err(|_| Error::Data(format!("{name}: history index is not UTF-8")))?;
    Root::parse(&text).ok_or_else(|| Error::Data(format!("{name}: malformed history index")))
}

impl<'s> History<'s> {
    /// Opens the index stored beside the pack for the release called
    /// `name`.
    pub fn open(store: &'s dyn Store, name: &str) -> Result<Self> {
        Self::beside(store, name, store.get(&format!("{name}/history.z"))?)
    }

    /// [`History::open`] with the bytes of the root already read.
    fn beside(store: &'s dyn Store, name: &str, packed: Vec<u8>) -> Result<Self> {
        let root = parse_root(unzip(&packed, MAX_ROOT, "history index")?, name)?;
        Ok(Self {
            source: Source::Files(store),
            name: name.into(),
            root,
            base: None,
        })
    }

    /// Opens the index stored in the pack with its root at `at`.
    pub fn in_pack(site: &'s Site<'s>, name: &str, at: Location) -> Result<Self> {
        if at.size > MAX_ROOT as u64 {
            return Err(Error::Data(format!(
                "{name}: history index of {} bytes",
                at.size
            )));
        }
        let root = parse_root(site.read(at, &format!("{name}: history index"))?, name)?;
        let first = (at.offset)
            .checked_sub(root.pack_len() as u64)
            .ok_or_else(|| Error::Data(format!("{name}: history index is longer than the pack")))?;
        Ok(Self {
            source: Source::Pack(site, first),
            name: name.into(),
            root,
            base: None,
        })
    }

    /// The index of one published commit alone, without its base: from the
    /// pack when the release list names one, otherwise from beside the
    /// pack. A commit without an index is [`Error::NotFound`]: older
    /// commits of a series lose theirs (see `docs/retention.md`).
    pub fn alone(site: &'s Site<'s>, store: &'s dyn Store, row: &site::Release) -> Result<Self> {
        let tagged = row.extra.iter().find(|(tag, _)| tag == TAG);
        let missing =
            || Error::NotFound(format!("history index of {} at {}", row.name, row.commit));
        let history = match tagged {
            Some((_, at)) => Self::in_pack(site, &row.name, *at)?,
            None => {
                let Ok(packed) = store.get(&format!("{}/history.z", row.name)) else {
                    return Err(missing());
                };
                let beside = Self::beside(store, &row.name, packed)?;
                // The files beside the pack belong to the latest commit of
                // the name.
                if beside.root.commit != row.commit {
                    return Err(missing());
                }
                beside
            }
        };
        if history.root.commit != row.commit {
            return Err(Error::Data(format!(
                "{}: the history index is for commit {}",
                row.name, history.root.commit
            )));
        }
        Ok(history)
    }

    /// The index of one published commit, followed by the index of its base
    /// release when the site publishes that commit with an index.
    pub fn of(site: &'s Site<'s>, store: &'s dyn Store, row: &site::Release) -> Result<Self> {
        let mut chain = vec![Self::alone(site, store, row)?];
        while let Some(base) = chain.last().and_then(|h| h.root.base.clone()) {
            if chain.len() == MAX_CHAIN || chain.iter().any(|h| h.root.commit == base) {
                return Err(Error::Data(format!(
                    "{}: the history index has too many bases",
                    row.name
                )));
            }
            let Some(row) = site.releases().iter().find(|r| r.commit == base) else {
                break;
            };
            match Self::alone(site, store, row) {
                Ok(history) => chain.push(history),
                Err(Error::NotFound(_)) => break,
                Err(e) => return Err(e),
            }
        }
        let mut history = chain.pop().expect("at least one");
        while let Some(mut upper) = chain.pop() {
            upper.base = Some(Box::new(history));
            history = upper;
        }
        Ok(history)
    }

    /// The index of the base release, when [`History::of`] found one.
    pub fn base(&self) -> Option<&History<'s>> {
        self.base.as_deref()
    }

    /// This index and then its bases.
    fn levels(&self) -> impl Iterator<Item = &History<'s>> {
        std::iter::successors(Some(self), |h| h.base())
    }

    fn shard_text(&self, span: Span) -> Result<String> {
        let bytes = match self.source {
            Source::Files(store) => {
                let key = format!("{}/history.pack", self.name);
                let packed = store.range(&key, span.offset as u64, span.packed as u64)?;
                let what = format!("{key} at {}", span.offset);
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
                site.read(at, &self.what(span))?
            }
        };
        String::from_utf8(bytes).map_err(|_| Error::Data(format!("{}: not UTF-8", self.what(span))))
    }

    /// Names a shard in an error.
    fn what(&self, span: Span) -> String {
        match self.source {
            Source::Files(_) => format!("{}/history.pack at {}", self.name, span.offset),
            Source::Pack(_, first) => format!(
                "{}: history shard at {}",
                self.name,
                first + span.offset as u64
            ),
        }
    }

    fn shard(&self, span: Span) -> Result<Shard> {
        let text = self.shard_text(span)?;
        Shard::parse(&text).ok_or_else(|| Error::Data(format!("{}: malformed", self.what(span))))
    }

    fn own_log(&self, path: &str) -> Result<Option<FileLog>> {
        let Some(span) = self.root.path_shard(path) else {
            return Ok(None);
        };
        let shard = self.shard(span)?;
        Ok(shard.path(path).map(|log| FileLog {
            total: log.total,
            commits: log
                .commits
                .iter()
                .map(|&n| shard.commits[n].clone())
                .collect(),
        }))
    }

    /// The commits that changed exactly `path`, newest first: those of this
    /// release, then those of its bases, at most [`Root::per_path`] in all.
    pub fn log(&self, path: &str) -> Result<FileLog> {
        let mut all: Option<FileLog> = None;
        for level in self.levels() {
            if let Some(log) = level.own_log(path)? {
                let all = all.get_or_insert(FileLog {
                    total: 0,
                    commits: Vec::new(),
                });
                all.total = all.total.saturating_add(log.total);
                all.commits.extend(log.commits);
            }
        }
        let mut all =
            all.ok_or_else(|| Error::NotFound(format!("history of {}:{path}", self.name)))?;
        all.commits.truncate(self.root.per_path);
        Ok(all)
    }

    fn prefix(&self, prefix: &str) -> Result<()> {
        if (MIN_PREFIX..=40).contains(&prefix.len()) && hex(prefix) {
            Ok(())
        } else {
            Err(Error::NotFound(format!(
                "commit {prefix}: an ID is {MIN_PREFIX} to 40 lowercase hex digits"
            )))
        }
    }

    fn own_commits(&self, prefix: &str) -> Result<Vec<Commit>> {
        let Some(span) = self.root.commit_shard(prefix) else {
            return Ok(Vec::new());
        };
        let shard = self.shard(span)?;
        Ok(shard
            .commits_with_prefix(prefix)
            .into_iter()
            .cloned()
            .collect())
    }

    /// Every commit whose ID starts with `prefix`, with its relations and
    /// changed paths. Empty when there is none.
    pub fn commits(&self, prefix: &str) -> Result<Vec<Commit>> {
        self.prefix(prefix)?;
        let mut found = Vec::new();
        for level in self.levels() {
            found.extend(level.own_commits(prefix)?);
        }
        Ok(found)
    }

    /// The one commit whose ID starts with `prefix`.
    pub fn commit(&self, prefix: &str) -> Result<Commit> {
        let mut found = self.commits(prefix)?;
        match found.len() {
            1 => Ok(found.pop().expect("one")),
            0 => Err(Error::NotFound(format!("commit {prefix} in {}", self.name))),
            n => Err(Error::NotFound(format!(
                "commit {prefix} is ambiguous in {}: {n} commits",
                self.name
            ))),
        }
    }

    /// The commits of this release that backport a mainline commit whose ID
    /// starts with `prefix`, as (mainline commit, backport).
    pub fn backports(&self, prefix: &str) -> Result<Vec<(String, String)>> {
        self.prefix(prefix)?;
        let mut found = Vec::new();
        for level in self.levels() {
            let Some(span) = level.root.commit_shard(prefix) else {
                continue;
            };
            let shard = level.shard(span)?;
            found.extend(
                shard
                    .backports_of(prefix)
                    .into_iter()
                    .map(|(from, to)| (from.to_string(), to.to_string())),
            );
        }
        Ok(found)
    }

    fn own_mail(&self, id: &str) -> Result<Vec<Commit>> {
        let Some(span) = self.root.mail_shard(id) else {
            return Ok(Vec::new());
        };
        let text = self.shard_text(span)?;
        let ids = find_mail(&text, id)
            .ok_or_else(|| Error::Data(format!("{}: malformed", self.what(span))))?;
        let mut commits = Vec::new();
        for commit in ids {
            let mut found = self.own_commits(commit)?;
            if found.len() != 1 {
                return Err(Error::Data(format!(
                    "mail {id} names commit {commit}, and {} has {} of them",
                    self.name,
                    found.len()
                )));
            }
            commits.extend(found.pop());
        }
        Ok(commits)
    }

    /// The commits that link to the mail with this Message-ID, oldest
    /// first: those of the bases, then those of this release.
    pub fn mail(&self, id: &str) -> Result<Vec<Commit>> {
        let levels: Vec<&History> = self.levels().collect();
        let mut commits = Vec::new();
        for level in levels.into_iter().rev() {
            commits.extend(level.own_mail(id)?);
        }
        if commits.is_empty() {
            return Err(Error::NotFound(format!("mail {id} in {}", self.name)));
        }
        Ok(commits)
    }
}

impl<S: Sink> Writer<S> {
    /// Appends a history index to the pack: the shards `texts` in the order
    /// of [`Root::spans`], then the root. Returns the location of the root,
    /// to be stored under the tag [`TAG`]. The spans of `root` are
    /// replaced by where the shards went.
    pub fn history(&mut self, root: &Root, texts: &[&str]) -> Result<Location> {
        self.index(|writer| writer.history_in_index(root, texts))
    }

    fn history_in_index(&mut self, root: &Root, texts: &[&str]) -> Result<Location> {
        if texts.len() != root.spans().count() {
            return Err(Error::Data(format!(
                "a history index of {} shards got {} texts",
                root.spans().count(),
                texts.len()
            )));
        }
        let first = self.end();
        let mut spans = Vec::with_capacity(texts.len());
        for text in texts {
            if text.len() > MAX_SHARD {
                return Err(Error::Data(format!(
                    "a history shard of {} bytes",
                    text.len()
                )));
            }
            let offset = (self.end() - first) as usize;
            let packed = if text.is_empty() {
                0
            } else {
                self.append(text.as_bytes())?.packed as usize
            };
            spans.push(Span {
                offset,
                packed,
                size: text.len(),
            });
        }
        let mut root = root.clone();
        let mut spans = spans.into_iter();
        for (_, span) in &mut root.path_shards {
            *span = spans.next().expect("counted");
        }
        for span in root.commit_shards.iter_mut().chain(&mut root.mail_shards) {
            *span = spans.next().expect("counted");
        }
        let text = root
            .write()
            .filter(|text| text.len() <= MAX_ROOT)
            .ok_or_else(|| Error::Data("the history index cannot be published".into()))?;
        let at = self.append(text.as_bytes())?;
        if at.offset - first != root.pack_len() as u64 {
            return Err(Error::Data(
                "the history shards are not next to their index".into(),
            ));
        }
        Ok(at)
    }

    /// Stores `at` under `tag` for the published commit `commit`, in place
    /// of what the tag named before.
    pub fn attach(&mut self, commit: &str, tag: &str, at: Location) -> Result<()> {
        let row = (self.list.rows.iter_mut())
            .find(|r| r.commit == commit)
            .ok_or_else(|| Error::NotFound(format!("release {commit}")))?;
        row.extra.retain(|(t, _)| t != tag);
        row.extra.push((tag.to_string(), at));
        if site::parse_releases(&site::format_releases(&self.list)).is_none() {
            return Err(Error::Data(format!(
                "{tag} of {commit} cannot be published"
            )));
        }
        Ok(())
    }
}

impl Memory {
    /// Publishes a history index for release `name` at `commit`, built from
    /// `commits` (newest first). Every path the commits changed gets a log.
    pub fn publish_history(&mut self, name: &str, commit: &str, commits: Vec<Commit>) {
        let options = Options::default();
        let built = build::build(commits, &|_| true, options).expect("valid commits");
        let mut pack = Vec::new();
        let mut lens = Vec::new();
        for text in built.texts() {
            let packed = if text.is_empty() {
                Vec::new()
            } else {
                miniz_oxide::deflate::compress_to_vec_zlib(text.as_bytes(), 6)
            };
            lens.push(packed.len());
            pack.extend(packed);
        }
        let root = built
            .root(commit, None, options.per_path, &lens)
            .and_then(|root| root.write())
            .expect("valid root");
        let root = miniz_oxide::deflate::compress_to_vec_zlib(root.as_bytes(), 6);
        self.objects.insert(format!("{name}/history.z"), root);
        self.objects.insert(format!("{name}/history.pack"), pack);
    }

    /// Stores a history index for the published commit `commit` in the
    /// pack, built from `commits` (newest first) and leaving `base` to the
    /// index of that commit.
    pub fn pack_history(&mut self, commit: &str, base: Option<&str>, commits: Vec<Commit>) {
        let options = Options::default();
        let built = build::build(commits, &|_| true, options).expect("valid commits");
        let texts = built.texts();
        let lens = vec![0; texts.len()];
        let root = built
            .root(commit, base, options.per_path, &lens)
            .expect("valid root");
        let list = String::from_utf8(self.get(site::RELEASES).expect("release list"));
        let list = site::parse_releases(&list.expect("UTF-8")).expect("valid release list");
        let chunks = self.objects.keys().filter(|k| k.starts_with("pack/"));
        let end = chunks.count() as u64 * list.chunk;
        let mut writer = Writer::resume(std::mem::take(self), list, end).expect("resume");
        let at = writer.history(&root, &texts).expect("history");
        writer.attach(commit, TAG, at).expect("attach");
        *self = writer.finish().expect("finish");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kex_history::index::{Kind, Ref, Touch};

    const HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn id(n: u8) -> String {
        format!("{n:02x}").repeat(20)
    }

    fn commit(n: u8, refs: &[(Kind, &str)], paths: &[&str]) -> Commit {
        Commit {
            id: id(n),
            time: i64::from(n) * 86400,
            author: format!("Author {n}"),
            subject: format!("subject {n}"),
            refs: refs
                .iter()
                .map(|(kind, target)| Ref {
                    kind: *kind,
                    target: target.to_string(),
                })
                .collect(),
            paths: paths
                .iter()
                .map(|p| Touch {
                    status: 'M',
                    path: p.to_string(),
                })
                .collect(),
            more_paths: 0,
        }
    }

    fn store() -> Memory {
        let mut m = Memory::publish(64, &[("v1", HEAD, &[("a.c", false, b"x\n")])]);
        let upstream = "f".repeat(40);
        m.publish_history(
            "v1",
            HEAD,
            vec![
                commit(
                    4,
                    &[(Kind::Fixes, &id(2)[..12]), (Kind::Link, "m4@x")],
                    &["a.c"],
                ),
                commit(
                    3,
                    &[(Kind::BackportOf, &upstream), (Kind::Link, "m2@x")],
                    &["b.c"],
                ),
                commit(2, &[(Kind::Link, "m2@x")], &["a.c", "b.c"]),
            ],
        );
        m
    }

    #[test]
    fn answers_logs_commits_mails_and_backports() {
        let m = store();
        let h = History::open(&m, "v1").unwrap();
        assert_eq!(h.root.commit, HEAD);
        let log = h.log("a.c").unwrap();
        assert_eq!(log.total, 2);
        assert_eq!(log.commits[0].id, id(4));
        assert_eq!(log.commits[0].mails(), ["m4@x"]);
        assert_eq!(log.commits[1].id, id(2));
        assert!(matches!(h.log("a"), Err(Error::NotFound(_))));
        assert!(matches!(h.log("zzz"), Err(Error::NotFound(_))));

        let fixed = h.commit(&id(2)[..7]).unwrap();
        assert_eq!(fixed.refs[1].kind, Kind::FixedBy);
        assert_eq!(fixed.refs[1].target, id(4));
        assert_eq!(fixed.paths.len(), 2);
        assert_eq!(h.commit(&id(4)).unwrap().refs[0].target, id(2));
        assert!(matches!(h.commit("0505050"), Err(Error::NotFound(_))));
        assert!(matches!(h.commit("040404"), Err(Error::NotFound(_))));
        assert!(matches!(h.commit("ABCDEF0"), Err(Error::NotFound(_))));

        let linked: Vec<String> = h.mail("m2@x").unwrap().into_iter().map(|c| c.id).collect();
        assert_eq!(linked, [id(2), id(3)]);
        assert!(matches!(h.mail("none@x"), Err(Error::NotFound(_))));

        assert_eq!(h.backports("fffffff").unwrap(), [("f".repeat(40), id(3))]);
        assert_eq!(h.backports(&id(4)).unwrap(), []);
    }

    #[test]
    fn reports_damaged_or_missing_indexes_as_data_errors() {
        let mut m = store();
        let pack = m.objects.get_mut("v1/history.pack").unwrap();
        for byte in pack.iter_mut() {
            *byte ^= 0x55;
        }
        let h = History::open(&m, "v1").unwrap();
        assert!(matches!(h.log("a.c"), Err(Error::Data(_))));
        assert!(matches!(h.commit(&id(2)), Err(Error::Data(_))));
        assert!(matches!(h.mail("m2@x"), Err(Error::Data(_))));
        m.objects.insert("v1/history.z".into(), vec![1, 2, 3]);
        assert!(matches!(History::open(&m, "v1"), Err(Error::Data(_))));
        m.objects.remove("v1/history.z");
        assert!(matches!(History::open(&m, "v1"), Err(Error::Data(_))));
    }

    const STABLE: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    /// `v1` with its index in the pack, and `v1.y` on top of it with only
    /// the commits that `v1` lacks.
    fn chained() -> Memory {
        let mut m = Memory::publish(
            64,
            &[
                ("v1", HEAD, &[("a.c", false, b"x\n")]),
                ("v1.y", STABLE, &[("a.c", false, b"y\n")]),
            ],
        );
        m.pack_history(
            HEAD,
            None,
            vec![
                commit(4, &[(Kind::Link, "m4@x")], &["a.c"]),
                commit(2, &[(Kind::Link, "m2@x")], &["a.c", "b.c"]),
            ],
        );
        let upstream = id(9);
        m.pack_history(
            STABLE,
            Some(HEAD),
            vec![
                commit(
                    6,
                    &[(Kind::BackportOf, &upstream), (Kind::Link, "m2@x")],
                    &["a.c", "new.c"],
                ),
                commit(5, &[(Kind::Fixes, &id(4)[..12])], &["a.c"]),
            ],
        );
        m
    }

    #[test]
    fn reads_an_index_from_the_pack() {
        let m = chained();
        let site = Site::open(&m).unwrap();
        let row = &site.releases().iter().find(|r| r.name == "v1").unwrap();
        assert_eq!(row.extra[0].0, TAG);
        let h = History::of(&site, &m, row).unwrap();
        assert!(h.base().is_none());
        let log = h.log("a.c").unwrap();
        assert_eq!((log.total, log.commits.len()), (2, 2));
        assert_eq!(h.commit(&id(2)[..7]).unwrap().paths.len(), 2);
        assert_eq!(h.mail("m4@x").unwrap()[0].id, id(4));
        assert!(matches!(h.mail("none@x"), Err(Error::NotFound(_))));
        assert!(matches!(h.commit(&id(5)), Err(Error::NotFound(_))));
        // The files beside the pack are not consulted for a tagged release.
        assert!(!m.objects.contains_key("v1/history.z"));
    }

    #[test]
    fn a_stable_release_continues_into_the_index_of_its_base() {
        let m = chained();
        let site = Site::open(&m).unwrap();
        let row = site.releases().iter().find(|r| r.name == "v1.y").unwrap();
        let alone = History::alone(&site, &m, row).unwrap();
        assert_eq!(alone.log("a.c").unwrap().total, 2);
        assert!(matches!(alone.log("b.c"), Err(Error::NotFound(_))));
        assert!(matches!(alone.commit(&id(2)), Err(Error::NotFound(_))));

        let h = History::of(&site, &m, row).unwrap();
        assert_eq!(h.base().unwrap().root.commit, HEAD);
        let log = h.log("a.c").unwrap();
        let ids: Vec<&str> = log.commits.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(log.total, 4);
        assert_eq!(ids, [id(6), id(5), id(4), id(2)]);
        assert_eq!(h.log("b.c").unwrap().total, 1);
        assert_eq!(h.log("new.c").unwrap().total, 1);
        assert!(matches!(h.log("zzz"), Err(Error::NotFound(_))));
        assert_eq!(h.commit(&id(2)).unwrap().subject, "subject 2");
        assert_eq!(h.commit(&id(5)).unwrap().refs[0].kind, Kind::Fixes);
        let linked: Vec<String> = h.mail("m2@x").unwrap().into_iter().map(|c| c.id).collect();
        assert_eq!(linked, [id(2), id(6)]);
        assert_eq!(h.mail("m4@x").unwrap()[0].id, id(4));
        assert_eq!(h.backports(&id(9)[..7]).unwrap(), [(id(9), id(6))]);
    }

    #[test]
    fn a_base_without_an_index_ends_the_chain_and_an_index_for_another_commit_is_none() {
        let mut m = Memory::publish(
            64,
            &[
                ("v1", HEAD, &[("a.c", false, b"x\n")]),
                ("v1.y", STABLE, &[("a.c", false, b"y\n")]),
            ],
        );
        m.pack_history(STABLE, Some(HEAD), vec![commit(5, &[], &["a.c"])]);
        let site = Site::open(&m).unwrap();
        let rows = site.releases();
        let stable = rows.iter().find(|r| r.name == "v1.y").unwrap();
        let h = History::of(&site, &m, stable).unwrap();
        assert!(h.base().is_none());
        assert_eq!(h.log("a.c").unwrap().total, 1);
        // An index beside the pack continues the chain too.
        let mut m2 = Memory {
            objects: m.objects.clone(),
        };
        m2.publish_history("v1", HEAD, vec![commit(2, &[], &["a.c"])]);
        let site2 = Site::open(&m2).unwrap();
        let stable2 = site2.releases().iter().find(|r| r.name == "v1.y").unwrap();
        let h = History::of(&site2, &m2, stable2).unwrap();
        assert_eq!(h.log("a.c").unwrap().total, 2);
        // Files beside the pack for another commit are no index of this one.
        let mut m3 = Memory {
            objects: m.objects.clone(),
        };
        m3.publish_history("v1", STABLE, vec![commit(2, &[], &["a.c"])]);
        let site3 = Site::open(&m3).unwrap();
        let rows3 = site3.releases();
        let base3 = rows3.iter().find(|r| r.name == "v1").unwrap();
        assert!(matches!(
            History::alone(&site3, &m3, base3),
            Err(Error::NotFound(_))
        ));
    }

    #[test]
    fn a_damaged_pack_index_is_a_data_error() {
        let mut m = chained();
        for (key, bytes) in m.objects.iter_mut() {
            // Chunk 0 holds the file contents and listings; the indexes
            // follow in later chunks.
            if key.starts_with("pack/") && key != "pack/0" {
                for byte in bytes.iter_mut() {
                    *byte ^= 0x55;
                }
            }
        }
        let site = Site::open(&m).unwrap();
        let row = site.releases().iter().find(|r| r.name == "v1").unwrap();
        assert!(matches!(History::of(&site, &m, row), Err(Error::Data(_))));
    }
}
