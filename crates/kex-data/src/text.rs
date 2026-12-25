//! Full-text search: storing a `kex-text` index and searching with it.
//! `docs/text-index.md` describes the published layout.

use crate::{Entry, Error, Release, Result, Sink, Site, Writer};
use kex_format::checked;
use kex_format::site::{self, Location};
use kex_text::bits::{put_varint, varint};
use kex_text::{Candidates, Malformed, Plan, Root, Span, scan};
use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};

pub use kex_text::{Built, Indexer, Options, fold, index};

/// Tag of the index's root in a row of the release list.
pub const TAG: &str = "text";

/// Documents per part of the document table.
const PART: usize = 128;

/// Tag of the index of the files that differ from the base commit's.
pub const DELTA_TAG: &str = "text.d";
/// Tag of the list of those files; with it, `text` is the base's index.
pub const DELTA_FILES_TAG: &str = "text.d.files";

const MAGIC: &[u8] = b"kex-text-docs\x01";
const DELTA_MAGIC: &[u8] = b"kex-text-delta\x01";

fn malformed(e: Malformed) -> Error {
    Error::Data(format!("text index: {}", e.0))
}

/// True when a file of this kind is searched. A binary file is shown as a
/// hex dump, which is not its content, and an empty file has none.
pub fn searched(kind: &str) -> bool {
    !matches!(kind, "hex" | "empty")
}

/// How the files of a commit differ from the files of a base commit, both
/// sorted by path as bytes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Delta {
    /// Number of documents of the base.
    pub base_docs: u32,
    /// For each file that changed or was added, in path order: how many
    /// paths of the base sort before it. For a changed file that is its
    /// document number in the base.
    pub ranks: Vec<u32>,
    /// The documents of the base that are void, ascending: the files that
    /// changed or are gone.
    pub gone: Vec<u32>,
}

impl Delta {
    /// Compares the files of a commit with those of a base, each given as
    /// content ID and path and sorted by path as bytes. Returns the delta
    /// and the positions in `files` of the ones that changed or were added.
    pub fn between(base: &[(&str, &str)], files: &[(&str, &str)]) -> (Self, Vec<usize>) {
        let mut delta = Self {
            base_docs: base.len() as u32,
            ..Default::default()
        };
        let mut changed = Vec::new();
        let (mut b, mut f) = (0, 0);
        while b < base.len() || f < files.len() {
            let order = match (base.get(b), files.get(f)) {
                (Some(old), Some(new)) => old.1.as_bytes().cmp(new.1.as_bytes()),
                (Some(_), None) => std::cmp::Ordering::Less,
                _ => std::cmp::Ordering::Greater,
            };
            let same = order.is_eq() && base[b].0 == files[f].0;
            if order.is_le() && !same {
                delta.gone.push(b as u32);
            }
            if order.is_ge() && !same {
                delta.ranks.push(b as u32);
                changed.push(f);
            }
            b += usize::from(order.is_le());
            f += usize::from(order.is_ge());
        }
        (delta, changed)
    }

    fn format(&self) -> Vec<u8> {
        let mut out = DELTA_MAGIC.to_vec();
        put_varint(&mut out, u64::from(self.base_docs));
        for list in [&self.ranks, &self.gone] {
            put_varint(&mut out, list.len() as u64);
            let mut last = 0;
            for &n in list {
                put_varint(&mut out, u64::from(n.wrapping_sub(last)));
                last = n;
            }
        }
        out
    }

    fn parse(bytes: &[u8]) -> Option<Self> {
        let rest = bytes.strip_prefix(DELTA_MAGIC)?;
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
        whole.then_some(Self {
            base_docs,
            ranks,
            gone,
        })
    }
}

fn ascending(files: &[Entry]) -> bool {
    let paths = files.windows(2);
    paths
        .into_iter()
        .all(|pair| pair[0].path.as_bytes() < pair[1].path.as_bytes())
}

impl<S: Sink> Writer<S> {
    /// Appends `bytes` to the pack as they are and returns their offset.
    fn append_raw(&mut self, bytes: &[u8]) -> Result<u64> {
        let offset = self.end;
        // A piece at a time, so that the unwritten tail stays short.
        for piece in bytes.chunks(1 << 20) {
            self.append_packed(piece, piece.len() as u64)?;
        }
        Ok(offset)
    }

    /// Appends one index with its document table and returns its root.
    fn text_layer(&mut self, commit: &str, files: &[Entry], built: &Built) -> Result<Location> {
        if files.len() != built.docs as usize || !ascending(files) {
            return Err(Error::Data("text index: files do not fit".into()));
        }
        let lists = self.append_raw(&built.lists)?;
        let leaves: Vec<&[u8]> = built.leaves.iter().map(|l| l.bytes.as_slice()).collect();
        let leaves = self.append_all(&leaves)?;
        let parts: Vec<String> = files
            .chunks(PART)
            .map(|part| {
                let rows = part.iter().map(|f| {
                    let at = f.at;
                    format!(
                        "{}\t{} {} {} {}\n",
                        f.path, at.offset, at.packed, at.size, f.kind
                    )
                });
                rows.collect()
            })
            .collect();
        let parts = self.append_all(&parts)?;
        let mut root = MAGIC.to_vec();
        put_varint(&mut root, parts.len() as u64);
        let mut end = 0;
        for at in parts {
            put_varint(&mut root, at.offset - end);
            end = at.offset + at.packed;
            put_varint(&mut root, at.packed);
            put_varint(&mut root, at.size);
        }
        root.extend(built.root(commit.as_bytes(), lists, &leaves));
        self.append(&root)
    }

    /// Appends a full text index and returns the object to hand to
    /// [`Writer::release`]. `files` are the documents that `built` numbers,
    /// sorted by path as bytes: document `n` is `files[n]`.
    pub fn text(
        &mut self,
        commit: &str,
        files: &[Entry],
        built: &Built,
    ) -> Result<Vec<(&'static str, Location)>> {
        self.index(|w| Ok(vec![(TAG, w.text_layer(commit, files, built)?)]))
    }

    /// Appends a text index that is the full index of the published commit
    /// `base` with `built` laid over it: the index of `changed`, the files
    /// that `delta` lists as changed or added, in path order. Returns the
    /// objects to hand to [`Writer::release`].
    pub fn text_delta(
        &mut self,
        base: &str,
        commit: &str,
        delta: &Delta,
        changed: &[Entry],
        built: &Built,
    ) -> Result<Vec<(&'static str, Location)>> {
        let row = self.list.rows.iter().find(|row| row.commit == base);
        let full = row.filter(|row| row.extra.iter().all(|e| e.0 != DELTA_FILES_TAG));
        let Some(root) = full.and_then(|row| row.extra.iter().find(|e| e.0 == TAG)) else {
            return Err(Error::Data(format!("{base} has no full text index")));
        };
        let root = root.1;
        let text = delta.format();
        if Delta::parse(&text).as_ref() != Some(delta) || delta.ranks.len() != changed.len() {
            return Err(Error::Data("the text index cannot be published".into()));
        }
        self.index(|w| {
            let mut tags = vec![(TAG, root), (DELTA_FILES_TAG, w.append(&text)?)];
            if !changed.is_empty() {
                tags.push((DELTA_TAG, w.text_layer(commit, changed, built)?));
            }
            Ok(tags)
        })
    }
}

impl Site<'_> {
    /// Bytes of the pack as they are stored, read chunk by chunk.
    fn span(&self, span: Span) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        let (mut offset, mut left) = (span.offset, span.len);
        while let Some(piece) = checked::first_piece(offset, left, self.list.chunk) {
            let key = site::chunk_key(piece.chunk);
            bytes.extend(self.store.range(&key, piece.skip, piece.take)?);
            offset += piece.take;
            left -= piece.take;
        }
        Ok(bytes)
    }
}

/// One matching line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub path: String,
    /// Line number, counted from 1.
    pub line: usize,
    /// Byte offset of the first match within the line.
    pub column: usize,
    pub text: String,
}

/// Where a page of results ended: pass it back to get the next page. It is
/// written as `<doc>:<line>`, with a `+` in front when the document is one
/// of the files laid over a base index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    /// True when `doc` numbers a file that differs from the base commit's.
    pub changed: bool,
    pub doc: u32,
    pub line: usize,
}

impl std::fmt::Display for Cursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let sign = if self.changed { "+" } else { "" };
        write!(f, "{sign}{}:{}", self.doc, self.line)
    }
}

impl std::str::FromStr for Cursor {
    type Err = ();
    fn from_str(s: &str) -> std::result::Result<Self, ()> {
        let (changed, rest) = match s.strip_prefix('+') {
            Some(rest) => (true, rest),
            None => (false, s),
        };
        let (doc, line) = rest.split_once(':').ok_or(())?;
        let digits = |n: &str| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
        if !digits(doc) || !digits(line) {
            return Err(());
        }
        Ok(Self {
            changed,
            doc: doc.parse().map_err(|_| ())?,
            line: line.parse().map_err(|_| ())?,
        })
    }
}

/// What a search fetched, for comparing against the latency target.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Trace {
    /// Sets of requests that had to wait for the previous set's answer.
    pub rounds: usize,
    pub requests: usize,
    /// Bytes of leaves, posting lists and document table fetched.
    pub index_bytes: u64,
    /// Compressed bytes of candidate files fetched.
    pub file_bytes: u64,
}

/// One page of results.
#[derive(Debug, PartialEq, Eq)]
pub struct Page {
    pub hits: Vec<Hit>,
    /// Present when candidates remain: the next page starts after it.
    pub next: Option<Cursor>,
    /// Documents the index could not rule out, binary and empty files
    /// included when it could not narrow the needle at all.
    pub candidates: usize,
    /// Candidates fetched and scanned for this page.
    pub scanned: usize,
    pub trace: Trace,
}

/// Most candidate files fetched in one round.
const BATCH_FILES: usize = 12;
/// Compressed bytes after which a round of candidate files is closed.
const BATCH_BYTES: u64 = 96 * 1024;

/// A document: the file it stands for.
#[derive(Clone)]
struct Doc {
    path: String,
    at: Location,
    kind: &'static str,
}

fn parse_part(text: &str) -> Option<Vec<Doc>> {
    let row = |row: &str| {
        let (path, rest) = row.split_once('\t')?;
        let mut fields = rest.split(' ');
        let mut number = || {
            let digits = fields.next()?;
            let n: u64 = digits.parse().ok()?;
            (n.to_string() == digits).then_some(n)
        };
        let at = Location {
            offset: number()?,
            packed: number()?,
            size: number()?,
        };
        let kind = fields.next()?;
        let kind = *kex_format::index::KINDS.iter().find(|k| **k == kind)?;
        let whole = fields.next().is_none() && kex_format::index::valid_path(path);
        checked::location_end(at.offset, at.packed, at.size, 1)?;
        whole.then(|| Doc {
            path: path.into(),
            at,
            kind,
        })
    };
    text.lines().map(row).collect()
}

/// One index with its document table: the full index of a commit, or the
/// index of the files laid over it.
struct Layer {
    root: Root,
    /// Where each part of the document table is.
    parts: Vec<Location>,
    /// The parts read so far.
    docs: RefCell<BTreeMap<usize, Vec<Doc>>>,
}

/// Where the index whose root is at `at` starts in the pack: every byte a
/// reader of it may ask for lies from there to the end of the root.
pub(crate) fn start(site: &Site, at: Location, name: &str) -> Result<u64> {
    Ok(Layer::open(site, at, name)?.start(at.offset))
}

/// What finding candidates fetched: requests and bytes of leaves, then of
/// posting lists.
type Fetched = [(usize, u64); 2];

impl Layer {
    fn open(site: &Site, at: Location, name: &str) -> Result<Self> {
        let bytes = site.read(at, "text index")?;
        let bad = || Error::Data(format!("{name}: malformed text index"));
        let rest = bytes.strip_prefix(MAGIC).ok_or_else(bad)?;
        let mut pos = 0;
        let count = varint(rest, &mut pos).map_err(malformed)?;
        let mut parts = Vec::new();
        let mut end = 0u64;
        for _ in 0..count {
            let mut number = || varint(rest, &mut pos).map_err(malformed);
            let at = Location {
                offset: end.checked_add(number()?).ok_or_else(bad)?,
                packed: number()?,
                size: number()?,
            };
            end = at.offset.checked_add(at.packed).ok_or_else(bad)?;
            if at.packed == 0 || at.size > site::MAX_TABLE {
                return Err(bad());
            }
            parts.push(at);
        }
        let root = Root::parse(&rest[pos..]).map_err(malformed)?;
        if (root.docs() as usize).div_ceil(PART) != parts.len() {
            return Err(bad());
        }
        Ok(Self {
            root,
            parts,
            docs: RefCell::default(),
        })
    }

    /// Where the index starts in the pack: its lists, leaves and parts lie
    /// from there up to the root, which is at `root`.
    fn start(&self, root: u64) -> u64 {
        let parts = self.parts.first().map(|at| at.offset);
        [self.root.start(), parts, Some(root)]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(root)
    }

    /// The documents that may contain `needle`.
    fn candidates(&self, site: &Site, needle: &[u8]) -> Result<(Candidates, Fetched)> {
        let plan = Plan::new(&self.root, needle);
        let wanted = plan.leaves(&self.root);
        let leaves_cost = (wanted.len(), wanted.iter().map(|at| at.packed).sum());
        let leaves: Vec<Vec<u8>> = wanted
            .iter()
            .map(|&at| site.read(at, "text index leaf"))
            .collect::<Result<_>>()?;
        let lists = plan.lists(&self.root, &leaves).map_err(malformed)?;
        let wanted = lists.spans();
        let lists_cost = (wanted.len(), wanted.iter().map(|span| span.len).sum());
        let postings: Vec<Vec<u8>> = wanted
            .iter()
            .map(|&span| site.span(span))
            .collect::<Result<_>>()?;
        let candidates = lists.candidates(&postings).map_err(malformed)?;
        if let Candidates::Docs(docs) = &candidates
            && docs.last().is_some_and(|&last| last >= self.root.docs())
        {
            return Err(Error::Data("text index: document out of range".into()));
        }
        Ok((candidates, [leaves_cost, lists_cost]))
    }

    /// Reads the part of the document table that holds `doc`, unless it is
    /// held, and adds what that fetched to `trace`. True when it fetched.
    fn load(&self, site: &Site, doc: u32, trace: &mut Trace) -> Result<bool> {
        let part = doc as usize / PART;
        if self.docs.borrow().contains_key(&part) {
            return Ok(false);
        }
        let at = self.parts[part];
        let what = "text index documents";
        let text = String::from_utf8(site.read(at, what)?);
        let rows = text.ok().and_then(|text| parse_part(&text));
        let full = (self.root.docs() as usize - part * PART).min(PART);
        let rows = rows
            .filter(|rows| rows.len() == full)
            .ok_or_else(|| Error::Data(format!("malformed {what}")))?;
        self.docs.borrow_mut().insert(part, rows);
        trace.requests += 1;
        trace.index_bytes += at.packed;
        Ok(true)
    }

    fn doc(&self, doc: u32) -> Doc {
        self.docs.borrow()[&(doc as usize / PART)][doc as usize % PART].clone()
    }
}

/// The text index of one commit, ready to search.
pub struct TextIndex<'r, 's> {
    release: &'r Release<'s>,
    base: Layer,
    /// The files that differ from the base commit's, when the index is laid
    /// over another commit's: how they differ, and their own index unless
    /// no file changed or was added.
    delta: Option<(Delta, Option<Layer>)>,
    /// Packed size of the objects that opening the index fetched.
    pub root_bytes: u64,
}

impl<'s> Release<'s> {
    /// Opens the commit's text index: reads its root, and for an index laid
    /// over another commit's also the list and the root of the files that
    /// differ. The error is [`Error::NotFound`] when the commit has no text
    /// index.
    pub fn text_index(&self) -> Result<TextIndex<'_, 's>> {
        let at = self
            .object(TAG)
            .ok_or_else(|| Error::NotFound(format!("{}: no text index", self.name)))?;
        let other = || {
            Error::Data(format!(
                "{}: the text index was built for other data",
                self.name
            ))
        };
        let base = Layer::open(self.site, at, &self.name)?;
        let mut root_bytes = at.packed;
        let own = |layer: &Layer| layer.root.tag() == self.commit().as_bytes();
        let delta = match self.object(DELTA_FILES_TAG) {
            None if own(&base) => None,
            None => return Err(other()),
            Some(files) => {
                root_bytes += files.packed;
                let bytes = self.site.read(files, "text index delta")?;
                let delta = Delta::parse(&bytes)
                    .ok_or_else(|| Error::Data(format!("{}: malformed text delta", self.name)))?;
                let layer = match self.object(DELTA_TAG) {
                    None => None,
                    Some(at) => {
                        root_bytes += at.packed;
                        Some(Layer::open(self.site, at, &self.name)?)
                    }
                };
                let changed = layer.as_ref().map_or(0, |l| l.root.docs() as usize);
                let fits = delta.base_docs == base.root.docs() && delta.ranks.len() == changed;
                if !fits || !layer.as_ref().is_none_or(own) {
                    return Err(other());
                }
                Some((delta, layer))
            }
        };
        Ok(TextIndex {
            release: self,
            base,
            delta,
            root_bytes,
        })
    }
}

/// A candidate: a document of the base or of the files laid over it.
type Item = (bool, u32);

impl TextIndex<'_, '_> {
    fn layer(&self, changed: bool) -> &Layer {
        match (&self.delta, changed) {
            (Some((_, Some(layer))), true) => layer,
            _ => &self.base,
        }
    }

    /// Finds up to `limit` lines that contain `needle`, in the order of the
    /// commit's paths, starting after `after`. `needle` is the output of
    /// [`fold`]. Reads only the leaves and posting lists that the needle
    /// needs, then candidate files until the page is full.
    pub fn search(&self, needle: &[u8], after: Option<Cursor>, limit: usize) -> Result<Page> {
        let site = self.release.site;
        let none: (&[u32], &[u32]) = (&[], &[]);
        let (ranks, gone) = match &self.delta {
            Some((delta, _)) => (delta.ranks.as_slice(), delta.gone.as_slice()),
            None => none,
        };
        let (base, mut fetched) = self.base.candidates(site, needle)?;
        let over = match &self.delta {
            Some((_, Some(layer))) => {
                let (found, cost) = layer.candidates(site, needle)?;
                for (sum, part) in fetched.iter_mut().zip(cost) {
                    *sum = (sum.0 + part.0, sum.1 + part.1);
                }
                found
            }
            _ => Candidates::Docs(Vec::new()),
        };
        let mut trace = Trace::default();
        for (requests, bytes) in fetched {
            trace.rounds += usize::from(requests > 0);
            trace.requests += requests;
            trace.index_bytes += bytes;
        }
        let live = |doc: &u32| gone.binary_search(doc).is_err();
        let void = match &base {
            Candidates::All(_) => gone.len(),
            Candidates::Docs(docs) => docs.iter().filter(|doc| !live(doc)).count(),
        };
        let mut page = Page {
            hits: Vec::new(),
            next: None,
            candidates: base.len() - void + over.len(),
            scanned: 0,
            trace,
        };
        // A changed file sorts before the base documents from its rank on.
        let (from_base, from_over, skip) = match after {
            None => (0, 0, 0),
            Some(c) if c.changed => {
                let rank = ranks.get(c.doc as usize).copied();
                let rank = rank.ok_or_else(|| Error::NotFound(format!("position {c}")))?;
                (rank, c.doc, c.line)
            }
            Some(c) => (c.doc, ranks.partition_point(|&r| r <= c.doc) as u32, c.line),
        };
        let first = after.map(|c| (c.changed, c.doc));
        let mut old = base.from(from_base).filter(live).peekable();
        let mut new = over.from(from_over).peekable();
        let mut next = move || -> Option<Item> {
            let take_new = match (old.peek(), new.peek()) {
                (Some(&b), Some(&n)) => ranks[n as usize] <= b,
                (None, Some(_)) => true,
                _ => false,
            };
            if take_new {
                new.next().map(|doc| (true, doc))
            } else {
                old.next().map(|doc| (false, doc))
            }
        };
        let mut pending: VecDeque<Item> = VecDeque::new();
        while page.hits.len() < limit {
            // Look two rounds of candidates ahead, so that a second round
            // of files does not wait for the document table.
            while pending.len() < 2 * BATCH_FILES {
                let Some(item) = next() else { break };
                pending.push_back(item);
            }
            if pending.is_empty() {
                break;
            }
            let mut read = false;
            for &(changed, doc) in &pending {
                read |= self.layer(changed).load(site, doc, &mut page.trace)?;
            }
            page.trace.rounds += usize::from(read);
            let mut batch: Vec<(Item, Doc)> = Vec::new();
            let mut bytes = 0;
            while batch.len() < BATCH_FILES && bytes < BATCH_BYTES {
                let Some(item) = pending.pop_front() else {
                    break;
                };
                let file = self.layer(item.0).doc(item.1);
                if searched(file.kind) {
                    bytes += file.at.packed;
                    batch.push((item, file));
                }
            }
            page.trace.rounds += usize::from(!batch.is_empty());
            page.trace.requests += batch.len();
            page.trace.file_bytes += bytes;
            for (position, (item, file)) in batch.iter().enumerate() {
                let content = site.read(file.at, &file.path)?;
                page.scanned += 1;
                let mut shown = if first == Some(*item) { skip } else { 0 };
                let cursor = |line| Cursor {
                    changed: item.0,
                    doc: item.1,
                    line,
                };
                for m in scan::matches(needle, &content) {
                    if m.line <= shown {
                        continue;
                    }
                    if page.hits.len() == limit {
                        // More lines are known to follow: resume in this file.
                        page.next = Some(cursor(shown));
                        return Ok(page);
                    }
                    shown = m.line;
                    let text = match file.kind {
                        "bytes" => m.bytes.iter().map(|&b| char::from(b)).collect(),
                        _ => String::from_utf8_lossy(m.bytes).into_owned(),
                    };
                    page.hits.push(Hit {
                        path: file.path.clone(),
                        line: m.line,
                        column: m.column,
                        text,
                    });
                }
                if page.hits.len() == limit {
                    // Stop before reading files that this page cannot show.
                    let rest = batch.get(position + 1).map(|(item, _)| *item);
                    let rest = rest.or_else(|| pending.front().copied()).or_else(&mut next);
                    page.next = rest.map(|(changed, doc)| Cursor {
                        changed,
                        doc,
                        line: 0,
                    });
                    return Ok(page);
                }
            }
        }
        Ok(page)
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
}
