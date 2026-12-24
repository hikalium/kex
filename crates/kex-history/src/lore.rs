//! Message-IDs and the archive URLs that carry them.

/// Longest Message-ID the index stores, in bytes.
pub const MAX_ID: usize = 512;

/// Whether `id` can be stored: one line, no spaces, something on both sides
/// of an `@`.
pub fn valid(id: &str) -> bool {
    id.len() <= MAX_ID
        && id
            .split_once('@')
            .is_some_and(|(left, right)| !left.is_empty() && !right.is_empty())
        && id
            .chars()
            .all(|c| !c.is_whitespace() && !c.is_control() && !matches!(c, '<' | '>'))
}

fn unescape(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The Message-ID in a URL of an archive that addresses mails by ID:
/// `lore.kernel.org/<list>/<id>`, `lkml.kernel.org/r/<id>`,
/// `patch.msgid.link/<id>` and `msgid.link/<id>`.
pub fn from_url(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let rest = rest.split(['?', '#']).next()?;
    let (host, path) = rest.split_once('/')?;
    let mut parts = path.split('/');
    let id = match host.to_ascii_lowercase().as_str() {
        "lore.kernel.org" | "lkml.kernel.org" => {
            parts.next().filter(|list| !list.is_empty())?;
            parts.next()?
        }
        "patch.msgid.link" | "msgid.link" => parts.next()?,
        _ => return None,
    };
    unescape(id).filter(|id| valid(id))
}

/// The Message-ID a person typed or pasted: an archive URL, `<id>` or `id`.
pub fn from_input(text: &str) -> Option<String> {
    let text = text.trim();
    if text.starts_with("http://") || text.starts_with("https://") {
        return from_url(text);
    }
    let id = text
        .strip_prefix('<')
        .and_then(|t| t.strip_suffix('>'))
        .unwrap_or(text);
    valid(id).then(|| id.to_string())
}

/// `id` as one URL path element. Only characters that are safe in a path and
/// in a quoted HTML attribute stay as they are.
pub fn escape(id: &str) -> String {
    let mut out = String::with_capacity(id.len());
    for b in id.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~@+=,;:!$*".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Where lore.kernel.org shows the mail with this Message-ID.
pub fn url(id: &str) -> String {
    format!("https://lore.kernel.org/all/{}/", escape(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_ids_from_every_archive_url_form() {
        let id = "20230908162254.999499-4-bigeasy@linutronix.de";
        for url in [
            format!("https://lore.kernel.org/r/{id}"),
            format!("https://lore.kernel.org/all/{id}/"),
            format!("https://lore.kernel.org/lkml/{id}/T/#u"),
            format!("https://lore.kernel.org/linux-mm/{id}/raw"),
            format!("https://LORE.kernel.org/r/{id}?x=1"),
            format!("http://lkml.kernel.org/r/{id}"),
            format!("https://patch.msgid.link/{id}"),
            format!("https://msgid.link/{id}/"),
        ] {
            assert_eq!(from_url(&url).as_deref(), Some(id), "{url}");
        }
        assert_eq!(
            from_url("https://lore.kernel.org/r/a%2Fb%40c").as_deref(),
            Some("a/b@c")
        );
    }

    #[test]
    fn rejects_urls_without_a_message_id() {
        for url in [
            "",
            "lore.kernel.org/r/a@b",
            "ftp://lore.kernel.org/r/a@b",
            "https://lore.kernel.org/",
            "https://lore.kernel.org/all/",
            "https://lore.kernel.org/all/?q=schedule",
            "https://lore.kernel.org/lkml/2019",
            "https://lore.kernel.org//a@b",
            "https://lore.kernel.org/r/a%4",
            "https://lore.kernel.org/r/a%zz@b",
            "https://lore.kernel.org/r/a%20b@c",
            "https://lore.kernel.org/r/%FF@c",
            "https://lore.kernel.org/r/@c",
            "https://lore.kernel.org/r/a@",
            "https://lkml.org/lkml/2019/1/2/3",
            "https://bugzilla.kernel.org/show_bug.cgi?id=1",
            "https://example.org/r/a@b",
        ] {
            assert_eq!(from_url(url), None, "{url}");
        }
        let long = format!("https://lore.kernel.org/r/{}@b", "a".repeat(MAX_ID));
        assert_eq!(from_url(&long), None);
    }

    #[test]
    fn accepts_typed_ids_and_builds_urls_that_read_back() {
        assert_eq!(from_input(" <a@b> ").as_deref(), Some("a@b"));
        assert_eq!(from_input("a@b").as_deref(), Some("a@b"));
        assert_eq!(
            from_input("https://lore.kernel.org/all/a@b/").as_deref(),
            Some("a@b")
        );
        for bad in ["", "schedule", "a b@c", "<a@b", "https://example.org/a@b"] {
            assert_eq!(from_input(bad), None, "{bad}");
        }
        for id in ["a@b", "a/b'c\"d&e%f@g", "日本@例", "x+y=z,w;v:u!t$s*r@q"] {
            let url = url(id);
            assert!(!url.contains(['\'', '"', '&', '<', '>', ' ']), "{url}");
            assert_eq!(from_url(&url).as_deref(), Some(id));
        }
        assert_eq!(url("a/b@c"), "https://lore.kernel.org/all/a%2Fb@c/");
    }
}
