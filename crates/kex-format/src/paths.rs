//! The path search index of one commit: every file path, without the
//! locations that the listings carry, so that a reader can search all paths
//! after fetching a fraction of the directory listings' bytes.
//!
//! The index is cut into parts. Each part is a text object in the pack and
//! the release row names it with the tag `paths.<n>`, `n` counted from 0.
//!
//! ```text
//! <directory>/
//! <name>
//! ```
//!
//! A row ending in `/` starts a directory (`/` alone is the root); the rows
//! after it are the files directly inside, sorted by name as bytes.
//! Directories are sorted by path as bytes, within a part and from one part
//! to the next. A directory without files of its own has no rows.

use crate::index::valid_path;

/// Prefix of the release row tags that name the parts.
pub const TAG: &str = "paths.";
/// A part is closed at the first directory boundary after this many bytes
/// of text.
pub const PART: usize = 256 * 1024;

/// The tag of part `n`.
pub fn tag(n: usize) -> String {
    format!("{TAG}{n}")
}

/// The number of the part that `tag` names.
pub fn part_number(tag: &str) -> Option<usize> {
    let digits = tag.strip_prefix(TAG)?;
    digits
        .parse()
        .ok()
        .filter(|n: &usize| n.to_string() == digits)
}

/// Writes the parts for `paths`, the file paths of one tree in any order.
/// `None` when a path cannot be published or appears twice.
pub fn format_parts<'a>(paths: impl IntoIterator<Item = &'a str>) -> Option<Vec<String>> {
    let mut dirs = std::collections::BTreeMap::<&str, Vec<&str>>::new();
    for path in paths {
        if !valid_path(path) {
            return None;
        }
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
        dirs.entry(dir).or_default().push(name);
    }
    let mut parts = Vec::new();
    let mut part = String::new();
    for (dir, mut names) in dirs {
        names.sort_unstable();
        if names.windows(2).any(|pair| pair[0] == pair[1]) {
            return None;
        }
        part.push_str(dir);
        part.push_str("/\n");
        for name in names {
            part.push_str(name);
            part.push('\n');
        }
        if part.len() >= PART {
            parts.push(std::mem::take(&mut part));
        }
    }
    if !part.is_empty() {
        parts.push(part);
    }
    Some(parts)
}

/// Reads one part and calls `each` with the directory (the empty path for
/// the root) and the name of every file, in order. `after` is the last
/// directory of the part before, if any. Returns the last directory of this
/// part, or `None` unless every row is well formed and sorted.
pub fn parse_part<'a>(
    text: &'a str,
    after: Option<&str>,
    mut each: impl FnMut(&'a str, &'a str),
) -> Option<&'a str> {
    let mut dir: Option<&'a str> = None;
    // The name before in the current directory; `None` right after its row.
    let mut before: Option<&str> = None;
    for line in text.lines() {
        if let Some(path) = line.strip_suffix('/') {
            let ordered = match dir.or(after) {
                None => true,
                Some(last) => last < path,
            };
            // A directory must list a file before the next one starts.
            if !ordered || (dir.is_some() && before.is_none()) {
                return None;
            }
            if !path.is_empty() && !valid_path(path) {
                return None;
            }
            dir = Some(path);
            before = None;
        } else {
            let dir = dir?;
            if !valid_path(line) || line.contains('/') || before.is_some_and(|b| b >= line) {
                return None;
            }
            before = Some(line);
            each(dir, line);
        }
    }
    before.and(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read<'a>(text: &'a str, after: Option<&str>) -> Option<(Vec<String>, &'a str)> {
        let mut found = Vec::new();
        let last = parse_part(text, after, |dir, name| {
            found.push(if dir.is_empty() {
                name.to_string()
            } else {
                format!("{dir}/{name}")
            })
        })?;
        Some((found, last))
    }

    #[test]
    fn parts_round_trip_every_path() {
        let paths = ["z", "a/b/c.c", "Makefile", "a/d", "a/b/a.h", "a-b/x"];
        let parts = format_parts(paths).unwrap();
        assert_eq!(parts, ["/\nMakefile\nz\na/\nd\na-b/\nx\na/b/\na.h\nc.c\n"]);
        let (found, last) = read(&parts[0], None).unwrap();
        assert_eq!(
            found,
            ["Makefile", "z", "a/d", "a-b/x", "a/b/a.h", "a/b/c.c"]
        );
        assert_eq!(last, "a/b");
        assert_eq!(format_parts([]), Some(Vec::new()));
        assert_eq!(format_parts(["a", "a"]), None);
        assert_eq!(format_parts(["a/../b"]), None);
    }

    #[test]
    fn long_indexes_are_cut_between_directories() {
        let paths: Vec<String> = (0..40_000)
            .map(|n| format!("dir{:03}/file-number-{n:05}.c", n / 100))
            .collect();
        let parts = format_parts(paths.iter().map(String::as_str)).unwrap();
        assert!(parts.len() > 1);
        let mut all = Vec::new();
        let mut after: Option<String> = None;
        for part in &parts {
            assert!(part.len() < PART + 100 * 32);
            let (found, last) = read(part, after.as_deref()).unwrap();
            all.extend(found);
            after = Some(last.to_string());
        }
        assert_eq!(all, paths);
        // The same part twice is out of order.
        assert_eq!(read(&parts[1], after.as_deref()), None);
    }

    #[test]
    fn rejects_malformed_parts() {
        for text in [
            "",               // nothing
            "a\n",            // a file before any directory
            "/\n",            // a directory without files
            "/\na\nb/\n",     // the last directory has no files
            "/\nb\na\n",      // names out of order
            "/\na\na\n",      // a name twice
            "b/\nx\na/\ny\n", // directories out of order
            "/\na<b\n",       // a byte links cannot carry
            "../\na\n",       // parent component
            "/\n..\n",        // parent component as a name
        ] {
            assert_eq!(read(text, None), None, "{text:?}");
        }
        assert_eq!(read("a/\nx\n", Some("a")), None);
        assert!(read("a/\nx\n", Some("")).is_some());
    }

    #[test]
    fn tags_name_parts() {
        assert_eq!(tag(0), "paths.0");
        assert_eq!(part_number("paths.12"), Some(12));
        for bad in ["paths.", "paths.01", "paths.x", "path.1", "paths.-1"] {
            assert_eq!(part_number(bad), None, "{bad}");
        }
    }
}
