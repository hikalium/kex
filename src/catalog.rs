use crate::source::{Location, Text, tokens};
pub use kex_format::address::encode;
use kex_format::site::{self, Child, Location as At};
use kex_format::{address, checked, paths};
use std::collections::BTreeMap;
use std::fmt::Write;

pub const SHA: &str = "adc218676eef25575469234709c2d87185ca223a";
pub const PAGE: usize = 2048;
/// The file a commit opens with when nothing names another.
pub const START: &str = "README";

pub struct Entry {
    pub path: Text,
    /// Where the file's compressed bytes are in the pack.
    pub at: At,
    pub lines: usize,
    pub kind: Text,
}

/// One row of a loaded listing.
pub enum Item {
    /// A directory: its path from the root, ending in `/`.
    Dir(Text),
    File(Entry),
}

struct Dir {
    at: At,
    /// The listing, directories first, once the browser has delivered it.
    items: Option<Vec<Item>>,
}

/// The files of one commit, read from the published data piece by piece:
/// the release list first, then the directory table, then only the listings
/// of the directories that are opened. The path search index arrives with
/// the first search.
pub struct Catalog {
    /// The series of the commit, such as `v6.12` or `master`.
    pub name: Text,
    /// The commit ID.
    pub sha: Text,
    chunk: u64,
    table: At,
    /// Every directory by its path without a trailing slash; the root is
    /// the empty path. Empty until the directory table is delivered.
    dirs: BTreeMap<Text, Dir>,
    /// The parts of the path search index, in order.
    parts: Vec<(At, Option<Text>)>,
    loading: Loading,
    /// Every path, once all parts are delivered.
    paths: Option<Paths>,
    /// The further objects of the commit by their tag in the release list.
    extra: Vec<(String, At)>,
}

/// Every path of the commit as one text, a path per line, for searching
/// without a pass per file.
struct Paths {
    all: Text,
    /// `all` in lower case. Same length, same line breaks.
    lower: Text,
    /// Where each line starts, and the length of the text last.
    starts: Vec<usize>,
}

/// The path index while its parts arrive: the parts read so far, in order.
#[derive(Default)]
struct Loading {
    all: String,
    lower: String,
    starts: Vec<usize>,
    /// How many parts are read, and the last directory of the latest.
    parts: usize,
    after: Option<Text>,
}

fn leak(bytes: Vec<u8>, size: u64) -> Option<Text> {
    if bytes.len() as u64 != size {
        return None;
    }
    // Index text lives as long as this Wasm instance, unlike file contents.
    Some(String::from_utf8(bytes).ok()?.leak())
}

impl Catalog {
    /// Reads the release list: one catalog per published commit, in the
    /// order of the list. Empty when the list is not valid. A row whose
    /// path search index has a gap is left out.
    pub fn all(releases: &str) -> Vec<Self> {
        let Some(list) = site::parse_releases(releases) else {
            return Vec::new();
        };
        let chunk = list.chunk;
        let rows = list.rows.into_iter().filter_map(|row| {
            let mut parts = Vec::new();
            for (tag, at) in &row.extra {
                if let Some(n) = paths::part_number(tag) {
                    if n != parts.len() {
                        return None;
                    }
                    parts.push((*at, None));
                }
            }
            Some(Self {
                name: row.name.to_string().leak(),
                sha: row.commit.to_string().leak(),
                chunk,
                table: row.dirs,
                dirs: BTreeMap::new(),
                parts,
                loading: Loading::default(),
                paths: None,
                extra: row.extra,
            })
        });
        rows.collect()
    }

    /// Where a further object of the commit is, such as the history index
    /// under the tag `history`.
    pub fn object(&self, tag: &str) -> Option<At> {
        self.extra.iter().find(|(t, _)| t == tag).map(|(_, at)| *at)
    }

    /// The chunk pieces that hold `at`, as `chunk:skip:take` joined by
    /// commas. The browser fetches each piece and joins them.
    pub fn pieces(&self, at: At) -> String {
        let mut out = String::new();
        let (mut offset, mut left) = (at.offset, at.packed);
        while let Some(piece) = checked::first_piece(offset, left, self.chunk) {
            let comma = if out.is_empty() { "" } else { "," };
            write!(out, "{comma}{}:{}:{}", piece.chunk, piece.skip, piece.take).unwrap();
            offset += piece.take;
            left -= piece.take;
        }
        out
    }

    /// One row of a request for index objects: the pieces to fetch and the
    /// token to hand back to [`Catalog::deliver`] with the bytes.
    fn want(&self, at: At, token: &str) -> String {
        format!("{}\t{token}", self.pieces(at))
    }

    /// The index objects to fetch before `path` can be resolved and its
    /// place in the tree drawn: the directory table, then the listing of
    /// every directory above the file. Empty when all are loaded. `None`
    /// when the table has no such directory.
    pub fn missing(&self, path: &str) -> Option<Vec<String>> {
        if self.dirs.is_empty() {
            return Some(vec![self.want(self.table, "dirs")]);
        }
        let mut wants = Vec::new();
        let ends = path.match_indices('/').map(|(i, _)| i);
        for end in std::iter::once(0).chain(ends) {
            let (name, dir) = self.dirs.get_key_value(&path[..end])?;
            if dir.items.is_none() {
                wants.push(self.want(dir.at, &format!("list {name}")));
            }
        }
        Some(wants)
    }

    /// The request for the listing of `dir` (a path ending in `/`, or the
    /// empty path) when it is a directory that is not loaded yet.
    pub fn dir_want(&self, dir: &str) -> Option<String> {
        let (name, dir) = self.dirs.get_key_value(dir.trim_end_matches('/'))?;
        dir.items
            .is_none()
            .then(|| self.want(dir.at, &format!("list {name}")))
    }

    /// The requests for the parts of the path search index that are not
    /// delivered yet.
    pub fn paths_missing(&self) -> Vec<String> {
        let missing = self.parts.iter().enumerate().filter(|(_, p)| p.1.is_none());
        missing
            .map(|(n, part)| self.want(part.0, &format!("paths {n}")))
            .collect()
    }

    /// Takes the bytes of the object that `token` names. False when the
    /// bytes are not what the index promised.
    pub fn deliver(&mut self, token: &str, bytes: Vec<u8>) -> bool {
        if token == "dirs" {
            self.dirs.is_empty() && self.load_dirs(bytes).is_some() || !self.dirs.is_empty()
        } else if let Some(dir) = token.strip_prefix("list ") {
            self.load_listing(dir, bytes).is_some()
        } else if let Some(n) = token.strip_prefix("paths ") {
            n.parse()
                .ok()
                .and_then(|n| self.load_paths(n, bytes))
                .is_some()
        } else {
            false
        }
    }

    fn load_dirs(&mut self, bytes: Vec<u8>) -> Option<()> {
        let text = leak(bytes, self.table.size)?;
        for (path, at) in site::parse_dirs(text)? {
            self.dirs.insert(path, Dir { at, items: None });
        }
        Some(())
    }

    fn load_listing(&mut self, dir: &str, bytes: Vec<u8>) -> Option<()> {
        let (&name, entry) = self.dirs.get_key_value(dir)?;
        if entry.items.is_some() {
            return Some(());
        }
        let text = leak(bytes, entry.at.size)?;
        let mut items = Vec::new();
        for child in site::parse_listing(name, text)? {
            items.push(match child {
                Child::Dir(path) => {
                    // The tree marks directories with a trailing slash.
                    let (&known, _) = self.dirs.get_key_value(path.as_str())?;
                    Item::Dir(format!("{known}/").leak())
                }
                Child::File(file) => Item::File(Entry {
                    path: file.path.leak(),
                    at: file.at,
                    lines: usize::try_from(file.lines).ok()?,
                    kind: file.kind,
                }),
            });
        }
        items.sort_by_key(|item| matches!(item, Item::File(_)));
        self.dirs.get_mut(name)?.items = Some(items);
        Some(())
    }

    fn load_paths(&mut self, n: usize, bytes: Vec<u8>) -> Option<()> {
        /// The most room made for the paths before they arrive.
        const ROOM: usize = 64 << 20;
        let part = self.parts.get_mut(n)?;
        if part.1.is_none() {
            part.1 = Some(leak(bytes, part.0.size)?);
        }
        // Each part is read as soon as those before it are, while the others
        // are still on their way: the last to arrive then leaves little to do.
        let l = &mut self.loading;
        if l.all.capacity() == 0 {
            // A path repeats its directory, which the parts name once.
            // The sizes come from the release list, so the room is bounded.
            let size = self
                .parts
                .iter()
                .map(|p| p.0.size)
                .fold(0, u64::saturating_add);
            let room = usize::try_from(size.saturating_mul(3)).map_or(ROOM, |n| n.min(ROOM));
            l.all.reserve(room);
            l.lower.reserve(room);
        }
        while let Some(text) = self.parts.get(l.parts).and_then(|p| p.1) {
            let (all, starts) = (&mut l.all, &mut l.starts);
            let (from, lines) = (all.len(), starts.len());
            let after = paths::parse_part(text, l.after, |dir, name| {
                starts.push(all.len());
                if !dir.is_empty() {
                    all.push_str(dir);
                    all.push('/');
                }
                all.push_str(name);
                all.push('\n');
            });
            let Some(after) = after else {
                // Nothing of a part that is not well formed is kept, so
                // that it can arrive again.
                l.all.truncate(from);
                l.starts.truncate(lines);
                self.parts[l.parts].1 = None;
                return None;
            };
            l.lower.push_str(&l.all[from..]);
            l.lower[from..].make_ascii_lowercase();
            l.after = Some(after);
            l.parts += 1;
        }
        if l.parts == self.parts.len() && self.paths.is_none() {
            let mut read = std::mem::take(&mut self.loading);
            // Nothing is left to read.
            self.loading.parts = read.parts;
            read.starts.push(read.all.len());
            self.paths = Some(Paths {
                all: read.all.leak(),
                lower: read.lower.leak(),
                starts: read.starts,
            });
        }
        Some(())
    }

    /// Every directory of the commit, once the directory table is loaded.
    pub fn directories(&self) -> impl Iterator<Item = &str> {
        self.dirs.keys().copied()
    }

    /// The directory at `path`, which has no trailing slash, once the
    /// directory table is loaded.
    pub fn directory(&self, path: &str) -> Option<Text> {
        Some(*self.dirs.get_key_value(path)?.0)
    }

    /// The loaded listing of `dir` (a path ending in `/`, or the empty
    /// path), directories first.
    pub fn items(&self, dir: &str) -> Option<&[Item]> {
        self.dirs.get(dir.trim_end_matches('/'))?.items.as_deref()
    }

    /// The file at `path`, when the listing of its directory is loaded.
    pub fn file(&self, path: &str) -> Option<&Entry> {
        let dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
        self.items(dir)?.iter().find_map(|item| match item {
            Item::File(entry) if entry.path == path => Some(entry),
            _ => None,
        })
    }

    /// The file the commit opens with when nothing names one: `README`,
    /// or else what the root directory has in its place, a file whose name
    /// starts with README or the first file of all. `README` until the
    /// listing of the root is loaded.
    pub fn start(&self) -> Text {
        let files = || {
            let items = self.items("").unwrap_or_default().iter();
            items.filter_map(|item| match item {
                Item::File(entry) => Some(entry.path),
                Item::Dir(_) => None,
            })
        };
        let readme = |path: &Text| path.to_ascii_uppercase().starts_with(START);
        let other = || files().find(readme).or_else(|| files().next());
        files()
            .find(|&path| path == START)
            .or_else(other)
            .unwrap_or(START)
    }

    /// True once the path search index is loaded.
    #[cfg(test)]
    pub fn searchable(&self) -> bool {
        self.paths.is_some()
    }

    /// Calls `each` with every path whose lower-case form contains `needle`,
    /// and that form, in index order. Nothing until the path search index
    /// is loaded.
    pub fn matching(&self, needle: &str, mut each: impl FnMut(Text, Text)) {
        let Some(paths) = &self.paths else {
            return;
        };
        let (all, lower, starts) = (paths.all, paths.lower, &paths.starts);
        let mut line = 0;
        let mut from = 0;
        // One search over the whole text skips the lines without a match.
        while line + 1 < starts.len() && !needle.contains('\n') {
            let Some(found) = lower[from..].find(needle) else {
                break;
            };
            line += starts[line + 1..].partition_point(|&start| start <= from + found);
            let (start, end) = (starts[line], starts[line + 1] - 1);
            each(&all[start..end], &lower[start..end]);
            from = end + 1;
            line += 1;
        }
    }

    /// True when `path` may be offered as a link: it is a file of a loaded
    /// listing or of the loaded path index. While neither is loaded, a path
    /// in an existing directory is offered, and opening it checks the rest.
    pub fn offers(&self, path: &str) -> bool {
        let dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
        if !kex_format::index::valid_path(path) || !self.dirs.contains_key(dir) {
            return false;
        }
        if self.items(dir).is_some() {
            return self.file(path).is_some();
        }
        let mut found = self.paths.is_none();
        self.matching(&path.to_ascii_lowercase(), |known, _| {
            found |= known == path
        });
        found
    }

    /// True when a link to `path` may be kept before its directory is
    /// loaded: the directory exists. Opening the link checks the rest.
    pub fn plausible(&self, path: &str) -> bool {
        let dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
        self.dirs.contains_key(dir)
    }

    pub fn resolve(&self, path: &str, start: usize, end: usize) -> Option<Location> {
        let decoded = address::decode(path);
        let entry = self.file(decoded.as_str())?;
        (start > 0 && start <= end && end <= entry.lines).then_some(Location {
            sha: self.sha,
            path: entry.path,
            start,
            end,
        })
    }
}

pub struct Document {
    /// The commit the file was read from.
    pub sha: Text,
    pub path: Text,
    text: kex_format::text::Text,
    comments: Vec<bool>,
}
impl Document {
    pub fn read(sha: Text, entry: &Entry, bytes: Vec<u8>) -> Option<Self> {
        if bytes.len() as u64 != entry.at.size {
            return None;
        }
        let text = kex_format::text::Text::decode(entry.kind, bytes)?;
        if text.len() != entry.lines {
            return None;
        }
        let mut comments = Vec::new();
        let mut comment = false;
        for (i, line) in text.raw_lines().enumerate() {
            if i.is_multiple_of(PAGE) {
                comments.push(comment);
            }
            if line.contains("/*") || line.contains("*/") {
                tokens(line, &mut comment, |_, _| {});
            }
        }
        Some(Self {
            sha,
            path: entry.path,
            text,
            comments,
        })
    }
    pub fn len(&self) -> usize {
        self.text.len()
    }
    pub fn line(&self, n: usize) -> &str {
        self.text.line(n)
    }
    pub fn in_comment(&self, start: usize) -> bool {
        let page = (start - 1) / PAGE;
        let mut comment = self.comments[page];
        for n in page * PAGE + 1..start {
            let line = self.line(n);
            if line.contains("/*") || line.contains("*/") {
                tokens(line, &mut comment, |_, _| {});
            }
        }
        comment
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIRS: &str = "\t100 10 30\nkernel\t110 10 7\nkernel/sched\t120 10 43\n";
    const ROOT: &str = "Makefile\t0 5 9 2 text\nkernel/\n";
    const SCHED: &str = "core.c\t5 7 30 3 text\nrt.c\t12 300 40 4 text\n";

    fn catalog() -> Catalog {
        let list = format!(
            "kex 2 256\nv6.12\t{SHA}\t130 10 {}\tpaths.0:140 10 16\tpaths.1:150 10 26\n",
            DIRS.len()
        );
        Catalog::all(&list).pop().unwrap()
    }

    #[test]
    fn asks_for_the_table_then_for_each_listing_above_the_file() {
        let mut c = catalog();
        let path = "kernel/sched/core.c";
        assert_eq!(c.missing(path).unwrap(), ["0:130:10\tdirs"]);
        assert!(c.resolve(path, 1, 1).is_none());
        assert!(!c.deliver("dirs", b"short".to_vec()));
        assert!(c.deliver("dirs", DIRS.into()));
        assert_eq!(
            c.missing(path).unwrap(),
            [
                "0:100:10\tlist ",
                "0:110:10\tlist kernel",
                "0:120:10\tlist kernel/sched"
            ]
        );
        assert!(c.missing("kernel/missing/core.c").is_none());
        assert!(c.deliver("list ", ROOT.into()));
        assert!(c.deliver("list kernel", b"sched/\n".to_vec()));
        assert_eq!(c.missing(path).unwrap(), ["0:120:10\tlist kernel/sched"]);
        assert_eq!(
            c.dir_want("kernel/sched/").unwrap(),
            "0:120:10\tlist kernel/sched"
        );
        assert!(c.deliver("list kernel/sched", SCHED.into()));
        // The same object again is accepted and changes nothing.
        assert!(c.deliver("list kernel/sched", Vec::new()));
        assert!(c.deliver("dirs", Vec::new()));
        assert!(c.missing(path).unwrap().is_empty());
        assert!(c.dir_want("kernel/sched/").is_none());
        assert!(c.dir_want("kernel/sched/core.c").is_none());
        assert_eq!(c.resolve(path, 2, 3).unwrap().path, path);
        assert!(c.resolve(path, 0, 1).is_none());
        assert!(c.resolve(path, 3, 4).is_none());
        assert!(c.resolve(path, 3, 2).is_none());
        assert!(c.resolve("kernel/sched/missing.c", 1, 1).is_none());
        assert!(c.resolve("kernel/sched", 1, 1).is_none());
        assert!(c.offers("kernel/sched/core.c"));
        assert!(!c.offers("kernel/sched/missing.c"));
        assert!(!c.offers("missing/core.c"));
        assert!(!c.offers("kernel/<b>"));
        assert!(c.plausible("kernel/sched/missing.c"));
        assert!(!c.plausible("kernel/missing/core.c"));
        // A file that crosses a chunk boundary is fetched as two pieces.
        assert_eq!(
            c.pieces(c.file("kernel/sched/rt.c").unwrap().at),
            "0:12:244,1:0:56"
        );
        let Item::Dir(first) = c.items("").unwrap()[0] else {
            panic!("directories come first");
        };
        assert_eq!(first, "kernel/");
    }

    #[test]
    fn rejects_listings_that_contradict_the_table() {
        let mut c = catalog();
        assert!(c.deliver("dirs", DIRS.into()));
        assert!(!c.deliver("list missing", ROOT.into()));
        assert!(!c.deliver("list kernel", b"sched/\n\n".to_vec()));
        assert!(!c.deliver("list kernel", b"other/\n".to_vec()));
        assert!(!c.deliver("list kernel", b"sched/x\n".to_vec()));
        assert!(!c.deliver("other", Vec::new()));
        assert!(c.items("kernel/").is_none());
    }

    #[test]
    fn paths_are_searchable_once_every_part_arrived() {
        let mut c = catalog();
        assert_eq!(
            c.paths_missing(),
            ["0:140:10\tpaths 0", "0:150:10\tpaths 1"]
        );
        assert!(c.deliver("paths 1", b"kernel/sched/\nCore.c\nrt.c\n".to_vec()));
        assert!(!c.searchable());
        assert_eq!(c.paths_missing(), ["0:140:10\tpaths 0"]);
        assert!(!c.deliver("paths 2", Vec::new()));
        assert!(c.deliver("paths 0", b"/\nMakefile\na/\nb\n".to_vec()));
        assert!(c.paths_missing().is_empty());
        assert!(!c.offers("kernel/sched/Core.c"));
        assert!(c.deliver("dirs", DIRS.into()));
        let find = |needle: &str| {
            let mut found = Vec::new();
            c.matching(needle, |path, lower| found.push((path, lower)));
            found
        };
        assert_eq!(
            find(""),
            [
                ("Makefile", "makefile"),
                ("a/b", "a/b"),
                ("kernel/sched/Core.c", "kernel/sched/core.c"),
                ("kernel/sched/rt.c", "kernel/sched/rt.c")
            ]
        );
        assert!(c.offers("kernel/sched/Core.c"));
        assert!(!c.offers("kernel/sched/core.c"));
        assert!(!c.offers("kernel/sched/Core"));
        // A path with several matches is reported once.
        assert_eq!(find("e").len(), 3);
        assert_eq!(find("c"), [find("")[2], find("")[3]]);
        assert_eq!(find("/sched/core.c"), [find("")[2]]);
        assert_eq!(find("rt.c"), [find("")[3]]);
        assert_eq!(find("makefile"), [find("")[0]]);
        assert!(find("Core").is_empty());
        assert!(find("b\nk").is_empty());
        assert!(find("x").is_empty());
        // Parts that do not continue each other are refused.
        let mut c = catalog();
        assert!(c.deliver("paths 0", b"/\nMakefile\na/\nb\n".to_vec()));
        assert!(!c.deliver("paths 1", b"A/sched-dirs/\nCore.c\nrt.c\n".to_vec()));
        assert!(!c.searchable());
    }

    #[test]
    fn opens_every_commit_of_a_valid_list() {
        let other = SHA.replace('a', "b");
        let all = Catalog::all(&format!(
            "kex 2 256\nmaster\t{other}\t0 1 1\nv6.12\t{SHA}\t5 1 1\tdefs.0:1 1 1\n"
        ));
        assert_eq!(all.len(), 2);
        assert_eq!((all[0].name, all[0].sha), ("master", other.as_str()));
        assert_eq!((all[1].name, all[1].sha), ("v6.12", SHA));
        assert!(all[1].paths_missing().is_empty());
        assert!(Catalog::all(&format!("kex 3 256\nv6.12\t{SHA}\t0 1 1\n")).is_empty());
        // A row with a gap in its path index is left out; the others stay.
        let gap = Catalog::all(&format!(
            "kex 2 256\nv6.12\t{SHA}\t0 1 1\tpaths.1:1 1 1\nmaster\t{other}\t0 1 1\n"
        ));
        assert_eq!(gap.len(), 1);
        assert_eq!(gap[0].name, "master");
    }
}
