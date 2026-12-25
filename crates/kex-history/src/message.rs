//! What a commit message says about mails and other commits.

use crate::index::{Kind, Ref};
use crate::lore;

/// Longest subject the index stores, in bytes. Longer ones end in `…`.
pub const MAX_SUBJECT: usize = 240;
/// Longest URL the index stores, in bytes.
pub const MAX_URL: usize = 500;

/// The parts of a commit message the index keeps.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Message {
    /// The first paragraph on one line, as `git log --format=%s` prints it.
    pub subject: String,
    /// Relations in the order the message states them, without repeats.
    pub refs: Vec<Ref>,
}

/// Replaces control characters with spaces, trims, and cuts at `max` bytes.
pub fn clean(text: &str, max: usize) -> String {
    let mut out = String::with_capacity(text.len().min(max));
    for word in text.split(|c: char| c.is_whitespace() || c.is_control()) {
        if word.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    if out.len() > max {
        let mut cut = max.saturating_sub('…'.len_utf8());
        while !out.is_char_boundary(cut) {
            cut -= 1;
        }
        out.truncate(cut);
        out.push('…');
    }
    out
}

/// The commit ID at the start of `text`: `min` to 40 hex digits that are not
/// the start of a longer word. Returned in lower case.
pub fn commit_id(text: &str, min: usize) -> Option<String> {
    let len = text
        .bytes()
        .position(|b| !b.is_ascii_hexdigit())
        .unwrap_or(text.len());
    let next = text[len..].chars().next();
    if !(min..=40).contains(&len) || next.is_some_and(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    Some(text[..len].to_ascii_lowercase())
}

/// A stored URL: http or https, one token, safe inside a quoted attribute.
fn web(url: &str) -> Option<String> {
    let ok = (url.starts_with("https://") || url.starts_with("http://"))
        && url.len() <= MAX_URL
        && url
            .chars()
            .all(|c| c.is_ascii_graphic() && !matches!(c, '\'' | '"' | '<' | '>' | '`' | '\\'));
    ok.then(|| url.to_string())
}

fn strip_prefix_ignore_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
}

/// `commit <id> upstream.` or `[ Upstream commit <id> ]` on a line of its
/// own: how stable commits name the mainline commit they copy.
fn upstream(line: &str) -> Option<String> {
    let line = line.trim();
    if let Some(inner) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
        let rest = strip_prefix_ignore_case(inner.trim(), "upstream commit ")?;
        let id = commit_id(rest.trim(), 12)?;
        return (rest.trim().len() == id.len()).then_some(id);
    }
    let rest = strip_prefix_ignore_case(line, "commit ")?;
    let id = commit_id(rest, 12)?;
    let tail = rest[id.len()..].trim();
    let tail = tail.strip_suffix('.').unwrap_or(tail);
    tail.eq_ignore_ascii_case("upstream").then_some(id)
}

fn push(refs: &mut Vec<Ref>, kind: Kind, target: String) {
    let r = Ref { kind, target };
    if !refs.contains(&r) {
        refs.push(r);
    }
}

/// Reads the subject and the relations out of a commit message.
///
/// Trailers are read from every line, not only the last paragraph: kernel
/// messages often place `Link:` between paragraphs or before a note.
pub fn parse(message: &str) -> Message {
    let message = message.trim_start_matches('\n');
    let (head, body) = message.split_once("\n\n").unwrap_or((message, ""));
    let mut refs = Vec::new();
    let mut seen_upstream = false;
    for line in body.lines() {
        if !seen_upstream && let Some(id) = upstream(line) {
            seen_upstream = true;
            push(&mut refs, Kind::BackportOf, id);
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let mut words = value.split_whitespace();
        let Some(mut word) = words.next() else {
            continue;
        };
        if key.eq_ignore_ascii_case("fixes") {
            if word.eq_ignore_ascii_case("commit") {
                word = words.next().unwrap_or("");
            }
            if let Some(id) = commit_id(word, 7) {
                push(&mut refs, Kind::Fixes, id);
            }
            continue;
        }
        let (mail_kind, url_kind) = if key.eq_ignore_ascii_case("link") {
            (Kind::Link, Kind::WebLink)
        } else if key.eq_ignore_ascii_case("closes") {
            (Kind::Closes, Kind::ClosesUrl)
        } else {
            continue;
        };
        let word = word
            .strip_prefix('<')
            .and_then(|w| w.strip_suffix('>'))
            .unwrap_or(word);
        if let Some(id) = lore::from_url(word) {
            push(&mut refs, mail_kind, id);
        } else if let Some(url) = web(word) {
            push(&mut refs, url_kind, url);
        }
    }
    // "This reverts commit <id>" may wrap, so look at the body as one line.
    // Few bodies have the word at all.
    let reverts = |w: &[u8]| w.eq_ignore_ascii_case(b"reverts");
    let flat = if body.as_bytes().windows(7).any(reverts) {
        body.split_whitespace().collect::<Vec<_>>().join(" ")
    } else {
        String::new()
    };
    let lower = flat.to_ascii_lowercase();
    let mut from = 0;
    while let Some(at) = lower[from..].find("reverts commit ") {
        let start = from + at + "reverts commit ".len();
        if let Some(id) = commit_id(&flat[start..], 7) {
            push(&mut refs, Kind::Reverts, id);
        }
        from = start;
    }
    Message {
        subject: clean(head, MAX_SUBJECT),
        refs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(kind: Kind, target: &str) -> Ref {
        Ref {
            kind,
            target: target.into(),
        }
    }

    #[test]
    fn reads_the_trailers_of_a_mainline_commit() {
        let m = parse(
            "sched: Extract __schedule_loop()\n\n\
             There are two main loops.\n\n\
             Fixes: 0123456789ab (\"sched: Old\")\n\
             Signed-off-by: A <a@example.org>\n\
             Link: https://lore.kernel.org/r/20230908162254.999499-4-bigeasy@linutronix.de\n\
             Link: https://bugzilla.kernel.org/show_bug.cgi?id=42 [1]\n\
             Closes: https://lore.kernel.org/all/report@example.org/\n\
             closes: https://github.com/x/y/issues/1\n\
             Link: https://lore.kernel.org/r/20230908162254.999499-4-bigeasy@linutronix.de\n",
        );
        assert_eq!(m.subject, "sched: Extract __schedule_loop()");
        assert_eq!(
            m.refs,
            [
                r(Kind::Fixes, "0123456789ab"),
                r(Kind::Link, "20230908162254.999499-4-bigeasy@linutronix.de"),
                r(
                    Kind::WebLink,
                    "https://bugzilla.kernel.org/show_bug.cgi?id=42"
                ),
                r(Kind::Closes, "report@example.org"),
                r(Kind::ClosesUrl, "https://github.com/x/y/issues/1"),
            ]
        );
    }

    #[test]
    fn reads_both_forms_of_the_upstream_line() {
        let id = "82e31923c0553fdbfcddcd910ca07952880ca9b9";
        for line in [
            format!("commit {id} upstream."),
            format!("commit {id} upstream"),
            format!("  Commit {} Upstream.  ", id.to_uppercase()),
            format!("[ Upstream commit {id} ]"),
            format!("[upstream commit {id}]"),
        ] {
            let m = parse(&format!("subject\n\n{line}\n\ntext\n"));
            assert_eq!(m.refs, [r(Kind::BackportOf, id)], "{line}");
        }
        for line in [
            format!("commit {id} upstream is broken"),
            format!("see commit {id} upstream."),
            format!("[ Upstream commit {id} and more ]"),
            "commit 0123456 upstream.".to_string(),
        ] {
            assert_eq!(parse(&format!("s\n\n{line}\n")).refs, [], "{line}");
        }
        let twice = parse(&format!(
            "s\n\ncommit {id} upstream.\ncommit {} upstream.\n",
            "a".repeat(40)
        ));
        assert_eq!(twice.refs, [r(Kind::BackportOf, id)]);
    }

    #[test]
    fn reads_reverts_even_when_the_line_wraps() {
        let m = parse(
            "Revert \"x\"\n\nThis reverts commit\n0123456789abcdef0123456789abcdef01234567.\n\n\
             This reverts commits abc and def.\nthis reverts commit ABCDEF1, too.\n\
             This reverts commit deadbeefcafe1234xyz.\n",
        );
        assert_eq!(
            m.refs,
            [
                r(Kind::Reverts, "0123456789abcdef0123456789abcdef01234567"),
                r(Kind::Reverts, "abcdef1"),
            ]
        );
    }

    #[test]
    fn ignores_trailers_it_cannot_use() {
        let m = parse(
            "s\n\nFixes: tag v4.19\nFixes: commit 0123456 (\"x\")\nFixes: 012345\n\
             Link:\nLink: see above\nLink: javascript:alert(1)\n\
             Link: https://example.org/a'b\nLink: <https://msgid.link/a@b>\n\
             Reported-by: P <p@example.org>\n",
        );
        assert_eq!(m.refs, [r(Kind::Fixes, "0123456"), r(Kind::Link, "a@b")]);
        assert_eq!(parse("").subject, "");
        assert_eq!(parse("only subject").refs, []);
    }

    #[test]
    fn subjects_are_one_clean_bounded_line() {
        assert_eq!(parse("a\tb\n  c\u{1}d\n\nbody").subject, "a b c d");
        let long = parse(&"é".repeat(200)).subject;
        assert!(long.len() <= MAX_SUBJECT && long.ends_with('…'), "{long}");
        assert_eq!(clean("  x  ", 10), "x");
    }
}
