//! The text formats of the line index: shards and the root.
//!
//! A shard is lines of text:
//!
//! ```text
//! C <commit>                 a commit; F lines name it by its position, counted from 0
//! F <lines> <runs> <path>    one file and who last changed each of its lines
//! ```
//!
//! `<runs>` covers the file from line 1 to line `<lines>` as a
//! comma-separated list. `<n>` is one line last changed by commit `<n>`, and
//! `<n>*<count>` is `<count>` such lines in a row. A run that starts with
//! `-` is older than the base of the index: `-<line>` says that the run is
//! the lines from `<line>` on of the same path in the base commit, and a
//! bare `-` says that where it was is not known. Neighbouring runs that
//! could be written as one are not allowed.

use std::collections::HashSet;
use std::fmt::Write;

use kex_history::index::{Span, full_id};

/// Who last changed a run of lines. `C` names the commit: a position in
/// [`Shard::commits`], or the commit ID itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum By<C> {
    Commit(C),
    /// A commit the base of the index can reach. With a line, the run
    /// starts at that line of the same path in the base commit.
    Older(Option<usize>),
}

impl<C: PartialEq> By<C> {
    /// Whether a run of `len` lines by `self` and the run `next` right
    /// after it are one run.
    pub fn joins(&self, len: usize, next: &By<C>) -> bool {
        match (self, next) {
            (By::Commit(a), By::Commit(b)) => a == b,
            (By::Older(None), By::Older(None)) => true,
            (By::Older(Some(a)), By::Older(Some(b))) => a.checked_add(len) == Some(*b),
            _ => false,
        }
    }
}

/// Consecutive lines with the same origin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    /// How many lines; never zero.
    pub len: usize,
    pub by: By<usize>,
}

/// One file and the commit that last changed each of its lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    pub path: String,
    /// From line 1 on, without gaps.
    pub runs: Vec<Run>,
}

impl File {
    /// How many lines the file has.
    pub fn lines(&self) -> usize {
        self.runs.iter().map(|r| r.len).sum()
    }
}

/// One parsed shard.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Shard {
    /// 40-digit commit IDs, each once.
    pub commits: Vec<String>,
    /// Sorted by path bytes.
    pub files: Vec<File>,
}

/// The lines of a range that one commit changed last.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change<'a> {
    pub commit: &'a str,
    /// Inclusive line ranges in ascending order, lines counted from 1.
    pub ranges: Vec<(usize, usize)>,
}

/// Lines of a range that are older than the base of the index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Older {
    /// Inclusive, lines counted from 1.
    pub first: usize,
    pub last: usize,
    /// The line of the same path in the base commit that `first` is, when
    /// the index knows it. The lines after it follow one by one.
    pub base_line: Option<usize>,
}

/// Who last changed the lines of a range.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found<'a> {
    /// In the order in which each commit's first line appears.
    pub changes: Vec<Change<'a>>,
    /// In line order.
    pub older: Vec<Older>,
}

fn one_line(s: &str) -> bool {
    !s.is_empty() && !s.contains(['\n', '\r'])
}

/// A number as the writers print it: digits only, and no zero before them.
pub(crate) fn number(s: &str) -> Option<usize> {
    let plain = s.bytes().all(|b| b.is_ascii_digit()) && (s == "0" || !s.starts_with('0'));
    s.parse().ok().filter(|_| plain)
}

fn valid_runs(runs: &[Run], commits: usize) -> bool {
    !runs.is_empty()
        && runs.iter().all(|r| {
            r.len > 0
                && match r.by {
                    By::Commit(n) => n < commits,
                    By::Older(line) => line.is_none_or(|l| l > 0 && l.checked_add(r.len).is_some()),
                }
        })
        && runs.windows(2).all(|w| !w[0].by.joins(w[0].len, &w[1].by))
        && runs
            .iter()
            .try_fold(0usize, |sum, r| sum.checked_add(r.len))
            .is_some()
}

impl Shard {
    /// Writes the shard. Returns `None` when it would not read back as the
    /// same value.
    pub fn write(&self) -> Option<String> {
        let mut out = String::new();
        let mut seen = HashSet::with_capacity(self.commits.len());
        for id in &self.commits {
            if !full_id(id) || !seen.insert(id.as_str()) {
                return None;
            }
            let _ = writeln!(out, "C {id}");
        }
        self.write_files(&mut out)?;
        Some(out)
    }

    fn write_files(&self, out: &mut String) -> Option<()> {
        if !self.files.windows(2).all(|w| w[0].path < w[1].path) {
            return None;
        }
        for f in &self.files {
            if !one_line(&f.path) || !valid_runs(&f.runs, self.commits.len()) {
                return None;
            }
            let _ = write!(out, "F {} ", f.lines());
            for (n, r) in f.runs.iter().enumerate() {
                if n > 0 {
                    out.push(',');
                }
                match r.by {
                    By::Commit(n) => write!(out, "{n}"),
                    By::Older(None) => write!(out, "-"),
                    By::Older(Some(line)) => write!(out, "-{line}"),
                }
                .ok()?;
                if r.len > 1 {
                    let _ = write!(out, "*{}", r.len);
                }
            }
            let _ = writeln!(out, " {}", f.path);
        }
        Some(())
    }

    /// Reads a shard. Returns `None` unless every line is well formed.
    pub fn parse(text: &str) -> Option<Shard> {
        let mut shard = Shard::default();
        let mut seen = HashSet::new();
        for line in text.lines() {
            let (tag, rest) = line.split_once(' ')?;
            match tag {
                "C" => {
                    if !full_id(rest) || !shard.files.is_empty() || !seen.insert(rest) {
                        return None;
                    }
                    shard.commits.push(rest.into());
                }
                "F" => {
                    let mut parts = rest.splitn(3, ' ');
                    let (lines, list, path) = (parts.next()?, parts.next()?, parts.next()?);
                    let lines: usize = number(lines)?;
                    let mut runs = Vec::new();
                    for word in list.split(',') {
                        let (commit, len) = match word.split_once('*') {
                            Some((commit, len)) => (commit, number(len).filter(|&n| n > 1)?),
                            None => (word, 1),
                        };
                        let by = match commit.strip_prefix('-') {
                            Some("") => By::Older(None),
                            Some(line) => By::Older(Some(number(line)?)),
                            None => By::Commit(number(commit)?),
                        };
                        runs.push(Run { len, by });
                    }
                    let file = File {
                        path: path.into(),
                        runs,
                    };
                    let ok = one_line(path)
                        && valid_runs(&file.runs, shard.commits.len())
                        && file.lines() == lines
                        && shard.files.last().is_none_or(|f| f.path.as_str() < path);
                    if !ok {
                        return None;
                    }
                    shard.files.push(file);
                }
                _ => return None,
            }
        }
        Some(shard)
    }

    /// The runs of `file`, a file of this shard, with commit IDs.
    pub fn blamed(&self, file: &File) -> Blamed {
        let runs = (file.runs.iter())
            .map(|r| {
                let by = match r.by {
                    By::Commit(n) => By::Commit(self.commits[n].clone()),
                    By::Older(line) => By::Older(line),
                };
                (r.len, by)
            })
            .collect();
        Blamed {
            path: file.path.clone(),
            runs,
        }
    }

    /// The runs of exactly `path`, when this shard holds it.
    pub fn file(&self, path: &str) -> Option<&File> {
        let at = self
            .files
            .binary_search_by(|f| f.path.as_str().cmp(path))
            .ok()?;
        Some(&self.files[at])
    }

    /// Who last changed lines `first` to `last` of `file`, which must be a
    /// file of this shard. `None` unless
    /// `1 <= first <= last <= file.lines()`.
    pub fn changed_by(&self, file: &File, first: usize, last: usize) -> Option<Found<'_>> {
        if first == 0 || first > last || last > file.lines() {
            return None;
        }
        let mut keys: Vec<usize> = Vec::new();
        let mut found = Found::default();
        let mut start = 1;
        for r in &file.runs {
            if start > last {
                break;
            }
            // The runs are valid: their lengths add up without overflow.
            let end = start + (r.len - 1);
            if end >= first && start <= last {
                let range = (start.max(first), end.min(last));
                match r.by {
                    By::Older(line) => found.older.push(Older {
                        first: range.0,
                        last: range.1,
                        base_line: line.map(|l| l + (range.0 - start)),
                    }),
                    By::Commit(n) => match keys.iter().position(|k| *k == n) {
                        Some(at) => found.changes[at].ranges.push(range),
                        None => {
                            keys.push(n);
                            found.changes.push(Change {
                                commit: self.commits.get(n)?,
                                ranges: vec![range],
                            });
                        }
                    },
                }
            }
            start = end.saturating_add(1);
        }
        Some(found)
    }
}

/// Version of the formats in this module.
pub const FORMAT: u32 = 1;
/// Largest shard a reader accepts after decompression, in bytes.
pub const MAX_SHARD: usize = 64 * 1024 * 1024;

/// The root of the index: what it covers and where each shard is.
///
/// ```text
/// kex-lines 1
/// commit <id>          the release the index was built for
/// base <id>|-          lines last changed by a commit reachable from base
///                      are marked as older; - means every line has its commit
/// files <count>
/// lines <count>
/// S <packed> <size> <first path>   one per shard, in path order
/// ```
///
/// Shards lie in the pack in the order of these lines, each right after the
/// one before.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Root {
    pub commit: String,
    pub base: Option<String>,
    pub files: usize,
    pub lines: usize,
    /// (first path, where), sorted by path bytes.
    pub shards: Vec<(String, Span)>,
}

impl Root {
    /// Length of the pack in bytes.
    pub fn pack_len(&self) -> usize {
        self.shards.iter().map(|(_, s)| s.packed).sum()
    }

    /// Writes the root. The offsets in the spans are ignored; a reader
    /// recomputes them from the lengths.
    pub fn write(&self) -> Option<String> {
        let ok = full_id(&self.commit)
            && self.base.as_deref().is_none_or(full_id)
            && self
                .shards
                .iter()
                .all(|(p, s)| one_line(p) && s.packed > 0 && s.size > 0 && s.size <= MAX_SHARD)
            && self.shards.windows(2).all(|w| w[0].0 < w[1].0)
            && (self.shards.iter())
                .try_fold(0usize, |sum, (_, s)| sum.checked_add(s.packed))
                .is_some();
        if !ok {
            return None;
        }
        let mut out = format!(
            "kex-lines {FORMAT}\ncommit {}\nbase {}\nfiles {}\nlines {}\n",
            self.commit,
            self.base.as_deref().unwrap_or("-"),
            self.files,
            self.lines
        );
        for (path, s) in &self.shards {
            let _ = writeln!(out, "S {} {} {path}", s.packed, s.size);
        }
        Some(out)
    }

    /// Reads a root. Returns `None` unless every line is well formed and no
    /// offset overflows.
    pub fn parse(text: &str) -> Option<Root> {
        let mut lines = text.lines();
        let mut field = |name: &str| lines.next()?.strip_prefix(name)?.strip_prefix(' ');
        if field("kex-lines")? != FORMAT.to_string() {
            return None;
        }
        let commit = field("commit")?;
        let base = field("base")?;
        let mut root = Root {
            commit: commit.into(),
            base: (base != "-").then(|| base.into()),
            files: number(field("files")?)?,
            lines: number(field("lines")?)?,
            shards: Vec::new(),
        };
        if !full_id(commit) || !root.base.as_deref().is_none_or(full_id) {
            return None;
        }
        let mut offset = 0usize;
        for line in lines {
            let mut parts = line.strip_prefix("S ")?.splitn(3, ' ');
            let packed: usize = number(parts.next()?)?;
            let size: usize = number(parts.next()?)?;
            let path = parts.next()?;
            let sorted = root.shards.last().is_none_or(|(p, _)| p.as_str() < path);
            if packed == 0 || size == 0 || size > MAX_SHARD || !one_line(path) || !sorted {
                return None;
            }
            let span = Span {
                offset,
                packed,
                size,
            };
            offset = offset.checked_add(packed)?;
            root.shards.push((path.into(), span));
        }
        Some(root)
    }

    /// The shard that holds `path`, if any shard can.
    pub fn shard(&self, path: &str) -> Option<Span> {
        let after = self
            .shards
            .partition_point(|(first, _)| first.as_str() <= path);
        Some(self.shards.get(after.checked_sub(1)?)?.1)
    }
}

/// A file as the builder hands it over: run lengths with full commit IDs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Blamed {
    pub path: String,
    /// (lines, who changed them last), from line 1 on.
    pub runs: Vec<(usize, By<String>)>,
}

/// The shard texts of one index, uncompressed.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Built {
    pub files: usize,
    pub lines: usize,
    /// (first path, shard text), sorted by path bytes.
    pub shards: Vec<(String, String)>,
}

impl Built {
    /// The root for these shards. `packed` holds the compressed length of
    /// each shard text.
    pub fn root(&self, commit: &str, base: Option<&str>, packed: &[usize]) -> Option<Root> {
        if packed.len() != self.shards.len() {
            return None;
        }
        let mut offset = 0usize;
        let mut spans = Vec::with_capacity(packed.len());
        for ((first, text), &packed) in self.shards.iter().zip(packed) {
            let size = text.len();
            spans.push((
                first.clone(),
                Span {
                    offset,
                    packed,
                    size,
                },
            ));
            offset = offset.checked_add(packed)?;
        }
        Some(Root {
            commit: commit.into(),
            base: base.map(String::from),
            files: self.files,
            lines: self.lines,
            shards: spans,
        })
    }
}

/// Cuts `files` into shards of about `shard_bytes` bytes of text. A file is
/// never split, and files without lines are left out. Returns `None` when
/// two files have the same path or a file cannot be written.
pub fn build(mut files: Vec<Blamed>, shard_bytes: usize) -> Option<Built> {
    use std::collections::HashMap;
    files.retain(|f| !f.runs.is_empty());
    files.sort_by(|a, b| a.path.cmp(&b.path));
    if files.windows(2).any(|w| w[0].path == w[1].path) {
        return None;
    }
    let mut built = Built::default();
    let mut shard = Shard::default();
    let mut positions: HashMap<String, usize> = HashMap::new();
    let mut bytes = 0;
    let close = |shard: &mut Shard, positions: &mut HashMap<String, usize>| {
        positions.clear();
        let done = std::mem::take(shard);
        let first = done.files.first()?.path.clone();
        Some((first, done.write()?))
    };
    for f in files {
        if bytes >= shard_bytes && !shard.files.is_empty() {
            built.shards.push(close(&mut shard, &mut positions)?);
            bytes = 0;
        }
        let mut runs: Vec<Run> = Vec::with_capacity(f.runs.len());
        let mut lines = 0usize;
        for (len, by) in f.runs {
            if len == 0 {
                return None;
            }
            lines = lines.checked_add(len)?;
            let by = match by {
                By::Older(line) => By::Older(line),
                By::Commit(id) => {
                    let next = positions.len();
                    By::Commit(*positions.entry(id).or_insert_with_key(|id| {
                        shard.commits.push(id.clone());
                        bytes += 43;
                        next
                    }))
                }
            };
            match runs.last_mut() {
                Some(last) if last.by.joins(last.len, &by) => {
                    last.len = last.len.checked_add(len)?;
                }
                _ => runs.push(Run { len, by }),
            }
        }
        // Close to what the F line takes; the exact size does not matter.
        bytes += f.path.len() + 12 + 5 * runs.len();
        let file = File { path: f.path, runs };
        built.files += 1;
        built.lines = built.lines.checked_add(lines)?;
        shard.files.push(file);
    }
    if !shard.files.is_empty() {
        built.shards.push(close(&mut shard, &mut positions)?);
    }
    Some(built)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u8) -> String {
        format!("{n:02x}").repeat(20)
    }

    fn run(len: usize, commit: Option<usize>) -> Run {
        let by = commit.map_or(By::Older(None), By::Commit);
        Run { len, by }
    }

    fn older(len: usize, line: usize) -> Run {
        let by = By::Older(Some(line));
        Run { len, by }
    }

    fn sample() -> Shard {
        Shard {
            commits: vec![id(1), id(2), id(3)],
            files: vec![
                File {
                    path: "kernel/a b.c".into(),
                    runs: vec![
                        run(1, Some(2)),
                        run(3, None),
                        run(2, Some(0)),
                        run(1, Some(2)),
                    ],
                },
                File {
                    path: "kernel/c.c".into(),
                    runs: vec![run(38, Some(1)), older(1, 7), older(1, 9)],
                },
            ],
        }
    }

    #[test]
    fn shards_read_back_exactly() {
        let shard = sample();
        let text = shard.write().unwrap();
        assert_eq!(
            text,
            format!(
                "C {}\nC {}\nC {}\nF 7 2,-*3,0*2,2 kernel/a b.c\nF 40 1*38,-7,-9 kernel/c.c\n",
                id(1),
                id(2),
                id(3)
            )
        );
        assert_eq!(Shard::parse(&text), Some(shard.clone()));
        assert_eq!(Shard::parse(""), Some(Shard::default()));
        assert_eq!(shard.file("kernel/c.c").unwrap().lines(), 40);
        assert!(shard.file("kernel/c").is_none());
    }

    #[test]
    fn shards_that_would_not_read_back_are_not_written() {
        let broken: [fn(&mut Shard); 11] = [
            |s| s.commits[0] = "xyz".into(),
            |s| s.commits[1] = s.commits[0].clone(),
            |s| s.files[0].path = "a\nb".into(),
            |s| s.files[0].path = "zzz".into(),
            |s| s.files[0].runs.clear(),
            |s| s.files[0].runs[0].len = 0,
            |s| s.files[0].runs[0].by = By::Commit(3),
            |s| s.files[0].runs[2].by = By::Older(None),
            |s| s.files[1].runs[2] = older(1, 8),
            |s| s.files[1].runs[2] = older(1, 0),
            |s| s.files[1].runs[2] = older(2, usize::MAX),
        ];
        for (n, change) in broken.into_iter().enumerate() {
            let mut shard = sample();
            change(&mut shard);
            assert_eq!(shard.write(), None, "case {n}");
        }
    }

    #[test]
    fn malformed_shards_are_rejected() {
        let a = id(1);
        for bad in [
            "x".to_string(),
            "C".to_string(),
            format!("C {}", &a[..39]),
            format!("C {a} "),
            "F 1 0 path".to_string(),
            format!("C {a}\nF 1 1 path"),
            format!("C {a}\nF 2 0 path"),
            format!("C {a}\nF 1 0*1 path"),
            format!("C {a}\nF 0 0*0 path"),
            format!("C {a}\nF 2 0,0 path"),
            format!("C {a}\nF 2 -,- path"),
            format!("C {a}\nF 2 -4,-5 path"),
            format!("C {a}\nF 2 -0*2 path"),
            format!("C {a}\nF 2 -04*2 path"),
            format!("C {a}\nF 2 --4*2 path"),
            format!("C {a}\nF 2 -18446744073709551615*2 path"),
            format!("C {a}\nF 2 0*02 path"),
            format!("C {a}\nF 2 0*2"),
            format!("C {a}\nF 2 0*2 "),
            format!("C {a}\nF 2  path"),
            format!("C {a}\nF 1 0, path"),
            format!("C {a}\nF 1 0 b\nF 1 0 a"),
            format!("C {a}\nF 1 0 a\nF 1 0 a"),
            format!("C {a}\nF 1 0 a\nC {}", id(2)),
            format!("C {a}\nF 18446744073709551615 0*18446744073709551615,-*2 a"),
        ] {
            assert_eq!(Shard::parse(&bad), None, "{bad:?}");
        }
    }

    /// The changes of a result as (commit, ranges), to compare them.
    fn brief(found: &Found) -> Vec<(String, Vec<(usize, usize)>)> {
        (found.changes.iter())
            .map(|c| (c.commit.to_string(), c.ranges.clone()))
            .collect()
    }

    fn at(first: usize, last: usize, base_line: Option<usize>) -> Older {
        Older {
            first,
            last,
            base_line,
        }
    }

    #[test]
    fn a_range_lists_each_commit_once_with_its_lines() {
        let shard = sample();
        let file = &shard.files[0];
        let all = shard.changed_by(file, 1, 7).unwrap();
        assert_eq!(
            brief(&all),
            [(id(3), vec![(1, 1), (7, 7)]), (id(1), vec![(5, 6)])]
        );
        assert_eq!(all.older, [at(2, 4, None)]);
        let part = shard.changed_by(file, 3, 5).unwrap();
        assert_eq!(brief(&part), [(id(1), vec![(5, 5)])]);
        assert_eq!(part.older, [at(3, 4, None)]);
        let single = shard.changed_by(file, 6, 6).unwrap();
        assert_eq!(brief(&single), [(id(1), vec![(6, 6)])]);
        assert_eq!(single.older, []);
        for (first, last) in [(0, 1), (2, 1), (7, 8), (8, 8)] {
            assert_eq!(shard.changed_by(file, first, last), None);
        }
    }

    #[test]
    fn older_lines_say_where_they_are_in_the_base_commit() {
        let shard = Shard {
            commits: vec![id(1)],
            files: vec![File {
                path: "f".into(),
                runs: vec![older(10, 3), run(2, Some(0)), older(5, 20)],
            }],
        };
        let got = shard.changed_by(&shard.files[0], 4, 14).unwrap();
        assert_eq!(brief(&got), [(id(1), vec![(11, 12)])]);
        assert_eq!(got.older, [at(4, 10, Some(6)), at(13, 14, Some(20))]);
    }

    #[test]
    fn roots_read_back_with_running_offsets() {
        let span = |packed, size| Span {
            offset: 0,
            packed,
            size,
        };
        let root = Root {
            commit: id(1),
            base: Some(id(2)),
            files: 3,
            lines: 99,
            shards: vec![
                ("b".into(), span(10, 100)),
                ("kernel/a b".into(), span(20, 200)),
            ],
        };
        let text = root.write().unwrap();
        let got = Root::parse(&text).unwrap();
        assert_eq!(got.write().unwrap(), text);
        assert_eq!(got.pack_len(), 30);
        assert_eq!(got.shards[1].1.offset, 10);
        assert_eq!(got.base, Some(id(2)));
        assert_eq!(got.shard("a"), None);
        assert_eq!(got.shard("b").unwrap().offset, 0);
        assert_eq!(got.shard("kernel/a").unwrap().offset, 0);
        assert_eq!(got.shard("kernel/a b").unwrap().offset, 10);
        assert_eq!(got.shard("zzz").unwrap().offset, 10);

        let empty = Root {
            base: None,
            shards: Vec::new(),
            ..root.clone()
        };
        let text = empty.write().unwrap();
        assert_eq!(Root::parse(&text), Some(empty));

        let lines: Vec<&str> = root
            .write()
            .as_deref()
            .unwrap()
            .lines()
            .map(|_| "")
            .collect();
        assert_eq!(lines.len(), 7);
        for bad in [
            |r: &mut Root| r.commit = "1".into(),
            |r: &mut Root| r.base = Some("x".into()),
            |r: &mut Root| r.shards[0].1.packed = 0,
            |r: &mut Root| r.shards[1].0 = "a".into(),
            |r: &mut Root| r.shards[1].0 = "a\nb".into(),
        ] {
            let mut broken = root.clone();
            bad(&mut broken);
            assert_eq!(broken.write(), None);
        }
    }

    #[test]
    fn malformed_roots_are_rejected() {
        let good = format!(
            "kex-lines 1\ncommit {}\nbase -\nfiles 1\nlines 2\nS 3 4 a\n",
            id(1)
        );
        assert!(Root::parse(&good).is_some());
        for (from, to) in [
            ("kex-lines 1", "kex-lines 2"),
            ("kex-lines 1", "kex-history 1"),
            ("base -", "base 12"),
            ("files 1", "files x"),
            ("lines 2", "lines 02"),
            ("S 3 4 a", "S 0 4 a"),
            ("S 3 4 a", "S 3 0 a"),
            ("S 3 4 a", "S 3 4"),
            ("S 3 4 a", "P 3 4 a"),
            ("S 3 4 a", "S 3 4 b\nS 3 4 a"),
            ("S 3 4 a", "S 3 67108865 a"),
            ("S 3 4 a", "S 18446744073709551615 4 a\nS 1 4 b"),
            ("commit ", "commit  "),
        ] {
            assert_eq!(Root::parse(&good.replace(from, to)), None, "{to:?}");
        }
    }

    #[test]
    fn building_sorts_files_merges_runs_and_cuts_shards() {
        let blamed = |path: &str, runs: &[(usize, Option<u8>)]| Blamed {
            path: path.into(),
            runs: (runs.iter())
                .map(|&(len, c)| (len, c.map_or(By::Older(None), |n| By::Commit(id(n)))))
                .collect(),
        };
        let files = vec![
            blamed("b", &[(1, Some(1)), (2, Some(1)), (1, None), (4, Some(2))]),
            blamed("empty", &[]),
            blamed("a", &[(5, Some(2))]),
            blamed("c", &[(1, Some(1))]),
        ];
        let built = build(files.clone(), usize::MAX).unwrap();
        assert_eq!((built.files, built.lines), (3, 14));
        assert_eq!(built.shards.len(), 1);
        assert_eq!(built.shards[0].0, "a");
        assert_eq!(
            built.shards[0].1,
            format!(
                "C {}\nC {}\nF 5 0*5 a\nF 8 1*3,-,0*4 b\nF 1 1 c\n",
                id(2),
                id(1)
            )
        );

        let built = build(files.clone(), 1).unwrap();
        let firsts: Vec<&str> = built
            .shards
            .iter()
            .map(|(first, _)| first.as_str())
            .collect();
        assert_eq!(firsts, ["a", "b", "c"]);
        assert_eq!(built.shards[2].1, format!("C {}\nF 1 0 c\n", id(1)));
        // One file per shard, and running offsets in the root.
        let built = build(files.clone(), 0).unwrap();
        assert_eq!(built.shards.len(), 3);
        let root = built.root(&id(9), None, &[4, 5, 6]).unwrap();
        assert_eq!(root.shard("b").unwrap().offset, 4);
        assert_eq!(root.shard("c").unwrap().offset, 9);
        // A run without lines is no run, whatever stands before it.
        assert_eq!(
            build(vec![blamed("a", &[(2, Some(1)), (0, Some(1))])], 1),
            None
        );
        // A commit is listed once.
        let twice = format!("C {}\nC {}\nF 1 0 a\n", id(1), id(1));
        assert_eq!(Shard::parse(&twice), None);
        assert_eq!(number("07"), None);
        assert_eq!(number("+7"), None);
        assert_eq!(number("0"), Some(0));
        for (_, text) in &built.shards {
            assert!(Shard::parse(text).is_some());
        }
        let root = built.root(&id(9), None, &[7, 8, 9]).unwrap();
        assert_eq!(root.shards[2].1.size, built.shards[2].1.len());
        assert!(Root::parse(&root.write().unwrap()).is_some());
        assert_eq!(built.root(&id(9), None, &[7]), None);

        let mut twice = files;
        twice.push(blamed("a", &[(1, Some(1))]));
        assert_eq!(build(twice, usize::MAX), None);
        assert_eq!(build(vec![blamed("x", &[(0, Some(1))])], 1), None);
        assert_eq!(build(Vec::new(), 1), Some(Built::default()));

        // Older runs join only when their base lines follow each other.
        let older = |len, line| (len, By::Older(Some(line)));
        let file = Blamed {
            path: "o".into(),
            runs: vec![older(2, 5), older(3, 7), older(1, 11), (1, By::Older(None))],
        };
        let built = build(vec![file], 1).unwrap();
        assert_eq!(built.shards[0].1, "F 7 -5*5,-11,- o\n");
    }
}
