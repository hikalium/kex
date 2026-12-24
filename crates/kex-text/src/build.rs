//! Writing an index.

use crate::bits::{encode_postings, put_varint, varint};
use kex_format::site::Location;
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

/// Builds an index. `pass` must call its argument once per document, in
/// document order, and is run several times: once per gram length to learn
/// which grams are common, then once to collect posting lists. A document
/// that must not be searched, such as a binary file, is passed as empty
/// bytes so that later documents keep their numbers.
pub fn index<E>(
    options: Options,
    mut pass: impl FnMut(&mut dyn FnMut(&[u8])) -> Result<(), E>,
) -> Result<Built, E> {
    let mut common = Common(Vec::new());
    let mut folded = Vec::new();
    let mut distinct = Distinct::default();
    let longest = options.longest.clamp(3, MAX_GRAM);
    for len in 3..longest {
        let mut counts = vec![0u32; BUCKETS];
        pass(&mut |bytes| {
            folded.clear();
            folded.extend(bytes.iter().map(u8::to_ascii_lowercase));
            distinct.reset(folded.len());
            for line in lines(&folded) {
                for at in 0..line.len().saturating_sub(len - 1) {
                    // Count grams of this length whose every prefix is common.
                    let mut key = pack(line, at, 3);
                    let mut have = 3;
                    while have < len && common.has(key, have) {
                        key |= u64::from(line[at + have]) << (56 - 8 * have);
                        have += 1;
                    }
                    if have == len {
                        distinct.add(key, len);
                    }
                }
            }
            for &(key, _) in &distinct.found {
                counts[bucket(key)] += 1;
            }
        })?;
        let mut bits = vec![0u64; BUCKETS / 64];
        let mut any = false;
        for (b, &count) in counts.iter().enumerate() {
            if count > options.common {
                bits[b / 64] |= 1 << (b % 64);
                any = true;
            }
        }
        if !any {
            break;
        }
        common.0.push(bits);
    }

    let mut lists: HashMap<(u64, usize), List, BuildHasherDefault<Multiply>> = HashMap::default();
    let mut docs = 0u32;
    pass(&mut |bytes| {
        let doc = docs;
        docs = doc.checked_add(1).expect("fewer than 2^32 documents");
        folded.clear();
        folded.extend(bytes.iter().map(u8::to_ascii_lowercase));
        distinct.reset(folded.len());
        for line in lines(&folded) {
            for at in 0..line.len() {
                let Some((key, len)) = gram(line, at, &common, longest) else {
                    break;
                };
                distinct.add(key, len);
            }
        }
        for &key in &distinct.found {
            let list = lists.entry(key).or_default();
            put_varint(&mut list.gaps, u64::from(doc - list.next));
            list.next = doc + 1;
            list.count += 1;
        }
    })?;

    let mut keys: Vec<([u8; 8], usize)> = lists
        .keys()
        .map(|&(key, len)| (key.to_be_bytes(), len))
        .collect();
    keys.sort_unstable_by(|a, b| a.0[..a.1].cmp(&b.0[..b.1]));
    let mut leaves = Vec::new();
    let mut postings = Vec::new();
    let mut pairs = 0u64;
    let mut numbers = Vec::new();
    for page in keys.chunks(options.leaf.max(1)) {
        let mut leaf = Vec::new();
        let before = postings.len();
        let mut previous: &[u8] = &[];
        for (bytes, len) in page {
            let key = &bytes[..*len];
            let list = &lists[&(u64::from_be_bytes(*bytes), *len)];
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
        leaves.push(Leaf {
            first: page[0].0[..page[0].1].to_vec(),
            bytes: leaf,
            lists: (postings.len() - before) as u64,
        });
    }
    Ok(Built {
        leaves,
        lists: postings,
        docs,
        grams: keys.len(),
        postings: pairs,
    })
}
