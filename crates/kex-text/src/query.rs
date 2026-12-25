//! Reading an index: from a needle to candidate documents.

use crate::Malformed;
use crate::bits::{decode_postings, varint};
use crate::build::MAGIC;
use crate::build::MAX_GRAM;
use kex_format::site::Location;

/// A run of bytes of the pack, stored as they are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub offset: u64,
    pub len: u64,
}

struct Leaf {
    /// The leaf's first gram.
    first: Vec<u8>,
    at: Location,
    /// Where the leaf's posting lists start and how long they are together.
    lists: Span,
}

/// The parsed root: enough to find any gram's leaf.
pub struct Root {
    tag: Vec<u8>,
    docs: u32,
    leaves: Vec<Leaf>,
}

fn size(bytes: &[u8], at: &mut usize) -> Result<usize, Malformed> {
    usize::try_from(varint(bytes, at)?).map_err(|_| Malformed("length too large"))
}

impl Root {
    pub fn parse(bytes: &[u8]) -> Result<Self, Malformed> {
        let rest = bytes
            .strip_prefix(MAGIC)
            .ok_or(Malformed("not a text index root"))?;
        let mut at = 0;
        let tag_len = size(rest, &mut at)?;
        let tag_end = at.checked_add(tag_len).ok_or(Malformed("tag too long"))?;
        let tag = rest.get(at..tag_end).ok_or(Malformed("truncated tag"))?;
        at = tag_end;
        let docs = varint(rest, &mut at)?;
        let docs = u32::try_from(docs).map_err(|_| Malformed("too many documents"))?;
        let mut offset = varint(rest, &mut at)?;
        let count = size(rest, &mut at)?;
        let mut leaves: Vec<Leaf> = Vec::new();
        let mut end = 0u64;
        for _ in 0..count {
            let key_len = usize::from(*rest.get(at).ok_or(Malformed("truncated root"))?);
            let key = rest.get(at + 1..at + 1 + key_len);
            let first = key.ok_or(Malformed("truncated root"))?.to_vec();
            at += 1 + key_len;
            let gap = varint(rest, &mut at)?;
            let leaf = Location {
                offset: end.checked_add(gap).ok_or(Malformed("index too large"))?,
                packed: varint(rest, &mut at)?,
                size: varint(rest, &mut at)?,
            };
            let leaf_end = leaf.offset.checked_add(leaf.packed);
            end = leaf_end.ok_or(Malformed("index too large"))?;
            let len = varint(rest, &mut at)?;
            let ordered = leaves.last().is_none_or(|prior| prior.first < first);
            let sized = leaf.packed > 0 && leaf.size > 0 && leaf.size <= MAX_LEAF;
            if !sized || !(3..=MAX_GRAM).contains(&key_len) || !ordered {
                return Err(Malformed("leaves out of order"));
            }
            let lists = Span { offset, len };
            offset = offset
                .checked_add(len)
                .ok_or(Malformed("index too large"))?;
            leaves.push(Leaf {
                first,
                at: leaf,
                lists,
            });
        }
        if at != rest.len() {
            return Err(Malformed("bytes after the last leaf"));
        }
        Ok(Self {
            tag: tag.to_vec(),
            docs,
            leaves,
        })
    }

    /// What the builder said the documents were numbered from.
    pub fn tag(&self) -> &[u8] {
        &self.tag
    }

    /// Number of documents; every document number is below it.
    pub fn docs(&self) -> u32 {
        self.docs
    }

    /// The lowest offset the root names: where the posting lists start, as
    /// the builder writes them before the leaves. `None` without leaves.
    pub fn start(&self) -> Option<u64> {
        let first = self.leaves.first()?;
        Some(first.lists.offset.min(first.at.offset))
    }
}

/// Documents that may contain the needle, ascending.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Candidates {
    /// The index cannot narrow the needle: every document below the count.
    All(u32),
    Docs(Vec<u32>),
}

impl Candidates {
    pub fn len(&self) -> usize {
        match self {
            Candidates::All(docs) => *docs as usize,
            Candidates::Docs(docs) => docs.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The candidates numbered `doc` or higher, ascending.
    pub fn from(&self, doc: u32) -> Box<dyn Iterator<Item = u32> + '_> {
        match self {
            Candidates::All(docs) => Box::new(doc..*docs),
            Candidates::Docs(docs) => {
                Box::new(docs[docs.partition_point(|&d| d < doc)..].iter().copied())
            }
        }
    }
}

/// Largest leaf a reader accepts, in bytes.
const MAX_LEAF: u64 = 1 << 20;

/// Most positions of one needle whose grams are looked up. Looking up fewer
/// only widens the candidates; the scan still decides what matches.
const MAX_GRAMS: usize = 8;
/// Most posting lists fetched for one needle.
const MAX_LISTS: usize = 6;
/// Posting-list bytes after the rarest list that one needle may fetch.
const MORE_LISTS: u64 = 16 * 1024;
/// With this few documents in the rarest list, the other lists are skipped.
const FEW: u64 = 4;

/// Step 1: which leaves a needle needs.
pub struct Plan {
    /// Each chosen tail of the needle with the position of its leaf in
    /// [`Plan::leaves`], or `None` when the tail sorts before every gram.
    tails: Vec<(Vec<u8>, Option<usize>)>,
    leaves: Vec<usize>,
}

impl Plan {
    /// `needle` is the output of [`crate::fold`].
    pub fn new(root: &Root, needle: &[u8]) -> Self {
        let starts = needle.len().saturating_sub(2);
        let step = starts.div_ceil(MAX_GRAMS).max(1);
        let mut tails: Vec<&[u8]> = (0..starts).step_by(step).map(|i| &needle[i..]).collect();
        tails.sort_unstable();
        tails.dedup();
        let mut plan = Self {
            tails: Vec::new(),
            leaves: Vec::new(),
        };
        for tail in tails {
            // The gram of a tail is the last gram that does not sort after it,
            // so it is in the last leaf whose first gram does not.
            let leaf = root.leaves.partition_point(|l| l.first.as_slice() <= tail);
            let position = leaf.checked_sub(1).map(|leaf| {
                if plan.leaves.last() != Some(&leaf) {
                    plan.leaves.push(leaf);
                }
                plan.leaves.len() - 1
            });
            plan.tails.push((tail.to_vec(), position));
        }
        plan
    }

    /// The leaves to fetch, in the order [`Plan::lists`] takes them.
    pub fn leaves(&self, root: &Root) -> Vec<Location> {
        self.leaves.iter().map(|&l| root.leaves[l].at).collect()
    }

    /// Step 2: reads the fetched leaves, decompressed, and picks the posting
    /// lists.
    pub fn lists(self, root: &Root, leaves: &[impl AsRef<[u8]>]) -> Result<Lists, Malformed> {
        if leaves.len() != self.leaves.len() {
            return Err(Malformed("wrong number of leaves"));
        }
        let mut found: Vec<(u64, Span)> = Vec::new();
        let mut absent = false;
        // A tail that no gram starts, and that starts no gram, is in no
        // document. `after` is the first gram that sorts after the tail.
        let mut miss = |tail: &[u8], after: Option<&[u8]>| {
            absent |= !after.is_some_and(|gram| gram.starts_with(tail));
        };
        let first = root.leaves.first().map(|l| l.first.as_slice());
        for (tail, _) in self.tails.iter().filter(|t| t.1.is_none()) {
            miss(tail, first);
        }
        for (position, (&leaf, bytes)) in self.leaves.iter().zip(leaves).enumerate() {
            let bytes = bytes.as_ref();
            let row = &root.leaves[leaf];
            if bytes.len() as u64 != row.at.size {
                return Err(Malformed("leaf has the wrong length"));
            }
            let wanted = self.tails.iter().filter(|t| t.1 == Some(position));
            let mut wanted = wanted.map(|t| t.0.as_slice()).peekable();
            let mut at = 0;
            let mut offset = row.lists.offset;
            let mut gram: Vec<u8> = Vec::new();
            // The gram before `gram`, with its posting list.
            let mut previous: Option<(Vec<u8>, u64, Span)> = None;
            while at < bytes.len() {
                let head = usize::from(bytes[at]);
                let (shared, more) = (head >> 4, head & 15);
                let suffix = bytes.get(at + 1..at + 1 + more);
                let suffix = suffix.ok_or(Malformed("truncated leaf"))?;
                if shared > gram.len() || !(3..=MAX_GRAM).contains(&(shared + more)) {
                    return Err(Malformed("gram length out of range"));
                }
                let mut next = gram[..shared].to_vec();
                next.extend_from_slice(suffix);
                at += 1 + more;
                let count = varint(bytes, &mut at)?;
                let len = varint(bytes, &mut at)?;
                let ordered = match &previous {
                    None => next == row.first,
                    Some(_) => gram < next,
                };
                if !ordered || count == 0 || count > u64::from(root.docs) || len == 0 {
                    return Err(Malformed("leaf entry out of range"));
                }
                // Tails that sort before this gram belong to the one before.
                while let Some(tail) = wanted.next_if(|tail| *tail < next.as_slice()) {
                    match &previous {
                        Some((gram, count, span)) if tail.starts_with(gram) => {
                            found.push((*count, *span));
                        }
                        _ => miss(tail, Some(&next)),
                    }
                }
                previous = Some((next.clone(), count, Span { offset, len }));
                gram = next;
                offset = offset
                    .checked_add(len)
                    .ok_or(Malformed("index too large"))?;
            }
            if offset != row.lists.offset + row.lists.len {
                return Err(Malformed("leaf disagrees with the root"));
            }
            let after = root.leaves.get(leaf + 1).map(|l| l.first.as_slice());
            for tail in wanted {
                match &previous {
                    Some((gram, count, span)) if tail.starts_with(gram) => {
                        found.push((*count, *span));
                    }
                    _ => miss(tail, after),
                }
            }
        }
        let mut lists = Lists {
            docs: root.docs,
            chosen: Vec::new(),
            settled: None,
        };
        if absent {
            lists.settled = Some(Candidates::Docs(Vec::new()));
        } else if found.is_empty() {
            // Every gram of the needle is common, or it is too short.
            lists.settled = Some(Candidates::All(root.docs));
        }
        found.sort_unstable_by_key(|&(count, span)| (count, span.offset));
        found.dedup();
        let mut more = 0u64;
        for (count, span) in found {
            if let Some(&(rarest, _)) = lists.chosen.first() {
                more += span.len;
                if rarest <= FEW || lists.chosen.len() == MAX_LISTS || more > MORE_LISTS {
                    break;
                }
            }
            lists.chosen.push((count, span));
        }
        Ok(lists)
    }
}

/// Step 2's result: which posting lists a needle needs.
pub struct Lists {
    docs: u32,
    chosen: Vec<(u64, Span)>,
    settled: Option<Candidates>,
}

impl Lists {
    /// The posting lists to fetch, in the order [`Lists::candidates`] takes them.
    pub fn spans(&self) -> Vec<Span> {
        match self.settled {
            Some(_) => Vec::new(),
            None => self.chosen.iter().map(|&(_, span)| span).collect(),
        }
    }

    /// Step 3: the documents present in every fetched list.
    pub fn candidates(self, lists: &[impl AsRef<[u8]>]) -> Result<Candidates, Malformed> {
        if let Some(settled) = self.settled {
            return Ok(settled);
        }
        if lists.len() != self.chosen.len() {
            return Err(Malformed("wrong number of posting lists"));
        }
        let mut docs: Option<Vec<u32>> = None;
        for (&(count, span), bytes) in self.chosen.iter().zip(lists) {
            let bytes = bytes.as_ref();
            if bytes.len() as u64 != span.len {
                return Err(Malformed("posting list has the wrong length"));
            }
            let list = decode_postings(bytes, count as usize, self.docs)?;
            docs = Some(match docs {
                None => list,
                Some(mut kept) => {
                    let mut other = list.into_iter().peekable();
                    kept.retain(|&doc| {
                        while other.next_if(|&o| o < doc).is_some() {}
                        other.peek() == Some(&doc)
                    });
                    kept
                }
            });
        }
        Ok(Candidates::Docs(docs.unwrap_or_default()))
    }
}
