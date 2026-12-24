//! Full-text search: storing a `kex-text` index and searching with it.
//! `docs/text-index.md` describes the published layout.

use crate::{Entry, Error, Release, Result, Sink, Site, Writer};
use kex_format::checked;
use kex_format::site::{self, Location};
use kex_text::bits::{put_varint, varint};
use kex_text::{Candidates, Malformed, Plan, Root, Span, scan};
use std::cell::RefCell;
use std::collections::BTreeMap;

pub use kex_text::{Built, Options, fold, index};

/// Tag of the index's root in a row of the release list.
pub const TAG: &str = "text";

/// Documents per part of the document table.
const PART: usize = 128;

const MAGIC: &[u8] = b"kex-text-docs\x01";

fn malformed(e: Malformed) -> Error {
    Error::Data(format!("text index: {}", e.0))
}

/// True when a file of this kind is searched. A binary file is shown as a
/// hex dump, which is not its content, and an empty file has none.
pub fn searched(kind: &str) -> bool {
    !matches!(kind, "hex" | "empty")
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

    /// Appends a text index and returns the object to hand to
    /// [`Writer::release`]. `files` are the documents that `built` numbers,
    /// in that order: document `n` is `files[n]`.
    pub fn text(
        &mut self,
        commit: &str,
        files: &[Entry],
        built: &Built,
    ) -> Result<Vec<(&'static str, Location)>> {
        if files.len() != built.docs as usize {
            return Err(Error::Data("text index: wrong number of files".into()));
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
        Ok(vec![(TAG, self.append(&root)?)])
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

/// Where a page of results ended: pass it back to get the next page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub doc: u32,
    pub line: usize,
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
        let mut number = || fields.next()?.parse::<u64>().ok();
        let at = Location {
            offset: number()?,
            packed: number()?,
            size: number()?,
        };
        let kind = fields.next()?;
        let kind = *kex_format::index::KINDS.iter().find(|k| **k == kind)?;
        let whole = fields.next().is_none() && kex_format::index::valid_path(path);
        (whole && at.packed > 0 && at.size <= site::MAX_TABLE).then(|| Doc {
            path: path.into(),
            at,
            kind,
        })
    };
    text.lines().map(row).collect()
}

/// The text index of one commit, ready to search.
pub struct TextIndex<'r, 's> {
    release: &'r Release<'s>,
    root: Root,
    /// Where each part of the document table is.
    parts: Vec<Location>,
    /// The parts read so far.
    docs: RefCell<BTreeMap<usize, Vec<Doc>>>,
    /// Packed size of the root, which opening the index fetched.
    pub root_bytes: u64,
}

impl<'s> Release<'s> {
    /// Opens the commit's text index: reads its root. The error is
    /// [`Error::NotFound`] when the commit has no text index.
    pub fn text_index(&self) -> Result<TextIndex<'_, 's>> {
        let at = self
            .object(TAG)
            .ok_or_else(|| Error::NotFound(format!("{}: no text index", self.name)))?;
        let bytes = self.site.read(at, "text index")?;
        let bad = || Error::Data(format!("{}: malformed text index", self.name));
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
        let fits = (root.docs() as usize).div_ceil(PART) == parts.len();
        if root.tag() != self.commit().as_bytes() || !fits {
            return Err(Error::Data(format!(
                "{}: the text index was built for other data",
                self.name
            )));
        }
        Ok(TextIndex {
            release: self,
            root,
            parts,
            docs: RefCell::default(),
            root_bytes: at.packed,
        })
    }
}

impl TextIndex<'_, '_> {
    /// Reads the parts of the document table that hold `docs`, and counts
    /// the ones not read before.
    fn load(&self, docs: &[u32], trace: &mut Trace) -> Result<()> {
        let mut held = self.docs.borrow_mut();
        let mut fetched = false;
        for &doc in docs {
            let part = doc as usize / PART;
            if held.contains_key(&part) {
                continue;
            }
            let at = self.parts[part];
            let what = format!("{}: text index documents", self.release.name);
            let text = String::from_utf8(self.release.site.read(at, &what)?);
            let rows = text.ok().and_then(|text| parse_part(&text));
            let full = (self.root.docs() as usize - part * PART).min(PART);
            let rows = rows
                .filter(|rows| rows.len() == full)
                .ok_or_else(|| Error::Data(format!("malformed {what}")))?;
            held.insert(part, rows);
            trace.requests += 1;
            trace.index_bytes += at.packed;
            fetched = true;
        }
        trace.rounds += usize::from(fetched);
        Ok(())
    }

    fn doc(&self, doc: u32) -> Doc {
        self.docs.borrow()[&(doc as usize / PART)][doc as usize % PART].clone()
    }

    /// Finds up to `limit` lines that contain `needle`, in the order of the
    /// commit's files, starting after `after`. `needle` is the output of
    /// [`kex_text::fold`]. Reads only the leaves and posting lists that the
    /// needle needs, then candidate files until the page is full.
    pub fn search(&self, needle: &[u8], after: Option<Cursor>, limit: usize) -> Result<Page> {
        let site = self.release.site;
        let mut trace = Trace::default();
        let plan = Plan::new(&self.root, needle);
        let wanted = plan.leaves(&self.root);
        trace.rounds += usize::from(!wanted.is_empty());
        trace.requests += wanted.len();
        trace.index_bytes += wanted.iter().map(|at| at.packed).sum::<u64>();
        let leaves: Vec<Vec<u8>> = wanted
            .iter()
            .map(|&at| site.read(at, "text index leaf"))
            .collect::<Result<_>>()?;
        let lists = plan.lists(&self.root, &leaves).map_err(malformed)?;
        let wanted = lists.spans();
        trace.rounds += usize::from(!wanted.is_empty());
        trace.requests += wanted.len();
        trace.index_bytes += wanted.iter().map(|span| span.len).sum::<u64>();
        let postings: Vec<Vec<u8>> = wanted
            .iter()
            .map(|&span| site.span(span))
            .collect::<Result<_>>()?;
        let candidates = lists.candidates(&postings).map_err(malformed)?;
        let mut page = Page {
            hits: Vec::new(),
            next: None,
            candidates: candidates.len(),
            scanned: 0,
            trace,
        };
        if let Candidates::Docs(docs) = &candidates
            && docs.last().is_some_and(|&last| last >= self.root.docs())
        {
            return Err(Error::Data("text index: document out of range".into()));
        }
        let (first, skip) = after.map_or((0, 0), |c| (c.doc, c.line));
        let mut docs = candidates.from(first).peekable();
        while page.hits.len() < limit && docs.peek().is_some() {
            // Read the table for two rounds of candidates at once, so that a
            // second round of files does not wait for it.
            let from = *docs.peek().expect("checked above");
            let ahead: Vec<u32> = candidates.from(from).take(2 * BATCH_FILES).collect();
            self.load(&ahead, &mut page.trace)?;
            // One round of files: as many as are likely to fill the page.
            let mut batch: Vec<(u32, Doc)> = Vec::new();
            let mut bytes = 0;
            while batch.len() < BATCH_FILES && bytes < BATCH_BYTES {
                let ahead: Vec<u32> = docs.by_ref().take(BATCH_FILES - batch.len()).collect();
                if ahead.is_empty() {
                    break;
                }
                self.load(&ahead, &mut page.trace)?;
                let mut ahead = ahead.into_iter();
                for doc in ahead.by_ref() {
                    let file = self.doc(doc);
                    if searched(file.kind) {
                        bytes += file.at.packed;
                        batch.push((doc, file));
                        if bytes >= BATCH_BYTES {
                            break;
                        }
                    }
                }
                // Candidates taken but not fetched wait for the next round.
                if let Some(doc) = ahead.next() {
                    docs = candidates.from(doc).peekable();
                }
            }
            page.trace.rounds += usize::from(!batch.is_empty());
            page.trace.requests += batch.len();
            page.trace.file_bytes += bytes;
            for (position, (doc, file)) in batch.iter().enumerate() {
                let content = site.read(file.at, &file.path)?;
                page.scanned += 1;
                let mut shown = if *doc == first { skip } else { 0 };
                for m in scan::matches(needle, &content) {
                    if m.line <= shown {
                        continue;
                    }
                    if page.hits.len() == limit {
                        // More lines are known to follow: resume in this file.
                        page.next = Some(Cursor {
                            doc: *doc,
                            line: shown,
                        });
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
                    let rest = batch.get(position + 1).map(|(doc, _)| *doc);
                    let rest = rest.or_else(|| docs.peek().copied());
                    page.next = rest.map(|doc| Cursor { doc, line: 0 });
                    return Ok(page);
                }
            }
        }
        Ok(page)
    }
}
