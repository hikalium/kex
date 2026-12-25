//! Full-text search in the browser: the lines of the shown commit that
//! contain what the search box holds (`docs/text-index.md`).
//!
//! JavaScript fetches bytes; everything here decides which bytes are needed
//! next and turns the lines it finds into HTML. The index only narrows the
//! search to candidate files: every line shown was matched in the file.

use crate::render::{escape, file_icon};
use crate::source::Tree;
use kex_format::site::Location as At;
use kex_text::bits::varint;
use kex_text::{Candidates, Lists, Plan, Root, Span, fold, scan};
use std::collections::BTreeMap;
use std::fmt::Write;

/// How the table of contents starts, before the parts of the document table.
const TOC: &[u8] = b"kex-text-docs\x01";
/// How the list of the files that differ from the base commit starts.
const DELTA: &[u8] = b"kex-text-delta\x01";
/// Documents per part of the document table.
const PART: usize = 128;
/// Most candidate files fetched in one round.
const BATCH_FILES: usize = 12;
/// Compressed bytes after which a round of candidate files is closed.
const BATCH_BYTES: u64 = 96 * 1024;
/// Lines shown for one search.
const PAGE: usize = 20;
/// Candidate files one search reads before it gives up filling the page.
const SCANNED: usize = 96;
/// Leaves and posting lists kept between searches.
const KEPT: usize = 256;
/// Longest part of a line that is shown.
const SHOWN: usize = 160;

/// Bytes of the pack to fetch.
#[derive(Debug, PartialEq)]
pub enum Piece {
    /// A compressed object, to decompress.
    Object(At),
    /// Bytes that are stored as they are.
    Raw(Span),
}

/// What a search needs next.
#[derive(Debug, PartialEq)]
pub enum Step {
    /// These bytes, each to hand to [`Index::deliver`] with its token.
    Need(Vec<(Piece, String)>),
    /// The search is finished, or the text cannot be searched for.
    Ready,
    /// The published index does not fit the commit.
    Invalid,
}

/// Where the release list says the text index of a commit is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Places {
    /// The table of contents of a whole index: the commit's own, or the
    /// one of the base commit that the commit's index is laid over.
    pub base: At,
    /// How the files differ from the base. With it the index is laid over.
    pub files: Option<At>,
    /// The table of contents of the index of the files that changed or
    /// were added, unless there are none.
    pub delta: Option<At>,
}

/// A document: the file it stands for.
struct Doc {
    path: String,
    at: At,
    /// False for a file that is not text, which no search reads.
    searched: bool,
    /// True when the bytes are shown one character each.
    bytes: bool,
}

struct Hit {
    path: String,
    line: usize,
    text: String,
}

/// One index: its table of contents and the parts of the document table
/// read so far.
struct Opened {
    root: Root,
    parts: Vec<At>,
    docs: BTreeMap<usize, Vec<Doc>>,
}

/// How the files of a commit differ from the files of its base, both
/// sorted by path as bytes.
struct Delta {
    base_docs: u32,
    /// For each file that changed or was added, in path order: how many
    /// paths of the base sort before it.
    ranks: Vec<u32>,
    /// The documents of the base that are void, ascending.
    gone: Vec<u32>,
}

/// A document: the layer (0 is the base, 1 the files laid over it) and the
/// number in it.
type Item = (usize, u32);

enum Stage {
    Plan(Vec<(usize, Plan)>),
    Lists(Vec<(usize, Lists)>),
    Scan {
        /// The candidates in path order.
        order: Vec<Item>,
        /// The first position in `order` that no round has taken.
        next: usize,
        /// The files of this round.
        batch: Vec<Item>,
    },
    Done,
}

/// The text index of the commit that was searched last, as far as it has
/// been fetched, and the search that is under way.
#[derive(Default)]
pub struct Index {
    commit: String,
    places: Option<Places>,
    layers: [Option<Opened>; 2],
    delta: Option<Delta>,
    /// Whether the fetched tables of contents were checked against the commit.
    checked: Option<bool>,
    /// Leaves, decompressed, and posting lists by their offset in the pack.
    objects: BTreeMap<u64, Vec<u8>>,
    /// The fetched files of this round.
    files: BTreeMap<Item, Vec<u8>>,
    /// The text as it was typed, and as it is matched.
    label: String,
    needle: Vec<u8>,
    stage: Option<Stage>,
    hits: Vec<Hit>,
    scanned: usize,
    /// True when files that may hold more lines were not read.
    more: bool,
}

fn parse_part(text: &str) -> Option<Vec<Doc>> {
    let row = |row: &str| {
        let (path, rest) = row.split_once('\t')?;
        let mut fields = rest.split(' ');
        // As everywhere in the format: no sign and no leading zeros.
        let mut number = || {
            let field = fields.next()?;
            kex_format::site::number(field)
        };
        let at = At {
            offset: number()?,
            packed: number()?,
            size: number()?,
        };
        let kind = fields.next()?;
        let known = kex_format::index::KINDS.contains(&kind);
        let whole = fields.next().is_none() && kex_format::index::valid_path(path);
        kex_format::checked::location_end(at.offset, at.packed, at.size, 1)?;
        (known && whole).then(|| Doc {
            path: path.into(),
            at,
            searched: !matches!(kind, "hex" | "empty"),
            bytes: kind == "bytes",
        })
    };
    text.lines().map(row).collect()
}

/// Reads a table of contents.
fn open(bytes: &[u8]) -> Option<Opened> {
    let rest = bytes.strip_prefix(TOC)?;
    let mut pos = 0;
    let count = varint(rest, &mut pos).ok()?;
    let mut parts = Vec::new();
    let mut end = 0u64;
    for _ in 0..count {
        let mut number = || varint(rest, &mut pos).ok();
        let at = At {
            offset: end.checked_add(number()?)?,
            packed: number()?,
            size: number()?,
        };
        end = at.offset.checked_add(at.packed)?;
        if at.packed == 0 || at.size > kex_format::site::MAX_TABLE {
            return None;
        }
        parts.push(at);
    }
    let root = Root::parse(&rest[pos..]).ok()?;
    let fits = (root.docs() as usize).div_ceil(PART) == parts.len();
    fits.then_some(Opened {
        root,
        parts,
        docs: BTreeMap::new(),
    })
}

fn parse_delta(bytes: &[u8]) -> Option<Delta> {
    let rest = bytes.strip_prefix(DELTA)?;
    let mut at = 0;
    let mut number = || {
        varint(rest, &mut at)
            .ok()
            .and_then(|n| u32::try_from(n).ok())
    };
    let base_docs = number()?;
    let mut lists = [Vec::new(), Vec::new()];
    for list in &mut lists {
        let mut last = 0u32;
        for _ in 0..number()? {
            last = last.checked_add(number()?)?;
            list.push(last);
        }
    }
    let [ranks, gone] = lists;
    let whole = at == rest.len()
        && ranks.last().is_none_or(|&r| r <= base_docs)
        && gone.last().is_none_or(|&g| g < base_docs)
        && gone.windows(2).all(|pair| pair[0] < pair[1]);
    whole.then_some(Delta {
        base_docs,
        ranks,
        gone,
    })
}

impl Opened {
    fn doc(&self, doc: u32) -> Option<&Doc> {
        self.docs
            .get(&(doc as usize / PART))?
            .get(doc as usize % PART)
    }
}

impl Index {
    fn doc(&self, item: Item) -> Option<&Doc> {
        self.layers[item.0].as_ref()?.doc(item.1)
    }

    /// The tables of contents and the list of differences that are still
    /// to be fetched.
    fn unopened(&self, places: Places) -> Vec<(Piece, String)> {
        let mut need = Vec::new();
        if self.layers[0].is_none() {
            need.push((Piece::Object(places.base), "root 0".into()));
        }
        if let Some(at) = places.files.filter(|_| self.delta.is_none()) {
            need.push((Piece::Object(at), "files".into()));
        }
        if let Some(at) = places.delta.filter(|_| self.layers[1].is_none()) {
            need.push((Piece::Object(at), "root 1".into()));
        }
        need
    }

    /// Whether what was fetched is the index of the commit: a whole index
    /// names the commit, and one that is laid over a base fits that base.
    fn fits(&self) -> bool {
        let own = |layer: &Opened| layer.root.tag() == self.commit.as_bytes();
        let Some(base) = &self.layers[0] else {
            return false;
        };
        match (&self.delta, &self.layers[1]) {
            (None, None) => own(base),
            (None, Some(_)) => false,
            (Some(delta), over) => {
                let changed = over.as_ref().map_or(0, |layer| layer.root.docs() as usize);
                delta.base_docs == base.root.docs()
                    && delta.ranks.len() == changed
                    && over.as_ref().is_none_or(own)
            }
        }
    }

    /// Asks for the tables of contents of the index of `commit` ahead of
    /// the first search, which then needs one round of fetching less.
    pub fn prepare(&mut self, commit: &str, places: Places) -> Step {
        if self.commit != commit || self.places != Some(places) {
            *self = Self {
                commit: commit.into(),
                places: Some(places),
                ..Self::default()
            };
        }
        let need = self.unopened(places);
        if !need.is_empty() {
            return Step::Need(need);
        }
        let fits = self.checked.unwrap_or_else(|| self.fits());
        self.checked = Some(fits);
        if fits { Step::Ready } else { Step::Invalid }
    }

    /// The candidates of every layer as one list in path order: the base
    /// without its void documents, and each changed or added file before
    /// the base documents from its rank on.
    fn merge(&self, found: Vec<(usize, Candidates)>) -> Option<Vec<Item>> {
        let mut base = Vec::new();
        let mut over = Vec::new();
        for (layer, candidates) in found {
            let docs = self.layers[layer].as_ref()?.root.docs();
            if let Candidates::Docs(list) = &candidates
                && list.last().is_some_and(|&last| last >= docs)
            {
                return None;
            }
            let target = if layer == 0 { &mut base } else { &mut over };
            target.extend(candidates.from(0));
        }
        let (ranks, gone): (&[u32], &[u32]) = match &self.delta {
            Some(delta) => (&delta.ranks, &delta.gone),
            None => (&[], &[]),
        };
        base.retain(|doc| gone.binary_search(doc).is_err());
        let mut order = Vec::with_capacity(base.len() + over.len());
        let mut over = over.into_iter().peekable();
        for doc in base {
            while let Some(&n) = over.peek()
                && *ranks.get(n as usize)? <= doc
            {
                order.push((1, n));
                over.next();
            }
            order.push((0, doc));
        }
        order.extend(over.map(|n| (1, n)));
        Some(order)
    }

    /// Moves the search for `query` in `commit` forward. On `Ready`,
    /// [`Index::results`] has the answer.
    pub fn step(&mut self, commit: &str, places: Places, query: &str) -> Step {
        let opened = self.prepare(commit, places);
        let query = query.trim();
        let needle = fold(query).unwrap_or_default();
        // The heading shows the query as typed, also when only its case changed.
        self.label = query.into();
        if needle != self.needle || self.stage.is_none() {
            // Another search: what is kept between searches stays.
            if self.objects.len() > KEPT {
                self.objects.clear();
            }
            self.files.clear();
            self.hits.clear();
            self.needle = needle;
            self.stage = None;
            (self.scanned, self.more) = (0, false);
        }
        if self.needle.is_empty() {
            self.stage = Some(Stage::Done);
            return Step::Ready;
        }
        if opened != Step::Ready {
            return opened;
        }
        loop {
            let layers = || (0..2).filter_map(|n| Some((n, self.layers[n].as_ref()?)));
            let stage = self.stage.take().unwrap_or_else(|| {
                Stage::Plan(
                    layers()
                        .map(|(n, l)| (n, Plan::new(&l.root, &self.needle)))
                        .collect(),
                )
            });
            match stage {
                Stage::Plan(plans) => {
                    let root = |n: usize| &self.layers[n].as_ref().unwrap().root;
                    let wanted = |(n, plan): &(usize, Plan)| plan.leaves(root(*n));
                    let need: Vec<(Piece, String)> = plans
                        .iter()
                        .flat_map(wanted)
                        .filter(|at| !self.objects.contains_key(&at.offset))
                        .map(|at| (Piece::Object(at), format!("z {} {}", at.offset, at.size)))
                        .collect();
                    if !need.is_empty() {
                        self.stage = Some(Stage::Plan(plans));
                        return Step::Need(need);
                    }
                    let mut lists = Vec::new();
                    for (n, plan) in plans {
                        let leaves: Vec<&[u8]> = plan
                            .leaves(root(n))
                            .iter()
                            .map(|at| self.objects[&at.offset].as_slice())
                            .collect();
                        let Ok(found) = plan.lists(root(n), &leaves) else {
                            return Step::Invalid;
                        };
                        lists.push((n, found));
                    }
                    self.stage = Some(Stage::Lists(lists));
                }
                Stage::Lists(lists) => {
                    let need: Vec<(Piece, String)> = lists
                        .iter()
                        .flat_map(|(_, lists)| lists.spans())
                        .filter(|span| !self.objects.contains_key(&span.offset))
                        .map(|span| {
                            (
                                Piece::Raw(span),
                                format!("raw {} {}", span.offset, span.len),
                            )
                        })
                        .collect();
                    if !need.is_empty() {
                        self.stage = Some(Stage::Lists(lists));
                        return Step::Need(need);
                    }
                    let mut found = Vec::new();
                    for (n, lists) in lists {
                        let postings: Vec<&[u8]> = lists
                            .spans()
                            .iter()
                            .map(|span| self.objects[&span.offset].as_slice())
                            .collect();
                        let Ok(candidates) = lists.candidates(&postings) else {
                            return Step::Invalid;
                        };
                        found.push((n, candidates));
                    }
                    let Some(order) = self.merge(found) else {
                        return Step::Invalid;
                    };
                    self.stage = Some(Stage::Scan {
                        order,
                        next: 0,
                        batch: Vec::new(),
                    });
                }
                Stage::Scan {
                    order,
                    mut next,
                    mut batch,
                } => {
                    if batch.is_empty() {
                        if next == order.len() {
                            self.stage = Some(Stage::Done);
                            continue;
                        }
                        // The table for two rounds of candidates at once, so
                        // that the second round does not wait for it.
                        let ahead = order[next..].iter().take(2 * BATCH_FILES);
                        let mut parts: Vec<(usize, usize)> = ahead
                            .map(|&(layer, doc)| (layer, doc as usize / PART))
                            .filter(|(layer, part)| {
                                let held = self.layers[*layer].as_ref();
                                !held.is_some_and(|l| l.docs.contains_key(part))
                            })
                            .collect();
                        parts.sort();
                        parts.dedup();
                        if !parts.is_empty() {
                            let need = parts.iter().filter_map(|&(layer, part)| {
                                let at = *self.layers[layer].as_ref()?.parts.get(part)?;
                                Some((Piece::Object(at), format!("part {layer} {part}")))
                            });
                            let need: Vec<(Piece, String)> = need.collect();
                            if need.len() != parts.len() {
                                return Step::Invalid;
                            }
                            self.stage = Some(Stage::Scan { order, next, batch });
                            return Step::Need(need);
                        }
                        // One round of files: as many as are likely to fill
                        // the page.
                        let mut bytes = 0;
                        while let Some(&item) = order.get(next) {
                            let full = batch.len() == BATCH_FILES || bytes >= BATCH_BYTES;
                            let Some(file) = self.doc(item).filter(|_| !full) else {
                                break;
                            };
                            if file.searched {
                                bytes += file.at.packed;
                                batch.push(item);
                            }
                            next += 1;
                        }
                        self.files.clear();
                    }
                    let missing = batch.iter().filter(|item| !self.files.contains_key(item));
                    let need: Vec<(Piece, String)> = missing
                        .filter_map(|&item| {
                            let at = self.doc(item)?.at;
                            Some((Piece::Object(at), format!("file {} {}", item.0, item.1)))
                        })
                        .collect();
                    if !need.is_empty() {
                        self.stage = Some(Stage::Scan { order, next, batch });
                        return Step::Need(need);
                    }
                    let mut hits = std::mem::take(&mut self.hits);
                    let mut left = batch.len();
                    'files: for item in &batch {
                        let (Some(file), Some(content)) = (self.doc(*item), self.files.get(item))
                        else {
                            continue;
                        };
                        for m in scan::matches(&self.needle, content) {
                            if hits.len() == PAGE {
                                break 'files;
                            }
                            let text = match file.bytes {
                                true => m.bytes.iter().map(|&b| char::from(b)).collect(),
                                false => String::from_utf8_lossy(m.bytes).into_owned(),
                            };
                            hits.push(Hit {
                                path: file.path.clone(),
                                line: m.line,
                                text,
                            });
                        }
                        left -= 1;
                    }
                    self.hits = hits;
                    self.scanned += batch.len() - left;
                    self.files.clear();
                    let full = self.hits.len() == PAGE || self.scanned >= SCANNED;
                    if full || next == order.len() {
                        self.more = left > 0 || next < order.len();
                        self.stage = Some(Stage::Done);
                    } else {
                        self.stage = Some(Stage::Scan {
                            order,
                            next,
                            batch: Vec::new(),
                        });
                    }
                }
                Stage::Done => {
                    self.stage = Some(Stage::Done);
                    return Step::Ready;
                }
            }
        }
    }

    /// Takes the bytes that `token` names. False when they are not what
    /// the index promised.
    pub fn deliver(&mut self, token: &str, bytes: Vec<u8>) -> bool {
        let mut words = token.split(' ');
        let kind = words.next().unwrap_or_default();
        let mut number = || words.next()?.parse::<u64>().ok();
        let len = bytes.len() as u64;
        let Some(places) = self.places else {
            return false;
        };
        match (kind, number(), number()) {
            ("root", Some(layer @ 0..2), None) => {
                let layer = layer as usize;
                let at = if layer == 0 {
                    Some(places.base)
                } else {
                    places.delta
                };
                if self.layers[layer].is_none() && at.is_some_and(|at| at.size == len) {
                    self.layers[layer] = open(&bytes);
                }
                self.layers[layer].is_some()
            }
            ("files", None, None) => {
                if self.delta.is_none() && places.files.is_some_and(|at| at.size == len) {
                    self.delta = parse_delta(&bytes);
                }
                self.delta.is_some()
            }
            ("z" | "raw", Some(offset), Some(size)) if size == len => {
                self.objects.insert(offset, bytes);
                true
            }
            ("part", Some(layer @ 0..2), Some(part)) => {
                let Some(opened) = &mut self.layers[layer as usize] else {
                    return false;
                };
                let part = part as usize;
                let Some(at) = opened.parts.get(part) else {
                    return false;
                };
                let full = (opened.root.docs() as usize - part * PART).min(PART);
                let rows = String::from_utf8(bytes)
                    .ok()
                    .filter(|text| text.len() as u64 == at.size)
                    .and_then(|text| parse_part(&text))
                    .filter(|rows| rows.len() == full);
                rows.map(|rows| opened.docs.insert(part, rows)).is_some()
            }
            ("file", Some(layer @ 0..2), Some(doc)) => {
                let item = u32::try_from(doc).ok().map(|doc| (layer as usize, doc));
                let item = item.filter(|&item| self.doc(item).is_some_and(|d| d.at.size == len));
                item.map(|item| self.files.insert(item, bytes)).is_some()
            }
            _ => false,
        }
    }

    /// The lines found, as search results that link to them in tree `t`.
    /// Empty when the text cannot be searched for.
    pub fn results(&self, t: &Tree) -> String {
        if self.needle.is_empty() || t.sha != self.commit {
            return String::new();
        }
        let label = escape(&self.label);
        let count = match (self.hits.len(), self.more) {
            (0, false) => format!("No line contains {label}"),
            (0, true) => format!(
                "No line in the first {} candidate files contains {label}",
                self.scanned
            ),
            (1, false) => format!("1 line contains {label}"),
            (n, false) => format!("{n} lines contain {label}"),
            (n, true) => format!("First {n} lines that contain {label}"),
        };
        let mut html = format!("<h3 id='lines'>{count} · {}</h3>", t.version);
        for hit in &self.hits {
            let shown: String = hit.text.trim().chars().take(SHOWN).collect();
            write!(
                html,
                "<a href='{}'>{}<span>{}<small>{}:{}</small></span></a>",
                kex_format::address::format(t.sha, &hit.path, hit.line, hit.line),
                file_icon(&hit.path),
                escape(&shown),
                escape(&hit.path),
                hit.line
            )
            .unwrap();
        }
        html
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_document_must_lie_inside_the_pack() {
        let rows = parse_part("a.c\t7 2 9 text\nb\t0 1 0 empty\n").unwrap();
        assert_eq!((rows[0].path.as_str(), rows[0].at.offset), ("a.c", 7));
        for bad in [
            "a.c\t7 0 9 text\n",
            "a.c\t7 2 33554433 text\n",
            "a.c\t18446744073709551615 2 9 text\n",
            "a.c\t+7 2 9 text\n",
            "a.c\t7 02 9 text\n",
        ] {
            assert!(parse_part(bad).is_none(), "{bad:?}");
        }
    }
    use kex_text::bits::put_varint;
    use kex_text::{Options, index};

    const COMMIT: &str = "c0ffee";
    const LEAVES: u64 = 100_000;
    const LISTS: u64 = 500_000;
    const PARTS: u64 = 600_000;
    const TOC_AT: u64 = 700_000;
    /// How far apart the layers of a test site lie in the pack.
    const LAYER: u64 = 1_000_000;

    type Files = Vec<(&'static str, Vec<u8>, &'static str)>;

    /// A small published index and the files it was built from.
    struct Layer {
        files: Files,
        leaves: Vec<Vec<u8>>,
        lists: Vec<u8>,
        parts: Vec<String>,
        toc: Vec<u8>,
    }

    /// The index of `files` for `tag`, stored from `shift` on.
    fn layer(files: Files, options: Options, tag: &str, shift: u64) -> Layer {
        let built = index(options, |each| {
            for (_, content, kind) in &files {
                each(if *kind == "hex" { b"" } else { content });
            }
            Ok::<(), ()>(())
        })
        .unwrap();
        let at = |offset: u64, size: usize| At {
            offset,
            packed: 10,
            size: size as u64,
        };
        let places: Vec<At> = (0u64..)
            .zip(&built.leaves)
            .map(|(n, leaf)| at(shift + LEAVES + n * 100, leaf.bytes.len()))
            .collect();
        let rows: Vec<String> = (0u64..)
            .zip(&files)
            .map(|(n, (path, content, kind))| {
                format!("{path}\t{} 10 {} {kind}\n", shift + n * 1000, content.len())
            })
            .collect();
        let parts: Vec<String> = rows.chunks(PART).map(|rows| rows.concat()).collect();
        let mut toc = TOC.to_vec();
        put_varint(&mut toc, parts.len() as u64);
        for (n, part) in parts.iter().enumerate() {
            // Parts lie 1000 bytes apart and are 10 bytes long in the pack.
            put_varint(&mut toc, if n == 0 { shift + PARTS } else { 990 });
            put_varint(&mut toc, 10);
            put_varint(&mut toc, part.len() as u64);
        }
        toc.extend(built.root(tag.as_bytes(), shift + LISTS, &places));
        Layer {
            files,
            leaves: built.leaves.into_iter().map(|leaf| leaf.bytes).collect(),
            lists: built.lists,
            parts,
            toc,
        }
    }

    struct Site {
        layers: Vec<Layer>,
        /// How the second layer differs from the first.
        delta: Option<Vec<u8>>,
    }

    fn site(files: Files, options: Options) -> Site {
        Site {
            layers: vec![layer(files, options, COMMIT, 0)],
            delta: None,
        }
    }

    impl Site {
        fn places(&self) -> Places {
            let at = |offset: u64, size: usize| At {
                offset,
                packed: 10,
                size: size as u64,
            };
            Places {
                base: at(TOC_AT, self.layers[0].toc.len()),
                files: self.delta.as_ref().map(|d| at(TOC_AT + 100, d.len())),
                delta: self.layers.get(1).map(|l| at(LAYER + TOC_AT, l.toc.len())),
            }
        }

        fn fetch(&self, token: &str) -> Vec<u8> {
            let words: Vec<&str> = token.split(' ').collect();
            let number = |n: usize| words[n].parse::<u64>().unwrap();
            // A leaf or a list is named by its offset, which tells the layer.
            let stored = |offset: u64| {
                let layer = &self.layers[(offset / LAYER) as usize];
                (layer, (offset % LAYER) as usize)
            };
            match words[0] {
                "root" => self.layers[number(1) as usize].toc.clone(),
                "files" => self.delta.clone().unwrap(),
                "z" => {
                    let (layer, at) = stored(number(1));
                    layer.leaves[(at - LEAVES as usize) / 100].clone()
                }
                "raw" => {
                    let (layer, at) = stored(number(1));
                    let from = at - LISTS as usize;
                    layer.lists[from..from + number(2) as usize].to_vec()
                }
                "part" => self.layers[number(1) as usize].parts[number(2) as usize]
                    .clone()
                    .into_bytes(),
                "file" => self.layers[number(1) as usize].files[number(2) as usize]
                    .1
                    .clone(),
                other => panic!("{other}"),
            }
        }

        /// Runs a search to its end and counts the rounds of fetching.
        fn search(&self, index: &mut Index, query: &str) -> (String, usize) {
            let tree = Tree::parse("vX", COMMIT, "");
            let mut rounds = 0;
            loop {
                match index.step(COMMIT, self.places(), query) {
                    Step::Ready => return (index.results(&tree), rounds),
                    Step::Invalid => panic!("invalid"),
                    Step::Need(pieces) => {
                        assert!(!pieces.is_empty());
                        rounds += 1;
                        for (_, token) in pieces {
                            assert!(index.deliver(&token, self.fetch(&token)), "{token}");
                        }
                    }
                }
            }
        }
    }

    fn sources() -> Files {
        vec![
            (
                "Makefile",
                b"all:\n\tcc -o Sched_Core main.c\n".to_vec(),
                "text",
            ),
            ("blob.bin", b"\0sched_core\0".to_vec(), "hex"),
            (
                "kernel/sched/core.c",
                b"// <b>\nvoid sched_core(void)\n{\n\tsched_core_inner(); /* zq */\n}\n".to_vec(),
                "text",
            ),
            ("latin.c", b"caf\xe9 sched_core\n".to_vec(), "bytes"),
        ]
    }

    fn links(html: &str) -> Vec<&str> {
        let hrefs = html.split("<a href='#/linux/c0ffee/").skip(1);
        hrefs.map(|rest| rest.split_once('\'').unwrap().0).collect()
    }

    #[test]
    fn finds_the_lines_through_the_index_and_reads_only_candidate_files() {
        let site = site(sources(), Options::default());
        let mut index = Index::default();
        let (html, rounds) = site.search(&mut index, " Sched_Core ");
        // The contents, the leaves, the lists, the document table, the files.
        assert_eq!(rounds, 5);
        // With the contents fetched ahead, a search needs one round less.
        let mut ahead = Index::default();
        assert!(matches!(
            ahead.prepare(COMMIT, site.places()),
            Step::Need(_)
        ));
        assert!(ahead.deliver("root 0", site.layers[0].toc.clone()));
        assert_eq!(ahead.prepare(COMMIT, site.places()), Step::Ready);
        assert_eq!(site.search(&mut ahead, "sched_core").1, 4);
        assert!(html.starts_with("<h3 id='lines'>4 lines contain Sched_Core · vX</h3>"));
        let found = [
            "Makefile:L2",
            "kernel/sched/core.c:L2",
            "kernel/sched/core.c:L4",
            "latin.c:L1",
        ];
        assert_eq!(links(&html), found);
        assert!(html.contains("café sched_core"));
        // The same search again needs nothing; another one reuses the contents.
        assert_eq!(site.search(&mut index, "sched_core").1, 0);
        let (html, rounds) = site.search(&mut index, "<b>");
        assert!(rounds < 5 && html.contains("1 line contains &lt;b&gt;"));
        assert!(html.contains("<span>// &lt;b&gt;<small>"));
        let (html, _) = site.search(&mut index, "no_such_name");
        assert!(html.starts_with("<h3 id='lines'>No line contains no_such_name"));
        // Too short for the index: every text file is a candidate.
        let (html, _) = site.search(&mut index, "zq");
        assert!(html.contains("1 line contains zq") && html.contains("core.c:L4'"));
        assert_eq!(site.search(&mut index, "  "), (String::new(), 0));
    }

    #[test]
    fn an_index_laid_over_a_base_commit_searches_both_in_path_order() {
        // Against the base: Makefile is gone, core.c changed, and two files
        // are new, one before every base path and one after.
        let changed: Files = vec![
            ("COPYING", b"sched_core is free\n".to_vec(), "text"),
            (
                "kernel/sched/core.c",
                b"void sched_core(void) { }\nint zq;\n".to_vec(),
                "text",
            ),
            ("lib.c", b"sched_core();\n".to_vec(), "text"),
        ];
        let mut delta = DELTA.to_vec();
        // Four base documents; ranks 0, 2, 4; documents 0 and 2 are void.
        for n in [4, 3, 0, 2, 2, 2, 0, 2] {
            put_varint(&mut delta, n);
        }
        let site = Site {
            layers: vec![
                layer(sources(), Options::default(), "base", 0),
                layer(changed, Options::default(), COMMIT, LAYER),
            ],
            delta: Some(delta),
        };
        let mut index = Index::default();
        let (html, rounds) = site.search(&mut index, "sched_core");
        // Both layers are read in the same rounds.
        assert_eq!(rounds, 5);
        let found = [
            "COPYING:L1",
            "kernel/sched/core.c:L1",
            "latin.c:L1",
            "lib.c:L1",
        ];
        assert_eq!(links(&html), found);
        // A needle that the index cannot narrow passes over the void files too.
        assert_eq!(
            links(&site.search(&mut index, "zq").0),
            ["kernel/sched/core.c:L2"]
        );
        assert!(
            site.search(&mut index, "cc -o")
                .0
                .contains("No line contains")
        );

        // The same data under a release row that names no differences is
        // the index of another commit.
        let mut plain = Index::default();
        let places = Places {
            files: None,
            delta: None,
            ..site.places()
        };
        assert!(matches!(plain.step(COMMIT, places, "zq"), Step::Need(_)));
        assert!(plain.deliver("root 0", site.layers[0].toc.clone()));
        assert_eq!(plain.step(COMMIT, places, "zq"), Step::Invalid);
    }

    #[test]
    fn stops_at_a_full_page_and_refuses_data_that_does_not_fit() {
        let many: Vec<u8> = b"needle here\n".repeat(PAGE + 5);
        let mut files = sources();
        files.push(("many.c", many, "text"));
        files.push(("zz.c", b"needle\n".to_vec(), "text"));
        let small = Options {
            common: 2,
            longest: 6,
            leaf: 4,
        };
        let site = site(files, small);
        let mut index = Index::default();
        let (html, _) = site.search(&mut index, "needle");
        assert!(html.starts_with(&format!(
            "<h3 id='lines'>First {PAGE} lines that contain needle"
        )));
        assert_eq!(html.matches("<a href=").count(), PAGE);
        // The grams of this index are split over several leaves.
        assert!(site.layers[0].leaves.len() > 1);
        assert!(
            site.search(&mut index, "sched_core")
                .0
                .contains("4 lines contain")
        );

        // An index that was built for another commit is not used.
        let toc = &site.layers[0].toc;
        let mut other = Index::default();
        assert!(matches!(
            other.step("beef", site.places(), "needle"),
            Step::Need(_)
        ));
        assert!(other.deliver("root 0", toc.clone()));
        assert_eq!(other.step("beef", site.places(), "needle"), Step::Invalid);
        // Bytes of another length than promised are refused.
        let mut index = Index::default();
        assert!(!index.deliver("root 0", toc.clone()));
        index.step(COMMIT, site.places(), "needle");
        assert!(!index.deliver("root 0", toc[1..].to_vec()));
        assert!(!index.deliver("root 1", toc.clone()));
        assert!(!index.deliver("files", Vec::new()));
        assert!(index.deliver("root 0", toc.clone()));
        assert!(!index.deliver("part 0 0", b"x".to_vec()));
        assert!(!index.deliver("part 0 9", Vec::new()));
        assert!(!index.deliver("part 1 0", Vec::new()));
        assert!(!index.deliver("z 5 3", b"ab".to_vec()));
        assert!(!index.deliver("file 0 0", b"short".to_vec()));
        assert!(!index.deliver("other", Vec::new()));
    }
}
