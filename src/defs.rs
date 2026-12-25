//! Definition candidates of a name, read from the published definition index
//! (`docs/format.md`, "Definition index"): the table of a commit and one bucket.

use crate::render::escape;
use crate::source::Location;
use kex_format::site::Location as Object;
use kex_format::{address, defs};
use std::collections::BTreeMap;
use std::fmt::Write;

/// One candidate, as the index records it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub kind: &'static str,
    pub path: String,
    pub line: usize,
    /// The `#if` condition of the line, or empty when it is unconditional.
    pub condition: String,
}

/// The candidates of the last name that was looked up, best first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    pub commit: String,
    pub name: String,
    pub rows: Vec<Candidate>,
    /// Whether the first row is the one to open without asking.
    pub direct: bool,
}

/// What an object of the index is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Table,
    Bucket,
    /// The paths whose rows in the base index are void.
    Gone,
}
impl Role {
    pub fn name(self) -> &'static str {
        match self {
            Role::Table => "table",
            Role::Bucket => "bucket",
            Role::Gone => "gone",
        }
    }
    pub fn parse(name: &str) -> Option<Self> {
        [Role::Table, Role::Bucket, Role::Gone]
            .into_iter()
            .find(|r| r.name() == name)
    }
}

/// Names an object in a request, so that the answer can be told apart from
/// other index objects: `defs <role> <offset> <packed> <size>`.
pub fn token(role: Role, at: Object) -> String {
    format!(
        "defs {} {} {} {}",
        role.name(),
        at.offset,
        at.packed,
        at.size
    )
}
/// Reads what follows `defs ` in a token.
pub fn parse_token(text: &str) -> Option<(Role, Object)> {
    let mut fields = text.split(' ');
    let role = Role::parse(fields.next()?)?;
    let mut number = || fields.next()?.parse().ok();
    let at = Object {
        offset: number()?,
        packed: number()?,
        size: number()?,
    };
    fields.next().is_none().then_some((role, at))
}

/// Where the release list says the definition index of a commit is: the
/// table under the tag `defs`, and the tables under `defs.d` and
/// `defs.d.gone` when the index is laid over that of another commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Places {
    pub base: Object,
    pub delta: Option<Object>,
    pub gone: Option<Object>,
}

/// What a lookup needs before it can answer.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// Objects of the pack to fetch and hand to [`Index::take`].
    Need(Vec<(Role, Object)>),
    Ready,
}

/// Definitions with their names, in name order.
type Named = Vec<(String, Candidate)>;

/// The objects of the index read so far, by their offset in the pack.
#[derive(Default)]
pub struct Index {
    objects: Vec<(u64, Role, String)>,
    pub found: Option<Found>,
}

const BUCKETS: usize = 32;
/// The buckets, or shards of uses, that a search reads of one index to put
/// the names in order. A start of a name that reaches further is too short.
pub const WIDE: usize = 16;
/// The names that a search lists beyond the one that was typed.
const NAMES: usize = 8;

// Generic kernel code first, then one architecture's, then copies kept for tools and examples.
fn tier(path: &str) -> u8 {
    if ["tools/", "samples/", "scripts/", "Documentation/"]
        .iter()
        .any(|dir| path.starts_with(dir))
    {
        2
    } else if path.starts_with("arch/") {
        1
    } else {
        0
    }
}

/// Orders the candidates of a name for a reader standing in the file `here`
/// and decides whether the first can be opened without asking: the only
/// candidate, the only one in `here`, or otherwise the only unconditional one
/// in generic kernel code.
pub fn rank(mut rows: Vec<Candidate>, here: &str) -> (Vec<Candidate>, bool) {
    rows.sort_by_key(|c| (c.path != here, tier(&c.path), !c.condition.is_empty()));
    let local = rows.iter().filter(|c| c.path == here).count();
    let plain = |c: &&Candidate| tier(&c.path) == 0 && c.condition.is_empty();
    let direct = match local {
        0 => rows.len() == 1 || (rows.iter().filter(plain).count() == 1 && plain(&&rows[0])),
        n => n == 1,
    };
    (rows, direct)
}

fn mark(kind: &str) -> &'static str {
    match kind {
        "function" => "ƒ",
        "struct" | "union" | "enum" => "S",
        "macro" => "#",
        "typedef" => "T",
        "enumerator" => "E",
        "label" => "L",
        _ => "V",
    }
}

impl Found {
    fn list(&self, current: Option<Location>, html: &mut String) {
        for c in &self.rows {
            let condition = if c.condition.is_empty() {
                String::new()
            } else {
                format!(" · if {}", escape(&c.condition))
            };
            let here = current.is_some_and(|l| l.path == c.path && l.start == c.line);
            // Opening the link checks that the tree has the file and the line.
            write!(
                html,
                "<a href='{}' aria-current='{here}'><b class='badge'>{}</b><span>{}:{}<small>{}{condition}</small></span></a>",
                address::format(&self.commit, &c.path, c.line, c.line),
                mark(c.kind),
                escape(&c.path),
                c.line,
                c.kind
            )
            .unwrap();
        }
    }
    fn title(&self, n: usize) -> String {
        let s = if n == 1 { "" } else { "s" };
        format!("{n} definition{s} of {}", escape(&self.name))
    }
    /// The candidates as a list to choose from. `data-direct` on the list
    /// says that its first link is the one to open without asking. Empty
    /// when there is none.
    pub fn choices(&self) -> String {
        if self.rows.is_empty() {
            return String::new();
        }
        let mut rows = String::new();
        self.list(None, &mut rows);
        let direct = if self.direct { " data-direct" } else { "" };
        format!(
            "<div{direct}><h3>{}</h3>{rows}</div>",
            self.title(self.rows.len())
        )
    }
    /// The same list for the Context panel, when `loc` is one of several
    /// candidates, so that a reader who was taken to one can reach the others.
    pub fn section(&self, loc: Location) -> String {
        let mut rows = String::new();
        self.list(Some(loc), &mut rows);
        if self.rows.len() < 2 || loc.sha != self.commit || !rows.contains("aria-current='true'") {
            return String::new();
        }
        format!(
            "<details open id='candidates'><summary>{}</summary>{rows}</details>",
            self.title(self.rows.len())
        )
    }
}

/// Where the first line of `text` starts whose first column is not `below`.
/// The lines are sorted by that column, which a tab ends.
fn partition(text: &str, below: impl Fn(&str) -> bool) -> usize {
    // Both ends are starts of lines.
    let (mut low, mut high) = (0, text.len());
    while low < high {
        let middle = low + (high - low) / 2;
        // The middle may fall inside a character, so the search is over bytes.
        let before = text.as_bytes()[low..middle]
            .iter()
            .rposition(|&b| b == b'\n');
        let start = before.map_or(low, |i| low + i + 1);
        let end = text[start..]
            .find('\n')
            .map_or(text.len(), |i| start + i + 1);
        let column = text[start..end]
            .split(['\t', '\n'])
            .next()
            .unwrap_or_default();
        if below(column) {
            low = end;
        } else {
            high = start;
        }
    }
    low
}

impl Index {
    fn text(&self, role: Role, at: Object) -> Option<&str> {
        // A damaged table may point a bucket at another kind of object.
        let fits = |o: &&(u64, Role, String)| {
            o.0 == at.offset && o.1 == role && o.2.len() as u64 == at.size
        };
        Some(self.objects.iter().find(fits)?.2.as_str())
    }

    // The rows of `name` in the index whose table is at `table`, or the object to fetch first.
    fn rows(&self, table: Object, name: &str) -> Result<Vec<Candidate>, (Role, Object)> {
        let text = self.text(Role::Table, table).ok_or((Role::Table, table))?;
        // `take` checked every object when it arrived, so a lookup reads
        // only the rows of the name: the table and a bucket are large.
        let after = partition(text, |first| first <= name);
        let row = text[..after].lines().next_back().unwrap_or_default();
        let mut fields = row.split(['\t', ' ']).skip(1).map(|n| n.parse().ok());
        let (Some(offset), Some(packed), Some(size)) = (
            fields.next().flatten(),
            fields.next().flatten(),
            fields.next().flatten(),
        ) else {
            return Ok(Vec::new());
        };
        let at = Object {
            offset,
            packed,
            size,
        };
        let bucket = self.text(Role::Bucket, at).ok_or((Role::Bucket, at))?;
        let from = partition(bucket, |row| row < name);
        let to = from + partition(&bucket[from..], |row| row <= name);
        let defs = defs::parse_bucket(&bucket[from..to]).unwrap_or_default();
        Ok(defs
            .iter()
            .map(|d| Candidate {
                kind: d.kind,
                path: d.path.into(),
                line: d.line as usize,
                condition: d.condition.into(),
            })
            .collect())
    }

    // The definitions of the names that start with `prefix` in the index
    // whose table is at `table`, in name order, or the objects to fetch
    // first. With `all`, those of every such name, or `None` when they fill
    // more than `WIDE` buckets; without, every definition of the first names,
    // a few more than a search lists.
    fn starting(
        &self,
        table: Object,
        prefix: &str,
        all: bool,
    ) -> Result<Option<Named>, Vec<(Role, Object)>> {
        let text = self
            .text(Role::Table, table)
            .ok_or(vec![(Role::Table, table)])?;
        // The bucket of the prefix itself, then each next one whose first
        // name starts with the prefix.
        let after = partition(text, |first| first <= prefix);
        let start = text[..after].trim_end_matches('\n').rfind('\n');
        let mut buckets = Vec::new();
        for (n, row) in text[start.map_or(0, |i| i + 1)..].lines().enumerate() {
            let mut fields = row.split(['\t', ' ']);
            if !fields
                .next()
                .is_some_and(|first| n == 0 || first.starts_with(prefix))
            {
                break;
            }
            let mut number = || fields.next()?.parse().ok();
            let (Some(offset), Some(packed), Some(size)) = (number(), number(), number()) else {
                break;
            };
            buckets.push(Object {
                offset,
                packed,
                size,
            });
        }
        if all {
            if buckets.len() > WIDE {
                return Ok(None);
            }
            // All of them at once: the order needs every name.
            let missing = buckets
                .iter()
                .filter(|at| self.text(Role::Bucket, **at).is_none());
            let need: Vec<(Role, Object)> = missing.map(|at| (Role::Bucket, *at)).collect();
            if !need.is_empty() {
                return Err(need);
            }
        }
        let mut found: Vec<(String, Candidate)> = Vec::new();
        let mut names = 0;
        for at in buckets {
            let bucket = self
                .text(Role::Bucket, at)
                .ok_or(vec![(Role::Bucket, at)])?;
            let from = partition(bucket, |row| row < prefix);
            for line in bucket[from..].lines() {
                // `take` checked the bucket, so one of its rows reads alone.
                let Some(d) = defs::parse_bucket(line).and_then(|mut row| row.pop()) else {
                    return Ok(Some(found));
                };
                names += usize::from(found.last().is_none_or(|f| f.0 != d.name));
                // The name itself and one more are read beyond those listed.
                if !d.name.starts_with(prefix) || (!all && names > NAMES + 2) {
                    return Ok(Some(found));
                }
                found.push((
                    d.name.into(),
                    Candidate {
                        kind: d.kind,
                        path: d.path.into(),
                        line: d.line as usize,
                        condition: d.condition.into(),
                    },
                ));
            }
        }
        Ok(Some(found))
    }

    // The definitions of the names that start with `prefix` in both layers,
    // without the void ones, as `starting` reads them.
    fn layers(
        &self,
        places: Places,
        prefix: &str,
        all: bool,
    ) -> Result<Option<Named>, Vec<(Role, Object)>> {
        let mut need = Vec::new();
        let gone = match places.gone {
            Some(at) => self.text(Role::Gone, at).or_else(|| {
                need.push((Role::Gone, at));
                None
            }),
            None => Some(""),
        };
        let mut read = |table| {
            self.starting(table, prefix, all)
                .map_err(|n| need.extend(n))
        };
        let base = read(places.base);
        let delta = match places.delta {
            Some(table) => read(table),
            None => Ok(Some(Vec::new())),
        };
        let (Some(gone), Ok(base), Ok(delta)) = (gone, base, delta) else {
            return Err(need);
        };
        let (Some(mut rows), Some(delta)) = (base, delta) else {
            return Ok(None);
        };
        let gone: Vec<&str> = gone.lines().collect();
        rows.retain(|c| gone.binary_search(&c.1.path.as_str()).is_err());
        rows.extend(delta);
        Ok(Some(rows))
    }

    /// Up to eight names of `commit` that start with `prefix`, other than
    /// `prefix` itself, as rows for the search list: each with the
    /// definition that a reader standing in the file `here` would be taken
    /// to. With `uses`, the number of files that mention each name, the
    /// names that the most files mention come first, so that `vm_area`
    /// leads to `vm_area_struct`; without it, or when more names start so
    /// than are read at once, the first names in name order. Empty when
    /// there is none; the objects to fetch when some are missing.
    pub fn names(
        &self,
        commit: &str,
        places: Places,
        prefix: &str,
        here: &str,
        uses: Option<&BTreeMap<String, u32>>,
    ) -> Result<String, Vec<(Role, Object)>> {
        // One letter starts thousands of names.
        if prefix.len() < 2 || !defs::valid_name(prefix) {
            return Ok(String::new());
        }
        let every = match uses {
            Some(_) => self.layers(places, prefix, true)?,
            None => None,
        };
        let uses = uses.filter(|_| every.is_some());
        let mut all = match every {
            Some(rows) => rows,
            None => self.layers(places, prefix, false)?.unwrap_or_default(),
        };
        all.retain(|c| c.0 != prefix);
        // In name order each index was read to the same number of names, so
        // the first names of the two together are complete.
        let files = |name: &str| uses.and_then(|u| u.get(name)).copied().unwrap_or(0);
        all.sort_by(|a, b| files(&b.0).cmp(&files(&a.0)).then_with(|| a.0.cmp(&b.0)));
        let mut html = String::new();
        for rows in all.chunk_by(|a, b| a.0 == b.0).take(NAMES) {
            let name = &rows[0].0;
            let (ranked, _) = rank(rows.iter().map(|r| r.1.clone()).collect(), here);
            let c = &ranked[0];
            let more = match ranked.len() {
                1 => String::new(),
                n => format!(" · {n} definitions"),
            };
            write!(
                html,
                "<a href='{}'><b class='badge'>{}</b><span>{}<small>{}:{} · {}{more}</small></span></a>",
                address::format(commit, &c.path, c.line, c.line),
                mark(c.kind),
                escape(name),
                escape(&c.path),
                c.line,
                c.kind
            )
            .unwrap();
        }
        if html.is_empty() {
            return Ok(html);
        }
        Ok(format!(
            "<div><h3>Names that start with {}</h3>{html}</div>",
            escape(prefix)
        ))
    }

    /// The objects that every lookup reads, whatever the name: the tables
    /// and the list of void paths. Empty once they are all here.
    pub fn prepare(&self, places: Places) -> Vec<(Role, Object)> {
        let tables = [Some(places.base), places.delta].into_iter().flatten();
        tables
            .map(|at| (Role::Table, at))
            .chain(places.gone.map(|at| (Role::Gone, at)))
            .filter(|need| self.text(need.0, need.1).is_none())
            .collect()
    }

    // Every definition of `name`, or the objects to fetch first.
    fn candidates(
        &self,
        places: Places,
        name: &str,
    ) -> Result<Vec<Candidate>, Vec<(Role, Object)>> {
        if !defs::valid_name(name) {
            return Ok(Vec::new());
        }
        let mut need = Vec::new();
        let gone = match places.gone {
            Some(at) => self.text(Role::Gone, at).or_else(|| {
                need.push((Role::Gone, at));
                None
            }),
            None => Some(""),
        };
        let base = self.rows(places.base, name).map_err(|n| need.push(n));
        let delta = match places.delta {
            Some(table) => self.rows(table, name).map_err(|n| need.push(n)),
            None => Ok(Vec::new()),
        };
        let (Some(gone), Ok(mut candidates), Ok(delta)) = (gone, base, delta) else {
            return Err(need);
        };
        // The list is sorted, and long: only the rows asked for are read.
        let listed = |path: &str| {
            let from = partition(gone, |row| row < path);
            gone[from..].lines().next() == Some(path)
        };
        candidates.retain(|c| !listed(&c.path));
        candidates.extend(delta);
        candidates.sort_by(|a, b| (&a.path, a.line, a.kind).cmp(&(&b.path, b.line, b.kind)));
        Ok(candidates)
    }

    /// Whether the index defines `name`, or the objects to fetch first.
    /// Unlike `step`, this leaves the answer that the page shows as it is.
    pub fn known(&self, places: Places, name: &str) -> Result<bool, Vec<(Role, Object)>> {
        Ok(!self.candidates(places, name)?.is_empty())
    }

    /// Moves the lookup of `name` in `commit` forward for a reader standing
    /// in the file `here`. On `Ready`, `found` holds the answer.
    pub fn step(&mut self, commit: &str, places: Places, name: &str, here: &str) -> Step {
        let candidates = match self.candidates(places, name) {
            Ok(candidates) => candidates,
            Err(need) => return Step::Need(need),
        };
        let (rows, direct) = rank(candidates, here);
        self.found = Some(Found {
            commit: commit.into(),
            name: name.into(),
            rows,
            direct,
        });
        Step::Ready
    }

    /// Takes an object that `step` asked for. False when the bytes are not
    /// what the index says they are.
    pub fn take(&mut self, role: Role, at: Object, bytes: Vec<u8>) -> bool {
        let Ok(text) = String::from_utf8(bytes) else {
            return false;
        };
        let valid = text.len() as u64 == at.size
            && match role {
                Role::Table => defs::parse_table(&text).is_some(),
                Role::Bucket => defs::parse_bucket(&text).is_some(),
                Role::Gone => text.lines().is_sorted(),
            };
        if !valid {
            return false;
        }
        self.objects.retain(|o| o.0 != at.offset);
        let buckets = |objects: &[(u64, Role, String)]| {
            objects.iter().filter(|o| o.1 == Role::Bucket).count()
        };
        if role == Role::Bucket && buckets(&self.objects) == BUCKETS {
            let oldest = self.objects.iter().position(|o| o.1 == Role::Bucket);
            self.objects.remove(oldest.unwrap());
        }
        self.objects.push((at.offset, role, text));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(path: &str, condition: &str) -> Candidate {
        Candidate {
            kind: "function",
            path: path.into(),
            line: 1,
            condition: condition.into(),
        }
    }
    fn paths(rows: &[Candidate]) -> Vec<&str> {
        rows.iter().map(|c| c.path.as_str()).collect()
    }

    #[test]
    fn a_lookup_finds_its_rows_in_sorted_text_without_reading_the_rest() {
        let text = "\t1\nb\t2\nb\t3\nd\t4\n";
        assert_eq!(partition(text, |first| first < "b"), 3);
        assert_eq!(partition(text, |first| first <= "b"), 11);
        assert_eq!(partition(text, |first| first <= "c"), 11);
        assert_eq!(partition(text, |first| first <= "z"), text.len());
        assert_eq!(partition(text, |_| false), 0);
        assert_eq!(partition("", |_| true), 0);
        // The middle of the text may be inside a character.
        for wide in ["a\t€\n", "a\té\nb\t€€\n", "é\t1\n€\t2\n"] {
            assert_eq!(partition(wide, |_| true), wide.len());
            assert_eq!(partition(wide, |_| false), 0);
        }
        // The last line may lack its line feed.
        assert_eq!(partition("a\nb", |first| first <= "a"), 2);
        assert_eq!(partition("a\nb", |first| first <= "b"), 3);
    }

    #[test]
    fn opens_the_local_or_the_only_plain_generic_definition_without_asking() {
        let all = vec![
            candidate("arch/alpha/boot/main.c", ""),
            candidate("include/linux/mm.h", "!defined(CONFIG_MMU)"),
            candidate("mm/memory.c", ""),
            candidate("tools/testing/vma/vma.c", ""),
        ];
        let (rows, direct) = rank(all.clone(), "fs/open.c");
        assert_eq!(
            paths(&rows),
            [
                "mm/memory.c",
                "include/linux/mm.h",
                "arch/alpha/boot/main.c",
                "tools/testing/vma/vma.c"
            ]
        );
        assert!(direct);
        let (rows, direct) = rank(all.clone(), "tools/testing/vma/vma.c");
        assert_eq!(rows[0].path, "tools/testing/vma/vma.c");
        assert!(direct);
        // Two generic unconditional candidates, or none, leave the choice to the reader.
        let mut two = all.clone();
        two.push(candidate("mm/nommu.c", ""));
        assert!(!rank(two, "fs/open.c").1);
        assert!(!rank(all[..2].to_vec(), "fs/open.c").1);
        assert!(rank(all[..1].to_vec(), "fs/open.c").1);
        assert_eq!(rank(Vec::new(), "fs/open.c"), (Vec::new(), false));
        let local = vec![candidate("a.c", "A"), candidate("a.c", "!A")];
        assert!(!rank(local, "a.c").1);
    }

    #[test]
    fn lists_candidates_as_text_and_marks_the_one_on_screen() {
        let mut found = Found {
            commit: "c".repeat(40),
            name: "f".into(),
            rows: vec![candidate("a b.c", ""), candidate("d.h", "A < 2 && B")],
            direct: true,
        };
        let html = found.choices();
        assert!(html.starts_with("<div data-direct><h3>2 definitions of f</h3>"));
        assert!(html.contains(&format!("href='#/linux/{}/a%20b.c:L1'", found.commit)));
        assert!(html.contains("function · if A &lt; 2 &amp;&amp; B</small>"));
        let sha: &'static str = found.commit.clone().leak();
        let at = |path, start| Location {
            sha,
            path,
            start,
            end: start,
        };
        assert!(found.section(at("d.h", 1)).contains("aria-current='true'"));
        assert_eq!(found.section(at("d.h", 2)), "");
        found.rows.truncate(1);
        found.direct = false;
        assert_eq!(found.section(at("a b.c", 1)), "");
        assert!(
            found
                .choices()
                .starts_with("<div><h3>1 definition of f</h3>")
        );
        found.rows.clear();
        assert_eq!(found.choices(), "");
    }

    fn object(offset: u64, text: &str) -> Object {
        Object {
            offset,
            packed: 5,
            size: text.len() as u64,
        }
    }

    #[test]
    fn reads_the_table_then_one_bucket_and_rejects_damaged_objects() {
        let bucket =
            "bar\tmacro\ta.h\t3\tdefined(X)\nfoo\tfunction\ta.c\t7\t\nfoo\tfunction\tb.c\t9\t\n";
        let at = object(10, bucket);
        let text = defs::format_table_row("", at);
        let table = object(90, &text);
        let places = Places {
            base: table,
            delta: None,
            gone: None,
        };
        let need = |role, at| Step::Need(vec![(role, at)]);
        let mut index = Index::default();
        assert_eq!(
            index.step("c", places, "foo", "b.c"),
            need(Role::Table, table)
        );
        assert!(!index.take(Role::Table, table, b"junk".to_vec()));
        assert!(index.take(Role::Table, table, text.into_bytes()));
        assert_eq!(
            index.step("c", places, "foo", "b.c"),
            need(Role::Bucket, at)
        );
        assert!(!index.take(Role::Bucket, at, bucket.replace("7", "0").into_bytes()));
        assert!(index.take(Role::Bucket, at, bucket.into()));
        assert_eq!(index.step("c", places, "foo", "b.c"), Step::Ready);
        let found = index.found.clone().unwrap();
        assert_eq!(paths(&found.rows), ["b.c", "a.c"]);
        assert!(found.direct);
        // Asking whether a name is defined leaves the answer on screen alone.
        assert_eq!(index.known(places, "bar"), Ok(true));
        assert_eq!(index.known(places, "nothing"), Ok(false));
        assert_eq!(index.known(places, "not a name"), Ok(false));
        assert_eq!(index.found.as_ref().unwrap().name, "foo");
        assert_eq!(
            Index::default().known(places, "foo"),
            Err(vec![(Role::Table, table)])
        );
        assert_eq!(index.step("c", places, "nothing", "b.c"), Step::Ready);
        assert!(index.found.as_ref().unwrap().rows.is_empty());
        assert_eq!(index.step("c", places, "not a name", "b.c"), Step::Ready);
        assert!(index.found.as_ref().unwrap().rows.is_empty());
    }

    // The names of a search list, in its order.
    fn listed(html: &str) -> Vec<&str> {
        let rows = html.split("<span>").skip(1);
        rows.map(|row| row.split('<').next().unwrap()).collect()
    }

    #[test]
    fn lists_the_most_used_names_first_however_many_start_with_what_was_typed() {
        // As `vm_area` in Linux: eleven functions sort before the struct
        // that nearly every use of the prefix means.
        let functions = [
            "add_early",
            "alloc",
            "alloc_pages",
            "cachep",
            "dup",
            "free",
            "free_rcu_cb",
            "init_from",
            "map_pages",
            "register_early",
        ];
        let mut names: Vec<String> = functions.iter().map(|f| format!("vm_area_{f}")).collect();
        names.extend(["vm_area_struct".into(), "vm_area_unmap_pages".into()]);
        // Two buckets, cut in the middle of the names.
        let rows = |names: &[String]| -> String {
            let row = |n: &String| format!("{n}\tfunction\tmm.c\t1\t\n");
            names.iter().map(row).collect()
        };
        let (first, second) = (rows(&names[..5]), rows(&names[5..]));
        let (one, two) = (object(10, &first), object(20, &second));
        let table = defs::format_table_row("", one) + &defs::format_table_row("vm_area_f", two);
        let places = Places {
            base: object(40, &table),
            delta: None,
            gone: None,
        };
        let mut index = Index::default();
        assert!(index.take(Role::Table, places.base, table.into_bytes()));
        let uses = BTreeMap::from([
            ("vm_area_struct".to_string(), 841),
            ("vm_area_free".to_string(), 9),
            ("vm_area_alloc".to_string(), 8),
        ]);
        // Every bucket that the prefix reaches is asked for at once.
        assert_eq!(
            index
                .names("c", places, "vm_area", "", Some(&uses))
                .unwrap_err(),
            [(Role::Bucket, one), (Role::Bucket, two)]
        );
        assert!(index.take(Role::Bucket, one, first.into()));
        assert!(index.take(Role::Bucket, two, second.into()));
        let html = index
            .names("c", places, "vm_area", "", Some(&uses))
            .unwrap();
        let ranked = listed(&html);
        assert_eq!(ranked.len(), NAMES);
        assert_eq!(
            ranked[..4],
            [
                "vm_area_struct",
                "vm_area_free",
                "vm_area_alloc",
                "vm_area_add_early"
            ]
        );
        // Without the uses the first names in name order, which end before it.
        let html = index.names("c", places, "vm_area", "", None).unwrap();
        assert_eq!(listed(&html)[..2], ["vm_area_add_early", "vm_area_alloc"]);
        assert!(!html.contains("vm_area_struct"));
    }

    #[test]
    fn lists_in_name_order_when_too_many_buckets_start_with_what_was_typed() {
        // One name per bucket, one bucket more than a search reads.
        let names: Vec<String> = (0..=WIDE).map(|n| format!("wide_{n:02}")).collect();
        let mut index = Index::default();
        let mut table = String::new();
        for (n, name) in names.iter().enumerate() {
            let bucket = format!("{name}\tmacro\ta.h\t1\t\n");
            let at = object(n as u64, &bucket);
            table += &defs::format_table_row(if n == 0 { "" } else { name }, at);
            assert!(index.take(Role::Bucket, at, bucket.into()));
        }
        let places = Places {
            base: object(100, &table),
            delta: None,
            gone: None,
        };
        assert!(index.take(Role::Table, places.base, table.into_bytes()));
        let uses = BTreeMap::from([(names[WIDE].clone(), 7)]);
        let html = index.names("c", places, "wide_", "", Some(&uses)).unwrap();
        assert_eq!(listed(&html), names[..NAMES]);
        // One letter more leaves few enough, and the most used comes first.
        let html = index.names("c", places, "wide_1", "", Some(&uses)).unwrap();
        assert_eq!(listed(&html)[0], names[WIDE]);
    }

    #[test]
    fn lists_the_names_that_start_with_what_was_typed_across_buckets_and_layers() {
        let first = "bar\tmacro\ta.h\t3\t\nfoo\tfunction\ta.c\t7\t\nfoo_a\tfunction\tb.c\t9\t\n";
        let second = "foo_b\tstruct\tb.c\t2\t\nfoo_b\tstruct\tz.h\t5\t\nfop\tmacro\ta.h\t1\t\n";
        let delta = "foo_c\tfunction\tnew.c\t2\t\n";
        let (one, two, three) = (object(10, first), object(20, second), object(30, delta));
        let table = defs::format_table_row("", one) + &defs::format_table_row("foo_b", two);
        let delta_table = defs::format_table_row("", three);
        let gone = "z.h\n";
        let places = Places {
            base: object(40, &table),
            delta: Some(object(50, &delta_table)),
            gone: Some(object(60, gone)),
        };
        let mut index = Index::default();
        // The tables and the void paths first, then every bucket the prefix reaches.
        assert_eq!(
            index
                .names("c", places, "fo", "b.c", None)
                .unwrap_err()
                .len(),
            3
        );
        assert!(index.take(Role::Table, places.base, table.into_bytes()));
        assert!(index.take(Role::Table, places.delta.unwrap(), delta_table.into_bytes()));
        assert!(index.take(Role::Gone, places.gone.unwrap(), gone.into()));
        let need = index.names("c", places, "fo", "b.c", None).unwrap_err();
        assert_eq!(need, [(Role::Bucket, one), (Role::Bucket, three)]);
        assert!(index.take(Role::Bucket, one, first.into()));
        assert!(index.take(Role::Bucket, three, delta.into()));
        assert_eq!(
            index.names("c", places, "fo", "b.c", None).unwrap_err(),
            [(Role::Bucket, two)]
        );
        assert!(index.take(Role::Bucket, two, second.into()));
        let html = index.names("c", places, "foo", "b.c", None).unwrap();
        // The name itself is not repeated, the void path is left out, and
        // the names of both layers come in name order.
        assert_eq!(listed(&html), ["foo_a", "foo_b", "foo_c"]);
        assert!(
            html.starts_with("<div><h3>Names that start with foo</h3><a href='#/linux/c/b.c:L9'>")
        );
        assert!(html.contains("foo_b<small>b.c:2 · struct</small>"));
        assert!(
            index
                .names("c", places, "fo", "b.c", None)
                .unwrap()
                .contains(">fop<")
        );
        // With the files that mention each name, the most mentioned come
        // first, and the names of a tie in name order.
        let uses = BTreeMap::from([("foo_c".to_string(), 5), ("fop".to_string(), 9)]);
        let html = index.names("c", places, "foo", "b.c", Some(&uses)).unwrap();
        assert_eq!(listed(&html), ["foo_c", "foo_a", "foo_b"]);
        let html = index.names("c", places, "fo", "b.c", Some(&uses)).unwrap();
        assert_eq!(listed(&html), ["fop", "foo_c", "foo", "foo_a", "foo_b"]);
        // Nothing for one letter, for text that is no name, and for no match.
        for prefix in ["f", "not a name", "fox"] {
            assert_eq!(index.names("c", places, prefix, "b.c", None).unwrap(), "");
        }
    }

    #[test]
    fn lays_the_changed_sources_over_the_base_index() {
        let base = "foo\tfunction\ta.c\t7\t\nfoo\tfunction\tb.c\t9\t\nfoo\tmacro\tz.h\t1\t\n";
        let delta = "foo\tfunction\tb.c\t12\t\nfoo\tfunction\tnew.c\t2\t\n";
        let gone = "b.c\nz.h\n";
        let (base_at, delta_at, gone_at) = (object(10, base), object(20, delta), object(30, gone));
        let base_table = defs::format_table_row("", base_at);
        let delta_table = defs::format_table_row("", delta_at);
        let places = Places {
            base: object(40, &base_table),
            delta: Some(object(50, &delta_table)),
            gone: Some(gone_at),
        };
        let mut index = Index::default();
        assert_eq!(
            index.step("c", places, "foo", ""),
            Step::Need(vec![
                (Role::Gone, gone_at),
                (Role::Table, places.base),
                (Role::Table, places.delta.unwrap())
            ])
        );
        assert!(!index.take(Role::Gone, gone_at, b"z.h\nb.c\n".to_vec()));
        assert!(index.take(Role::Gone, gone_at, gone.into()));
        assert!(index.take(Role::Table, places.base, base_table.into_bytes()));
        assert!(index.take(Role::Table, places.delta.unwrap(), delta_table.into_bytes()));
        assert_eq!(
            index.step("c", places, "foo", ""),
            Step::Need(vec![(Role::Bucket, base_at), (Role::Bucket, delta_at)])
        );
        assert!(index.take(Role::Bucket, base_at, base.into()));
        assert!(index.take(Role::Bucket, delta_at, delta.into()));
        assert_eq!(index.step("c", places, "foo", ""), Step::Ready);
        let rows = &index.found.as_ref().unwrap().rows;
        let lines: Vec<_> = rows.iter().map(|c| (c.path.as_str(), c.line)).collect();
        assert_eq!(lines, [("a.c", 7), ("b.c", 12), ("new.c", 2)]);
    }
}
