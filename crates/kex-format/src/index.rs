//! The per-release file index: a commit line, then one row per path.
//!
//! ```text
//! <40-hex commit>
//! <path>\t<offset> <packed> <size> <lines> <kind>
//! ```

use crate::checked;

/// Largest file the readers accept, in bytes.
pub const MAX_FILE: usize = checked::MAX_FILE as usize;

/// How a file's bytes are shown.
pub const KINDS: [&str; 5] = ["text", "hex", "bytes", "link", "empty"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry<'a> {
    pub path: &'a str,
    /// First byte of the compressed file in the pack.
    pub offset: usize,
    /// Compressed length in bytes.
    pub packed: usize,
    /// Length in bytes after decompression.
    pub size: usize,
    /// Number of lines shown for the file. Never zero.
    pub lines: usize,
    pub kind: &'a str,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Index<'a> {
    pub commit: &'a str,
    /// Rows in pack order. Offsets are contiguous from zero.
    pub entries: Vec<Entry<'a>>,
}

impl Index<'_> {
    /// Total length of the pack that the entries describe.
    pub fn pack_len(&self) -> usize {
        self.entries.last().map_or(0, |e| e.offset + e.packed)
    }
}

/// True when every byte of the path is one the permalink grammar can carry
/// and no component is empty, `.` or `..`.
pub fn valid_path(path: &str) -> bool {
    // One pass: the browser checks every path of a commit before a search.
    let (mut len, mut dots) = (0, true);
    let whole = |len, dots| len > 0 && !(dots && len <= 2);
    for b in path.bytes() {
        if b == b'/' {
            if !whole(len, dots) {
                return false;
            }
            (len, dots) = (0, true);
        } else if PATH_BYTE[b as usize] {
            len += 1;
            dots &= b == b'.';
        } else {
            return false;
        }
    }
    whole(len, dots)
}
/// The bytes of a path component.
const PATH_BYTE: [bool; 256] = {
    let mut table = [false; 256];
    let mut b = 0;
    while b < 256 {
        table[b] = (b as u8).is_ascii_alphanumeric()
            || matches!(b as u8, b'.' | b'_' | b'-' | b',' | b'+' | b' ');
        b += 1;
    }
    table
};

fn entry<'a>(row: &'a str, expected: usize) -> Option<Entry<'a>> {
    let (path, record) = row.split_once('\t')?;
    if !valid_path(path) {
        return None;
    }
    let mut fields = record.split(' ');
    let offset: usize = fields.next()?.parse().ok()?;
    let packed: usize = fields.next()?.parse().ok()?;
    let size: usize = fields.next()?.parse().ok()?;
    let lines: usize = fields.next()?.parse().ok()?;
    let kind = fields.next()?;
    if fields.next().is_some() {
        return None;
    }
    let end = checked::entry_end(
        expected as u64,
        offset as u64,
        packed as u64,
        size as u64,
        lines as u64,
    )?;
    if usize::try_from(end).is_err() || !KINDS.contains(&kind) {
        return None;
    }
    Some(Entry {
        path,
        offset,
        packed,
        size,
        lines,
        kind,
    })
}

/// Reads an index. Returns `None` unless every row is well formed and the
/// rows describe one contiguous pack.
pub fn parse(text: &str) -> Option<Index<'_>> {
    let mut rows = text.lines();
    let commit = rows.next()?;
    if commit.len() != 40
        || !commit
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    let mut entries = Vec::new();
    let mut expected = 0;
    for row in rows {
        let e = entry(row, expected)?;
        expected = e.offset + e.packed;
        entries.push(e);
    }
    Some(Index { commit, entries })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "adc218676eef25575469234709c2d87185ca223a";

    #[test]
    fn reads_contiguous_rows() {
        let text = format!("{SHA}\na/b.c\t0 10 20 3 text\nz\t10 5 0 1 empty\n");
        let index = parse(&text).unwrap();
        assert_eq!(index.commit, SHA);
        assert_eq!(index.entries.len(), 2);
        assert_eq!(index.entries[1].path, "z");
        assert_eq!(index.pack_len(), 15);
    }

    #[test]
    fn rejects_malformed_rows() {
        for row in [
            "a\t1 10 20 3 text",       // gap before the first file
            "a\t0 0 20 3 text",        // empty compressed data
            "a\t0 10 20 0 text",       // no lines
            "a\t0 10 20 22 text",      // more lines than bytes allow
            "a\t0 10 20 3 json",       // unknown kind
            "a\t0 10 20 3",            // missing field
            "a 0 10 20 3 text",        // no tab
            "../a\t0 10 20 3 text",    // parent component
            "a//b\t0 10 20 3 text",    // empty component
            "a<b\t0 10 20 3 text",     // byte outside the grammar
            "a\t0 10 33554433 3 text", // larger than MAX_FILE
            "a\t0 18446744073709551615 20 3 text\nb\t18446744073709551615 1 1 1 text",
        ] {
            assert_eq!(parse(&format!("{SHA}\n{row}\n")), None, "{row}");
        }
        assert_eq!(parse("not-a-commit\n"), None);
        assert_eq!(parse(""), None);
    }
}
