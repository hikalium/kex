//! What a subject line says about a patch: its version, its place in a
//! series, and the title that stays the same from one version to the next.

use crate::header::address;
use crate::index::hash;

/// The patch markers of a subject such as `[RFC PATCH v3 2/5]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Patch {
    /// The version of the series; 1 when the subject names none.
    pub version: u32,
    /// The place in the series as (number, total). The cover letter is 0.
    pub part: Option<(u32, u32)>,
    pub rfc: bool,
    pub resend: bool,
}

/// A subject line taken apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subject<'a> {
    /// Whether the subject starts with `Re:`.
    pub reply: bool,
    /// The patch markers, when a bracket names `PATCH` or `RFC`.
    pub patch: Option<Patch>,
    /// Everything else in the brackets, such as `net-next` or `GIT PULL`.
    pub tags: Vec<&'a str>,
    /// The subject after the leading `Re:` and brackets.
    pub title: &'a str,
}

fn number(text: &str) -> Option<u32> {
    (!text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

fn strip_prefix_ignore_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
}

/// A version marker: `v3` or `V3`.
fn version(word: &str) -> Option<u32> {
    number(strip_prefix_ignore_case(word, "v")?)
}

/// Reads the patch markers in the words of one bracket. Words that are not
/// markers are returned in `rest`. `None` when the bracket is not about a
/// patch.
fn markers<'a>(inner: &'a str, rest: &mut Vec<&'a str>) -> Option<Patch> {
    let mut patch = Patch {
        version: 1,
        part: None,
        rfc: false,
        resend: false,
    };
    let mut is_patch = false;
    let mut other = Vec::new();
    for word in inner.split(|c: char| c.is_whitespace() || c == ',') {
        if word.is_empty() {
            continue;
        }
        if let Some((n, total)) = word.split_once('/')
            && let (Some(n), Some(total)) = (number(n), number(total))
        {
            patch.part = Some((n, total));
            continue;
        }
        for piece in word.split('/').filter(|piece| !piece.is_empty()) {
            if let Some(tail) = strip_prefix_ignore_case(piece, "PATCH") {
                // `PATCHv2` and `PATCH-v2` are written without a space.
                match version(tail.trim_start_matches('-')) {
                    Some(v) => patch.version = v,
                    None if tail.is_empty() => {}
                    None => {
                        other.push(piece);
                        continue;
                    }
                }
                is_patch = true;
            } else if piece.eq_ignore_ascii_case("RFC") {
                patch.rfc = true;
                is_patch = true;
            } else if piece.eq_ignore_ascii_case("RESEND") {
                patch.resend = true;
            } else if let Some(v) = version(piece) {
                patch.version = v;
            } else {
                other.push(piece);
            }
        }
    }
    if is_patch {
        rest.extend(other);
        Some(patch)
    } else {
        None
    }
}

/// Takes a subject line apart.
pub fn parse(subject: &str) -> Subject<'_> {
    let mut out = Subject {
        reply: false,
        patch: None,
        tags: Vec::new(),
        title: "",
    };
    let mut rest = subject.trim();
    loop {
        if let Some(tail) = strip_prefix_ignore_case(rest, "re:") {
            out.reply = true;
            rest = tail.trim_start();
        } else if let Some(tail) = rest.strip_prefix('[')
            && let Some(close) = tail.find(']')
        {
            let inner = tail[..close].trim();
            match markers(inner, &mut out.tags) {
                Some(patch) if out.patch.is_none() => out.patch = Some(patch),
                Some(_) => {}
                None if !inner.is_empty() => out.tags.push(inner),
                None => {}
            }
            rest = tail[close + 1..].trim_start();
        } else {
            break;
        }
    }
    out.title = rest;
    out
}

/// A number that is the same for every version of a patch series: it is
/// made from the sender's address and the title, without regard to case and
/// spacing. `None` for a reply and for a mail that is not a patch.
pub fn series(from: &str, subject: &str) -> Option<u64> {
    let parsed = parse(subject);
    if parsed.reply || parsed.patch.is_none() || parsed.title.is_empty() {
        return None;
    }
    let mut key = address(from).to_lowercase();
    for word in parsed.title.split_whitespace() {
        key.push('\0');
        key.push_str(&word.to_lowercase());
    }
    Some(hash(&key))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn patch(version: u32, part: Option<(u32, u32)>, rfc: bool, resend: bool) -> Option<Patch> {
        Some(Patch {
            version,
            part,
            rfc,
            resend,
        })
    }

    #[test]
    fn reads_patch_markers() {
        let s = parse("[PATCH v2 3/4] sched: Extract __schedule_loop()");
        assert_eq!(s.patch, patch(2, Some((3, 4)), false, false));
        assert_eq!(s.title, "sched: Extract __schedule_loop()");
        assert!(!s.reply && s.tags.is_empty());

        let s = parse("Re: [RFC PATCH net-next v12 00/13] net: add a thing");
        assert!(s.reply);
        assert_eq!(s.patch, patch(12, Some((0, 13)), true, false));
        assert_eq!(s.tags, ["net-next"]);
        assert_eq!(s.title, "net: add a thing");

        assert_eq!(parse("[PATCH] x").patch, patch(1, None, false, false));
        assert_eq!(
            parse("[PATCHv3 1/2] x").patch,
            patch(3, Some((1, 2)), false, false)
        );
        assert_eq!(parse("[patch-V4] x").patch, patch(4, None, false, false));
        assert_eq!(parse("[RFC] x").patch, patch(1, None, true, false));
        assert_eq!(parse("[RFC/PATCH v2] x").patch, patch(2, None, true, false));
        assert_eq!(
            parse("[PATCH RESEND v3] x").patch,
            patch(3, None, false, true)
        );
        assert_eq!(
            parse("[PATCH,v5,2/3] x").patch,
            patch(5, Some((2, 3)), false, false)
        );

        let s = parse("[PATCH 6.12 012/199] mm: fix");
        assert_eq!(s.patch, patch(1, Some((12, 199)), false, false));
        assert_eq!(s.tags, ["6.12"]);
    }

    #[test]
    fn leaves_other_subjects_alone() {
        let s = parse("  RE: re: [GIT PULL] [tip: sched/core] scheduler updates [v2]");
        assert!(s.reply);
        assert_eq!(s.patch, None);
        assert_eq!(s.tags, ["GIT PULL", "tip: sched/core"]);
        assert_eq!(s.title, "scheduler updates [v2]");

        for (subject, title) in [
            ("", ""),
            ("Linux 6.12", "Linux 6.12"),
            ("[unterminated", "[unterminated"),
            ("[] x", "x"),
            ("[v2] x", "x"),
            ("[PATCHWORK] x", "x"),
            ("Regarding: x", "Regarding: x"),
            ("日本語 [PATCH]", "日本語 [PATCH]"),
        ] {
            let s = parse(subject);
            assert_eq!((s.patch, s.title), (None, title), "{subject}");
        }
        // The first patch bracket wins; a later one is not a second version.
        assert_eq!(
            parse("[PATCH v2] [PATCH v9] x").patch,
            patch(2, None, false, false)
        );
        assert_eq!(
            parse("[PATCH 99999999999/1] x").patch,
            patch(1, None, false, false)
        );
    }

    #[test]
    fn versions_of_a_series_share_a_number() {
        let v1 = series("A <a@x.org>", "[PATCH 0/4] sched:  Add a thing");
        assert!(v1.is_some());
        assert_eq!(
            v1,
            series(
                "Other Name <A@X.ORG>",
                "[RFC PATCH v3 0/7] Sched: add a THING"
            )
        );
        assert_ne!(v1, series("B <b@x.org>", "[PATCH 0/4] sched: Add a thing"));
        assert_ne!(
            v1,
            series("A <a@x.org>", "[PATCH 0/4] sched: Add another thing")
        );
        assert_ne!(
            series("ab <c@x>", "[PATCH] d"),
            series("a <bc@x>", "[PATCH] d")
        );
        assert_eq!(
            series("A <a@x.org>", "Re: [PATCH 0/4] sched: Add a thing"),
            None
        );
        assert_eq!(series("A <a@x.org>", "sched: Add a thing"), None);
        assert_eq!(series("A <a@x.org>", "[PATCH]"), None);
    }
}
