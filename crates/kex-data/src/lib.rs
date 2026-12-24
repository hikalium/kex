//! The kex data layer: the same questions the browser asks, answered from
//! the same published files, without any user interface.
//!
//! A [`Store`] hands out bytes by key and range. A [`Release`] is one pinned
//! commit read through a store.

pub mod history;

use kex_format::index::{self, Entry, Index};
use kex_format::text::Text;
use std::fmt;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;

/// Why a query produced no data. Callers must keep "nothing matches" apart
/// from "the data could not be read".
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// The release, path or line does not exist in the published data.
    NotFound(String),
    /// The store failed or returned bytes that contradict the index.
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
    /// Names of the releases the store publishes, such as `v6.12`.
    fn releases(&self) -> Result<Vec<String>>;
    /// The whole object stored under `key`.
    fn get(&self, key: &str) -> Result<Vec<u8>>;
    /// `len` bytes of the object stored under `key`, starting at `offset`.
    fn range(&self, key: &str, offset: usize, len: usize) -> Result<Vec<u8>>;
}

/// A site directory on disk, laid out as `make build` writes `target/site`.
pub struct Directory(pub PathBuf);

impl Directory {
    fn open(&self, key: &str) -> Result<File> {
        if key.split('/').any(|c| matches!(c, "" | "." | "..")) {
            return Err(Error::Data(format!("unsafe key {key}")));
        }
        File::open(self.0.join(key)).map_err(|e| Error::Data(format!("{key}: {e}")))
    }
}

impl Store for Directory {
    fn releases(&self) -> Result<Vec<String>> {
        let dir = std::fs::read_dir(&self.0)
            .map_err(|e| Error::Data(format!("{}: {e}", self.0.display())))?;
        let mut names: Vec<String> = dir
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.path().join("index.z").is_file())
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect();
        names.sort();
        Ok(names)
    }
    fn get(&self, key: &str) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.open(key)?
            .read_to_end(&mut bytes)
            .map_err(|e| Error::Data(format!("{key}: {e}")))?;
        Ok(bytes)
    }
    fn range(&self, key: &str, offset: usize, len: usize) -> Result<Vec<u8>> {
        let mut file = self.open(key)?;
        let mut bytes = vec![0; len];
        file.seek(SeekFrom::Start(offset as u64))
            .and_then(|_| file.read_exact(&mut bytes))
            .map_err(|e| Error::Data(format!("{key} at {offset}+{len}: {e}")))?;
        Ok(bytes)
    }
}

fn inflate(bytes: &[u8], limit: usize, what: &str) -> Result<Vec<u8>> {
    miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(bytes, limit)
        .map_err(|e| Error::Data(format!("{what}: {e}")))
}

/// Largest decompressed index the reader accepts, in bytes.
const MAX_INDEX: usize = 256 * 1024 * 1024;

/// One published commit.
pub struct Release<'s> {
    store: &'s dyn Store,
    /// The name the store publishes the release under, such as `v6.12`.
    pub name: String,
    text: String,
}

/// One row of a directory listing.
#[derive(Debug, PartialEq, Eq)]
pub enum Child<'a> {
    /// A directory, with its path ending in `/`.
    Dir(&'a str),
    File(Entry<'a>),
}

impl<'s> Release<'s> {
    /// Opens the release called `name` and checks its index.
    pub fn open(store: &'s dyn Store, name: &str) -> Result<Self> {
        let packed = store.get(&format!("{name}/index.z"))?;
        let text = String::from_utf8(inflate(&packed, MAX_INDEX, "index")?)
            .map_err(|_| Error::Data(format!("{name}: index is not UTF-8")))?;
        if index::parse(&text).is_none() {
            return Err(Error::Data(format!("{name}: malformed index")));
        }
        Ok(Self {
            store,
            name: name.into(),
            text,
        })
    }

    /// Finds the release that `rev` names: a published name, the full commit
    /// ID, or a prefix of at least 7 hex digits that matches one release.
    pub fn resolve(store: &'s dyn Store, rev: &str) -> Result<Self> {
        let names = store.releases()?;
        if names.iter().any(|n| n == rev) {
            return Self::open(store, rev);
        }
        let hex = rev.len() >= 7 && rev.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        let mut found = Vec::new();
        if hex {
            for name in &names {
                let release = Self::open(store, name)?;
                if release.commit().starts_with(rev) {
                    found.push(release);
                }
            }
        }
        match found.len() {
            1 => Ok(found.pop().unwrap()),
            0 => Err(Error::NotFound(format!("release {rev}"))),
            _ => Err(Error::NotFound(format!("release {rev} is ambiguous"))),
        }
    }

    /// The parsed index. Cheap enough to call per query: one pass over text.
    pub fn index(&self) -> Index<'_> {
        index::parse(&self.text).expect("validated in open")
    }

    /// The 40-digit commit ID.
    pub fn commit(&self) -> &str {
        self.text.lines().next().expect("validated in open")
    }

    /// The index row for an exact path.
    pub fn stat(&self, path: &str) -> Result<Entry<'_>> {
        self.index()
            .entries
            .into_iter()
            .find(|e| e.path == path)
            .ok_or_else(|| Error::NotFound(format!("{}:{path}", self.name)))
    }

    /// The immediate children of `dir` (`""` for the root, otherwise a path
    /// without a trailing slash), directories first, each group in index order.
    pub fn list(&self, dir: &str) -> Result<Vec<Child<'_>>> {
        let prefix = if dir.is_empty() {
            String::new()
        } else {
            format!("{}/", dir.trim_end_matches('/'))
        };
        let text = &self.text;
        let mut dirs: Vec<&str> = Vec::new();
        let mut files = Vec::new();
        for e in index::parse(text).expect("validated in open").entries {
            let Some(rest) = e.path.strip_prefix(prefix.as_str()) else {
                continue;
            };
            match rest.find('/') {
                Some(slash) => {
                    let sub = &e.path[..prefix.len() + slash + 1];
                    if dirs.last() != Some(&sub) && !dirs.contains(&sub) {
                        dirs.push(sub);
                    }
                }
                None => files.push(Child::File(e)),
            }
        }
        if dirs.is_empty() && files.is_empty() {
            return Err(Error::NotFound(format!("{}:{dir}", self.name)));
        }
        let mut out: Vec<Child> = dirs.into_iter().map(Child::Dir).collect();
        out.append(&mut files);
        Ok(out)
    }

    /// Every file at or below `dir`, in index order.
    pub fn walk(&self, dir: &str) -> Result<Vec<Entry<'_>>> {
        let prefix = if dir.is_empty() {
            String::new()
        } else {
            format!("{}/", dir.trim_end_matches('/'))
        };
        let found: Vec<_> = self
            .index()
            .entries
            .into_iter()
            .filter(|e| e.path.starts_with(prefix.as_str()))
            .collect();
        if found.is_empty() {
            return Err(Error::NotFound(format!("{}:{dir}", self.name)));
        }
        Ok(found)
    }

    /// The file's bytes exactly as Git stores them.
    pub fn bytes(&self, entry: &Entry<'_>) -> Result<Vec<u8>> {
        let key = format!("{}/source.pack", self.name);
        let packed = self.store.range(&key, entry.offset, entry.packed)?;
        let bytes = inflate(&packed, entry.size, entry.path)?;
        if bytes.len() != entry.size {
            return Err(Error::Data(format!(
                "{}: {} bytes, index says {}",
                entry.path,
                bytes.len(),
                entry.size
            )));
        }
        Ok(bytes)
    }

    /// The file as lines, decoded the way the browser shows it.
    pub fn text(&self, entry: &Entry<'_>) -> Result<Text> {
        let text = Text::decode(entry.kind, self.bytes(entry)?)
            .ok_or_else(|| Error::Data(format!("{}: not valid {}", entry.path, entry.kind)))?;
        if text.len() != entry.lines {
            return Err(Error::Data(format!(
                "{}: {} lines, index says {}",
                entry.path,
                text.len(),
                entry.lines
            )));
        }
        Ok(text)
    }
}

/// An in-memory store for tests and examples.
#[derive(Default)]
pub struct Memory {
    pub objects: std::collections::BTreeMap<String, Vec<u8>>,
}

impl Memory {
    /// Publishes `files` (path, kind, bytes) as release `name` at `commit`.
    pub fn publish(&mut self, name: &str, commit: &str, files: &[(&str, &str, &[u8])]) {
        let mut index = format!("{commit}\n");
        let mut pack = Vec::new();
        for (path, kind, bytes) in files {
            let packed = miniz_oxide::deflate::compress_to_vec_zlib(bytes, 6);
            let lines = Text::decode(kind, bytes.to_vec()).map_or(1, |t| t.len());
            index.push_str(&format!(
                "{path}\t{} {} {} {lines} {kind}\n",
                pack.len(),
                packed.len(),
                bytes.len()
            ));
            pack.extend(packed);
        }
        let packed_index = miniz_oxide::deflate::compress_to_vec_zlib(index.as_bytes(), 6);
        self.objects.insert(format!("{name}/index.z"), packed_index);
        self.objects.insert(format!("{name}/source.pack"), pack);
    }
}

impl Store for Memory {
    fn releases(&self) -> Result<Vec<String>> {
        Ok(self
            .objects
            .keys()
            .filter_map(|k| k.strip_suffix("/index.z"))
            .map(String::from)
            .collect())
    }
    fn get(&self, key: &str) -> Result<Vec<u8>> {
        self.objects
            .get(key)
            .cloned()
            .ok_or_else(|| Error::Data(format!("{key}: missing")))
    }
    fn range(&self, key: &str, offset: usize, len: usize) -> Result<Vec<u8>> {
        let object = self.get(key)?;
        offset
            .checked_add(len)
            .and_then(|end| object.get(offset..end))
            .map(<[u8]>::to_vec)
            .ok_or_else(|| Error::Data(format!("{key} at {offset}+{len}: out of range")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "aaaaaaabbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn store() -> Memory {
        let mut m = Memory::default();
        m.publish(
            "v1",
            A,
            &[
                ("Makefile", "text", b"all:\n\ttrue\n"),
                ("a/b/c.c", "text", b"int x;\nint y;"),
                ("a/d.bin", "hex", &[0, 1, 2]),
                ("a/empty", "empty", b""),
                ("z", "link", b"a/d.bin"),
            ],
        );
        m.publish("v2", B, &[("only", "text", b"1\n")]);
        m
    }

    #[test]
    fn resolves_names_and_unique_commit_prefixes() {
        let m = store();
        assert_eq!(Release::resolve(&m, "v1").unwrap().commit(), A);
        assert_eq!(Release::resolve(&m, B).unwrap().name, "v2");
        assert_eq!(Release::resolve(&m, "aaaaaaab").unwrap().name, "v2");
        for rev in ["aaaaaaa", "aaaaaa", "v3", "cccccccc", ""] {
            assert!(
                matches!(Release::resolve(&m, rev), Err(Error::NotFound(_))),
                "{rev}"
            );
        }
    }

    #[test]
    fn lists_directories_before_files_and_walks_subtrees() {
        let m = store();
        let r = Release::resolve(&m, "v1").unwrap();
        let root = r.list("").unwrap();
        assert_eq!(root[0], Child::Dir("a/"));
        assert!(matches!(root[1], Child::File(e) if e.path == "Makefile"));
        assert!(matches!(root[2], Child::File(e) if e.path == "z"));
        let a = r.list("a/").unwrap();
        assert_eq!(a[0], Child::Dir("a/b/"));
        assert_eq!(a.len(), 3);
        assert_eq!(r.walk("a").unwrap().len(), 3);
        assert_eq!(r.walk("").unwrap().len(), 5);
        assert!(matches!(r.list("a/b/c.c"), Err(Error::NotFound(_))));
        assert!(matches!(r.list("missing"), Err(Error::NotFound(_))));
    }

    #[test]
    fn reads_bytes_and_lines_for_every_kind() {
        let m = store();
        let r = Release::resolve(&m, "v1").unwrap();
        let c = r.stat("a/b/c.c").unwrap();
        assert_eq!(r.bytes(&c).unwrap(), b"int x;\nint y;");
        assert_eq!(r.text(&c).unwrap().line(2), "int y;");
        assert_eq!(
            r.text(&r.stat("a/d.bin").unwrap()).unwrap().line(1),
            "00000000  00 01 02 "
        );
        assert_eq!(
            r.text(&r.stat("a/empty").unwrap()).unwrap().line(1),
            "Empty file"
        );
        assert_eq!(r.bytes(&r.stat("z").unwrap()).unwrap(), b"a/d.bin");
        assert!(matches!(r.stat("a/b"), Err(Error::NotFound(_))));
    }

    #[test]
    fn reports_damaged_data_as_data_errors() {
        let mut m = store();
        let pack = m.objects.get_mut("v1/source.pack").unwrap();
        pack.truncate(pack.len() - 4);
        let r = Release::resolve(&m, "v1").unwrap();
        assert!(matches!(
            r.bytes(&r.stat("z").unwrap()),
            Err(Error::Data(_))
        ));
        m.objects.insert("v2/index.z".into(), vec![1, 2, 3]);
        assert!(matches!(Release::open(&m, "v2"), Err(Error::Data(_))));
        let mut wrong = Memory::default();
        wrong.publish("v1", A, &[("f", "text", b"one\ntwo\n")]);
        let index = format!("{A}\nf\t0 16 8 5 text\n");
        let packed = miniz_oxide::deflate::compress_to_vec_zlib(index.as_bytes(), 6);
        wrong.objects.insert("v1/index.z".into(), packed);
        let r = Release::open(&wrong, "v1").unwrap();
        assert!(matches!(r.text(&r.stat("f").unwrap()), Err(Error::Data(_))));
    }
}
