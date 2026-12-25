//! Confirming a candidate: which lines of a file contain the needle.

/// One matching line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Match<'a> {
    /// Line number, counted from 1 by line feeds.
    pub line: usize,
    /// Byte offset of the first match within the line.
    pub column: usize,
    /// The line without its line ending.
    pub bytes: &'a [u8],
}

/// Every line of `bytes` that contains `needle`, in order. `needle` is the
/// output of [`crate::fold`]; ASCII letters match in either case.
pub fn matches<'a>(needle: &'a [u8], bytes: &'a [u8]) -> impl Iterator<Item = Match<'a>> {
    let lines = bytes.split_inclusive(|&b| b == b'\n').enumerate();
    lines.filter_map(move |(n, raw)| {
        let line = raw.strip_suffix(b"\n").unwrap_or(raw);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        // Nothing to look for is in no line.
        let column = line
            .windows(needle.len().max(1))
            .position(|w| w.eq_ignore_ascii_case(needle))?;
        Some(Match {
            line: n + 1,
            column,
            bytes: line,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_lines_without_regard_to_ascii_case() {
        let text = b"int Schedule(void);\r\nnone\n\tSCHEDULE(); schedule();\nlast sched";
        let found: Vec<_> = matches(b"schedule", text).collect();
        assert_eq!(found.len(), 2);
        assert_eq!((found[0].line, found[0].column), (1, 4));
        assert_eq!(found[0].bytes, b"int Schedule(void);");
        assert_eq!((found[1].line, found[1].column), (3, 1));
        assert_eq!(matches(b"sched", text).count(), 3);
        assert_eq!(matches(b"d", b"").count(), 0);
        // A match never spans lines.
        assert_eq!(matches(b"ab", b"a\nb").count(), 0);
    }
}
