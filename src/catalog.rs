use crate::source::{Location, Text, tokens};
use std::collections::BTreeMap;
use std::fmt::Write;

pub const SHA: &str = "adc218676eef25575469234709c2d87185ca223a";
pub const PAGE: usize = 2048;

pub fn encode(path: &str) -> String {
    path.replace(' ', "%20")
        .replace(',', "%2C")
        .replace('+', "%2B")
}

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
    pub fn parse(index: Text) -> Option<Self> {
        let mut rows = index.lines();
        if rows.next()? != SHA {
            return None;
        }
        let mut catalog = Self::default();
        let mut expected = 0;
        for row in rows {
            let (path, record) = row.split_once('\t')?;
            if !path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/._-,+ ".contains(&b))
                || path.split('/').any(|c| matches!(c, "" | "." | ".."))
            {
                return None;
            }
            let mut fields = record.split(' ');
            let offset: usize = fields.next()?.parse().ok()?;
            let packed = fields.next()?.parse().ok()?;
            let size = fields.next()?.parse().ok()?;
            let lines = fields.next()?.parse().ok()?;
            let kind = fields.next()?;
            if offset != expected
                || packed == 0
                || size > 32 * 1024 * 1024
                || lines == 0
                || lines > size + 1
                || !matches!(kind, "text" | "hex" | "bytes" | "link" | "empty")
            {
                return None;
            }
            expected = offset.checked_add(packed)?;
            let entry = Entry {
                path,
                offset,
                packed,
                size,
                lines,
                kind,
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
        let decoded = path
            .replace("%20", " ")
            .replace("%2C", ",")
            .replace("%2B", "+");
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
    text: String,
    offsets: Vec<usize>,
    comments: Vec<bool>,
}
impl Document {
    pub fn read(entry: &Entry, bytes: Vec<u8>) -> Option<Self> {
        if bytes.len() != entry.size {
            return None;
        }
        let text = match entry.kind {
            "hex" => {
                let mut text = String::new();
                for (i, row) in bytes.chunks(16).enumerate() {
                    write!(text, "{:08x}  ", i * 16).unwrap();
                    for byte in row {
                        write!(text, "{byte:02x} ").unwrap();
                    }
                    text.push('\n');
                }
                text
            }
            "bytes" => bytes.into_iter().map(char::from).collect(),
            "empty" => String::from("Empty file"),
            _ => String::from_utf8(bytes).ok()?,
        };
        let mut offsets = vec![0];
        let mut comments = Vec::new();
        let mut comment = false;
        for line in text.split_inclusive('\n') {
            if (offsets.len() - 1).is_multiple_of(PAGE) {
                comments.push(comment);
            }
            if line.contains("/*") || line.contains("*/") {
                tokens(line, &mut comment, |_, _| {});
            }
            offsets.push(offsets.last()? + line.len());
        }
        if offsets.len() != entry.lines + 1 {
            return None;
        }
        Some(Self {
            path: entry.path,
            text,
            offsets,
            comments,
        })
    }
    pub fn len(&self) -> usize {
        self.offsets.len() - 1
    }
    pub fn line(&self, n: usize) -> &str {
        self.text[self.offsets[n - 1]..self.offsets[n]].trim_end_matches(['\r', '\n'])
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
