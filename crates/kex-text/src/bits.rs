//! Variable-length integers and Rice-coded posting lists.

use crate::Malformed;

/// Appends `value` as a little-endian base-128 integer.
pub fn put_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

/// Reads one integer written by [`put_varint`] and advances `at` past it.
pub fn varint(bytes: &[u8], at: &mut usize) -> Result<u64, Malformed> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *bytes.get(*at).ok_or(Malformed("truncated integer"))?;
        *at += 1;
        if shift == 63 && byte > 1 {
            break;
        }
        value |= u64::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            return Ok(value);
        }
    }
    Err(Malformed("integer too long"))
}

/// Largest Rice parameter a posting list may carry.
const MAX_K: u8 = 31;

fn rice_bits(gaps: &[u32], k: u8) -> u64 {
    gaps.iter()
        .map(|&gap| u64::from(gap >> k) + 1 + u64::from(k))
        .sum()
}

/// Encodes ascending document numbers as one byte holding the Rice
/// parameter `k`, then for each document the distance past its predecessor:
/// the quotient by `2^k` in unary (ones closed by a zero), then `k` remainder
/// bits, most significant bit first. With `k = 0` a list never takes more
/// bits than a bitmap of the documents up to its last one.
///
/// # Panics
/// Panics unless `docs` is strictly ascending.
pub fn encode_postings(docs: &[u32]) -> Vec<u8> {
    let mut gaps = Vec::with_capacity(docs.len());
    let mut next = 0u64;
    for &doc in docs {
        assert!(u64::from(doc) >= next, "documents must ascend");
        gaps.push((u64::from(doc) - next) as u32);
        next = u64::from(doc) + 1;
    }
    let mean = gaps.iter().map(|&g| u64::from(g)).sum::<u64>() / gaps.len().max(1) as u64;
    // The best parameter is near log2(mean * ln 2); try its neighbours too.
    let guess = (64 - (mean * 7 / 10).leading_zeros()).saturating_sub(1) as u8;
    let k = (guess.saturating_sub(1)..=(guess + 1).min(MAX_K))
        .min_by_key(|&k| rice_bits(&gaps, k))
        .unwrap();
    let mut out = vec![k];
    let (mut acc, mut used) = (0u64, 0u32);
    let mut put = |out: &mut Vec<u8>, value: u64, width: u32| {
        acc = acc << width | value;
        used += width;
        while used >= 8 {
            used -= 8;
            out.push((acc >> used) as u8);
        }
    };
    for gap in gaps {
        for _ in 0..gap >> k {
            put(&mut out, 1, 1);
        }
        put(&mut out, 0, 1);
        put(&mut out, u64::from(gap) & ((1 << k) - 1), u32::from(k));
    }
    // Flush the last partial byte, padded with zeros.
    put(&mut out, 0, 7);
    out
}

/// Decodes `count` documents written by [`encode_postings`]. Every document
/// is below `limit`, and the result is strictly ascending.
pub fn decode_postings(bytes: &[u8], count: usize, limit: u32) -> Result<Vec<u32>, Malformed> {
    let (&k, stream) = bytes.split_first().ok_or(Malformed("empty posting list"))?;
    if k > MAX_K || count > limit as usize {
        return Err(Malformed("posting list header out of range"));
    }
    let total = stream.len() * 8;
    // A document takes its `k` remainder bits and the zero that ends the
    // quotient, so the bytes bound the count before anything is allocated.
    if count > total / (usize::from(k) + 1) {
        return Err(Malformed("truncated posting list"));
    }
    let bit = |at: usize| stream[at / 8] >> (7 - at % 8) & 1;
    let mut at = 0;
    let mut next = 0u64;
    let mut docs = Vec::with_capacity(count);
    for _ in 0..count {
        let mut gap = 0u64;
        loop {
            if at >= total {
                return Err(Malformed("truncated posting list"));
            }
            at += 1;
            if bit(at - 1) == 0 {
                break;
            }
            gap += 1 << k;
            if gap >= u64::from(limit) {
                return Err(Malformed("document out of range"));
            }
        }
        if total - at < usize::from(k) {
            return Err(Malformed("truncated posting list"));
        }
        for shift in (0..k).rev() {
            gap |= u64::from(bit(at)) << shift;
            at += 1;
        }
        let doc = next + gap;
        if doc >= u64::from(limit) {
            return Err(Malformed("document out of range"));
        }
        docs.push(doc as u32);
        next = doc + 1;
    }
    Ok(docs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varints_round_trip_and_reject_damage() {
        for value in [0, 1, 127, 128, 300, u64::from(u32::MAX), u64::MAX] {
            let mut bytes = Vec::new();
            put_varint(&mut bytes, value);
            let mut at = 0;
            assert_eq!(varint(&bytes, &mut at), Ok(value));
            assert_eq!(at, bytes.len());
        }
        assert!(varint(&[0x80], &mut 0).is_err());
        assert!(varint(&[0xff; 11], &mut 0).is_err());
        assert!(
            varint(
                &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 2],
                &mut 0
            )
            .is_err()
        );
    }

    #[test]
    fn postings_round_trip() {
        let lists: [&[u32]; 7] = [
            &[0],
            &[86_679],
            &[0, 1, 2, 3, 4, 5, 6, 7, 8],
            &[5, 6, 1000, 50_000, 50_001, 86_679],
            &[3, 70_000],
            &[u32::MAX - 1],
            &[],
        ];
        for docs in lists {
            let bytes = encode_postings(docs);
            let limit = docs.last().map_or(1, |d| d + 1);
            assert_eq!(
                decode_postings(&bytes, docs.len(), limit).as_deref(),
                Ok(docs)
            );
        }
        let every: Vec<u32> = (0..10_000).collect();
        // A list of every document costs one bit each, like a bitmap.
        assert_eq!(encode_postings(&every).len(), 1 + 10_000 / 8);
        let spread: Vec<u32> = (0..1000).map(|i| i * 87 + i % 7).collect();
        let bytes = encode_postings(&spread);
        assert!(bytes.len() < 1100, "{}", bytes.len());
        assert_eq!(decode_postings(&bytes, 1000, 87_000), Ok(spread));
    }

    #[test]
    fn damaged_postings_are_rejected() {
        let bytes = encode_postings(&[5, 6, 1000, 50_000]);
        assert!(decode_postings(&bytes, 4, 50_000).is_err()); // last document = limit
        assert!(decode_postings(&bytes[..bytes.len() - 2], 4, 60_000).is_err());
        assert!(decode_postings(&[], 0, 10).is_err());
        assert!(decode_postings(&[32, 0], 1, 10).is_err());
        assert!(decode_postings(&[0, 0xff, 0xff], 1, 10).is_err()); // unary never ends in range
        assert!(decode_postings(&[0, 0], 9, 8).is_err()); // more documents than exist
        // More documents than the bytes can hold: refused before any is read.
        assert!(decode_postings(&[0, 0], u32::MAX as usize, u32::MAX).is_err());
    }
}
