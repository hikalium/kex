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
                const DIGITS: &[u8; 16] = b"0123456789abcdef";
                let rows = bytes.len().div_ceil(16);
                let mut text = String::with_capacity(rows * 11 + bytes.len() * 3);
                for (i, row) in bytes.chunks(16).enumerate() {
                    write!(text, "{:08x}  ", i * 16).unwrap();
                    for &byte in row {
                        text.push(char::from(DIGITS[usize::from(byte >> 4)]));
                        text.push(char::from(DIGITS[usize::from(byte & 15)]));
                        text.push(' ');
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

/// How a file with these bytes is shown, and how many lines it has then.
/// `link` says the tree entry is a symbolic link. A file without bytes is
/// `empty` either way.
pub fn classify(bytes: &[u8], link: bool) -> (&'static str, u64) {
    if bytes.contains(&0) {
        return ("hex", bytes.len().div_ceil(16) as u64);
    }
    let kind = if bytes.is_empty() {
        "empty"
    } else if link {
        "link"
    } else if std::str::from_utf8(bytes).is_err() {
        "bytes"
    } else {
        "text"
    };
    let lines = bytes.split_inclusive(|&b| b == b'\n').count().max(1);
    (kind, lines as u64)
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
        let all = Text::decode("hex", (0..=255).collect()).unwrap();
        for (row, first) in (0..=255u8).step_by(16).enumerate() {
            let bytes: String = (first..=first + 15).map(|b| format!("{b:02x} ")).collect();
            assert_eq!(all.line(row + 1), format!("{first:08x}  {bytes}"));
        }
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

    #[test]
    fn classification_agrees_with_decoding() {
        let cases: [(&[u8], bool, &str); 7] = [
            (b"a\nb", false, "text"),
            (b"a\nb\n", false, "text"),
            (b"", false, "empty"),
            (b"", true, "empty"),
            (b"../x", true, "link"),
            (&[b'a', 0xe9, b'\n', b'b'], false, "bytes"),
            (&[0; 33], false, "hex"),
        ];
        for (bytes, link, kind) in cases {
            let (got, lines) = classify(bytes, link);
            assert_eq!(got, kind);
            let shown = Text::decode(kind, bytes.to_vec()).unwrap();
            assert_eq!(shown.len().max(1) as u64, lines, "{bytes:?}");
        }
    }
}
