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
}
