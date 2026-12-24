//! Turning a file's bytes into the lines that readers show and link to.

use std::fmt::Write;

/// A file as displayed: its text and where each line starts.
#[derive(Debug, PartialEq, Eq)]
pub struct Text {
    text: String,
    /// `offsets[n - 1]..offsets[n]` is line `n`, including its line ending.
    offsets: Vec<usize>,
}

impl Text {
    /// Decodes `bytes` by `kind` (see [`crate::index::KINDS`]). Binary files
    /// become a hex dump of 16 bytes per line, files that are not UTF-8 are
    /// read as Latin-1, and an empty file gets one explanatory line.
    pub fn decode(kind: &str, bytes: Vec<u8>) -> Option<Self> {
        let text = match kind {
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
            "text" | "link" => String::from_utf8(bytes).ok()?,
            _ => return None,
        };
        let mut offsets = vec![0];
        for line in text.split_inclusive('\n') {
            offsets.push(offsets[offsets.len() - 1] + line.len());
        }
        Some(Self { text, offsets })
    }

    /// Number of lines.
    pub fn len(&self) -> usize {
        self.offsets.len() - 1
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Line `n`, counted from 1, without its line ending.
    ///
    /// # Panics
    /// Panics when `n` is zero or greater than [`Text::len`].
    pub fn line(&self, n: usize) -> &str {
        self.text[self.offsets[n - 1]..self.offsets[n]].trim_end_matches(['\r', '\n'])
    }

    /// Lines with their ending included, in order.
    pub fn raw_lines(&self) -> impl Iterator<Item = &str> {
        self.text.split_inclusive('\n')
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_text_on_line_feeds() {
        let t = Text::decode("text", b"a\r\nb\n\nlast".to_vec()).unwrap();
        assert_eq!(t.len(), 4);
        assert_eq!(
            (t.line(1), t.line(2), t.line(3), t.line(4)),
            ("a", "b", "", "last")
        );
        assert_eq!(t.raw_lines().collect::<String>(), "a\r\nb\n\nlast");
    }

    #[test]
    fn shows_binary_latin1_links_and_empty_files() {
        let hex = Text::decode("hex", (0..18).collect()).unwrap();
        assert_eq!(hex.len(), 2);
        assert_eq!(hex.line(2), "00000010  10 11 ");
        let latin = Text::decode("bytes", vec![b'a', 0xe9, b'\n']).unwrap();
        assert_eq!(latin.line(1), "a\u{e9}");
        assert_eq!(
            Text::decode("link", b"../target".to_vec()).unwrap().line(1),
            "../target"
        );
        assert_eq!(
            Text::decode("empty", Vec::new()).unwrap().line(1),
            "Empty file"
        );
        assert_eq!(Text::decode("text", vec![0xff]), None);
        assert_eq!(Text::decode("unknown", Vec::new()), None);
    }
}
