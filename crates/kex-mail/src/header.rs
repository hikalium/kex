//! The header fields of one mail (RFC 5322), read from its raw bytes.

use kex_history::lore;

/// Longest sender the index stores, in bytes.
pub const MAX_FROM: usize = 128;
/// Longest subject the index stores, in bytes.
pub const MAX_SUBJECT: usize = 256;

/// What the index keeps of one mail.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Headers {
    /// The Message-ID without angle brackets, when the mail has a usable one.
    pub id: Option<String>,
    /// The Message-ID of the mail this one answers.
    pub parent: Option<String>,
    /// The `From:` field, decoded, on one line.
    pub from: String,
    /// The `Subject:` field, decoded, on one line.
    pub subject: String,
}

/// The Message-IDs written as `<id>` in a field, in order.
fn ids(value: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = value;
    while let Some(open) = rest.find('<') {
        rest = &rest[open + 1..];
        let Some(close) = rest.find('>') else { break };
        let id = &rest[..close];
        match id.rfind('<') {
            // `<a <b@c>`: the inner pair is the ID.
            Some(inner) if lore::valid(&id[inner + 1..]) => out.push(&id[inner + 1..]),
            None if lore::valid(id) => out.push(id),
            _ => {}
        }
        rest = &rest[close + 1..];
    }
    out
}

fn base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut bits, mut count) = (0u32, 0u32);
    for b in text.trim_end_matches('=').bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = bits << 6 | u32::from(v);
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
            bits &= (1 << count) - 1;
        }
    }
    Some(out)
}

fn quoted(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'_' => out.push(b' '),
            b'=' => {
                // Two digits: a sign is no part of an escape.
                let hex = text.get(i + 1..i + 3).filter(|hex| !hex.starts_with('+'))?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 2;
            }
            b => out.push(b),
        }
        i += 1;
    }
    Some(out)
}

/// One RFC 2047 encoded word at the start of `s`: its text and its length
/// in `s`. Words in a charset other than UTF-8, ASCII and ISO-8859-1 are
/// not decoded.
fn word(s: &str) -> Option<(String, usize)> {
    let body = s.strip_prefix("=?")?;
    let mut parts = body.splitn(3, '?');
    let charset = parts.next()?;
    let encoding = parts.next()?;
    let rest = parts.next()?;
    let end = rest.find("?=")?;
    let text = &rest[..end];
    if text.contains(char::is_whitespace) {
        return None;
    }
    let bytes = match encoding {
        "B" | "b" => base64(text)?,
        "Q" | "q" => quoted(text)?,
        _ => return None,
    };
    // A charset may carry a language: `utf-8*en`.
    let charset = charset.split('*').next()?.to_ascii_lowercase();
    let decoded = match charset.as_str() {
        "utf-8" | "utf8" | "us-ascii" | "ascii" => String::from_utf8_lossy(&bytes).into_owned(),
        "iso-8859-1" | "latin1" => bytes.iter().map(|&b| b as char).collect(),
        _ => return None,
    };
    Some((decoded, 2 + charset_len(body) + end + 2))
}

/// Length of `<charset>?<encoding>?` at the start of an encoded word's body.
fn charset_len(body: &str) -> usize {
    let first = body.find('?').unwrap_or(0);
    let second = body[first + 1..].find('?').unwrap_or(0);
    first + 1 + second + 1
}

/// `value` with its RFC 2047 encoded words decoded. White space between two
/// encoded words is dropped, as the RFC requires.
pub fn decode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    let mut after_word = false;
    while !rest.is_empty() {
        let space = rest.len() - rest.trim_start().len();
        let (gap, tail) = rest.split_at(space);
        if let Some((text, len)) = word(tail) {
            if !after_word {
                out.push_str(gap);
            }
            out.push_str(&text);
            rest = &tail[len..];
            after_word = true;
            continue;
        }
        out.push_str(gap);
        let stop = tail
            .char_indices()
            .skip(1)
            .find(|&(i, c)| c.is_whitespace() || tail[i..].starts_with("=?"))
            .map_or(tail.len(), |(i, _)| i);
        out.push_str(&tail[..stop]);
        rest = &tail[stop..];
        after_word = false;
    }
    out
}

/// `text` on one line: control characters become spaces, runs of white
/// space become one space, and the result is cut to `max` bytes at a
/// character boundary.
pub fn clean(text: &str, max: usize) -> String {
    let mut out = String::with_capacity(text.len().min(max));
    for part in text
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|part| !part.is_empty())
    {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(part);
    }
    if out.len() > max {
        let mut end = max;
        while !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
        out.truncate(out.trim_end().len());
    }
    out
}

/// Reads the header of a raw mail. Only the first field of each name counts,
/// and everything after the first empty line is ignored.
pub fn parse(raw: &[u8]) -> Headers {
    const NAMES: [&str; 5] = ["message-id", "in-reply-to", "references", "from", "subject"];
    let mut values: [Option<Vec<u8>>; 5] = Default::default();
    let mut current: Option<usize> = None;
    for line in raw.split(|&b| b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            break;
        }
        if matches!(line[0], b' ' | b'\t') {
            if let Some(value) = current.and_then(|at| values[at].as_mut()) {
                value.extend_from_slice(line);
            }
            continue;
        }
        current = None;
        let Some(colon) = line.iter().position(|&b| b == b':') else {
            continue;
        };
        let name = line[..colon].trim_ascii_end();
        if let Some(at) = NAMES
            .iter()
            .position(|n| name.eq_ignore_ascii_case(n.as_bytes()))
            && values[at].is_none()
        {
            values[at] = Some(line[colon + 1..].to_vec());
            current = Some(at);
        }
    }
    let [id, reply, references, from, subject] =
        values.map(|v| v.map(|v| String::from_utf8_lossy(&v).into_owned()));
    let id = id.and_then(|value| {
        ids(&value)
            .first()
            .map(|id| id.to_string())
            .or_else(|| Some(value.trim().to_string()).filter(|id| lore::valid(id)))
    });
    let parent = reply
        .as_deref()
        .and_then(|value| ids(value).first().copied())
        .or_else(|| references.as_deref().and_then(|value| ids(value).pop()))
        .filter(|parent| Some(*parent) != id.as_deref())
        .map(str::to_string);
    Headers {
        id,
        parent,
        from: clean(&decode(&from.unwrap_or_default()), MAX_FROM),
        subject: clean(&decode(&subject.unwrap_or_default()), MAX_SUBJECT),
    }
}

/// The address in a `From:` value: the text in the last `<...>`, or the
/// whole value when there is none.
pub fn address(from: &str) -> &str {
    from.rfind('<')
        .and_then(|open| {
            let rest = &from[open + 1..];
            rest.find('>').map(|close| &rest[..close])
        })
        .unwrap_or(from)
        .trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_patch_mail() {
        let raw = b"Return-Path: <x@y>\r\n\
From: Sebastian Andrzej Siewior <bigeasy@linutronix.de>\r\n\
To: linux-kernel@vger.kernel.org\r\n\
Subject: [PATCH v2 3/4] sched: Extract\r\n\
\t__schedule_loop()\r\n\
Date: Fri, 8 Sep 2023 18:22:50 +0200\r\n\
Message-ID: <20230908162254.999499-4-bigeasy@linutronix.de>\r\n\
In-Reply-To: <20230908162254.999499-1-bigeasy@linutronix.de>\r\n\
References: <other@example.org>\r\n\
 <20230908162254.999499-1-bigeasy@linutronix.de>\r\n\
\r\n\
Subject: not a header\r\n";
        assert_eq!(
            parse(raw),
            Headers {
                id: Some("20230908162254.999499-4-bigeasy@linutronix.de".into()),
                parent: Some("20230908162254.999499-1-bigeasy@linutronix.de".into()),
                from: "Sebastian Andrzej Siewior <bigeasy@linutronix.de>".into(),
                subject: "[PATCH v2 3/4] sched: Extract __schedule_loop()".into(),
            }
        );
    }

    #[test]
    fn falls_back_to_the_last_reference() {
        let h = parse(b"message-id:<c@x>\nReferences: <a@x> <b@x>\nSUBJECT:Re: hi\n\nbody");
        assert_eq!(h.id.as_deref(), Some("c@x"));
        assert_eq!(h.parent.as_deref(), Some("b@x"));
        assert_eq!(h.subject, "Re: hi");
        // A comment after the ID, an ID without brackets, a self reference.
        let h = parse(b"In-Reply-To: <a@x> (someone's message of Monday)\nMessage-Id: b@x\n");
        assert_eq!(
            (h.id.as_deref(), h.parent.as_deref()),
            (Some("b@x"), Some("a@x"))
        );
        let h = parse(b"Message-ID: <a@x>\nIn-Reply-To: <a@x>\n");
        assert_eq!(h.parent, None);
        let h = parse(b"In-Reply-To: your mail\nReferences: garbage <no at> <<p@x>\n");
        assert_eq!((h.id, h.parent.as_deref()), (None, Some("p@x")));
    }

    #[test]
    fn keeps_the_first_field_and_ignores_the_body() {
        let h = parse(b"Subject: one\nSubject: two\nX: y\n continued\n\nFrom: body@x\n");
        assert_eq!(h.subject, "one");
        assert_eq!(h.from, "");
        assert_eq!(parse(b""), Headers::default());
        assert_eq!(parse(b"\nSubject: x\n"), Headers::default());
        assert_eq!(
            parse(b"no colon here\n continuation\nSubject: x").subject,
            "x"
        );
    }

    #[test]
    fn decodes_encoded_words() {
        assert_eq!(decode("=?UTF-8?B?5pel5pys6Kqe?= <a@b>"), "日本語 <a@b>");
        assert_eq!(
            decode("=?utf-8?q?J=C3=BCrgen_Gro=C3=9F?= <j@x>"),
            "Jürgen Groß <j@x>"
        );
        assert_eq!(
            decode("=?ISO-8859-1?Q?Andr=E9?= =?ISO-8859-1?Q?_M?= x"),
            "André M x"
        );
        assert_eq!(decode("a =?utf-8*en?Q?b?= c"), "a b c");
        assert_eq!(decode("Re: =?UTF-8?B?W1BBVENIXQ==?=x"), "Re: [PATCH]x");
        for same in [
            "plain text",
            "=?koi8-r?B?8NLJ18XU?=",
            "=?utf-8?X?abc?=",
            "=?utf-8?B?!!!?=",
            "=?utf-8?Q?=ZZ?=",
            "=?utf-8?Q?a b?=",
            "=?utf-8?Q?unterminated",
            "=?",
            "a=?b",
        ] {
            assert_eq!(decode(same), same);
        }
        assert_eq!(decode("=?utf-8?Q?=FF?="), "\u{fffd}");
    }

    #[test]
    fn cleans_and_cuts_text() {
        assert_eq!(clean("  a\tb\r\n c\u{0}d  ", 100), "a b c d");
        assert_eq!(clean("abc def", 4), "abc");
        assert_eq!(clean("日本語", 4), "日");
        assert_eq!(clean("日本語", 2), "");
        assert_eq!(clean("", 4), "");
        let h = parse(format!("Subject: {}\n", "x".repeat(1000)).as_bytes());
        assert_eq!(h.subject.len(), MAX_SUBJECT);
    }

    #[test]
    fn finds_the_address() {
        assert_eq!(address("A B <a@b>"), "a@b");
        assert_eq!(address("\"<odd>\" <a@b>"), "a@b");
        assert_eq!(address(" a@b "), "a@b");
        assert_eq!(address("A <broken"), "A <broken");
    }
}
