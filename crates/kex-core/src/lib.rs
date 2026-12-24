//! Decisions about line ranges and index rows, written so that Aeneas can
//! translate them to Lean: integers, structs, `Option`, `if` and nothing
//! else. Strings, iterators, formatting and I/O stay in the callers.
//!
//! `crates/kex-core/lean/KexCore/Funs.lean` is generated from this file and
//! `Spec.lean` beside it proves the properties stated in the comments below.
//! After changing this file, regenerate the Lean files (see
//! `verification/README.md`) and repair the proofs.

/// Largest file the readers accept, in bytes (32 MiB).
pub const MAX_FILE: u64 = 33_554_432;

/// The largest `u64`, written as a literal so that the Lean proofs can read
/// its value.
pub const U64_LIMIT: u64 = 18_446_744_073_709_551_615;

/// True when lines `first..=last`, counted from 1, exist in a file of
/// `lines` lines.
pub fn line_range_ok(first: u64, last: u64, lines: u64) -> bool {
    first != 0 && first <= last && last <= lines
}

/// The first line to print for a selection starting at `first` with
/// `context` lines before it. Never below line 1.
pub fn window_first(first: u64, context: u64) -> u64 {
    if first > context { first - context } else { 1 }
}

/// The last line to print for a selection ending at `last` with `context`
/// lines after it. Never above `lines`.
pub fn window_last(last: u64, context: u64, lines: u64) -> u64 {
    if last >= lines || context >= lines - last {
        lines
    } else {
        last + context
    }
}

/// An inclusive range of line numbers.
pub struct Window {
    pub first: u64,
    pub last: u64,
}

/// The lines to print for the selection `first..=last` with `context` lines
/// on each side, in a file of `lines` lines. For a valid selection the
/// window contains it and stays inside the file.
pub fn context_window(first: u64, last: u64, context: u64, lines: u64) -> Window {
    Window {
        first: window_first(first, context),
        last: window_last(last, context, lines),
    }
}

/// Checks one row of a file index and returns where the next row must start.
///
/// A row is accepted when it starts exactly at `expected` (rows are
/// contiguous), has compressed data, is no larger than [`MAX_FILE`], has at
/// least one line and no more lines than `size + 1`, and its end fits in a
/// `u64`.
pub fn entry_end(expected: u64, offset: u64, packed: u64, size: u64, lines: u64) -> Option<u64> {
    if offset != expected
        || packed == 0
        || size > MAX_FILE
        || lines == 0
        || lines > size + 1
        || packed > U64_LIMIT - offset
    {
        None
    } else {
        Some(offset + packed)
    }
}

/// Checks where an object lies in the pack and returns the offset just
/// after it.
///
/// Unlike [`entry_end`] the object may start anywhere, because objects are
/// shared between releases. It must have compressed data, be no larger than
/// [`MAX_FILE`], have at least one line and no more lines than `size + 1`,
/// and its end must fit in a `u64`.
pub fn location_end(offset: u64, packed: u64, size: u64, lines: u64) -> Option<u64> {
    entry_end(offset, offset, packed, size, lines)
}

/// The part of a byte range that lies in one chunk of the pack.
pub struct Piece {
    /// Which chunk file holds the bytes, counted from 0.
    pub chunk: u64,
    /// Bytes to skip at the start of that chunk.
    pub skip: u64,
    /// Bytes to take after skipping. Never zero.
    pub take: u64,
}

/// The first piece of the `len` bytes that start at `offset` in a pack cut
/// into chunks of `chunk_size` bytes.
///
/// The piece starts exactly at `offset` (`chunk * chunk_size + skip ==
/// offset`), lies inside one chunk (`skip + take <= chunk_size`), and takes
/// at least one byte and at most `len`. A reader that advances `offset` by
/// `take` and repeats until `len` is used up reads every byte once. `None`
/// when there is nothing to read or the chunk size is zero.
pub fn first_piece(offset: u64, len: u64, chunk_size: u64) -> Option<Piece> {
    if chunk_size == 0 || len == 0 {
        None
    } else {
        let skip = offset % chunk_size;
        let room = chunk_size - skip;
        Some(Piece {
            chunk: offset / chunk_size,
            skip,
            take: if len < room { len } else { room },
        })
    }
}

/// The offset where the next build may append: `end` rounded up to a
/// multiple of `chunk_size`, so that chunks published earlier never change.
/// `None` when the chunk size is zero or the result does not fit in a `u64`.
pub fn sealed_end(end: u64, chunk_size: u64) -> Option<u64> {
    if chunk_size == 0 {
        None
    } else {
        let over = end % chunk_size;
        if over == 0 {
            Some(end)
        } else if chunk_size - over > U64_LIMIT - end {
            None
        } else {
            Some(end + (chunk_size - over))
        }
    }
}

/// True when chunk file `chunk` holds at least one of the `len` bytes that
/// start at `offset` in a pack cut into chunks of `chunk_size` bytes.
///
/// A chunk file is deleted only when this is false for every byte range
/// that a kept index may read. Whenever a byte of the range lies in the
/// chunk the answer is true, so every piece that [`first_piece`] returns
/// for a part of such a range names a chunk that stays. A range that would
/// end after the last `u64` offset counts as reaching the end of the pack.
pub fn range_touches(offset: u64, len: u64, chunk_size: u64, chunk: u64) -> bool {
    if chunk_size == 0 || len == 0 || chunk < offset / chunk_size {
        false
    } else if len - 1 > U64_LIMIT - offset {
        chunk <= U64_LIMIT / chunk_size
    } else {
        chunk <= (offset + (len - 1)) / chunk_size
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_ranges_must_lie_inside_the_file() {
        assert!(line_range_ok(1, 1, 1));
        assert!(line_range_ok(3, 7, 7));
        for (first, last, lines) in [(0, 1, 5), (3, 2, 5), (1, 6, 5), (6, 6, 5), (1, 1, 0)] {
            assert!(!line_range_ok(first, last, lines), "{first} {last} {lines}");
        }
    }

    #[test]
    fn context_windows_clamp_to_the_file() {
        let w = context_window(5, 6, 2, 10);
        assert_eq!((w.first, w.last), (3, 8));
        let w = context_window(1, 10, 3, 10);
        assert_eq!((w.first, w.last), (1, 10));
        let w = context_window(2, 9, u64::MAX, 10);
        assert_eq!((w.first, w.last), (1, 10));
        let w = context_window(4, 4, 0, 10);
        assert_eq!((w.first, w.last), (4, 4));
    }

    #[test]
    fn index_rows_must_be_contiguous_and_bounded() {
        assert_eq!(entry_end(0, 0, 10, 20, 3), Some(10));
        assert_eq!(entry_end(10, 10, 5, 0, 1), Some(15));
        assert_eq!(entry_end(0, 0, 1, MAX_FILE, MAX_FILE + 1), Some(1));
        assert_eq!(entry_end(1, 1, U64_LIMIT - 1, 1, 1), Some(U64_LIMIT));
        for (expected, offset, packed, size, lines) in [
            (0, 1, 10, 20, 3),
            (1, 0, 10, 20, 3),
            (0, 0, 0, 20, 3),
            (0, 0, 10, MAX_FILE + 1, 3),
            (0, 0, 10, 20, 0),
            (0, 0, 10, 20, 22),
            (2, 2, U64_LIMIT - 1, 1, 1),
        ] {
            assert_eq!(entry_end(expected, offset, packed, size, lines), None);
        }
    }

    #[test]
    fn pieces_cover_a_range_chunk_by_chunk() {
        let mut got = Vec::new();
        let (mut offset, mut len) = (250, 700);
        while let Some(p) = first_piece(offset, len, 256) {
            assert_eq!(p.chunk * 256 + p.skip, offset);
            assert!(p.take >= 1 && p.skip + p.take <= 256);
            got.push((p.chunk, p.skip, p.take));
            offset += p.take;
            len -= p.take;
        }
        assert_eq!(got, [(0, 250, 6), (1, 0, 256), (2, 0, 256), (3, 0, 182)]);
        assert!(first_piece(0, 1, 0).is_none());
        assert!(first_piece(5, 0, 256).is_none());
        let p = first_piece(U64_LIMIT, 1, 256).unwrap();
        assert_eq!((p.chunk, p.skip, p.take), (U64_LIMIT / 256, 255, 1));
    }

    #[test]
    fn sealing_rounds_up_to_a_chunk_boundary() {
        assert_eq!(sealed_end(0, 256), Some(0));
        assert_eq!(sealed_end(1, 256), Some(256));
        assert_eq!(sealed_end(256, 256), Some(256));
        assert_eq!(sealed_end(257, 256), Some(512));
        assert_eq!(sealed_end(5, 0), None);
        assert_eq!(sealed_end(U64_LIMIT, 256), None);
        assert_eq!(sealed_end(U64_LIMIT - 255, 256), Some(U64_LIMIT - 255));
        assert_eq!(location_end(7, 3, 10, 2), Some(10));
        assert_eq!(location_end(7, 0, 10, 2), None);
    }

    #[test]
    fn a_range_touches_exactly_the_chunks_its_pieces_name() {
        for (offset, len) in [
            (0, 1),
            (250, 700),
            (255, 1),
            (255, 2),
            (256, 256),
            (1000, 0),
        ] {
            let mut named = Vec::new();
            let (mut at, mut left) = (offset, len);
            while let Some(p) = first_piece(at, left, 256) {
                named.push(p.chunk);
                at += p.take;
                left -= p.take;
            }
            let touched: Vec<u64> = (0..8)
                .filter(|&c| range_touches(offset, len, 256, c))
                .collect();
            assert_eq!(touched, named, "{offset} {len}");
        }
        assert!(!range_touches(0, 1, 0, 0));
        let last = U64_LIMIT / 256;
        assert!(range_touches(U64_LIMIT, 1, 256, last));
        assert!(!range_touches(U64_LIMIT, 1, 256, last - 1));
        assert!(range_touches(U64_LIMIT - 300, 5000, 256, last));
        assert!(range_touches(U64_LIMIT - 300, 5000, 256, last - 1));
        assert!(!range_touches(U64_LIMIT - 300, 5000, 256, last - 2));
    }
}
