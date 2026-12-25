//! The index of uses: for every identifier, the files that mention it.
//!
//! A use is lexical: the identifier appears in the file outside comments
//! and literals, as `kex_scan::lex::identifiers` reports it. Declarations,
//! definitions, macro arguments and local variables of the same name all
//! count. The index records, for each name, the files and how many lines
//! of each file mention it. It does not record the line numbers: a reader
//! gets them with [`lines`] from the file it fetches to show the lines.
//!
//! This crate is pure. [`Builder`] turns files into the texts to publish,
//! and [`find`] and [`path_chunk`] read them back. `docs/uses.md` describes
//! the published layout.

use kex_format::defs;
use kex_scan::lex;
use std::collections::HashMap;
use std::fmt::Write;

/// Tag of the table that finds the shard of a name.
pub const TAG: &str = "uses";
/// Tag of the list of path chunks.
pub const PATHS_TAG: &str = "uses.paths";
/// Tags of an index that is a difference from the index of another commit:
/// the table of its shards, its path list, and the [`Delta`] itself.
pub const DELTA_TAG: &str = "uses.d";
pub const DELTA_PATHS_TAG: &str = "uses.d.paths";
pub const DELTA_FILES_TAG: &str = "uses.d.files";
/// Paths per chunk of the path list.
pub const PATHS_PER_CHUNK: u32 = 1024;

/// C keywords, sorted. They are in nearly every file and nobody looks up
/// their uses, so the index leaves them out.
const KEYWORDS: [&str; 34] = [
    "auto", "break", "case", "char", "const", "continue", "default", "do", "double", "else",
    "enum", "extern", "float", "for", "goto", "if", "inline", "int", "long", "register",
    "restrict", "return", "short", "signed", "sizeof", "static", "struct", "switch", "typedef",
    "union", "unsigned", "void", "volatile", "while",
];

/// True for the paths whose files are indexed: C sources, headers and
/// assembly, the files `kex-scan` reads.
pub fn indexed(path: &str) -> bool {
    kex_scan::language(path).is_some()
}

/// True for names the index can hold: the names of the definition index
/// (C identifiers of at most 255 bytes) that are not keywords.
pub fn valid_name(name: &str) -> bool {
    defs::valid_name(name) && KEYWORDS.binary_search(&name).is_err()
}

/// The names that `src` uses, each with the number of lines that mention
/// it, sorted by name.
pub fn count(src: &[u8]) -> Vec<(&str, u32)> {
    // Name to the last line that mentioned it and the number of lines.
    let mut seen: HashMap<&[u8], (u32, u32)> = HashMap::new();
    lex::identifiers(src, |line, name| {
        let entry = seen.entry(name).or_insert((0, 0));
        if entry.0 != line {
            *entry = (line, entry.1 + 1);
        }
    });
    let mut names: Vec<(&str, u32)> = seen
        .into_iter()
        .filter_map(|(name, (_, lines))| {
            // Identifiers are ASCII, so this never fails.
            let name = std::str::from_utf8(name).ok()?;
            valid_name(name).then_some((name, lines))
        })
        .collect();
    names.sort_unstable();
    names
}

/// The lines of `src` that mention `name`, ascending, counted from 1.
pub fn lines(src: &[u8], name: &str) -> Vec<u32> {
    let mut found = Vec::new();
    lex::identifiers(src, |line, text| {
        if text == name.as_bytes() && found.last() != Some(&line) {
            found.push(line);
        }
    });
    found
}

/// One file that mentions a name.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FileUse {
    /// Position of the file in the path list, counted from 0.
    pub file: u32,
    /// Number of lines of the file that mention the name. Never zero.
    pub lines: u32,
}

/// The texts to publish for one commit.
#[derive(Debug, PartialEq, Eq)]
pub struct Index {
    /// Each shard with the key its row of the table carries, in name
    /// order: the empty key for the first shard, and for the others the
    /// shortest start of the shard's first name that sorts after the name
    /// before ([`defs::table_key`]). A shard starts where the definition index
    /// starts a bucket ([`defs::starts_bucket`]), at about one name in
    /// 1024.
    pub shards: Vec<(String, String)>,
    /// The paths of the indexed files, [`PATHS_PER_CHUNK`] per text.
    pub paths: Vec<String>,
    pub files: u32,
    pub names: u64,
    /// Pairs of a name and a file that mentions it.
    pub pairs: u64,
    /// Lines that mention a name, summed over all names.
    pub lines: u64,
}

/// Collects the uses of one commit, file by file.
#[derive(Default)]
pub struct Builder {
    ids: HashMap<Box<str>, u32>,
    uses: Vec<Vec<FileUse>>,
    paths: Vec<String>,
}

impl Builder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a file with the result of [`count`] for its bytes. Files must
    /// come in ascending order of their paths as bytes; `false` rejects a
    /// file that does not, or a path with a line break.
    pub fn add(&mut self, path: &str, names: &[(&str, u32)]) -> bool {
        let ordered = self.paths.last().is_none_or(|last| last.as_str() < path);
        // The count of the files is a u32 too, so the last index stays free.
        let Some(file) = u32::try_from(self.paths.len())
            .ok()
            .filter(|&n| n < u32::MAX)
        else {
            return false;
        };
        if !ordered || path.is_empty() || path.contains(['\n', '\r']) {
            return false;
        }
        self.paths.push(path.into());
        for &(name, lines) in names {
            let id = match self.ids.get(name) {
                Some(&id) => id as usize,
                None => {
                    self.ids.insert(name.into(), self.uses.len() as u32);
                    self.uses.push(Vec::new());
                    self.uses.len() - 1
                }
            };
            self.uses[id].push(FileUse { file, lines });
        }
        true
    }

    pub fn finish(self) -> Index {
        let mut names: Vec<(Box<str>, u32)> = self.ids.into_iter().collect();
        names.sort_unstable();
        let mut index = Index {
            shards: Vec::new(),
            paths: Vec::new(),
            files: self.paths.len() as u32,
            names: names.len() as u64,
            pairs: 0,
            lines: 0,
        };
        let mut shard = String::new();
        let mut first = String::new();
        for (n, (name, id)) in names.iter().enumerate() {
            if !shard.is_empty() && defs::starts_bucket(name) {
                index
                    .shards
                    .push((std::mem::take(&mut first), std::mem::take(&mut shard)));
                first = defs::table_key(&names[n - 1].0, name).to_string();
            }
            shard.push_str(name);
            let mut before = 0;
            for (i, u) in self.uses[*id as usize].iter().enumerate() {
                // Writing to a `String` cannot fail.
                let _ = write!(
                    shard,
                    "{}{}",
                    if i == 0 { '\t' } else { ' ' },
                    u.file - before
                );
                if u.lines != 1 {
                    let _ = write!(shard, "*{}", u.lines);
                }
                before = u.file;
                index.pairs += 1;
                index.lines += u64::from(u.lines);
            }
            shard.push('\n');
        }
        if !shard.is_empty() {
            index.shards.push((first, shard));
        }
        for chunk in self.paths.chunks(PATHS_PER_CHUNK as usize) {
            index
                .paths
                .push(chunk.iter().flat_map(|path| [path, "\n"]).collect());
        }
        index
    }
}

/// A decimal number without sign or leading zeros.
fn number(text: &str) -> Option<u32> {
    let canonical = text == "0" || (!text.starts_with('0') && !text.starts_with('+'));
    text.parse().ok().filter(|_| canonical)
}

/// Reads the files of one row: `<step>[*<lines>]` separated by spaces,
/// where a step is the distance from the file before (from 0 for the
/// first).
fn row_uses(text: &str, mut each: impl FnMut(FileUse)) -> Option<()> {
    let mut before: Option<u32> = None;
    for part in text.split(' ') {
        let (step, lines) = match part.split_once('*') {
            Some((step, lines)) => (number(step)?, number(lines).filter(|&n| n > 1)?),
            None => (number(part)?, 1),
        };
        let file = match before {
            None => step,
            Some(before) if step > 0 => before.checked_add(step)?,
            Some(_) => return None,
        };
        before = Some(file);
        each(FileUse { file, lines });
    }
    Some(())
}

/// The files that mention `name`, ascending, read from the text of the
/// shard that covers the name; empty when no file mentions it. `None`
/// when any row of the shard is malformed, names a file at or after
/// `files`, the names are not in ascending order, or the last row has no
/// end.
pub fn find(shard: &str, name: &str, files: u32) -> Option<Vec<FileUse>> {
    let mut found = Vec::new();
    let mut before = "";
    for row in shard.strip_suffix('\n')?.split('\n') {
        let (row_name, uses) = row.split_once('\t')?;
        if !valid_name(row_name) || before >= row_name {
            return None;
        }
        before = row_name;
        let mut last = 0;
        row_uses(uses, |u| {
            last = u.file;
            if row_name == name {
                found.push(u);
            }
        })?;
        if last >= files {
            return None;
        }
    }
    (!before.is_empty()).then_some(found)
}

/// The paths in one chunk of the path list. `None` unless the chunk holds
/// `expected` paths in ascending order.
pub fn path_chunk(text: &str, expected: u32) -> Option<Vec<&str>> {
    if text.is_empty() {
        return (expected == 0).then(Vec::new);
    }
    let paths: Vec<&str> = text.strip_suffix('\n')?.split('\n').collect();
    let ordered = paths.windows(2).all(|pair| pair[0] < pair[1]);
    let plain = |p: &&str| !p.is_empty() && !p.contains('\r');
    (paths.len() == expected as usize && ordered && paths.iter().all(plain)).then_some(paths)
}

/// Number of paths in chunk `chunk` of a list of `files` paths; zero when
/// the list has no such chunk.
pub fn chunk_len(files: u32, chunk: u32) -> u32 {
    let start = u64::from(chunk) * u64::from(PATHS_PER_CHUNK);
    u64::from(files)
        .saturating_sub(start)
        .min(u64::from(PATHS_PER_CHUNK)) as u32
}

/// How the index of a commit differs from the full index of another
/// commit, its base. The files that changed between the two, or exist only
/// in the newer, are the delta files: they have an index of their own, with
/// shards and a path list in the same format, numbered from 0 in path
/// order. The base answers for every other file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Delta {
    /// Number of files in the base index.
    pub base_files: u32,
    /// For each delta file, the number of base paths that sort before its
    /// path: a changed file has the number of its base file, an added file
    /// the number of the base file it goes before. Never decreasing.
    pub ranks: Vec<u32>,
    /// The base files that changed or are gone, ascending. What the base
    /// says about them does not hold.
    pub gone: Vec<u32>,
}

fn steps(numbers: &[u32]) -> String {
    let mut out = String::new();
    let mut before = 0;
    for (i, n) in numbers.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        out.push_str(&(n - before).to_string());
        before = *n;
    }
    out.push('\n');
    out
}

fn unsteps(row: &str, expected: u32) -> Option<Vec<u32>> {
    let mut numbers = Vec::new();
    let mut before = 0u32;
    for step in row.split(' ').filter(|_| !row.is_empty()) {
        before = before.checked_add(number(step)?)?;
        numbers.push(before);
    }
    (numbers.len() == expected as usize).then_some(numbers)
}

impl Delta {
    /// The text to publish: `<base files> <delta files> <gone files>`, then
    /// the ranks and the gone files, each on one line as steps from the
    /// number before (from 0 for the first).
    pub fn format(&self) -> String {
        format!(
            "{} {} {}\n{}{}",
            self.base_files,
            self.ranks.len(),
            self.gone.len(),
            steps(&self.ranks),
            steps(&self.gone)
        )
    }

    /// Reads what [`Delta::format`] wrote. `None` unless it is well formed,
    /// the ranks are at most `base_files` and the gone files are distinct
    /// files of the base.
    pub fn parse(text: &str) -> Option<Self> {
        let mut rows = text.strip_suffix('\n')?.split('\n');
        let mut head = rows.next()?.split(' ').map(number);
        let (base_files, files, gone) = (head.next()??, head.next()??, head.next()??);
        let ranks = unsteps(rows.next()?, files)?;
        let gone = unsteps(rows.next()?, gone)?;
        let valid = head.next().is_none()
            && rows.next().is_none()
            && base_files.checked_add(files).is_some()
            && ranks.last().is_none_or(|&rank| rank <= base_files)
            && gone.last().is_none_or(|&file| file < base_files)
            && gone.windows(2).all(|pair| pair[0] < pair[1]);
        valid.then_some(Self {
            base_files,
            ranks,
            gone,
        })
    }

    /// Number of files the index covers.
    pub fn files(&self) -> u32 {
        // Checked by `parse`: gone files are distinct and below base_files.
        (self.base_files - self.gone.len() as u32).saturating_add(self.ranks.len() as u32)
    }

    /// The files that mention a name, in path order, from what the base
    /// and the delta index say. A delta file `n` is numbered `base_files +
    /// n` in the result. `None` when `delta` names a file the delta does
    /// not have or the numbers do not fit.
    pub fn merge(&self, base: &[FileUse], delta: &[FileUse]) -> Option<Vec<FileUse>> {
        let mut out = Vec::with_capacity(base.len() + delta.len());
        let mut base = base
            .iter()
            .filter(|u| self.gone.binary_search(&u.file).is_err())
            .peekable();
        for u in delta {
            let rank = *self.ranks.get(u.file as usize)?;
            while let Some(b) = base.next_if(|b| b.file < rank) {
                out.push(*b);
            }
            out.push(FileUse {
                file: self.base_files.checked_add(u.file)?,
                lines: u.lines,
            });
        }
        out.extend(base);
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &[u8] = b"#ifdef CONFIG_X\nint foo(int bar) /* baz */\n{\n\treturn bar + bar;\n}\n#endif\nchar *s = \"foo\";\nfoo(foo);\n";

    #[test]
    fn counts_lines_per_name_outside_comments_and_literals() {
        assert_eq!(
            count(A),
            [("CONFIG_X", 1), ("bar", 2), ("foo", 2), ("s", 1)]
        );
        assert_eq!(lines(A, "foo"), [2, 8]);
        assert_eq!(lines(A, "bar"), [2, 4]);
        assert_eq!(lines(A, "baz"), []);
        assert_eq!(lines(A, "CONFIG_X"), [1]);
    }

    #[test]
    fn names_are_identifiers_but_not_keywords() {
        assert!(KEYWORDS.is_sorted());
        for name in ["a", "_x9", "$y", "ifdef", &"n".repeat(255)] {
            assert!(valid_name(name), "{name}");
        }
        for name in [
            "",
            "9a",
            "a-b",
            "a b",
            "if",
            "struct",
            "é",
            &"n".repeat(256),
        ] {
            assert!(!valid_name(name), "{name}");
        }
    }

    fn sample() -> Index {
        let mut b = Builder::new();
        assert!(b.add("a.c", &count(A)));
        assert!(b.add("b/c.h", &count(b"foo\nfoo\nfoo zed\n")));
        assert!(!b.add("b/c.h", &[]));
        assert!(!b.add("b/a.h", &[]));
        assert!(!b.add("c\n", &[]));
        assert!(b.add("d.S", &count(b"zed:\n")));
        b.finish()
    }

    #[test]
    fn builds_rows_that_find_reads_back() {
        let index = sample();
        assert_eq!(
            (index.files, index.names, index.pairs, index.lines),
            (3, 5, 7, 11)
        );
        assert_eq!(index.paths, ["a.c\nb/c.h\nd.S\n"]);
        assert_eq!(index.shards.len(), 1);
        let (first, shard) = &index.shards[0];
        assert_eq!(first, "");
        assert_eq!(
            shard,
            "CONFIG_X\t0\nbar\t0*2\nfoo\t0*2 1*3\ns\t0\nzed\t1 1\n"
        );
        let u = |file, lines| FileUse { file, lines };
        assert_eq!(find(shard, "foo", 3), Some(vec![u(0, 2), u(1, 3)]));
        assert_eq!(find(shard, "zed", 3), Some(vec![u(1, 1), u(2, 1)]));
        assert_eq!(find(shard, "fo", 3), Some(vec![]));
        assert_eq!(find(shard, "zed", 2), None);
        assert_eq!(
            path_chunk(&index.paths[0], 3),
            Some(vec!["a.c", "b/c.h", "d.S"])
        );
        assert_eq!(path_chunk(&index.paths[0], 2), None);
        assert_eq!(path_chunk("b\na\n", 2), None);
        assert_eq!(path_chunk("a\nb", 2), None);
    }

    #[test]
    fn a_delta_replaces_changed_files_and_keeps_path_order() {
        // Base files 0..=5; 1 changed, 3 removed, one file added before 0,
        // one between 4 and 5, one after 5.
        let delta = Delta {
            base_files: 6,
            ranks: vec![0, 1, 5, 6],
            gone: vec![1, 3],
        };
        let text = delta.format();
        assert_eq!(text, "6 4 2\n0 1 4 1\n1 2\n");
        assert_eq!(Delta::parse(&text), Some(delta.clone()));
        assert_eq!(delta.files(), 8);
        let u = |file, lines| FileUse { file, lines };
        let base = [u(0, 1), u(1, 2), u(3, 3), u(4, 4), u(5, 5)];
        assert_eq!(
            delta.merge(&base, &[u(0, 9), u(1, 8), u(2, 7), u(3, 6)]),
            Some(vec![
                u(6, 9),
                u(0, 1),
                u(7, 8),
                u(4, 4),
                u(8, 7),
                u(5, 5),
                u(9, 6)
            ])
        );
        assert_eq!(
            delta.merge(&base, &[]),
            Some(vec![u(0, 1), u(4, 4), u(5, 5)])
        );
        assert_eq!(delta.merge(&[], &[u(2, 1)]), Some(vec![u(8, 1)]));
        assert_eq!(delta.merge(&base, &[u(4, 1)]), None);

        let empty = Delta {
            base_files: 3,
            ranks: vec![],
            gone: vec![],
        };
        assert_eq!(empty.format(), "3 0 0\n\n\n");
        assert_eq!(Delta::parse("3 0 0\n\n\n"), Some(empty));
        for bad in [
            "",
            "6 4 2\n0 1 4 1\n1 2",
            "6 4 2\n0 1 4 1\n1 0\n",
            "6 4 2\n0 1 4 2\n1 2\n",
            "6 4 2\n0 1 4 1\n1 5\n",
            "6 3 2\n0 1 4 1\n1 2\n",
            "6 4 2\n0 1 4 1\n1 2\n\n",
            "6 4 2 0\n0 1 4 1\n1 2\n",
            "06 4 2\n0 1 4 1\n1 2\n",
            "6 4 2\n0 1  4 1\n1 2\n",
        ] {
            assert_eq!(Delta::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn rejects_malformed_shards() {
        for bad in [
            "",
            "a\n",
            "a\t\n",
            "a\t1 0\n",
            "a\t01\n",
            "a\t1*1\n",
            "a\t1*0\n",
            "a\t+1\n",
            "a\t1  2\n",
            "a\t1 \n",
            "b\t1\na\t1\n",
            "a\t1\na\t2\n",
            "if\t1\n",
            "a\t4294967295 1\n",
            "a b\t1\n",
        ] {
            assert_eq!(find(bad, "a", u32::MAX), None, "{bad:?}");
        }
    }

    #[test]
    fn cuts_shards_by_size_and_paths_by_count() {
        let mut b = Builder::new();
        let names: Vec<String> = (0..20_000).map(|i| format!("name_{i:05}")).collect();
        let counted: Vec<(&str, u32)> = names.iter().map(|n| (n.as_str(), 1)).collect();
        for i in 0..1025 {
            assert!(b.add(&format!("f{i:04}.c"), if i == 7 { &counted } else { &[] }));
        }
        let index = b.finish();
        assert_eq!(index.paths.len(), 2);
        assert_eq!(
            (chunk_len(1025, 0), chunk_len(1025, 1), chunk_len(1025, 2)),
            (1024, 1, 0)
        );
        assert_eq!(path_chunk(&index.paths[1], 1), Some(vec!["f1024.c"]));
        assert!(index.shards.len() > 3);
        assert_eq!(index.shards[0].0, "");
        let mut rows = 0;
        let mut before = "";
        for (i, (key, text)) in index.shards.iter().enumerate() {
            // The key is a start of the first name and sorts after the
            // name before, so both names find their own shard by it.
            let first = text.split_once('\t').unwrap().0;
            assert!(i == 0 || defs::starts_bucket(first));
            assert!(i == 0 || (first.starts_with(key.as_str()) && before < key.as_str()));
            let last = text.lines().last().unwrap().split_once('\t').unwrap().0;
            before = last;
            assert_eq!(
                find(text, last, 1025).unwrap(),
                [FileUse { file: 7, lines: 1 }]
            );
            rows += text.lines().count();
        }
        assert_eq!(rows, 20_000);
    }
}
