//! Permalink fragments: `#/linux/<commit>/<path>:L<first>[-L<last>]`.

/// Longest fragment any reader accepts, in bytes.
pub const MAX_FRAGMENT: usize = 16384;

/// The pieces of a fragment, before the path is checked against an index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Address<'a> {
    pub commit: &'a str,
    /// Path as written in the fragment, still percent-encoded.
    pub path: &'a str,
    pub start: usize,
    pub end: usize,
}

/// Encodes a path from the index for use in a fragment.
pub fn encode(path: &str) -> String {
    path.replace(' ', "%20")
        .replace(',', "%2C")
        .replace('+', "%2B")
}

/// Reverses [`encode`].
pub fn decode(path: &str) -> String {
    path.replace("%20", " ")
        .replace("%2C", ",")
        .replace("%2B", "+")
}

/// Writes the canonical fragment for an index path and an inclusive line range.
pub fn format(commit: &str, path: &str, start: usize, end: usize) -> String {
    let mut hash = format!("#/linux/{commit}/{}:L{start}", encode(path));
    if end != start {
        hash.push_str(&format!("-L{end}"));
    }
    hash
}

/// Splits a fragment into its pieces. Callers accept the result only when the
/// path exists in the index and [`format`] reproduces the fragment exactly.
pub fn parse(hash: &str) -> Option<Address<'_>> {
    let (commit, rest) = hash.strip_prefix("#/linux/")?.split_once('/')?;
    let (path, range) = rest.rsplit_once(":L")?;
    let (a, b) = range.split_once("-L").unwrap_or((range, range));
    Some(Address {
        commit,
        path,
        start: a.parse().ok()?,
        end: b.parse().ok()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_and_parses_the_documented_example() {
        let sha = "adc218676eef25575469234709c2d87185ca223a";
        let hash = format(sha, "kernel/sched/core.c", 6775, 6788);
        assert_eq!(
            hash,
            format!("#/linux/{sha}/kernel/sched/core.c:L6775-L6788")
        );
        assert_eq!(
            parse(&hash),
            Some(Address {
                commit: sha,
                path: "kernel/sched/core.c",
                start: 6775,
                end: 6788
            })
        );
        assert_eq!(
            format(sha, "a b,c+d", 1, 1),
            format!("#/linux/{sha}/a%20b%2Cc%2Bd:L1")
        );
    }

    #[test]
    fn every_formatted_address_parses_back() {
        for path in ["a", "a/b.c", "x y/z,w+v", "tools/a:Lb", "dir/-L3"] {
            for (start, end) in [
                (1, 1),
                (1, 2),
                (7, 7),
                (9, 10_000),
                (usize::MAX, usize::MAX),
            ] {
                let hash = format("abc", path, start, end);
                let got = parse(&hash).unwrap();
                assert_eq!((got.commit, got.start, got.end), ("abc", start, end));
                assert_eq!(decode(got.path), path);
                assert_eq!(
                    format(got.commit, &decode(got.path), got.start, got.end),
                    hash
                );
            }
        }
    }

    #[test]
    fn rejects_fragments_without_the_required_parts() {
        for bad in [
            "",
            "#",
            "#/linux/",
            "#/linux/abc",
            "#/linux/abc/path",
            "#/linux/abc/path:L",
            "#/linux/abc/path:Lx",
            "#/linux/abc/path:L1-L",
            "#/linux/abc/path:L-1",
            "#/other/abc/path:L1",
            "#/linux/abc/path:L99999999999999999999999",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }
}
