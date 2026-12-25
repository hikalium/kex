//! Writing an index.

use crate::bits::{encode_postings, put_varint, varint};
use kex_format::parallel;
use kex_format::site::Location;
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

pub(crate) const MAGIC: &[u8] = b"kex-text\x01";

/// Longest gram, in bytes. A gram is packed into one `u64`.
pub(crate) const MAX_GRAM: usize = 8;

/// How the index trades its size against the bytes a search fetches.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// A gram found in more documents than this is replaced by the longer
    /// grams that start with it, so that posting lists stay about this short.
    pub common: u32,
    /// Longest gram, in bytes: 3 to 8. Longer grams narrow a search to fewer
    /// files and make the index larger.
    pub longest: usize,
    /// Grams per leaf. Smaller leaves cost less per search and make the
    /// root, which every reader fetches first, larger.
    pub leaf: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            common: 1024,
            longest: 6,
            leaf: 512,
        }
    }
}

/// One leaf: a run of grams in order, each with the size of its posting list.
pub struct Leaf {
    /// The leaf's first gram.
    pub first: Vec<u8>,
    pub bytes: Vec<u8>,
    /// Length of the leaf's posting lists together.
    pub lists: u64,
}

/// A finished index, before it is stored.
pub struct Built {
    pub leaves: Vec<Leaf>,
    /// Every posting list, in the order of the grams.
    pub lists: Vec<u8>,
    /// Number of documents.
    pub docs: u32,
    /// Number of distinct grams.
    pub grams: usize,
    /// Number of (gram, document) pairs.
    pub postings: u64,
}

impl Built {
    /// The root that describes the index once it is stored: `lists` is
    /// where the posting lists start in the pack, and `leaves` where each
    /// leaf is, in order. `tag` names what the documents were numbered from,
    /// so that a reader can refuse an index built for other data.
    ///
    /// # Panics
    /// Panics unless there is one location per leaf, in ascending order.
    pub fn root(&self, tag: &[u8], lists: u64, leaves: &[Location]) -> Vec<u8> {
        assert_eq!(leaves.len(), self.leaves.len());
        let mut root = MAGIC.to_vec();
        put_varint(&mut root, tag.len() as u64);
        root.extend_from_slice(tag);
        put_varint(&mut root, u64::from(self.docs));
        put_varint(&mut root, lists);
        put_varint(&mut root, leaves.len() as u64);
        // Leaves are usually stored one after another, so each offset is
        // written as its distance past the end of the leaf before.
        let mut end = 0;
        for (leaf, at) in self.leaves.iter().zip(leaves) {
            assert!(at.offset >= end, "leaves must be stored in order");
            root.push(leaf.first.len() as u8);
            root.extend_from_slice(&leaf.first);
            put_varint(&mut root, at.offset - end);
            end = at.offset + at.packed;
            put_varint(&mut root, at.packed);
            put_varint(&mut root, at.size);
            put_varint(&mut root, leaf.lists);
        }
        root
    }
}

const BUCKETS: usize = 1 << 24;

fn bucket(key: u64) -> usize {
    (key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 40) as usize
}

/// Which grams are too common to keep, by length. Grams share buckets, so a
/// rare gram can be taken for a common one; that only splits it needlessly.
struct Common(Vec<Vec<u64>>);

impl Common {
    fn has(&self, key: u64, len: usize) -> bool {
        let b = bucket(key);
        let level = self.0.get(len - 3);
        level.is_some_and(|bits| bits[b / 64] >> (b % 64) & 1 == 1)
    }
}

/// `line[at..at + len]` with the first byte in the highest position.
fn pack(line: &[u8], at: usize, len: usize) -> u64 {
    line[at..at + len]
        .iter()
        .enumerate()
        .fold(0, |key, (i, &b)| key | u64::from(b) << (56 - 8 * i))
}

/// The gram that starts at `line[at]`: the shortest one that is not common.
/// A gram that reaches the end of the line while still common takes a line
/// feed as its last byte. Returns the packed gram and its length, or `None`
/// when fewer than three bytes remain.
fn gram(line: &[u8], at: usize, common: &Common, longest: usize) -> Option<(u64, usize)> {
    let rest = line.len() - at;
    if rest < 3 {
        return None;
    }
    let mut len = 3;
    let mut key = pack(line, at, 3);
    while len < longest && common.has(key, len) {
        let next = if len == rest { b'\n' } else { line[at + len] };
        key |= u64::from(next) << (56 - 8 * len);
        len += 1;
        if next == b'\n' {
            break;
        }
    }
    Some((key, len))
}

fn lines(folded: &[u8]) -> impl Iterator<Item = &[u8]> {
    folded.split(|&b| b == b'\n')
}

#[derive(Default)]
struct Multiply(u64);

impl Hasher for Multiply {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(u64::from(b));
        }
    }
    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64);
    }
    fn write_u64(&mut self, n: u64) {
        // Grams fill the high bytes first, so fold the high bits back down:
        // the map picks its bucket from the low ones.
        let mixed = (self.0 ^ n).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        self.0 = mixed ^ mixed >> 29;
    }
}

/// The distinct grams of one document, so that the tables shared by all
/// documents are touched once per gram and not once per position.
#[derive(Default)]
struct Distinct {
    slots: Vec<(u64, u32, u32)>,
    round: u32,
    /// One less than the number of slots in use for this document.
    mask: usize,
    found: Vec<(u64, usize)>,
}

impl Distinct {
    /// Forgets the last document and makes room for one of `positions` grams.
    fn reset(&mut self, positions: usize) {
        let size = (positions * 2).next_power_of_two().max(1024);
        if self.slots.len() < size || self.round == u32::MAX {
            self.slots = vec![(0, 0, 0); size];
            self.round = 0;
        }
        self.round += 1;
        self.mask = size - 1;
        self.found.clear();
    }

    fn add(&mut self, key: u64, len: usize) {
        let mask = self.mask;
        let mut at = bucket(key ^ len as u64) & mask;
        loop {
            let slot = &mut self.slots[at];
            if slot.2 != self.round {
                *slot = (key, len as u32, self.round);
                self.found.push((key, len));
                return;
            }
            if slot.0 == key && slot.1 as usize == len {
                return;
            }
            at = (at + 1) & mask;
        }
    }
}

#[derive(Default)]
struct List {
    /// One more than the last document added.
    next: u32,
    count: u32,
    /// Distances between documents, as varints, until the index is written.
    gaps: Vec<u8>,
}

/// What one pass over the documents looks for: grams of one length while
/// the indexer learns which grams are common, then the grams to index.
pub struct Pass {
    common: Common,
    longest: usize,
    /// The gram length being counted; `None` in the last pass.
    counting: Option<usize>,
}

thread_local! {
    /// The lower-case text and the gram table of the document a thread
    /// works on, kept so that they are not allocated per document.
    static SCRATCH: RefCell<(Vec<u8>, Distinct)> = RefCell::default();
}

impl Pass {
    /// The distinct grams of one document that this pass looks for, for
    /// [`Found::add`]. Documents can be read on several threads at once.
    pub fn grams(&self, bytes: &[u8]) -> Vec<(u64, usize)> {
        SCRATCH.with_borrow_mut(|(folded, distinct)| {
            folded.clear();
            folded.extend(bytes.iter().map(u8::to_ascii_lowercase));
            distinct.reset(folded.len());
            for line in lines(folded) {
                match self.counting {
                    Some(len) => {
                        for at in 0..line.len().saturating_sub(len - 1) {
                            // Count grams of this length whose every prefix
                            // is common.
                            let mut key = pack(line, at, 3);
                            let mut have = 3;
                            while have < len && self.common.has(key, have) {
                                key |= u64::from(line[at + have]) << (56 - 8 * have);
                                have += 1;
                            }
                            if have == len {
                                distinct.add(key, len);
                            }
                        }
                    }
                    None => {
                        for at in 0..line.len() {
                            let Some((key, len)) = gram(line, at, &self.common, self.longest)
                            else {
                                break;
                            };
                            distinct.add(key, len);
                        }
                    }
                }
            }
            distinct.found.clone()
        })
    }
}

/// The posting lists of the grams of one shard.
type Lists = HashMap<(u64, usize), List, BuildHasherDefault<Multiply>>;

/// Which of `shards` maps holds the list of a gram.
fn shard(key: u64, len: usize, shards: usize) -> usize {
    bucket(key ^ len as u64) % shards
}

/// Grams that wait in [`Found`] before they are added to the lists.
const HELD: usize = 1 << 22;

/// What the passes have found so far.
pub struct Found {
    /// Documents per bucket of the gram length being counted.
    counts: Vec<u32>,
    /// The posting lists, in one map per processor so that each can be
    /// filled on a thread of its own.
    lists: Vec<Lists>,
    /// Documents added in the last pass.
    docs: u32,
    /// The grams of the last documents, which are not in `lists` yet.
    waiting: Vec<Vec<(u64, usize)>>,
    held: usize,
}

impl Found {
    /// Adds what [`Pass::grams`] returned for the next document. Every
    /// pass must add the same documents in the same order.
    ///
    /// # Panics
    /// Panics at more than 2^32 documents.
    pub fn add(&mut self, grams: Vec<(u64, usize)>) {
        if !self.counts.is_empty() {
            for (key, _) in grams {
                self.counts[bucket(key)] += 1;
            }
            return;
        }
        self.docs = self.docs.checked_add(1).expect("fewer than 2^32 documents");
        self.held += grams.len();
        self.waiting.push(grams);
        if self.held >= HELD {
            self.settle();
        }
    }

    /// Moves the waiting grams into the lists, each map on its own thread.
    fn settle(&mut self) {
        let first = self.docs - self.waiting.len() as u32;
        let (waiting, shards) = (&self.waiting, self.lists.len());
        let fill = |s: usize, lists: &mut Lists| {
            for (doc, grams) in (first..).zip(waiting) {
                for &(key, len) in grams.iter().filter(|g| shard(g.0, g.1, shards) == s) {
                    let list = lists.entry((key, len)).or_default();
                    put_varint(&mut list.gaps, u64::from(doc - list.next));
                    list.next = doc + 1;
                    list.count += 1;
                }
            }
        };
        match &mut self.lists[..] {
            [only] => fill(0, only),
            all => std::thread::scope(|scope| {
                for (s, lists) in all.iter_mut().enumerate() {
                    scope.spawn(move || fill(s, lists));
                }
            }),
        }
        self.waiting.clear();
        self.held = 0;
    }
}

/// Builds an index in several passes over the same documents: one per
/// gram length to learn which grams are common, then one to collect the
/// posting lists. In each pass, hand every document to [`Pass::grams`] and
/// the results to [`Found::add`] in document order, then call
/// [`Indexer::next_pass`]. A document that must not be searched, such as a
/// binary file, is passed as empty bytes so that later documents keep
/// their numbers.
pub struct Indexer {
    options: Options,
    pass: Pass,
    found: Found,
}

impl Indexer {
    pub fn new(options: Options) -> Self {
        let longest = options.longest.clamp(3, MAX_GRAM);
        let counting = (longest > 3).then_some(3);
        Self {
            options,
            pass: Pass {
                common: Common(Vec::new()),
                longest,
                counting,
            },
            found: Found {
                counts: vec![0; counting.map_or(0, |_| BUCKETS)],
                lists: (0..parallel::threads()).map(|_| Lists::default()).collect(),
                docs: 0,
                waiting: Vec::new(),
                held: 0,
            },
        }
    }

    /// What the current pass looks for, and where its results go.
    pub fn pass(&mut self) -> (&Pass, &mut Found) {
        (&self.pass, &mut self.found)
    }

    /// Ends the pass. False when it was the last one and the index is
    /// ready for [`Indexer::finish`].
    pub fn next_pass(&mut self) -> bool {
        let Some(len) = self.pass.counting else {
            return false;
        };
        let mut bits = vec![0u64; BUCKETS / 64];
        let mut any = false;
        for (b, count) in self.found.counts.iter_mut().enumerate() {
            if *count > self.options.common {
                bits[b / 64] |= 1 << (b % 64);
                any = true;
            }
            *count = 0;
        }
        if any {
            self.pass.common.0.push(bits);
        }
        // Without a common gram of this length there is none longer.
        self.pass.counting = Some(len + 1).filter(|&next| any && next < self.pass.longest);
        if self.pass.counting.is_none() {
            self.found.counts = Vec::new();
        }
        true
    }

    /// The index of the documents of the last pass.
    pub fn finish(mut self) -> Built {
        self.found.settle();
        let Found { lists, docs, .. } = &self.found;
        let mut keys: Vec<([u8; 8], usize)> = lists
            .iter()
            .flat_map(Lists::keys)
            .map(|&(key, len)| (key.to_be_bytes(), len))
            .collect();
        keys.sort_unstable_by(|a, b| a.0[..a.1].cmp(&b.0[..b.1]));
        let pages: Vec<_> = keys.chunks(self.options.leaf.max(1)).collect();
        // Each leaf with its posting lists and the number of its postings.
        let built = parallel::map(pages.len(), |page| {
            let page = pages[page];
            let mut leaf = Vec::new();
            let mut postings = Vec::new();
            let mut pairs = 0u64;
            let mut numbers = Vec::new();
            let mut previous: &[u8] = &[];
            for (bytes, len) in page {
                let key = &bytes[..*len];
                let gram = u64::from_be_bytes(*bytes);
                let list = &lists[shard(gram, *len, lists.len())][&(gram, *len)];
                numbers.clear();
                let (mut at, mut next) = (0, 0u32);
                while at < list.gaps.len() {
                    let doc = next + varint(&list.gaps, &mut at).expect("written above") as u32;
                    numbers.push(doc);
                    next = doc + 1;
                }
                let encoded = encode_postings(&numbers);
                let shared = key.iter().zip(previous).take_while(|(a, b)| a == b).count();
                leaf.push((shared << 4 | (key.len() - shared)) as u8);
                leaf.extend_from_slice(&key[shared..]);
                put_varint(&mut leaf, u64::from(list.count));
                put_varint(&mut leaf, encoded.len() as u64);
                postings.extend_from_slice(&encoded);
                pairs += u64::from(list.count);
                previous = key;
            }
            let leaf = Leaf {
                first: page[0].0[..page[0].1].to_vec(),
                bytes: leaf,
                lists: postings.len() as u64,
            };
            (leaf, postings, pairs)
        });
        let mut index = Built {
            leaves: Vec::new(),
            lists: Vec::new(),
            docs: *docs,
            grams: keys.len(),
            postings: 0,
        };
        for (leaf, postings, pairs) in built {
            index.leaves.push(leaf);
            index.lists.extend(postings);
            index.postings += pairs;
        }
        index
    }
}

/// Builds an index on one thread. `pass` must call its argument once per
/// document, in document order, and is run once per pass of [`Indexer`].
pub fn index<E>(
    options: Options,
    mut pass: impl FnMut(&mut dyn FnMut(&[u8])) -> Result<(), E>,
) -> Result<Built, E> {
    let mut indexer = Indexer::new(options);
    loop {
        let (looks_for, found) = indexer.pass();
        pass(&mut |bytes| found.add(looks_for.grams(bytes)))?;
        if !indexer.next_pass() {
            return Ok(indexer.finish());
        }
    }
}
