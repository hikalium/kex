use crate::catalog::Catalog;
use std::collections::BTreeMap;

pub type Text = &'static str;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Location {
    pub sha: Text,
    pub path: Text,
    pub start: usize,
    pub end: usize,
}
impl Location {
    pub fn url(self) -> String {
        kex_format::address::format(self.sha, self.path, self.start, self.end)
    }
}

pub struct Part {
    pub path: Text,
    pub start: usize,
    pub lines: Vec<Text>,
    pub in_comment: bool,
    pub names: Vec<(Text, usize)>,
}
impl Part {
    pub fn at(&self, sha: Text, start: usize, end: usize) -> Location {
        Location {
            sha,
            path: self.path,
            start,
            end,
        }
    }
    pub fn contains(&self, n: usize) -> bool {
        (self.start..self.start + self.lines.len()).contains(&n)
    }
}

pub struct Tree {
    pub catalog: Option<Catalog>,
    pub version: Text,
    pub sha: Text,
    pub parts: Vec<Part>,
    pub defs: BTreeMap<Text, Location>,
    pub refs: BTreeMap<Text, Vec<(Location, Text)>>,
}
impl Tree {
    pub fn parse(version: Text, sha: Text, raw: Text) -> Self {
        let mut parts = Vec::new();
        let mut defs = BTreeMap::new();
        for section in raw.split("@@ ").skip(1) {
            let (header, src) = section.split_once('\n').unwrap();
            let mut items = header.split_whitespace();
            let path = items.next().unwrap();
            let start = items.next().unwrap().parse().unwrap();
            let mut part = Part {
                path,
                start,
                lines: src.lines().collect(),
                in_comment: src.find("*/").is_some_and(|end| !src[..end].contains("/*")),
                names: Vec::new(),
            };
            for entry in items {
                let (name, n) = entry.split_once(':').unwrap();
                let n = n.parse().unwrap();
                assert!(defs.insert(name, part.at(sha, n, n)).is_none());
                part.names.push((name, n));
            }
            parts.push(part);
        }
        let mut refs: BTreeMap<Text, Vec<(Location, Text)>> = BTreeMap::new();
        for part in &parts {
            let mut comment = part.in_comment;
            for (i, line) in part.lines.iter().enumerate() {
                let n = part.start + i;
                let loc = part.at(sha, n, n);
                tokens(line, &mut comment, |word, kind| {
                    if kind == "id" && defs.get(word).is_some_and(|d| *d != loc) {
                        let list = refs.entry(word).or_default();
                        if list.last().is_none_or(|&(last, _)| last != loc) {
                            list.push((loc, line.trim()));
                        }
                    }
                });
            }
        }
        Self {
            catalog: None,
            version,
            sha,
            parts,
            defs,
            refs,
        }
    }
    pub fn definition(&self, name: &str) -> Option<Location> {
        self.defs.get(name).copied()
    }
    pub fn file(&self, path: Text) -> impl Iterator<Item = &Part> {
        self.parts.iter().filter(move |p| p.path == path)
    }
    /// Where a link to the file at `path` leads: its first line. An
    /// excerpt of the samples has no first line, and opens at the first name
    /// it defines.
    pub fn open(&self, path: Text) -> Location {
        let top = Location {
            sha: self.sha,
            path,
            start: 1,
            end: 1,
        };
        if self.catalog.is_some() {
            return top;
        }
        if path == "kernel/sched/core.c"
            && let Some(&start) = self.defs.get("schedule")
        {
            return start;
        }
        let Some(p) = self.file(path).next() else {
            return top;
        };
        let n = p.names.first().map_or(p.start, |s| s.1);
        p.at(self.sha, n, n)
    }
    pub fn nearest(&self, loc: Location) -> Option<Text> {
        let part = self.file(loc.path).find(|p| p.contains(loc.start))?;
        part.names
            .iter()
            .rev()
            .find(|s| s.1 <= loc.start)
            .map(|s| s.0)
    }
}

pub fn tokens<'a>(mut s: &'a str, comment: &mut bool, mut emit: impl FnMut(&'a str, Text)) {
    while !s.is_empty() {
        let c = s.as_bytes()[0];
        let (n, kind) = if *comment || s.starts_with("/*") {
            let offset = if *comment { 0 } else { 2 };
            let end = s[offset..].find("*/");
            *comment = end.is_none();
            (end.map_or(s.len(), |i| offset + i + 2), "comment")
        } else if s.starts_with("//") {
            (s.len(), "comment")
        } else if c == b'"' || c == b'\'' {
            let mut escaped = false;
            let end = s[1..].bytes().position(|b| {
                let done = !escaped && b == c;
                escaped = !escaped && b == b'\\';
                done
            });
            (end.map_or(s.len(), |i| i + 2), "string")
        } else if c.is_ascii_alphanumeric() || c == b'_' || c == b'#' {
            (
                1 + s[1..]
                    .bytes()
                    .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                    .count(),
                "id",
            )
        } else {
            (s.chars().next().unwrap().len_utf8(), "")
        };
        emit(&s[..n], kind);
        s = &s[n..];
    }
}
