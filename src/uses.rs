//! The index of uses in the browser: the lines of the shown commit that
//! mention a name (`docs/uses.md`).
//!
//! JavaScript fetches bytes; everything here decides which bytes are needed
//! next and turns the lines into HTML. The index names the files and how
//! many lines of each mention the name; the line numbers come from the
//! files themselves, which are read a few at a time.

use crate::render::{escape, icon};
use crate::source::Location;
use kex_format::defs::parse_table;
use kex_format::site::Location as At;
use kex_uses::{Delta, FileUse, chunk_len, find, lines, path_chunk, valid_name};
use std::collections::BTreeMap;
use std::fmt::Write;

/// Lines listed before the reader asks for more.
const PAGE: usize = 30;
/// Most files read in one round.
const BATCH: usize = 6;
/// Shards kept between lookups: those of the widest start of a name that
/// is counted, in both layers, and a few more.
const SHARDS: usize = 2 * crate::defs::WIDE + 8;
/// Longest part of a line that is shown.
const SHOWN: usize = 160;

/// Where the release list says the index of uses of a commit is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Places {
    /// The table of shards and the list of path chunks of a whole index:
    /// the commit's own, or the one of the base commit that the commit's
    /// index is laid over.
    pub base: (At, At),
    /// How the files differ from the base. With it the index is laid over.
    pub files: Option<At>,
    /// The same two objects for the files that changed or were added,
    /// unless there are none.
    pub delta: Option<(At, At)>,
}

/// What the commit holds at a path.
pub enum Located {
    File(At),
    /// The listing of the file's directory is not loaded yet.
    Listing,
    Missing,
}

/// What a lookup needs next.
#[derive(Debug, PartialEq)]
pub enum Step {
    Need {
        /// Objects to fetch, each to hand to [`Index::deliver`] with its token.
        objects: Vec<(At, String)>,
        /// Paths whose directory listings the catalog must load.
        listings: Vec<String>,
    },
    /// The lookup is finished, or the name is not one the index holds.
    Ready,
    /// The published index does not fit the commit.
    Invalid,
}

/// The files that mention each name that starts with what was asked.
#[derive(Debug, PartialEq)]
pub enum Counts {
    /// Objects to fetch, each to hand to [`Index::deliver`] with its token.
    Need(Vec<(At, String)>),
    /// The number of files by name. A name that no file mentions is absent.
    Found(BTreeMap<String, u32>),
    /// Too many names start so for their shards to be read.
    Wide,
}

/// One table of shards with its path list, as far as it has been fetched.
#[derive(Default)]
struct Layer {
    /// The first name of each shard and where the shard is, read once.
    table: Option<Vec<(String, At)>>,
    /// Number of files and where each chunk of their paths is.
    paths: Option<(u32, Vec<At>)>,
    chunks: BTreeMap<u32, Vec<String>>,
}

/// The lines of one file that mention the name.
struct Group {
    path: String,
    lines: Vec<(u32, String)>,
}

/// The index of uses of the commit that was asked last, as far as it has
/// been fetched, and the lookup that is under way.
#[derive(Default)]
pub struct Index {
    commit: String,
    places: Option<Places>,
    layers: [Layer; 2],
    delta: Option<Delta>,
    checked: Option<bool>,
    /// Shards by their offset in the pack, oldest first.
    shards: Vec<(u64, String)>,
    name: String,
    /// The files that mention the name, in path order.
    uses: Option<Vec<FileUse>>,
    /// The files read so far, and how many of `uses` that covers.
    groups: Vec<Group>,
    next: usize,
    /// Lines to list before the lookup rests.
    target: usize,
    /// The files of this round, as positions in `uses`, and their bytes.
    batch: Vec<usize>,
    sources: BTreeMap<usize, (u64, Option<Vec<u8>>)>,
}

fn parse_paths(text: &str) -> Option<(u32, Vec<At>)> {
    let mut rows = text.strip_suffix('\n')?.split('\n');
    let files: u32 = rows.next()?.parse().ok()?;
    let mut chunks = Vec::new();
    for row in rows {
        let mut numbers = row.split(' ').map(|n| n.parse::<u64>().ok());
        let at = At {
            offset: numbers.next()??,
            packed: numbers.next()??,
            size: numbers.next()??,
        };
        if numbers.next().is_some() {
            return None;
        }
        // As for every object of the pack: it has bytes, and an end.
        kex_format::checked::location_end(at.offset, at.packed, at.size, 1)?;
        chunks.push(at);
    }
    (chunks.len() as u64 == u64::from(files).div_ceil(1024)).then_some((files, chunks))
}

impl Index {
    fn objects(places: Places) -> [Option<(At, At)>; 2] {
        [Some(places.base), places.delta]
    }

    /// The tables, path lists and the list of differences still to fetch.
    fn unopened(&self, places: Places) -> Vec<(At, String)> {
        let mut need = Vec::new();
        for (n, at) in Self::objects(places).into_iter().enumerate() {
            let Some((table, paths)) = at else {
                continue;
            };
            if self.layers[n].table.is_none() {
                need.push((table, format!("table {n}")));
            }
            if self.layers[n].paths.is_none() {
                need.push((paths, format!("paths {n}")));
            }
        }
        if let Some(at) = places.files.filter(|_| self.delta.is_none()) {
            need.push((at, "files".into()));
        }
        need
    }

    fn files(&self, layer: usize) -> u32 {
        self.layers[layer].paths.as_ref().map_or(0, |p| p.0)
    }

    /// Whether the differences fit the two layers that were fetched.
    fn fits(&self, places: Places) -> bool {
        match &self.delta {
            None => places.delta.is_none(),
            Some(delta) => {
                delta.base_files == self.files(0) && delta.ranks.len() == self.files(1) as usize
            }
        }
    }

    /// The layer and the number in it of file `file` of the merged list.
    fn place(&self, file: u32) -> (usize, u32) {
        match &self.delta {
            Some(delta) if file >= delta.base_files => (1, file - delta.base_files),
            _ => (0, file),
        }
    }

    fn path(&self, file: u32) -> Option<&str> {
        let (layer, n) = self.place(file);
        let chunk = self.layers[layer].chunks.get(&(n / 1024))?;
        chunk.get((n % 1024) as usize).map(String::as_str)
    }

    fn shard(&self, at: At) -> Option<&str> {
        let found = self.shards.iter().find(|s| s.0 == at.offset);
        found.map(|s| s.1.as_str())
    }

    /// How many lines are listed.
    fn listed(&self) -> usize {
        self.groups.iter().map(|g| g.lines.len()).sum()
    }

    /// Lets the lookup that is under way list another page of lines.
    pub fn more(&mut self) {
        self.target = self.listed() + PAGE;
    }

    // Forgets what was read of another commit.
    fn open(&mut self, commit: &str, places: Places) {
        if self.commit != commit || self.places != Some(places) {
            *self = Self {
                commit: commit.into(),
                places: Some(places),
                ..Self::default()
            };
        }
    }

    /// In how many files of `commit` each name that starts with `prefix` is
    /// mentioned, for putting the names in order. With an index laid over
    /// another the numbers of the two layers are added, so a file that
    /// changed counts twice. The lookup that is under way stays as it is.
    pub fn counts(&mut self, commit: &str, places: Places, prefix: &str) -> Counts {
        if prefix.len() < 2 || !kex_format::defs::valid_name(prefix) {
            return Counts::Wide;
        }
        self.open(commit, places);
        let mut need = Vec::new();
        let mut wanted = Vec::new();
        for (n, at) in Self::objects(places).into_iter().enumerate() {
            let Some((at, _)) = at else {
                continue;
            };
            let Some(table) = &self.layers[n].table else {
                need.push((at, format!("table {n}")));
                continue;
            };
            // The shard of the prefix itself, then each next one whose
            // first name starts with the prefix.
            let after = table.partition_point(|row| row.0.as_str() <= prefix);
            let more = table[after..]
                .iter()
                .take_while(|row| row.0.starts_with(prefix));
            let shards = &table[after.saturating_sub(1)..after + more.count()];
            if shards.len() > crate::defs::WIDE {
                return Counts::Wide;
            }
            wanted.extend(shards.iter().map(|row| row.1));
        }
        let missing = wanted.iter().filter(|at| self.shard(**at).is_none());
        need.extend(missing.map(|at| (*at, format!("z {} {}", at.offset, at.size))));
        if !need.is_empty() {
            return Counts::Need(need);
        }
        let mut found = BTreeMap::new();
        for at in wanted {
            let rows = self.shard(at).unwrap_or_default().lines();
            let rows = rows.filter_map(|row| row.split_once('\t'));
            for (name, uses) in rows.skip_while(|row| row.0 < prefix) {
                if !name.starts_with(prefix) {
                    break;
                }
                // One step per file.
                *found.entry(name.to_string()).or_insert(0) += uses.split(' ').count() as u32;
            }
        }
        Counts::Found(found)
    }

    /// Moves the lookup of `name` in `commit` forward. `locate` says what
    /// the commit holds at a path. On `Ready`, [`Index::section`] has the
    /// answer.
    pub fn step(
        &mut self,
        commit: &str,
        places: Places,
        name: &str,
        locate: impl Fn(&str) -> Located,
    ) -> Step {
        self.open(commit, places);
        if self.name != name {
            self.name = name.into();
            self.uses = None;
            self.groups.clear();
            self.batch.clear();
            self.sources.clear();
            // The count comes first; the lines when the reader asks.
            (self.next, self.target) = (0, 0);
        }
        if !valid_name(name) {
            return Step::Ready;
        }
        let objects = self.unopened(places);
        if !objects.is_empty() {
            let listings = Vec::new();
            return Step::Need { objects, listings };
        }
        let fits = self.checked.unwrap_or_else(|| self.fits(places));
        self.checked = Some(fits);
        if !fits {
            return Step::Invalid;
        }
        if self.uses.is_none() {
            // One shard of each layer holds the row of the name.
            let mut wanted = Vec::new();
            for (n, layer) in self.layers.iter().enumerate() {
                let Some(table) = &layer.table else {
                    continue;
                };
                // The last shard whose first name is not greater.
                let after = table.partition_point(|row| row.0.as_str() <= name);
                // A name before the first shard has no uses in the layer.
                let Some(row) = after.checked_sub(1).map(|i| &table[i]) else {
                    continue;
                };
                wanted.push((n, row.1));
            }
            let missing = wanted.iter().filter(|(_, at)| self.shard(*at).is_none());
            let objects: Vec<(At, String)> = missing
                .map(|(_, at)| (*at, format!("z {} {}", at.offset, at.size)))
                .collect();
            if !objects.is_empty() {
                let listings = Vec::new();
                return Step::Need { objects, listings };
            }
            let mut found = [Vec::new(), Vec::new()];
            for (n, at) in wanted {
                let uses = self.shard(at).and_then(|s| find(s, name, self.files(n)));
                let Some(uses) = uses else {
                    return Step::Invalid;
                };
                found[n] = uses;
            }
            let [base, over] = found;
            let merged = match &self.delta {
                Some(delta) => delta.merge(&base, &over),
                None => Some(base),
            };
            let Some(merged) = merged else {
                return Step::Invalid;
            };
            self.uses = Some(merged);
        }
        loop {
            let uses = self.uses.as_deref().unwrap_or_default();
            if self.batch.is_empty() {
                if self.listed() >= self.target || self.next == uses.len() {
                    return Step::Ready;
                }
                // As many files as are likely to fill the page.
                let mut expected = self.listed();
                while self.batch.len() < BATCH && self.next < uses.len() && expected < self.target {
                    expected += uses[self.next].lines as usize;
                    self.batch.push(self.next);
                    self.next += 1;
                }
                self.sources.clear();
            }
            // The paths of the round, then the listings, then the files.
            let mut chunks: Vec<(usize, u32)> = self
                .batch
                .iter()
                .map(|&i| self.place(uses[i].file))
                .map(|(layer, n)| (layer, n / 1024))
                .filter(|(layer, chunk)| !self.layers[*layer].chunks.contains_key(chunk))
                .collect();
            // The layers alternate in path order.
            chunks.sort_unstable();
            chunks.dedup();
            if !chunks.is_empty() {
                let mut objects = Vec::new();
                for (layer, chunk) in chunks {
                    let list = self.layers[layer].paths.as_ref();
                    let Some(&at) = list.and_then(|p| p.1.get(chunk as usize)) else {
                        return Step::Invalid;
                    };
                    objects.push((at, format!("chunk {layer} {chunk}")));
                }
                let listings = Vec::new();
                return Step::Need { objects, listings };
            }
            let mut objects = Vec::new();
            let mut listings = Vec::new();
            let mut sizes = Vec::new();
            for &i in &self.batch {
                let Some(path) = self.path(uses[i].file) else {
                    return Step::Invalid;
                };
                match locate(path) {
                    Located::Listing => listings.push(path.to_string()),
                    Located::Missing => return Step::Invalid,
                    Located::File(at) => {
                        if !self.sources.get(&i).is_some_and(|s| s.1.is_some()) {
                            objects.push((at, format!("src {i}")));
                        }
                        sizes.push((i, at.size));
                    }
                }
            }
            for (i, size) in sizes {
                self.sources.entry(i).or_insert((size, None));
            }
            if !objects.is_empty() || !listings.is_empty() {
                return Step::Need { objects, listings };
            }
            for i in std::mem::take(&mut self.batch) {
                let file = uses[i].file;
                let (Some(path), Some((_, Some(src)))) = (self.path(file), self.sources.get(&i))
                else {
                    return Step::Invalid;
                };
                let rows: Vec<&[u8]> = src.split(|&b| b == b'\n').collect();
                let text = |n: u32| {
                    let row = rows.get(n as usize - 1).copied().unwrap_or_default();
                    let line = String::from_utf8_lossy(row);
                    let words: Vec<&str> = line.split_whitespace().collect();
                    words.join(" ").chars().take(SHOWN).collect::<String>()
                };
                let group = Group {
                    path: path.to_string(),
                    lines: lines(src, name).into_iter().map(|n| (n, text(n))).collect(),
                };
                self.groups.push(group);
            }
            self.sources.clear();
        }
    }

    /// Takes the bytes that `token` names. False when they are not what
    /// the index promised.
    pub fn deliver(&mut self, token: &str, bytes: Vec<u8>) -> bool {
        let mut words = token.split(' ');
        let kind = words.next().unwrap_or_default();
        let mut number = || words.next()?.parse::<u64>().ok();
        let (a, b) = (number(), number());
        let Some(places) = self.places.filter(|_| words.next().is_none()) else {
            return false;
        };
        let len = bytes.len() as u64;
        if let ("src", Some(i), None) = (kind, a, b) {
            // A number too large for this machine names nothing.
            let source = usize::try_from(i)
                .ok()
                .and_then(|i| self.sources.get_mut(&i));
            let source = source.filter(|s| s.0 == len);
            return source.map(|s| s.1 = Some(bytes)).is_some();
        }
        let Ok(text) = String::from_utf8(bytes) else {
            return false;
        };
        let of = |n: u64| Self::objects(places).get(n as usize).copied().flatten();
        match (kind, a, b) {
            ("table", Some(n), None) => {
                let rows = of(n)
                    .filter(|at| at.0.size == len)
                    .and_then(|_| parse_table(&text));
                let own = |(name, at): (&str, At)| (name.to_string(), at);
                rows.map(|rows| {
                    self.layers[n as usize].table = Some(rows.into_iter().map(own).collect())
                })
                .is_some()
            }
            ("paths", Some(n), None) => {
                let parsed = of(n)
                    .filter(|at| at.1.size == len)
                    .and_then(|_| parse_paths(&text));
                parsed
                    .map(|p| self.layers[n as usize].paths = Some(p))
                    .is_some()
            }
            ("files", None, None) => {
                let fits = places.files.is_some_and(|at| at.size == len);
                let delta = Delta::parse(&text).filter(|_| fits);
                delta.map(|d| self.delta = Some(d)).is_some()
            }
            ("z", Some(offset), Some(size)) if size == len => {
                self.shards.retain(|s| s.0 != offset);
                if self.shards.len() == SHARDS {
                    self.shards.remove(0);
                }
                self.shards.push((offset, text));
                true
            }
            ("chunk", Some(n @ 0..2), Some(chunk)) => {
                let layer = &mut self.layers[n as usize];
                let Some((files, list)) = &layer.paths else {
                    return false;
                };
                let Ok(chunk) = u32::try_from(chunk) else {
                    return false;
                };
                let fits = list.get(chunk as usize).is_some_and(|at| at.size == len);
                let paths = path_chunk(&text, chunk_len(*files, chunk)).filter(|_| fits);
                let paths = paths.map(|p| p.into_iter().map(String::from).collect());
                paths.map(|p| layer.chunks.insert(chunk, p)).is_some()
            }
            _ => false,
        }
    }

    /// The Context section for the lookup, on a page that shows `loc`.
    /// Empty when there is none for the commit.
    pub fn section(&self, loc: Location) -> String {
        let Some(uses) = self.uses.as_ref().filter(|_| loc.sha == self.commit) else {
            return String::new();
        };
        let name = escape(&self.name);
        let total: u64 = uses.iter().map(|u| u64::from(u.lines)).sum();
        let mut html = format!(
            "<details open id='uses' data-name='{name}'><summary title='Lines that mention the name outside comments and strings'>{}References to {name} <span class='count'>{total}</span>{}</summary>",
            icon("refs"),
            icon("right")
        );
        let files = match uses.len() {
            0 => "No C source, header or assembly file mentions this name.".into(),
            1 => "In 1 file.".into(),
            n => format!("In {n} files, in path order."),
        };
        write!(html, "<p class='status'>{files}</p>").unwrap();
        for group in &self.groups {
            for (n, text) in &group.lines {
                let n = *n as usize;
                let here = loc.path == group.path && (loc.start..=loc.end).contains(&n);
                write!(
                    html,
                    "<a class='ref' href='{}' aria-current='{here}'><code>{}</code><small>{}:{n}</small></a>",
                    kex_format::address::format(loc.sha, &group.path, n, n),
                    escape(text),
                    escape(&group.path),
                )
                .unwrap();
            }
        }
        if self.next == 0 && !uses.is_empty() {
            html.push_str("<button id='more-uses'>Show the lines</button>");
        } else if self.next < uses.len() {
            write!(
                html,
                "<button id='more-uses'>Show more · {} of {} files read</button>",
                self.next,
                uses.len()
            )
            .unwrap();
        }
        html.push_str("</details>");
        html
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kex_uses::Builder;

    const COMMIT: &str = "c0ffee";
    type Files = Vec<(&'static str, &'static str)>;

    /// The objects of a small site by their offset in the pack.
    #[derive(Default)]
    struct Site {
        objects: Vec<Vec<u8>>,
        /// Every file of the commit and where its bytes are.
        files: Vec<(&'static str, At)>,
    }

    impl Site {
        fn put(&mut self, bytes: &[u8]) -> At {
            self.objects.push(bytes.to_vec());
            At {
                offset: self.objects.len() as u64 - 1,
                packed: 1,
                size: bytes.len() as u64,
            }
        }

        /// Publishes the index of `files`: its table and its path list.
        fn layer(&mut self, files: &Files) -> (At, At) {
            let mut builder = Builder::new();
            for (path, src) in files {
                assert!(builder.add(path, &kex_uses::count(src.as_bytes())));
            }
            let index = builder.finish();
            let mut table = String::new();
            for (first, shard) in &index.shards {
                let at = self.put(shard.as_bytes());
                table.push_str(&kex_format::defs::format_table_row(first, at));
            }
            let mut paths = format!("{}\n", index.files);
            for chunk in &index.paths {
                let at = self.put(chunk.as_bytes());
                paths.push_str(&format!("{} {} {}\n", at.offset, at.packed, at.size));
            }
            (self.put(table.as_bytes()), self.put(paths.as_bytes()))
        }

        fn source(&mut self, files: &Files) {
            for (path, src) in files {
                let at = self.put(src.as_bytes());
                self.files.retain(|f| f.0 != *path);
                self.files.push((path, at));
            }
        }

        /// Runs a lookup until it rests and counts the rounds of fetching.
        fn lookup(&self, index: &mut Index, places: Places, name: &str) -> usize {
            let mut rounds = 0;
            loop {
                let locate = |path: &str| match self.files.iter().find(|f| f.0 == path) {
                    Some(file) => Located::File(file.1),
                    None => Located::Missing,
                };
                match index.step(COMMIT, places, name, locate) {
                    Step::Ready => return rounds,
                    Step::Invalid => panic!("invalid"),
                    Step::Need { objects, listings } => {
                        assert!(listings.is_empty() && !objects.is_empty());
                        rounds += 1;
                        for (at, token) in objects {
                            let bytes = self.objects[at.offset as usize].clone();
                            assert!(index.deliver(&token, bytes), "{token}");
                        }
                    }
                }
            }
        }
    }

    fn base() -> Files {
        vec![
            ("a.c", "int foo;\n/* foo */\nvoid f(void) { foo = 1; }\n"),
            ("b.h", "extern int foo;\tint bar;\n"),
            ("c.c", "int bar; // foo\n"),
            ("d.c", "char *s = \"foo\";\nint x = foo +\n\tfoo;\n"),
        ]
    }

    fn loc(path: &'static str, line: usize) -> Location {
        Location {
            sha: COMMIT,
            path,
            start: line,
            end: line,
        }
    }

    fn refs(html: &str) -> Vec<&str> {
        let hrefs = html.split("href='#/linux/c0ffee/").skip(1);
        hrefs.map(|rest| rest.split_once('\'').unwrap().0).collect()
    }

    #[test]
    fn counts_first_and_reads_the_files_when_asked() {
        let mut site = Site::default();
        site.source(&base());
        let places = Places {
            base: site.layer(&base()),
            files: None,
            delta: None,
        };
        let mut index = Index::default();
        // The table and the path list, then the shard.
        assert_eq!(site.lookup(&mut index, places, "foo"), 2);
        let html = index.section(loc("a.c", 1));
        assert!(html.contains("References to foo <span class='count'>5</span>"));
        assert!(html.contains("In 3 files, in path order."));
        assert!(html.contains("<button id='more-uses'>Show the lines</button>"));
        assert!(refs(&html).is_empty());
        // The lines: the path chunk, then the files.
        index.more();
        assert_eq!(site.lookup(&mut index, places, "foo"), 2);
        let html = index.section(loc("a.c", 3));
        assert_eq!(
            refs(&html),
            ["a.c:L1", "a.c:L3", "b.h:L1", "d.c:L2", "d.c:L3"]
        );
        assert!(html.contains("aria-current='true'><code>void f(void) { foo = 1; }</code>"));
        assert!(html.contains("<code>extern int foo; int bar;</code><small>b.h:1</small>"));
        assert!(!html.contains("more-uses"));
        assert_eq!(
            index.section(Location {
                sha: "other",
                ..loc("a.c", 1)
            }),
            ""
        );
        // Another name of the same shard needs nothing; a keyword is not looked up.
        assert_eq!(site.lookup(&mut index, places, "bar"), 0);
        assert!(index.section(loc("a.c", 1)).contains("In 2 files"));
        assert_eq!(site.lookup(&mut index, places, "nothing_here"), 0);
        assert!(index.section(loc("a.c", 1)).contains("No C source"));
        assert_eq!(site.lookup(&mut index, places, "int"), 0);
        assert_eq!(index.section(loc("a.c", 1)), "");
    }

    #[test]
    fn counts_the_files_of_every_name_that_starts_with_what_was_asked() {
        let files: Files = vec![
            (
                "a.c",
                "struct vm_area_struct *v = vm_area_alloc(mm);\nvm_area_free(v);\n",
            ),
            (
                "b.c",
                "struct vm_area_struct *a, *b;\nvm_area_free(a);\nvm_area_free(b);\n",
            ),
            (
                "c.h",
                "struct vm_area_struct;\nint vm_flags, vmalloc_total;\n",
            ),
        ];
        let changed: Files = vec![("d.c", "struct vm_area_struct *d;\n")];
        let mut site = Site::default();
        let delta = Delta {
            base_files: 3,
            ranks: vec![3],
            gone: vec![],
        };
        let places = Places {
            base: site.layer(&files),
            files: Some(site.put(delta.format().as_bytes())),
            delta: Some(site.layer(&changed)),
        };
        let mut index = Index::default();
        let mut counts = |prefix: &str| loop {
            match index.counts(COMMIT, places, prefix) {
                Counts::Need(objects) => {
                    for (at, token) in objects {
                        let bytes = site.objects[at.offset as usize].clone();
                        assert!(index.deliver(&token, bytes), "{token}");
                    }
                }
                Counts::Found(found) => {
                    break found
                        .into_iter()
                        .map(|(name, n)| format!("{name} {n}"))
                        .collect();
                }
                Counts::Wide => break Vec::new(),
            }
        };
        // Files, not lines, and both layers together.
        assert_eq!(
            counts("vm_area"),
            ["vm_area_alloc 1", "vm_area_free 2", "vm_area_struct 4"]
        );
        assert_eq!(counts("vm_f"), ["vm_flags 1"]);
        assert_eq!(counts("vm").len(), 5);
        assert!(counts("nothing").is_empty());
        // One letter, or text that is no name, is not counted.
        assert_eq!(index.counts(COMMIT, places, "v"), Counts::Wide);
        assert_eq!(index.counts(COMMIT, places, "vm area"), Counts::Wide);
        // A lookup of one name goes on as before.
        assert_eq!(site.lookup(&mut index, places, "vm_area_free"), 1);
        assert!(
            index
                .section(loc("a.c", 1))
                .contains("<span class='count'>3</span>")
        );
    }

    #[test]
    fn an_index_laid_over_a_base_lists_the_files_in_path_order() {
        // Against the base: a.c is gone, d.c changed, and two files are new.
        let changed: Files = vec![
            ("a0.c", "long foo;\n"),
            ("d.c", "int y;\nint x = foo;\n"),
            ("e.c", "foo();\n"),
        ];
        let mut site = Site::default();
        site.source(&base());
        site.files.retain(|f| f.0 != "a.c");
        site.source(&changed);
        let delta = Delta {
            base_files: 4,
            ranks: vec![1, 3, 4],
            gone: vec![0, 3],
        };
        let places = Places {
            base: site.layer(&base()),
            files: Some(site.put(delta.format().as_bytes())),
            delta: Some(site.layer(&changed)),
        };
        let mut index = Index::default();
        site.lookup(&mut index, places, "foo");
        assert!(
            index
                .section(loc("b.h", 1))
                .contains("<span class='count'>4</span>")
        );
        index.more();
        site.lookup(&mut index, places, "foo");
        let html = index.section(loc("b.h", 1));
        assert_eq!(refs(&html), ["a0.c:L1", "b.h:L1", "d.c:L2", "e.c:L1"]);

        // A name that only the base has.
        let mut index = Index::default();
        site.lookup(&mut index, places, "bar");
        let html = index.section(loc("a0.c", 1));
        assert!(html.contains("<span class='count'>2</span>"), "{html}");

        // Differences that do not fit the layers are refused.
        let wrong = Delta {
            base_files: 5,
            ..delta
        };
        let places = Places {
            files: Some(site.put(wrong.format().as_bytes())),
            ..places
        };
        let mut index = Index::default();
        let locate = |_: &str| Located::Missing;
        let Step::Need { objects, .. } = index.step(COMMIT, places, "foo", locate) else {
            panic!();
        };
        for (at, token) in objects {
            assert!(index.deliver(&token, site.objects[at.offset as usize].clone()));
        }
        assert_eq!(index.step(COMMIT, places, "foo", locate), Step::Invalid);
        assert!(!index.deliver("table 0", b"x".to_vec()));
        assert!(!index.deliver("chunk 0 7", Vec::new()));
        assert!(!index.deliver("src 0", Vec::new()));
    }
}
