use crate::source::{Location, Text, tokens};
pub use kex_format::address::encode;
use kex_format::{address, index};
use std::collections::BTreeMap;

pub const SHA: &str = "adc218676eef25575469234709c2d87185ca223a";
pub const PAGE: usize = 2048;

pub struct Entry {
    pub path: Text,
    pub offset: usize,
    pub packed: usize,
    pub size: usize,
    pub lines: usize,
    pub kind: Text,
    pub lower: String,
}

#[derive(Default)]
pub struct Catalog {
    pub files: BTreeMap<Text, Entry>,
    pub dirs: BTreeMap<Text, Vec<Text>>,
}

impl Catalog {
    pub fn parse(text: Text) -> Option<Self> {
        let parsed = index::parse(text).filter(|i| i.commit == SHA)?;
        let mut catalog = Self::default();
        for e in parsed.entries {
            let path = e.path;
            let entry = Entry {
                path,
                offset: e.offset,
                packed: e.packed,
                size: e.size,
                lines: e.lines,
                kind: e.kind,
                lower: path.to_ascii_lowercase(),
            };
            if catalog.files.insert(path, entry).is_some() {
                return None;
            }
            let mut parent = "";
            for (i, _) in path.match_indices('/') {
                let dir = &path[..=i];
                if !catalog.dirs.contains_key(dir) {
                    catalog.dirs.entry(parent).or_default().push(dir);
                    catalog.dirs.insert(dir, Vec::new());
                }
                parent = dir;
            }
            catalog.dirs.entry(parent).or_default().push(path);
        }
        for children in catalog.dirs.values_mut() {
            children.sort_by_key(|p| !p.ends_with('/'));
        }
        (catalog.files.len() == 86680).then_some(catalog)
    }
    pub fn resolve(&self, path: &str, start: usize, end: usize) -> Option<Location> {
        let decoded = address::decode(path);
        let entry = self.files.get(decoded.as_str())?;
        (start > 0 && end <= entry.lines).then_some(Location {
            sha: SHA,
            path: entry.path,
            start,
            end,
        })
    }
}

pub struct Document {
    pub path: Text,
    text: kex_format::text::Text,
    comments: Vec<bool>,
}
impl Document {
    pub fn read(entry: &Entry, bytes: Vec<u8>) -> Option<Self> {
        if bytes.len() != entry.size {
            return None;
        }
        let text = kex_format::text::Text::decode(entry.kind, bytes)?;
        if text.len() != entry.lines {
            return None;
        }
        let mut comments = Vec::new();
        let mut comment = false;
        for (i, line) in text.raw_lines().enumerate() {
            if i.is_multiple_of(PAGE) {
                comments.push(comment);
            }
            if line.contains("/*") || line.contains("*/") {
                tokens(line, &mut comment, |_, _| {});
            }
        }
        Some(Self {
            path: entry.path,
            text,
            comments,
        })
    }
    pub fn len(&self) -> usize {
        self.text.len()
    }
    pub fn line(&self, n: usize) -> &str {
        self.text.line(n)
    }
    pub fn in_comment(&self, start: usize) -> bool {
        let page = (start - 1) / PAGE;
        let mut comment = self.comments[page];
        for n in page * PAGE + 1..start {
            let line = self.line(n);
            if line.contains("/*") || line.contains("*/") {
                tokens(line, &mut comment, |_, _| {});
            }
        }
        comment
    }
}
