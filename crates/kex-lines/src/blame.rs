//! Reads what `git blame --incremental` prints.
//!
//! Each entry starts with `<commit> <source line> <result line> <count>`
//! and ends with a `filename` line. Between them Git describes the commit
//! the first time it names it; `boundary` there means the blame stopped at
//! that commit instead of looking at its parents.

use std::collections::HashSet;

/// Lines `start..start + len` of the result, counted from 1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub start: usize,
    pub len: usize,
    /// 40 lowercase hex digits.
    pub commit: String,
    /// Whether Git stopped at this commit.
    pub boundary: bool,
    /// The line of `file` in `commit` that `start` was.
    pub source: usize,
    /// The path in `commit`, as Git prints it: in quotes with escapes when
    /// it has unusual characters.
    pub file: String,
}

fn number(s: &str) -> Option<usize> {
    s.parse().ok().filter(|n: &usize| n.to_string() == s)
}

/// Parses the whole output. Returns `None` when it is not what Git prints,
/// including when it ends in the middle of an entry.
pub fn parse(output: &[u8]) -> Option<Vec<Entry>> {
    let mut entries: Vec<Entry> = Vec::new();
    let mut boundaries: HashSet<String> = HashSet::new();
    let mut open = false;
    for line in output.split(|&b| b == b'\n') {
        if open {
            if line == b"boundary" {
                boundaries.insert(entries.last()?.commit.clone());
            }
            if let Some(name) = line.strip_prefix(b"filename ") {
                entries.last_mut()?.file = String::from_utf8_lossy(name).into_owned();
                open = false;
            }
            continue;
        }
        if line.is_empty() {
            continue;
        }
        let line = std::str::from_utf8(line).ok()?;
        let mut words = line.split(' ');
        let (commit, source, start, len) = (
            words.next()?,
            number(words.next()?)?,
            number(words.next()?)?,
            number(words.next()?)?,
        );
        let numbers = source > 0 && start > 0 && len > 0;
        if words.next().is_some() || !kex_history::index::full_id(commit) || !numbers {
            return None;
        }
        entries.push(Entry {
            start,
            len,
            commit: commit.into(),
            boundary: false,
            source,
            file: String::new(),
        });
        open = true;
    }
    if open {
        return None;
    }
    for e in &mut entries {
        e.boundary = boundaries.contains(&e.commit);
    }
    Some(entries)
}

/// Puts the entries in line order, joining neighbours that continue each
/// other in the same commit and file. Returns `None` unless the entries
/// cover lines 1 to the last one exactly once. No entries give none.
pub fn runs(mut entries: Vec<Entry>) -> Option<Vec<Entry>> {
    entries.sort_by_key(|e| e.start);
    let mut next = 1usize;
    let mut out: Vec<Entry> = Vec::new();
    for e in entries {
        if e.start != next {
            return None;
        }
        next = next.checked_add(e.len)?;
        match out.last_mut() {
            Some(last)
                if last.commit == e.commit
                    && last.file == e.file
                    && last.source.checked_add(last.len) == Some(e.source) =>
            {
                last.len += e.len;
            }
            _ => out.push(e),
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn output() -> String {
        format!(
            "{A} 7 3 2\nauthor A U Thor\nauthor-mail <a@example.org>\nauthor-time 1\n\
             author-tz +0000\ncommitter C\ncommitter-mail <c@example.org>\ncommitter-time 2\n\
             committer-tz +0000\nsummary {B} 1 1 1\nprevious {B} old name\nfilename new name\n\
             {B} 1 1 2\nauthor B\nsummary boundary\nboundary\nfilename \"quoted\\tname\"\n\
             {A} 9 5 1\nfilename new name\n\
             {B} 4 6 1\nfilename new name\n"
        )
    }

    #[test]
    fn reads_entries_and_marks_boundary_commits() {
        let entries = parse(output().as_bytes()).unwrap();
        let brief = |entries: &[Entry]| -> Vec<(usize, usize, String, bool, usize, String)> {
            (entries.iter())
                .map(|e| {
                    (
                        e.start,
                        e.len,
                        e.commit.clone(),
                        e.boundary,
                        e.source,
                        e.file.clone(),
                    )
                })
                .collect()
        };
        let row = |start, len, commit: &str, boundary, source, file: &str| {
            (
                start,
                len,
                commit.to_string(),
                boundary,
                source,
                file.to_string(),
            )
        };
        assert_eq!(
            brief(&entries),
            [
                row(3, 2, A, false, 7, "new name"),
                row(1, 2, B, true, 1, "\"quoted\\tname\""),
                row(5, 1, A, false, 9, "new name"),
                row(6, 1, B, true, 4, "new name"),
            ]
        );
        // Lines 3 to 5 are lines 7 to 9 of the same file and commit.
        assert_eq!(
            brief(&runs(entries).unwrap()),
            [
                row(1, 2, B, true, 1, "\"quoted\\tname\""),
                row(3, 3, A, false, 7, "new name"),
                row(6, 1, B, true, 4, "new name"),
            ]
        );
        assert_eq!(parse(b""), Some(Vec::new()));
        assert_eq!(runs(Vec::new()), Some(Vec::new()));
    }

    #[test]
    fn rejects_output_that_git_does_not_print() {
        for bad in [
            format!("{A} 1 1 1\nauthor A\n"),
            format!("{A} 1 1\nfilename a\n"),
            format!("{A} 1 0 1\nfilename a\n"),
            format!("{A} 1 1 0\nfilename a\n"),
            format!("{A} 1 1 1 1\nfilename a\n"),
            format!("{} 1 1 1\nfilename a\n", &A[..39]),
            format!("{} 1 1 1\nfilename a\n", A.to_uppercase()),
            format!("{A} 1 +1 1\nfilename a\n"),
            format!("{A} 0 1 1\nfilename a\n"),
            "fatal: no such path\n".to_string(),
        ] {
            assert_eq!(parse(bad.as_bytes()), None, "{bad:?}");
        }
        assert_eq!(parse(b"\xff\xfe 1 1 1\nfilename a\n"), None);
    }

    #[test]
    fn rejects_entries_that_overlap_or_leave_a_gap() {
        let entry = |start, len| Entry {
            start,
            len,
            commit: A.into(),
            boundary: false,
            source: start,
            file: "a".into(),
        };
        assert_eq!(
            runs(vec![entry(3, 1), entry(1, 2)]),
            Some(vec![entry(1, 3)])
        );
        // The same commit, but not the lines that follow: two runs.
        let mut moved = entry(3, 1);
        moved.source = 9;
        let kept = runs(vec![moved.clone(), entry(1, 2)]).unwrap();
        assert_eq!(kept, [entry(1, 2), moved]);
        let mut renamed = entry(3, 1);
        renamed.file = "b".into();
        assert_eq!(runs(vec![entry(1, 2), renamed]).unwrap().len(), 2);
        assert_eq!(runs(vec![entry(2, 1)]), None);
        assert_eq!(runs(vec![entry(1, 2), entry(2, 1)]), None);
        assert_eq!(runs(vec![entry(1, 1), entry(3, 1)]), None);
        assert_eq!(runs(vec![entry(1, usize::MAX), entry(usize::MAX, 2)]), None);
    }
}
