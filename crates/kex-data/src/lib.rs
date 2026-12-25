//! The kex data layer: the same questions the browser asks, answered from
//! the same published files, without any user interface.
//!
//! A [`Store`] hands out bytes by key and range. A [`Site`] is the list of
//! published commits read through a store, and a [`Release`] is one of
//! them. [`Writer`] produces the files that the readers consume.
//! `docs/format.md` describes the layout.

pub mod history;
pub mod lines;
pub mod mail;
pub mod retain;
pub mod text;
pub mod uses;

use kex_format::checked;
use kex_format::defs;
use kex_format::kbuild;
use kex_format::parallel;
use kex_format::site::{self, Location, Releases, number};
use kex_format::text::Text;
use std::fmt;
use std::fs::File as OsFile;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;

pub use kex_format::site::{Child, File};

/// Why a query produced no data. Callers must keep "nothing matches" apart
/// from "the data could not be read".
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The release, path or line does not exist in the published data.
    NotFound(String),
    /// The store failed or returned bytes that contradict the tables.
    Data(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotFound(what) => write!(f, "not found: {what}"),
            Error::Data(what) => write!(f, "data error: {what}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// Where published files come from: a directory, an HTTP origin, a test.
pub trait Store {
    /// The whole object stored under `key`.
    fn get(&self, key: &str) -> Result<Vec<u8>>;
    /// `len` bytes of the object stored under `key`, starting at `offset`.
    fn range(&self, key: &str, offset: u64, len: u64) -> Result<Vec<u8>>;
    /// Each `(key, offset, len)` of `ranges` as [`Store::range`] reads it,
    /// in the order given. A store that waits on a network overrides this
    /// to send the requests side by side.
    fn ranges(&self, ranges: &[(String, u64, u64)]) -> Vec<Result<Vec<u8>>> {
        ranges
            .iter()
            .map(|(key, offset, len)| self.range(key, *offset, *len))
            .collect()
    }
}

/// Where a [`Writer`] puts the files it produces.
pub trait Sink {
    /// Stores `bytes` under `key`, replacing what was there.
    fn put(&mut self, key: &str, bytes: &[u8]) -> Result<()>;
}

/// A data directory on disk, as `kex-build` writes it.
pub struct Directory(pub PathBuf);

impl Directory {
    fn path(&self, key: &str) -> Result<PathBuf> {
        if key.split('/').any(|c| matches!(c, "" | "." | "..")) {
            return Err(Error::Data(format!("unsafe key {key}")));
        }
        Ok(self.0.join(key))
    }
    fn open(&self, key: &str) -> Result<OsFile> {
        OsFile::open(self.path(key)?).map_err(|e| Error::Data(format!("{key}: {e}")))
    }
}

impl Store for Directory {
    fn get(&self, key: &str) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.open(key)?
            .read_to_end(&mut bytes)
            .map_err(|e| Error::Data(format!("{key}: {e}")))?;
        Ok(bytes)
    }
    fn range(&self, key: &str, offset: u64, len: u64) -> Result<Vec<u8>> {
        let mut file = self.open(key)?;
        let fail = |e: std::io::Error| Error::Data(format!("{key} at {offset}+{len}: {e}"));
        // Before the buffer is made: the length may come from damaged data.
        let have = file.metadata().map_err(fail)?.len();
        if len > have.saturating_sub(offset) {
            return Err(fail(std::io::ErrorKind::UnexpectedEof.into()));
        }
        let size = usize::try_from(len).map_err(|_| Error::Data(format!("{key}: {len} bytes")))?;
        let mut bytes = vec![0; size];
        file.seek(SeekFrom::Start(offset))
            .and_then(|_| file.read_exact(&mut bytes))
            .map_err(fail)?;
        Ok(bytes)
    }
}

impl Sink for Directory {
    /// Writes to a temporary name first, so that a reader never sees half
    /// of a file.
    fn put(&mut self, key: &str, bytes: &[u8]) -> Result<()> {
        let path = self.path(key)?;
        let fail = |e: std::io::Error| Error::Data(format!("{key}: {e}"));
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(fail)?;
        }
        let partial = path.with_extension("partial");
        std::fs::write(&partial, bytes).map_err(fail)?;
        std::fs::rename(&partial, &path).map_err(fail)
    }
}

fn inflate(bytes: &[u8], size: u64, what: &str) -> Result<Vec<u8>> {
    let limit = usize::try_from(size).map_err(|_| Error::Data(format!("{what}: {size} bytes")))?;
    let out = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(bytes, limit)
        .map_err(|e| Error::Data(format!("{what}: {e}")))?;
    if out.len() != limit {
        return Err(Error::Data(format!(
            "{what}: {} bytes, expected {size}",
            out.len()
        )));
    }
    Ok(out)
}

/// Most bytes between two objects that [`Site::read_all`] fetches together:
/// fetching the gap costs less than another request.
const GAP: u64 = 32 * 1024;

/// The published commits of one data root.
pub struct Site<'s> {
    store: &'s dyn Store,
    list: Releases,
}

impl<'s> Site<'s> {
    /// Reads and checks the release list.
    pub fn open(store: &'s dyn Store) -> Result<Self> {
        let text = String::from_utf8(store.get(site::RELEASES)?)
            .map_err(|_| Error::Data("release list is not UTF-8".into()))?;
        let list = site::parse_releases(&text)
            .ok_or_else(|| Error::Data("malformed release list".into()))?;
        Ok(Self { store, list })
    }

    /// Every published commit, the latest of each name first.
    pub fn releases(&self) -> &[site::Release] {
        &self.list.rows
    }

    /// Bytes per chunk file.
    pub fn chunk(&self) -> u64 {
        self.list.chunk
    }

    /// The decompressed object at `at`, read chunk by chunk.
    pub fn read(&self, at: Location, what: &str) -> Result<Vec<u8>> {
        self.read_all(&[at], |_| what.to_string())
            .pop()
            .expect("one object asked for")
    }

    /// The decompressed objects at `at`, in the order given, each named by
    /// `what` in its error. Objects that lie within [`GAP`] bytes of each
    /// other in the pack are fetched as one range per chunk, so neighbours
    /// such as the listings of a tree or the files of a directory do not
    /// cost a request each, and the store gets all ranges at once.
    pub fn read_all(
        &self,
        at: &[Location],
        what: impl Fn(usize) -> String,
    ) -> Vec<Result<Vec<u8>>> {
        let end = |at: &Location| at.offset.saturating_add(at.packed);
        let mut order: Vec<usize> = (0..at.len()).collect();
        order.sort_by_key(|&i| at[i].offset);
        // Each run of neighbours: its objects, where it starts in the pack,
        // and its ranges, which follow those of the run before.
        let mut runs: Vec<(&[usize], u64, usize)> = Vec::new();
        let mut ranges = Vec::new();
        let mut rest = order.as_slice();
        while let Some(&first) = rest.first() {
            let start = at[first].offset;
            let mut stop = end(&at[first]);
            let mut run = 1;
            while let Some(next) = rest.get(run).map(|&i| &at[i])
                && next.offset <= stop.saturating_add(GAP)
            {
                stop = stop.max(end(next));
                run += 1;
            }
            let (mut offset, mut left) = (start, stop - start);
            while let Some(piece) = checked::first_piece(offset, left, self.list.chunk) {
                ranges.push((site::chunk_key(piece.chunk), piece.skip, piece.take));
                offset += piece.take;
                left -= piece.take;
            }
            runs.push((&rest[..run], start, ranges.len()));
            rest = &rest[run..];
        }
        let mut pieces = self.store.ranges(&ranges).into_iter();
        let mut out: Vec<Result<Vec<u8>>> = at.iter().map(|_| Ok(Vec::new())).collect();
        let mut taken = 0;
        for (objects, start, until) in runs {
            let span: Result<Vec<Vec<u8>>> = pieces.by_ref().take(until - taken).collect();
            // Most runs lie in one chunk, whose bytes are used as they are.
            let span = span.map(|mut pieces| match pieces.len() {
                1 => pieces.swap_remove(0),
                _ => pieces.concat(),
            });
            taken = until;
            for &i in objects {
                let from = (at[i].offset - start) as usize;
                out[i] = match &span {
                    Ok(span) => span
                        .get(from..from.saturating_add(at[i].packed as usize))
                        .ok_or_else(|| Error::Data(format!("{}: short read", what(i))))
                        .and_then(|packed| inflate(packed, at[i].size, &what(i))),
                    Err(error) => Err(error.clone()),
                };
            }
        }
        out
    }

    fn text(&self, at: Location, what: &str) -> Result<String> {
        String::from_utf8(self.read(at, what)?)
            .map_err(|_| Error::Data(format!("{what}: not UTF-8")))
    }

    /// Finds the commit that `rev` names: a release name (its latest
    /// commit), a full commit ID, or a prefix of at least 7 hex digits that
    /// matches one published commit.
    pub fn release(&self, rev: &str) -> Result<Release<'_>> {
        let rows = &self.list.rows;
        let hex = rev.len() >= 7 && rev.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        let row = match rows.iter().find(|r| r.name == rev) {
            Some(row) => row,
            None if hex => {
                let mut found = rows.iter().filter(|r| r.commit.starts_with(rev));
                match (found.next(), found.next()) {
                    (Some(row), None) => row,
                    (None, _) => return Err(Error::NotFound(format!("release {rev}"))),
                    _ => return Err(Error::NotFound(format!("release {rev} is ambiguous"))),
                }
            }
            None => return Err(Error::NotFound(format!("release {rev}"))),
        };
        let dirs = self.text(row.dirs, &format!("{}: directory table", row.name))?;
        let dirs = site::parse_dirs(&dirs)
            .ok_or_else(|| Error::Data(format!("{}: malformed directory table", row.name)))?
            .into_iter()
            .map(|(path, at)| (path.to_string(), at))
            .collect();
        Ok(Release {
            site: self,
            name: row.name.clone(),
            commit: row.commit.clone(),
            dirs,
            extra: row.extra.clone(),
        })
    }
}

/// One published commit.
pub struct Release<'s> {
    site: &'s Site<'s>,
    /// The name the commit is published under, such as `v6.12`.
    pub name: String,
    commit: String,
    /// Every directory with the location of its listing, sorted by path.
    dirs: Vec<(String, Location)>,
    /// Further objects of the commit by tag, such as the definition table.
    extra: Vec<(String, Location)>,
}

/// One definition candidate of a name (see [`Release::definitions`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Definition {
    pub name: String,
    /// One of [`defs::KINDS`].
    pub kind: &'static str,
    /// Path from the root of the tree.
    pub path: String,
    /// Line of the name, counted from 1.
    pub line: u64,
    /// The `#if` condition of the line as a C preprocessor expression;
    /// empty when the line is unconditional.
    pub condition: String,
}

/// One way Kbuild compiles a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildRule {
    /// One of [`kbuild::ARCHES`], or [`kbuild::EVERY_ARCH`].
    pub arch: &'static str,
    /// The `CONFIG_` condition, in the syntax of [`kbuild::eval`].
    pub condition: String,
    /// The Makefile that names the object, and the line that does.
    pub makefile: String,
    pub line: u64,
}

/// The Kbuild index of a commit, from [`Release::build_rules`].
pub struct BuildRules<'a> {
    release: &'a Release<'a>,
    table: String,
    /// The bucket read last, by its offset.
    bucket: std::cell::RefCell<Option<(u64, String)>>,
}

impl BuildRules<'_> {
    /// The rules of a source file; the file is compiled when any of them
    /// holds. Empty for a file that Kbuild does not compile into the kernel
    /// or a module, such as a header. Reads one bucket, unless it is the
    /// one read last.
    pub fn of(&self, path: &str) -> Result<Vec<BuildRule>> {
        let name = &self.release.name;
        let table = kbuild::parse_table(&self.table)
            .ok_or_else(|| Error::Data(format!("malformed {name}: Kbuild table")))?;
        let Some(at) = kbuild::bucket_of(&table, path) else {
            return Ok(Vec::new());
        };
        let mut held = self.bucket.borrow_mut();
        if held.as_ref().is_none_or(|(offset, _)| *offset != at.offset) {
            let what = format!("{name}: Kbuild rules near {path}");
            *held = Some((at.offset, self.release.site.text(at, &what)?));
        }
        let text = &held.as_ref().expect("just set").1;
        let rows = kbuild::parse_bucket(text)
            .ok_or_else(|| Error::Data(format!("malformed {name}: Kbuild rules near {path}")))?;
        let first = rows.partition_point(|rule| rule.path < path);
        Ok(rows[first..]
            .iter()
            .take_while(|rule| rule.path == path)
            .map(|rule| BuildRule {
                arch: rule.arch,
                condition: rule.condition.into(),
                makefile: rule.makefile.into(),
                line: rule.line,
            })
            .collect())
    }
}

impl Release<'_> {
    /// The Kbuild index of the commit: reads its table. `None` when the
    /// commit has no Kbuild index.
    pub fn build_rules(&self) -> Result<Option<BuildRules<'_>>> {
        let Some(at) = self.object(kbuild::TAG) else {
            return Ok(None);
        };
        let what = format!("{}: Kbuild table", self.name);
        let table = self.site.text(at, &what)?;
        if kbuild::parse_table(&table).is_none() {
            return Err(Error::Data(format!("malformed {what}")));
        }
        Ok(Some(BuildRules {
            release: self,
            table,
            bucket: Default::default(),
        }))
    }

    /// The 40-digit commit ID.
    pub fn commit(&self) -> &str {
        &self.commit
    }

    fn listing(&self, dir: &str, at: Location) -> Result<Vec<Child>> {
        let what = format!("{}:{dir}/", self.name);
        let text = self.site.text(at, &what)?;
        site::parse_listing(dir, &text)
            .ok_or_else(|| Error::Data(format!("{what}: malformed listing")))
    }

    /// The location of the listing of `dir`.
    fn dir(&self, dir: &str) -> Option<Location> {
        let i = self
            .dirs
            .binary_search_by(|row| row.0.as_str().cmp(dir))
            .ok()?;
        Some(self.dirs[i].1)
    }

    /// The immediate children of `dir` (`""` for the root; a trailing slash
    /// is ignored), directories first, each group sorted by name.
    pub fn list(&self, dir: &str) -> Result<Vec<Child>> {
        let dir = dir.trim_end_matches('/');
        let at = self
            .dir(dir)
            .ok_or_else(|| Error::NotFound(format!("{}:{dir}", self.name)))?;
        let mut children = self.listing(dir, at)?;
        children.sort_by_key(|c| matches!(c, Child::File(_)));
        Ok(children)
    }

    /// The path of every directory of the commit, sorted. The root is `""`.
    pub fn directories(&self) -> Vec<&str> {
        self.dirs.iter().map(|(path, _)| path.as_str()).collect()
    }

    /// The listing row for an exact file path.
    pub fn stat(&self, path: &str) -> Result<File> {
        self.stat_all(&[path]).pop().expect("one path asked for")
    }

    /// The listing row for each exact file path of `paths`, in the order
    /// given. Reads the listing of each directory once.
    pub fn stat_all(&self, paths: &[&str]) -> Vec<Result<File>> {
        fn dir_of(path: &str) -> &str {
            path.rsplit_once('/').map_or("", |(dir, _)| dir)
        }
        let mut dirs: Vec<&str> = paths.iter().map(|path| dir_of(path)).collect();
        dirs.sort_unstable();
        dirs.dedup();
        dirs.retain(|dir| self.dir(dir).is_some());
        let at: Vec<Location> = dirs.iter().filter_map(|dir| self.dir(dir)).collect();
        let what = |i: usize| format!("{}:{}/", self.name, dirs[i]);
        let listings: Vec<Result<Vec<Child>>> = self
            .site
            .read_all(&at, what)
            .into_iter()
            .enumerate()
            .map(|(i, bytes)| {
                String::from_utf8(bytes?)
                    .ok()
                    .and_then(|text| site::parse_listing(dirs[i], &text))
                    .ok_or_else(|| Error::Data(format!("{}: malformed listing", what(i))))
            })
            .collect();
        paths
            .iter()
            .map(|path| {
                let missing = || Error::NotFound(format!("{}:{path}", self.name));
                let i = dirs.binary_search(&dir_of(path)).map_err(|_| missing())?;
                let children = listings[i].as_ref().map_err(Error::clone)?;
                children
                    .iter()
                    .find_map(|c| match c {
                        Child::File(f) if f.path == *path => Some(f.clone()),
                        _ => None,
                    })
                    .ok_or_else(missing)
            })
            .collect()
    }

    /// Every file at or below `dir`, directory by directory in path order.
    pub fn walk(&self, dir: &str) -> Result<Vec<File>> {
        let dir = dir.trim_end_matches('/');
        let below = |path: &str| {
            dir.is_empty()
                || path == dir
                || path
                    .strip_prefix(dir)
                    .is_some_and(|rest| rest.starts_with('/'))
        };
        let dirs: Vec<&(String, Location)> = self.dirs.iter().filter(|row| below(&row.0)).collect();
        if dirs.is_empty() {
            return Err(Error::NotFound(format!("{}:{dir}", self.name)));
        }
        let at: Vec<Location> = dirs.iter().map(|row| row.1).collect();
        let what = |i: usize| format!("{}:{}/", self.name, dirs[i].0);
        let mut files = Vec::new();
        for (i, listing) in self.site.read_all(&at, what).into_iter().enumerate() {
            let text = String::from_utf8(listing?)
                .map_err(|_| Error::Data(format!("{}: not UTF-8", what(i))))?;
            let children = site::parse_listing(&dirs[i].0, &text)
                .ok_or_else(|| Error::Data(format!("{}: malformed listing", what(i))))?;
            files.extend(children.into_iter().filter_map(|child| match child {
                Child::File(f) => Some(f),
                Child::Dir(_) => None,
            }));
        }
        Ok(files)
    }

    /// The location of a further object of the commit, such as an index,
    /// by its tag in the release list.
    pub fn object(&self, tag: &str) -> Option<Location> {
        self.extra.iter().find(|(t, _)| t == tag).map(|(_, at)| *at)
    }

    /// Every definition candidate of `name`, sorted by path and line. The
    /// result is empty when nothing defines the name; the error is
    /// [`Error::NotFound`] when the commit has no definition index at all.
    /// Reads the definition table and one bucket; for an index laid over
    /// the index of another commit, also the table and one bucket of the
    /// files that differ, and the list of void paths.
    pub fn definitions(&self, name: &str) -> Result<Vec<Definition>> {
        let at = self
            .object(defs::TAG)
            .ok_or_else(|| Error::NotFound(format!("definition index of {}", self.name)))?;
        let mut found = self.definitions_in(at, name, "")?;
        if let Some(at) = self.object(defs::GONE_TAG) {
            let what = format!("{}: void paths of the definition index", self.name);
            let gone = self.site.text(at, &what)?;
            let gone =
                defs::parse_gone(&gone).ok_or_else(|| Error::Data(format!("malformed {what}")))?;
            found.retain(|def| {
                gone.binary_search_by(|path| path.as_bytes().cmp(def.path.as_bytes()))
                    .is_err()
            });
        }
        if let Some(at) = self.object(defs::DELTA_TAG) {
            found.extend(self.definitions_in(at, name, "changed ")?);
            found.sort_by(|a, b| {
                (a.path.as_bytes(), a.line, a.kind, &a.condition).cmp(&(
                    b.path.as_bytes(),
                    b.line,
                    b.kind,
                    &b.condition,
                ))
            });
        }
        Ok(found)
    }

    /// The rows of `name` in the definition index whose table is at `at`.
    fn definitions_in(&self, at: Location, name: &str, which: &str) -> Result<Vec<Definition>> {
        let what = format!("{}: {which}definition table", self.name);
        let table = self.site.text(at, &what)?;
        let table =
            defs::parse_table(&table).ok_or_else(|| Error::Data(format!("malformed {what}")))?;
        let Some(at) = defs::bucket_of(&table, name) else {
            return Ok(Vec::new());
        };
        let what = format!("{}: {which}definitions near {name}", self.name);
        let bucket = self.site.text(at, &what)?;
        let rows =
            defs::parse_bucket(&bucket).ok_or_else(|| Error::Data(format!("malformed {what}")))?;
        let first = rows.partition_point(|def| def.name < name);
        Ok(rows[first..]
            .iter()
            .take_while(|def| def.name == name)
            .map(|def| Definition {
                name: def.name.into(),
                kind: def.kind,
                path: def.path.into(),
                line: def.line,
                condition: def.condition.into(),
            })
            .collect())
    }

    /// The file's bytes exactly as Git stores them.
    pub fn bytes(&self, file: &File) -> Result<Vec<u8>> {
        self.site.read(file.at, &file.path)
    }

    /// The bytes of each of `files`, in the order given. Files stored next
    /// to each other are fetched together (see [`Site::read_all`]).
    pub fn bytes_all(&self, files: &[File]) -> Vec<Result<Vec<u8>>> {
        let at: Vec<Location> = files.iter().map(|f| f.at).collect();
        self.site.read_all(&at, |i| files[i].path.clone())
    }

    /// The file as lines, decoded the way the browser shows it.
    pub fn text(&self, file: &File) -> Result<Text> {
        Self::decode(file, self.bytes(file)?)
    }

    /// `bytes` as the lines of `file`, checked against its listing row.
    pub fn decode(file: &File, bytes: Vec<u8>) -> Result<Text> {
        let text = Text::decode(file.kind, bytes)
            .ok_or_else(|| Error::Data(format!("{}: not valid {}", file.path, file.kind)))?;
        if text.len() as u64 != file.lines {
            return Err(Error::Data(format!(
                "{}: {} lines, listing says {}",
                file.path,
                text.len(),
                file.lines
            )));
        }
        Ok(text)
    }
}

/// One file of a tree handed to [`Writer::release`].
#[derive(Clone, Debug)]
pub struct Entry {
    /// Path from the root of the tree.
    pub path: String,
    /// Where [`Writer::append`] put the file's bytes.
    pub at: Location,
    pub lines: u64,
    pub kind: &'static str,
}

/// What [`Writer::tables`] wrote for a tree.
pub struct Tables {
    /// The directory table.
    pub dirs: Location,
    /// The listings that were appended, by directory. The listings of the
    /// other directories were in the pack already.
    pub written: Vec<(String, Location)>,
}

/// Appends objects to the pack and publishes trees that refer to them.
///
/// The pack only grows. Chunks that are full are written at once; the last,
/// shorter chunk is written by [`Writer::finish`], and a later build starts
/// in a new chunk, so a chunk file never changes after it is published.
///
/// A chunk file holds either source (files, listings and directory tables,
/// which stay published for good) or indexes (see [`Writer::index`]), never
/// both, so that the chunks of an index nothing names any more can be
/// deleted without touching source. See [`retain`].
pub struct Writer<S: Sink> {
    sink: S,
    list: Releases,
    /// Offset of the next byte to append.
    end: u64,
    /// The bytes of the chunk that is not full yet.
    tail: Vec<u8>,
    /// Whether the next object appended belongs to an index.
    index: bool,
    /// Whether the bytes in `tail` belong to an index.
    tail_index: bool,
    /// The index chunks written since [`Writer::resume`], in order.
    index_chunks: Vec<u64>,
}

/// Compresses an object for the pack and checks that it reads back.
/// `bytes` compressed the way the pack stores an object, for
/// [`Writer::append_packed`]. Checks that reading gives `bytes` back.
pub fn pack(bytes: &[u8]) -> Result<Vec<u8>> {
    let packed = miniz_oxide::deflate::compress_to_vec_zlib(bytes, 6);
    if inflate(&packed, bytes.len() as u64, "compressed object")? != bytes {
        return Err(Error::Data("compression did not round-trip".into()));
    }
    Ok(packed)
}

/// Buckets of an index that [`Writer`] formats and compresses together.
const BATCH: usize = 256;

impl<S: Sink> Writer<S> {
    /// Starts an empty pack cut into chunks of `chunk` bytes.
    pub fn create(sink: S, chunk: u64) -> Result<Self> {
        Self::resume(
            sink,
            Releases {
                chunk,
                rows: Vec::new(),
            },
            0,
        )
    }

    /// Continues a pack whose last byte is just before `end`.
    pub fn resume(sink: S, list: Releases, end: u64) -> Result<Self> {
        let end = checked::sealed_end(end, list.chunk)
            .filter(|_| usize::try_from(list.chunk).is_ok())
            .ok_or_else(|| {
                Error::Data(format!(
                    "cannot continue at {end} with chunks of {}",
                    list.chunk
                ))
            })?;
        Ok(Self {
            sink,
            list,
            end,
            tail: Vec::new(),
            index: false,
            tail_index: false,
            index_chunks: Vec::new(),
        })
    }

    /// Runs `write` and stores every object it appends as part of an
    /// index: in chunk files that hold no source, which [`retain::plan`]
    /// may delete once no kept commit reaches them. Everything a tag of the
    /// release list leads to must be written this way, and nothing else.
    pub fn index<T>(&mut self, write: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let before = std::mem::replace(&mut self.index, true);
        // Now, not at the first object: a writer may note where it starts.
        let result = self.part(true).and_then(|()| write(self));
        // The chunk file ends when source follows, so that indexes written
        // one after another share their chunk files.
        self.index = before;
        result
    }

    /// Ends the chunk file in progress unless it holds the kind of bytes
    /// that come next: source and indexes do not share a chunk file.
    fn part(&mut self, index: bool) -> Result<()> {
        if self.tail_index != index {
            self.flush()?;
            self.tail_index = index;
        }
        Ok(())
    }

    /// Stores the first `len` bytes of the tail as the chunk they belong to.
    /// Stores `len` bytes of the tail from `start`, which is where a chunk
    /// starts.
    fn put_chunk(&mut self, start: usize, len: usize) -> Result<()> {
        let number = (self.end - (self.tail.len() - start) as u64) / self.list.chunk;
        self.sink
            .put(&site::chunk_key(number), &self.tail[start..start + len])?;
        if self.tail_index {
            self.index_chunks.push(number);
        }
        Ok(())
    }

    /// The commits published so far.
    pub fn releases(&self) -> &[site::Release] {
        &self.list.rows
    }

    /// Offset of the next byte to append.
    pub fn end(&self) -> u64 {
        self.end
    }

    /// Where the next object goes: [`Writer::end`], after ending the chunk
    /// file in progress when it holds indexes and source comes next, or
    /// the other way round. For measuring what a step appends.
    pub fn next_offset(&mut self) -> Result<u64> {
        self.part(self.index)?;
        Ok(self.end)
    }

    /// Compresses `bytes`, appends them to the pack and says where they are.
    pub fn append(&mut self, bytes: &[u8]) -> Result<Location> {
        let packed = pack(bytes)?;
        self.append_packed(&packed, bytes.len() as u64)
    }

    /// Appends each of `objects` like [`Writer::append`], in their order,
    /// and compresses them on every available processor. The pack is the
    /// same as when they are appended one by one.
    pub fn append_all<B: AsRef<[u8]> + Sync>(&mut self, objects: &[B]) -> Result<Vec<Location>> {
        let packed = parallel::map(objects.len(), |i| pack(objects[i].as_ref()));
        objects
            .iter()
            .zip(packed)
            .map(|(object, packed)| self.append_packed(&packed?, object.as_ref().len() as u64))
            .collect()
    }

    /// Appends what [`pack`] made of an object of `size` bytes. Packing is
    /// most of the work of [`Writer::append`], and the caller can do it on
    /// other threads.
    pub fn append_packed(&mut self, packed: &[u8], size: u64) -> Result<Location> {
        self.part(self.index)?;
        let at = Location {
            offset: self.end,
            packed: packed.len() as u64,
            size,
        };
        let end = checked::location_end(at.offset, at.packed, at.size, 1)
            .ok_or_else(|| Error::Data(format!("cannot store an object of {size} bytes")))?;
        self.tail.extend(packed);
        self.end = end;
        // The full chunks leave the tail in one move, however many they are.
        let chunk = self.list.chunk as usize;
        let full = self.tail.len() - self.tail.len() % chunk;
        for start in (0..full).step_by(chunk) {
            self.put_chunk(start, chunk)?;
        }
        self.tail.drain(..full);
        Ok(at)
    }

    /// Appends a Kbuild index and returns the location of its table, to be
    /// handed to [`Writer::release`] under the tag [`kbuild::TAG`].
    /// `sorted` must be in the order of [`kbuild::Rule`] without repeats.
    pub fn build_rules<'a>(
        &mut self,
        sorted: impl IntoIterator<Item = kbuild::Rule<'a>>,
    ) -> Result<Location> {
        self.index(|writer| writer.build_rules_in_index(sorted))
    }

    fn build_rules_in_index<'a>(
        &mut self,
        sorted: impl IntoIterator<Item = kbuild::Rule<'a>>,
    ) -> Result<Location> {
        let mut table = String::new();
        let mut bucket = String::new();
        let mut first = "";
        let mut before: Option<kbuild::Rule> = None;
        for rule in sorted {
            if before.is_some_and(|b| b >= rule) {
                return Err(Error::Data(format!(
                    "Kbuild rules of {} are not sorted",
                    rule.path
                )));
            }
            let new_path = before.is_none_or(|b| b.path != rule.path);
            if new_path && !bucket.is_empty() && kbuild::starts_bucket(rule.path) {
                if kbuild::parse_bucket(&bucket).is_none() {
                    return Err(Error::Data(format!(
                        "Kbuild rules before {} cannot be published",
                        rule.path
                    )));
                }
                let at = self.append(bucket.as_bytes())?;
                table.push_str(&kbuild::format_table_row(first, at));
                bucket.clear();
                first = rule.path;
            }
            bucket.push_str(&kbuild::format_rule(&rule));
            if bucket.len() as u64 > checked::MAX_FILE {
                return Err(Error::Data(format!(
                    "too many Kbuild rules near {}",
                    rule.path
                )));
            }
            before = Some(rule);
        }
        if bucket.is_empty() {
            return Err(Error::Data("a Kbuild index needs a rule".into()));
        }
        if kbuild::parse_bucket(&bucket).is_none() {
            return Err(Error::Data("Kbuild rules cannot be published".into()));
        }
        let at = self.append(bucket.as_bytes())?;
        table.push_str(&kbuild::format_table_row(first, at));
        if kbuild::parse_table(&table).is_none() {
            return Err(Error::Data("the Kbuild table cannot be published".into()));
        }
        self.append(table.as_bytes())
    }

    /// Appends a definition index and returns the location of its table,
    /// to be handed to [`Writer::release`] under the tag [`defs::TAG`].
    /// `sorted` must be in the order of [`defs::Def`] without repeats.
    pub fn definitions<'a>(
        &mut self,
        sorted: impl IntoIterator<Item = defs::Def<'a>>,
    ) -> Result<Location> {
        self.index(|writer| writer.definitions_in_index(sorted))
    }

    fn definitions_in_index<'a>(
        &mut self,
        sorted: impl IntoIterator<Item = defs::Def<'a>>,
    ) -> Result<Location> {
        let sorted: Vec<defs::Def> = sorted.into_iter().collect();
        if let Some(pair) = sorted.windows(2).find(|pair| pair[0] >= pair[1]) {
            return Err(Error::Data(format!(
                "definitions of {} are not sorted",
                pair[1].name
            )));
        }
        if sorted.is_empty() {
            return Err(Error::Data("a definition index needs a definition".into()));
        }
        // Where each bucket starts, and where the last one ends.
        let mut bounds = vec![0];
        bounds.extend((1..sorted.len()).filter(|&i| {
            sorted[i].name != sorted[i - 1].name && defs::starts_bucket(sorted[i].name)
        }));
        bounds.push(sorted.len());
        let buckets: Vec<&[defs::Def]> = bounds
            .windows(2)
            .map(|pair| &sorted[pair[0]..pair[1]])
            .collect();
        // The row of the first bucket carries the empty key.
        let mut keys = bounds.windows(2).map(|pair| match pair[0] {
            0 => "",
            start => defs::table_key(sorted[start - 1].name, sorted[start].name),
        });
        let mut table = String::new();
        for batch in buckets.chunks(BATCH) {
            let packed = parallel::map(batch.len(), |i| {
                let near = batch[i][0].name;
                let text: String = batch[i].iter().map(defs::format_def).collect();
                if text.len() as u64 > checked::MAX_FILE {
                    return Err(Error::Data(format!("too many definitions near {near}")));
                }
                if defs::parse_bucket(&text).is_none() {
                    return Err(Error::Data(format!(
                        "definitions near {near} cannot be published"
                    )));
                }
                Ok((pack(text.as_bytes())?, text.len() as u64))
            });
            for (packed, key) in packed.into_iter().zip(&mut keys) {
                let (packed, size) = packed?;
                let at = self.append_packed(&packed, size)?;
                table.push_str(&defs::format_table_row(key, at));
            }
        }
        if defs::parse_table(&table).is_none() {
            return Err(Error::Data(
                "the definition table cannot be published".into(),
            ));
        }
        self.append(table.as_bytes())
    }

    /// Appends what lays a definition index over the index of another
    /// commit, and returns the tags for [`Writer::release`]: the table of
    /// that commit at `base` under [`defs::TAG`], the list `gone` of paths
    /// whose rows in it are void (ascending), and the index of `sorted`,
    /// the definitions of the files that changed or were added.
    pub fn definitions_over<'a>(
        &mut self,
        base: Location,
        gone: &[&str],
        sorted: impl IntoIterator<Item = defs::Def<'a>>,
    ) -> Result<Vec<(&'static str, Location)>> {
        let mut tags = vec![(defs::TAG, base)];
        let mut sorted = sorted.into_iter().peekable();
        if sorted.peek().is_some() {
            tags.push((defs::DELTA_TAG, self.definitions(sorted)?));
        }
        if !gone.is_empty() {
            let text: String = gone.iter().map(|path| format!("{path}\n")).collect();
            if defs::parse_gone(&text).is_none() {
                return Err(Error::Data(
                    "the void paths of a definition index cannot be published".into(),
                ));
            }
            let gone = self.index(|writer| writer.append(text.as_bytes()))?;
            tags.push((defs::GONE_TAG, gone));
        }
        Ok(tags)
    }

    /// Publishes a tree as the latest commit of `name`: writes its listings
    /// and directory table, and puts it first in the release list. `extra`
    /// names further objects of the commit that were appended before, such
    /// as search indexes, by tag.
    pub fn release(
        &mut self,
        name: &str,
        commit: &str,
        files: &[Entry],
        extra: &[(&str, Location)],
    ) -> Result<()> {
        if self.list.rows.iter().any(|r| r.commit == commit) {
            return Err(Error::Data(format!("{commit} is already published")));
        }
        let tables = self.tables(name, files, |_| None)?;
        self.release_tables(name, commit, tables.dirs, extra)
    }

    /// Writes the listings and the directory table of a tree, for
    /// [`Writer::release_tables`]. `known` gives the location of a
    /// directory's listing when the pack already holds one with the same
    /// rows, as it does for a directory that an earlier commit has with the
    /// same files; that listing is shared instead of written again. A
    /// location whose size is not the listing's is not used.
    pub fn tables(
        &mut self,
        name: &str,
        files: &[Entry],
        known: impl Fn(&str) -> Option<Location>,
    ) -> Result<Tables> {
        let mut listings =
            std::collections::BTreeMap::<&str, std::collections::BTreeMap<&str, String>>::new();
        listings.entry("").or_default();
        for file in files {
            let (dir, base) = file.path.rsplit_once('/').unwrap_or(("", &file.path));
            let row = site::format_file(base, file.at, file.lines, file.kind);
            if listings.entry(dir).or_default().insert(base, row).is_some() {
                return Err(Error::Data(format!("{} appears twice", file.path)));
            }
            let mut child = dir;
            while !child.is_empty() {
                let (parent, base) = child.rsplit_once('/').unwrap_or(("", child));
                let row = site::format_subdir(base);
                match listings
                    .entry(parent)
                    .or_default()
                    .insert(base, row.clone())
                {
                    None => {}
                    Some(old) if old == row => break,
                    Some(_) => {
                        return Err(Error::Data(format!("{child} is a file and a directory")));
                    }
                }
                child = parent;
            }
        }
        let mut table = String::new();
        let mut written = Vec::new();
        for (dir, rows) in &listings {
            let text: String = rows.values().map(String::as_str).collect();
            if site::parse_listing(dir, &text).is_none() {
                return Err(Error::Data(format!("{name}:{dir}/ cannot be published")));
            }
            let at = match known(dir).filter(|at| at.size == text.len() as u64) {
                Some(at) => at,
                None => {
                    let at = self.append(text.as_bytes())?;
                    written.push((dir.to_string(), at));
                    at
                }
            };
            table.push_str(&site::format_dir(dir, at));
        }
        if site::parse_dirs(&table).is_none() {
            return Err(Error::Data(format!(
                "{name}: directory table cannot be published"
            )));
        }
        let dirs = self.append(table.as_bytes())?;
        Ok(Tables { dirs, written })
    }

    /// Publishes a tree whose directory table [`Writer::tables`] wrote at
    /// `dirs` as the latest commit of `name`, like [`Writer::release`].
    /// The tables may be written before the indexes of `extra`, so that the
    /// source of a commit lies in one run of chunk files.
    pub fn release_tables(
        &mut self,
        name: &str,
        commit: &str,
        dirs: Location,
        extra: &[(&str, Location)],
    ) -> Result<()> {
        if self.list.rows.iter().any(|r| r.commit == commit) {
            return Err(Error::Data(format!("{commit} is already published")));
        }
        let row = site::Release {
            name: name.into(),
            commit: commit.into(),
            dirs,
            extra: extra
                .iter()
                .map(|(tag, at)| (tag.to_string(), *at))
                .collect(),
        };
        self.list.rows.insert(0, row);
        if site::parse_releases(&site::format_releases(&self.list)).is_none() {
            self.list.rows.remove(0);
            return Err(Error::Data(format!(
                "{name} at {commit} cannot be published"
            )));
        }
        Ok(())
    }

    /// Writes the chunk that is not full yet and moves on to the next
    /// chunk, so that everything appended so far is stored.
    pub fn flush(&mut self) -> Result<()> {
        if !self.tail.is_empty() {
            self.put_chunk(0, self.tail.len())?;
            self.tail.clear();
            self.end = checked::sealed_end(self.end, self.list.chunk)
                .ok_or_else(|| Error::Data("the pack is full".into()))?;
        }
        Ok(())
    }

    /// The sink, for files that belong beside the pack.
    pub fn sink(&mut self) -> &mut S {
        &mut self.sink
    }
}

impl<S: Sink + Store> Writer<S> {
    /// Stores everything appended, adds the index chunks written to the
    /// record [`retain::RECORD`], and then writes the release list. Until
    /// the list is written, readers see the previous state.
    pub fn finish(mut self) -> Result<S> {
        self.flush()?;
        if !self.index_chunks.is_empty() {
            // No record yet means that no chunk may be deleted so far.
            let mut chunks = match self.sink.get(retain::RECORD) {
                Ok(bytes) => retain::parse_record(&bytes)
                    .ok_or_else(|| Error::Data(format!("malformed {}", retain::RECORD)))?,
                Err(_) => Default::default(),
            };
            chunks.extend(self.index_chunks.iter().copied());
            self.sink
                .put(retain::RECORD, retain::format_record(&chunks).as_bytes())?;
        }
        self.sink
            .put(site::RELEASES, site::format_releases(&self.list).as_bytes())?;
        Ok(self.sink)
    }
}

/// A file for [`Memory::publish`]: path, whether it is a symbolic link, and
/// its bytes.
pub type Sample<'a> = (&'a str, bool, &'a [u8]);

/// An in-memory store for tests and examples.
#[derive(Default)]
pub struct Memory {
    pub objects: std::collections::BTreeMap<String, Vec<u8>>,
}

impl Memory {
    /// A store holding `releases` (name, commit, files as path, link flag
    /// and bytes), written with chunks of `chunk` bytes. Equal bytes are
    /// stored once.
    pub fn publish(chunk: u64, releases: &[(&str, &str, &[Sample])]) -> Self {
        let mut writer = Writer::create(Memory::default(), chunk).expect("valid chunk size");
        let mut stored = std::collections::BTreeMap::<&[u8], Location>::new();
        for (name, commit, files) in releases {
            let mut entries = Vec::new();
            for (path, link, bytes) in *files {
                let at = match stored.get(bytes) {
                    Some(at) => *at,
                    None => {
                        let at = writer.append(bytes).expect("append");
                        stored.insert(bytes, at);
                        at
                    }
                };
                let (kind, lines) = kex_format::text::classify(bytes, *link);
                entries.push(Entry {
                    path: path.to_string(),
                    at,
                    lines,
                    kind,
                });
            }
            writer
                .release(name, commit, &entries, &[])
                .expect("release");
        }
        writer.finish().expect("finish")
    }
}

impl Sink for Memory {
    fn put(&mut self, key: &str, bytes: &[u8]) -> Result<()> {
        self.objects.insert(key.into(), bytes.to_vec());
        Ok(())
    }
}

impl Store for Memory {
    fn get(&self, key: &str) -> Result<Vec<u8>> {
        self.objects
            .get(key)
            .cloned()
            .ok_or_else(|| Error::Data(format!("{key}: missing")))
    }
    fn range(&self, key: &str, offset: u64, len: u64) -> Result<Vec<u8>> {
        let object = self.get(key)?;
        usize::try_from(offset)
            .ok()
            .zip(usize::try_from(len).ok())
            .and_then(|(offset, len)| object.get(offset..offset.checked_add(len)?))
            .map(<[u8]>::to_vec)
            .ok_or_else(|| Error::Data(format!("{key} at {offset}+{len}: out of range")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "aaaaaaabbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const C: &str = "cccccccccccccccccccccccccccccccccccccccc";
    const D: &str = "dddddddddddddddddddddddddddddddddddddddd";

    type Files = &'static [(&'static str, bool, &'static [u8])];
    const V1: Files = &[
        ("Makefile", false, b"all:\n\ttrue\n"),
        ("a/b/c.c", false, b"int x;\nint y;"),
        ("a/d.bin", false, &[0, 1, 2]),
        ("a/empty", false, b""),
        ("a-b", false, b"sorts between a and a/b\n"),
        ("z", true, b"a/d.bin"),
    ];

    /// Chunks of 16 bytes, so that most objects span several chunk files.
    fn store() -> Memory {
        Memory::publish(
            16,
            &[
                ("v1", A, V1),
                ("v2", B, &[("only", false, b"1\n")]),
                ("v1", C, &V1[..2]),
            ],
        )
    }

    #[test]
    fn appending_together_gives_the_pack_of_appending_one_by_one() {
        let objects: Vec<Vec<u8>> = (0..300u32)
            .map(|n| (0..n * 7).map(|i| (i * n % 251) as u8).collect())
            .collect();
        let mut one = Writer::create(Memory::default(), 64).unwrap();
        let single: Vec<Location> = objects.iter().map(|o| one.append(o).unwrap()).collect();
        let mut all = Writer::create(Memory::default(), 64).unwrap();
        assert_eq!(all.append_all(&objects).unwrap(), single);
        assert_eq!(all.append_all::<&[u8]>(&[]).unwrap(), []);
        assert_eq!(all.end(), one.end());
        assert_eq!(all.finish().unwrap().objects, one.finish().unwrap().objects);
    }

    #[test]
    fn finds_build_rules_through_the_table_and_one_bucket() {
        use kex_format::kbuild::Rule;
        let paths: Vec<String> = (0..2000)
            .map(|n| format!("d{}/f{n:04}.c", n / 50))
            .collect();
        let mut rows: Vec<Rule> = paths
            .iter()
            .map(|path| Rule {
                path,
                arch: "*",
                condition: "CONFIG_A",
                makefile: "Makefile",
                line: 3,
            })
            .collect();
        rows.push(Rule {
            path: "d0/f0007.c",
            arch: "arm64",
            condition: "1",
            makefile: "arch/arm64/Makefile",
            line: 9,
        });
        rows.sort();
        let mut writer = Writer::create(Memory::default(), 64).unwrap();
        let table = writer.build_rules(rows.iter().copied()).unwrap();
        assert!(writer.build_rules(rows.iter().rev().copied()).is_err());
        assert!(writer.build_rules([]).is_err());
        let files = [Entry {
            path: "a/b.c".into(),
            at: writer.append(b"x\n").unwrap(),
            lines: 1,
            kind: "text",
        }];
        writer
            .release("v1", A, &files, &[("kbuild", table)])
            .unwrap();
        writer.release("v2", B, &files, &[]).unwrap();
        let m = writer.finish().unwrap();
        let site = Site::open(&m).unwrap();
        assert!(site.release("v2").unwrap().build_rules().unwrap().is_none());
        let release = site.release("v1").unwrap();
        let rules = release.build_rules().unwrap().unwrap();
        assert!(kbuild::parse_table(&rules.table).unwrap().len() > 1);
        let found = rules.of("d0/f0007.c").unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(
            found[1],
            BuildRule {
                arch: "arm64",
                condition: "1".into(),
                makefile: "arch/arm64/Makefile".into(),
                line: 9
            }
        );
        for path in &paths {
            assert_eq!(rules.of(path).unwrap()[0].condition, "CONFIG_A", "{path}");
        }
        assert_eq!(rules.of("a/b.h").unwrap(), []);
        assert_eq!(rules.of("zz.c").unwrap(), []);
    }

    #[test]
    fn lays_definitions_of_changed_files_over_a_base_index() {
        use kex_format::defs::Def;
        let def = |name, path, line| Def {
            name,
            path,
            line,
            kind: "function",
            condition: "",
        };
        let mut writer = Writer::create(Memory::default(), 64).unwrap();
        let base = writer
            .definitions([
                def("f", "a.c", 1),
                def("f", "b.c", 2),
                def("f", "c.c", 3),
                def("g", "b.c", 9),
                def("h", "c.c", 5),
            ])
            .unwrap();
        // b.c changed, c.c is gone, 0.c is new.
        let over = writer
            .definitions_over(
                base,
                &["b.c", "c.c"],
                [def("f", "0.c", 7), def("f", "b.c", 4), def("i", "b.c", 1)],
            )
            .unwrap();
        assert_eq!(over[0], ("defs", base));
        assert_eq!((over[1].0, over[2].0), ("defs.d", "defs.d.gone"));
        // Nothing differs: the index is the base index.
        let same = writer.definitions_over(base, &[], []).unwrap();
        assert_eq!(same, [("defs", base)]);
        // Only removals.
        let less = writer.definitions_over(base, &["a.c"], []).unwrap();
        assert_eq!(less.len(), 2);
        assert!(writer.definitions_over(base, &["b.c", "a.c"], []).is_err());
        let files = [Entry {
            path: "a.c".into(),
            at: writer.append(b"x\n").unwrap(),
            lines: 1,
            kind: "text",
        }];
        writer.release("v1", A, &files, &[("defs", base)]).unwrap();
        writer.release("v2", B, &files, &over).unwrap();
        writer.release("v3", C, &files, &same).unwrap();
        writer.release("v4", D, &files, &less).unwrap();
        let m = writer.finish().unwrap();
        let site = Site::open(&m).unwrap();
        let find = |release: &str, name: &str| -> Vec<(String, u64)> {
            let found = site.release(release).unwrap().definitions(name).unwrap();
            found.into_iter().map(|d| (d.path, d.line)).collect()
        };
        let at = |path: &str, line| (path.to_string(), line);
        assert_eq!(find("v1", "f"), [at("a.c", 1), at("b.c", 2), at("c.c", 3)]);
        assert_eq!(find("v2", "f"), [at("0.c", 7), at("a.c", 1), at("b.c", 4)]);
        assert_eq!(find("v2", "g"), []);
        assert_eq!(find("v2", "h"), []);
        assert_eq!(find("v2", "i"), [at("b.c", 1)]);
        assert_eq!(find("v2", "zz"), []);
        assert_eq!(find("v3", "f"), find("v1", "f"));
        assert_eq!(find("v4", "f"), [at("b.c", 2), at("c.c", 3)]);
        assert_eq!(find("v4", "g"), [at("b.c", 9)]);
    }

    #[test]
    fn finds_definitions_through_the_table_and_one_bucket() {
        use kex_format::defs::Def;
        // Enough names that the index has several buckets.
        let names: Vec<String> = (0..5000).map(|n| format!("name_{n:04}")).collect();
        let mut rows: Vec<Def> = names
            .iter()
            .map(|name| Def {
                name,
                path: "a/b.c",
                line: 7,
                kind: "function",
                condition: "",
            })
            .collect();
        rows.push(Def {
            name: "name_0042",
            path: "a/b.h",
            line: 1,
            kind: "macro",
            condition: "defined(CONFIG_X)",
        });
        rows.sort();
        let mut writer = Writer::create(Memory::default(), 64).unwrap();
        let table = writer.definitions(rows.iter().copied()).unwrap();
        assert_eq!(
            writer.definitions(rows.iter().rev().copied()),
            Err(Error::Data(
                "definitions of name_4998 are not sorted".into()
            ))
        );
        assert!(writer.definitions([]).is_err());
        let files = [Entry {
            path: "a/b.c".into(),
            at: writer.append(b"x\n").unwrap(),
            lines: 1,
            kind: "text",
        }];
        writer.release("v1", A, &files, &[("defs", table)]).unwrap();
        writer.release("v2", B, &files, &[]).unwrap();
        let m = writer.finish().unwrap();
        let site = Site::open(&m).unwrap();
        let r = site.release("v1").unwrap();
        let text = String::from_utf8(site.read(table, "table").unwrap()).unwrap();
        assert!(text.lines().count() > 1, "{text}");
        for name in ["name_0000", "name_2500", "name_4999"] {
            let found = r.definitions(name).unwrap();
            assert_eq!(found.len(), 1, "{name}");
            assert_eq!((found[0].name.as_str(), found[0].line), (name, 7));
        }
        let found = r.definitions("name_0042").unwrap();
        let rows: Vec<_> = found
            .iter()
            .map(|d| (d.path.as_str(), d.line, d.kind, d.condition.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                ("a/b.c", 7, "function", ""),
                ("a/b.h", 1, "macro", "defined(CONFIG_X)")
            ]
        );
        for missing in ["name_", "name_00420", "a", "zzz", ""] {
            assert_eq!(r.definitions(missing), Ok(Vec::new()), "{missing}");
        }
        assert_eq!(
            site.release("v2").unwrap().definitions("name_0042"),
            Err(Error::NotFound("definition index of v2".into()))
        );
    }

    #[test]
    fn resolves_names_and_unique_commit_prefixes() {
        let m = store();
        let site = Site::open(&m).unwrap();
        let names: Vec<_> = site
            .releases()
            .iter()
            .map(|r| (r.name.as_str(), r.commit.as_str()))
            .collect();
        assert_eq!(names, [("v1", C), ("v2", B), ("v1", A)]);
        assert_eq!(site.release("v1").unwrap().commit(), C);
        assert_eq!(site.release(A).unwrap().name, "v1");
        assert_eq!(site.release(B).unwrap().name, "v2");
        assert_eq!(site.release("aaaaaaab").unwrap().name, "v2");
        for rev in ["aaaaaaa", "aaaaaa", "v3", "dddddddd", ""] {
            assert!(
                matches!(site.release(rev), Err(Error::NotFound(_))),
                "{rev}"
            );
        }
    }

    #[test]
    fn lists_directories_before_files_and_walks_subtrees() {
        let m = store();
        let site = Site::open(&m).unwrap();
        let r = site.release(A).unwrap();
        let names = |children: Vec<Child>| -> Vec<String> {
            children
                .into_iter()
                .map(|c| match c {
                    Child::Dir(path) => format!("{path}/"),
                    Child::File(f) => f.path,
                })
                .collect()
        };
        assert_eq!(names(r.list("").unwrap()), ["a/", "Makefile", "a-b", "z"]);
        assert_eq!(names(r.list("a/").unwrap()), ["a/b/", "a/d.bin", "a/empty"]);
        assert_eq!(names(r.list("a/b").unwrap()), ["a/b/c.c"]);
        let paths = |files: Vec<File>| files.into_iter().map(|f| f.path).collect::<Vec<_>>();
        assert_eq!(
            paths(r.walk("a").unwrap()),
            ["a/d.bin", "a/empty", "a/b/c.c"]
        );
        assert_eq!(r.walk("").unwrap().len(), 6);
        assert_eq!(site.release("v1").unwrap().walk("").unwrap().len(), 2);
        for missing in ["a/b/c.c", "missing", "a-", "a/b/c"] {
            assert!(
                matches!(r.list(missing), Err(Error::NotFound(_))),
                "{missing}"
            );
            assert!(
                matches!(r.walk(missing), Err(Error::NotFound(_))),
                "{missing}"
            );
        }
    }

    /// Counts the ranges a store is asked for.
    struct Counted<'a>(&'a Memory, std::cell::Cell<usize>);

    impl Store for Counted<'_> {
        fn get(&self, key: &str) -> Result<Vec<u8>> {
            self.0.get(key)
        }
        fn range(&self, key: &str, offset: u64, len: u64) -> Result<Vec<u8>> {
            self.1.set(self.1.get() + 1);
            self.0.range(key, offset, len)
        }
    }

    #[test]
    fn reads_neighbours_together_in_the_order_asked_for() {
        let m = store();
        let counted = Counted(&m, Default::default());
        let site = Site::open(&counted).unwrap();
        let r = site.release(A).unwrap();
        let mut paths: Vec<&str> = V1.iter().map(|file| file.0).collect();
        paths.reverse();
        paths.push("nope");
        let files = r.stat_all(&paths);
        assert!(matches!(files.last(), Some(Err(Error::NotFound(_)))));
        let files: Vec<File> = files.into_iter().flatten().collect();
        assert_eq!(files.len(), V1.len());
        let before = counted.1.get();
        let together = r.bytes_all(&files);
        let ranges = counted.1.get() - before;
        for (file, bytes) in files.iter().zip(together) {
            assert_eq!(bytes, r.bytes(file), "{}", file.path);
            let (_, _, expected) = V1.iter().find(|v| v.0 == file.path).unwrap();
            assert_eq!(bytes.unwrap(), *expected);
        }
        // One range per chunk between the first byte and the last.
        let start = files.iter().map(|f| f.at.offset).min().unwrap();
        let end = files
            .iter()
            .map(|f| f.at.offset + f.at.packed)
            .max()
            .unwrap();
        assert_eq!(ranges as u64, end.div_ceil(16) - start / 16);

        let mut damaged = files[0].clone();
        damaged.at.size += 1;
        let read = r.bytes_all(&[damaged, files[1].clone()]);
        assert!(matches!(read[0], Err(Error::Data(_))));
        assert_eq!(read[1], r.bytes(&files[1]));
        assert!(r.bytes_all(&[]).is_empty());
    }

    #[test]
    fn reads_bytes_and_lines_for_every_kind() {
        let m = store();
        let site = Site::open(&m).unwrap();
        let r = site.release(A).unwrap();
        for (path, _, bytes) in V1 {
            assert_eq!(r.bytes(&r.stat(path).unwrap()).unwrap(), *bytes, "{path}");
        }
        let c = r.stat("a/b/c.c").unwrap();
        assert_eq!((c.kind, c.lines, c.at.size), ("text", 2, 13));
        assert_eq!(r.text(&c).unwrap().line(2), "int y;");
        assert_eq!(
            r.text(&r.stat("a/d.bin").unwrap()).unwrap().line(1),
            "00000000  00 01 02 "
        );
        assert_eq!(
            r.text(&r.stat("a/empty").unwrap()).unwrap().line(1),
            "Empty file"
        );
        assert_eq!(r.stat("z").unwrap().kind, "link");
        for missing in ["a/b", "a", "nope", "a/b/c.c/d", ""] {
            assert!(
                matches!(r.stat(missing), Err(Error::NotFound(_))),
                "{missing}"
            );
        }
    }

    #[test]
    fn shares_the_listing_of_a_directory_that_did_not_change() {
        let mut writer = Writer::create(Memory::default(), 64).unwrap();
        let mut entry = |path: &str, bytes: &[u8]| Entry {
            path: path.into(),
            at: writer.append(bytes).unwrap(),
            lines: 1,
            kind: "text",
        };
        let kept = entry("a/b/kept.c", b"kept\n");
        let old = entry("a/old.c", b"old\n");
        let new = entry("a/new.c", b"new\n");
        let first = [kept.clone(), old];
        let tables = writer.tables("v1", &first, |_| None).unwrap();
        let dirs: Vec<&str> = tables.written.iter().map(|(dir, _)| &**dir).collect();
        assert_eq!(dirs, ["", "a", "a/b"]);
        let known: std::collections::HashMap<String, Location> =
            tables.written.into_iter().collect();
        writer.release_tables("v1", A, tables.dirs, &[]).unwrap();

        // `a/b` and the root list what they listed; `a` has another file.
        let second = [kept, new];
        let wrong = Location {
            size: 1,
            ..known["a"]
        };
        let tables = writer
            .tables("v1", &second, |dir| match dir {
                "a" => Some(wrong),
                dir => known.get(dir).copied(),
            })
            .unwrap();
        let dirs: Vec<&str> = tables.written.iter().map(|(dir, _)| &**dir).collect();
        assert_eq!(dirs, ["a"]);
        writer.release_tables("v1", B, tables.dirs, &[]).unwrap();
        assert!(writer.release_tables("v1", B, tables.dirs, &[]).is_err());

        let m = writer.finish().unwrap();
        let site = Site::open(&m).unwrap();
        let (r1, r2) = (site.release(A).unwrap(), site.release(B).unwrap());
        assert_eq!(r1.dir("a/b"), r2.dir("a/b"));
        assert_eq!(r1.dir(""), r2.dir(""));
        assert_ne!(r1.dir("a"), r2.dir("a"));
        let paths = |r: &Release| -> Vec<String> {
            let files = r.walk("").unwrap();
            files.into_iter().map(|f| f.path).collect()
        };
        assert_eq!(paths(&r1), ["a/old.c", "a/b/kept.c"]);
        assert_eq!(paths(&r2), ["a/new.c", "a/b/kept.c"]);
        let file = r2.stat("a/b/kept.c").unwrap();
        assert_eq!(r2.bytes(&file).unwrap(), b"kept\n");
    }

    #[test]
    fn stores_equal_files_once_and_never_rewrites_a_chunk() {
        let m = store();
        let site = Site::open(&m).unwrap();
        let (old, new) = (site.release(A).unwrap(), site.release(C).unwrap());
        assert_eq!(
            old.stat("Makefile").unwrap().at,
            new.stat("Makefile").unwrap().at
        );

        let first = Memory::publish(16, &[("v1", A, V1)]);
        let list =
            site::parse_releases(std::str::from_utf8(&first.objects["releases"]).unwrap()).unwrap();
        let end = list.rows[0].dirs.offset + list.rows[0].dirs.packed;
        let before = first.objects.clone();
        let mut writer = Writer::resume(first, list, end).unwrap();
        assert_eq!(writer.end() % 16, 0);
        let at = writer.append(b"new file\n").unwrap();
        let entry = Entry {
            path: "new".into(),
            at,
            lines: 1,
            kind: "text",
        };
        let index = writer.append(b"new\n").unwrap();
        writer
            .release("v1", B, &[entry], &[("paths.0", index)])
            .unwrap();
        let second = writer.finish().unwrap();
        for (key, bytes) in before.iter().filter(|(key, _)| *key != "releases") {
            assert_eq!(&second.objects[key], bytes, "{key}");
        }
        let site = Site::open(&second).unwrap();
        let r = site.release("v1").unwrap();
        assert_eq!(r.bytes(&r.stat("new").unwrap()).unwrap(), b"new file\n");
        let (tag, at) = &site.releases()[0].extra[0];
        assert_eq!(
            (tag.as_str(), site.read(*at, tag).unwrap()),
            ("paths.0", b"new\n".to_vec())
        );
        assert!(site.releases()[1].extra.is_empty());
        let r = site.release(A).unwrap();
        assert_eq!(r.bytes(&r.stat("z").unwrap()).unwrap(), b"a/d.bin");
    }

    #[test]
    fn a_directory_refuses_a_range_past_the_end_of_a_file() {
        let root = std::env::temp_dir().join(format!("kex-data-range-{}", std::process::id()));
        let mut dir = Directory(root.clone());
        dir.put("pack/0", b"0123456789").unwrap();
        assert_eq!(dir.range("pack/0", 3, 4).unwrap(), b"3456");
        assert_eq!(dir.range("pack/0", 10, 0).unwrap(), b"");
        for (offset, len) in [(3, 8), (0, 1 << 62), (u64::MAX, 2)] {
            let got = dir.range("pack/0", offset, len);
            assert!(matches!(got, Err(Error::Data(_))), "{offset}+{len}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reports_damaged_data_as_data_errors() {
        let mut m = store();
        assert!(Site::open(&Memory::default()).is_err());
        let last = m
            .objects
            .keys()
            .filter(|k| k.starts_with("pack/"))
            .max_by_key(|k| k[5..].parse::<u64>().unwrap())
            .unwrap()
            .clone();
        let saved = m.objects.remove(&last).unwrap();
        assert!(matches!(
            Site::open(&m).unwrap().release("v1"),
            Err(Error::Data(_))
        ));
        m.objects.insert(last, saved);
        {
            let site = Site::open(&m).unwrap();
            let r = site.release(A).unwrap();
            let mut z = r.stat("z").unwrap();
            z.at.size += 1;
            assert!(matches!(r.bytes(&z), Err(Error::Data(_))));
            let mut c = r.stat("a/b/c.c").unwrap();
            c.lines = 5;
            assert!(matches!(r.text(&c), Err(Error::Data(_))));
        }
        m.objects.insert("releases".into(), b"kex 3 16\n".to_vec());
        assert!(matches!(Site::open(&m), Err(Error::Data(_))));
    }
}
