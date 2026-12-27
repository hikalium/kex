//! The mail index in the browser: the thread of a mail and the other
//! versions of its patch series (`docs/mail-index.md`).
//!
//! Mails belong to no commit, so one index serves every commit that is
//! shown. JavaScript fetches bytes; everything here decides which bytes are
//! needed next and turns the thread into HTML.

use crate::render::{attr, escape};
use kex_format::site::Location as At;
use kex_history::{iso_date, lore};
use kex_mail::index::{Message, Root, Span, find_days, hash, parse_day, starts, thread};
use kex_mail::subject;
use std::fmt::Write;

/// Shards kept between lookups.
const KEPT: usize = 8;
/// Most days read for the versions of one series.
const DAYS: usize = 8;
/// Single mails whose headers are kept.
const KNOWN: usize = 512;
/// Mails of a thread that are listed.
const LISTED: usize = 200;

/// What a lookup needs next.
#[derive(Debug, PartialEq)]
pub enum Step {
    /// These objects, each to hand to [`Index::deliver`] with its token.
    Need(Vec<(At, String)>),
    /// The lookup is finished.
    Ready,
    /// The published index cannot be read.
    Invalid,
}

/// The first mail of one version of a patch series.
struct Version {
    version: u32,
    id: String,
    time: i64,
}

/// The mail index, as far as it has been fetched, and the lookup that is
/// under way.
#[derive(Default)]
pub struct Index {
    place: Option<At>,
    root: Option<Root>,
    /// Shards by their offset from the first shard, oldest first.
    shards: Vec<(u64, String)>,
    id: String,
    /// The thread of the mail, once found. Empty when the index has no
    /// such mail.
    thread: Option<Vec<Message>>,
    versions: Option<Vec<Version>>,
    /// Mails that were looked up one by one, oldest first. `None` for a
    /// mail the index does not have.
    known: Vec<(String, Option<Message>)>,
}

impl Index {
    fn shard(&self, span: Span) -> Option<&str> {
        let found = self.shards.iter().find(|s| s.0 == span.offset);
        found.map(|s| s.1.as_str())
    }

    /// Where a shard is in the pack: the shards lie right before the root.
    fn need(root: &Root, place: At, span: Span) -> Option<(At, String)> {
        let first = place.offset.checked_sub(root.pack_len())?;
        let at = At {
            offset: first + span.offset,
            packed: span.packed as u64,
            size: span.size as u64,
        };
        Some((at, format!("s {} {}", span.offset, span.size)))
    }

    /// The thread of the mail `id` from the shards that are held, or what
    /// to fetch first. Empty when the index has no such mail.
    fn find(&self, place: At, id: &str) -> Result<Vec<Message>, Step> {
        let Some(root) = &self.root else {
            return Err(Step::Need(vec![(place, "root".into())]));
        };
        let wait = |span: Span| match Self::need(root, place, span) {
            Some(need) => Step::Need(vec![need]),
            None => Step::Invalid,
        };
        // An empty shard of IDs: the index has no such mail.
        let Some(ids) = root.id_shard(id) else {
            return Ok(Vec::new());
        };
        let text = self.shard(ids).ok_or_else(|| wait(ids))?;
        let days = find_days(text, hash(id), root.id_digits).ok_or(Step::Invalid)?;
        for day in days {
            let Some(span) = root.day_shard(day) else {
                continue;
            };
            let text = self.shard(span).ok_or_else(|| wait(span))?;
            let rows = parse_day(text).ok_or(Step::Invalid)?;
            if let Some(mails) = thread(&rows, id) {
                return Ok(mails);
            }
        }
        Ok(Vec::new())
    }

    /// Moves the lookup of the one mail `id` forward, apart from the thread
    /// that [`Index::step`] looks up. On `Ready`, [`Index::line`] has the
    /// sender, the date and the subject of the mail.
    pub fn mail(&mut self, place: At, id: &str) -> Step {
        if self.place != Some(place) {
            *self = Self {
                place: Some(place),
                ..Self::default()
            };
        }
        if self.known.iter().any(|(known, _)| known == id) {
            return Step::Ready;
        }
        match self.find(place, id) {
            Ok(mails) => {
                if self.known.len() == KNOWN {
                    self.known.remove(0);
                }
                let mail = mails.into_iter().find(|mail| mail.id == id);
                self.known.push((id.into(), mail));
                Step::Ready
            }
            Err(step) => step,
        }
    }

    /// What the link to the mail `id` says: the `From:`, the date and the
    /// subject of the mail itself. Empty when the mail was not looked up or
    /// the index does not have it.
    pub fn line(&self, id: &str) -> String {
        let mail = self.known.iter().find(|(known, _)| known == id);
        let Some(mail) = mail.and_then(|(_, mail)| mail.as_ref()) else {
            return String::new();
        };
        format!(
            "From: {} · {} · {}",
            escape(&mail.from),
            iso_date(mail.time),
            escape(&mail.subject)
        )
    }

    /// Moves the lookup of the thread of mail `id` forward. `place` is
    /// where the release list says the root of the index is. On `Ready`,
    /// [`Index::thread`] has the answer.
    pub fn step(&mut self, place: At, id: &str) -> Step {
        if self.place != Some(place) {
            *self = Self {
                place: Some(place),
                ..Self::default()
            };
        }
        if self.id != id {
            self.id = id.into();
            (self.thread, self.versions) = (None, None);
        }
        if self.thread.is_none() {
            match self.find(place, id) {
                Ok(found) => self.thread = Some(found),
                Err(step) => return step,
            }
        }
        let Some(root) = &self.root else {
            return Step::Invalid;
        };
        // A shard that is not held yet, as the next thing to fetch.
        let wait = |span: Span| match Self::need(root, place, span) {
            Some(need) => Step::Need(vec![need]),
            None => Step::Invalid,
        };
        if self.versions.is_none() {
            let head = self.thread.as_ref().and_then(|t| t.first());
            let key = head.and_then(|head| subject::series(&head.from, &head.subject));
            let mut versions = Vec::new();
            if let Some((key, span)) = key.and_then(|key| Some((key, root.series_shard(key)?))) {
                let Some(text) = self.shard(span) else {
                    return wait(span);
                };
                let Some(mut days) = find_days(text, key, root.series_digits) else {
                    return Step::Invalid;
                };
                days.sort_unstable();
                days.dedup();
                // The newest versions when a series has very many.
                let skip = days.len().saturating_sub(DAYS);
                let spans: Vec<Span> = days[skip..]
                    .iter()
                    .filter_map(|&d| root.day_shard(d))
                    .collect();
                let missing: Vec<(At, String)> = spans
                    .iter()
                    .filter(|span| self.shard(**span).is_none())
                    .filter_map(|span| Self::need(root, place, *span))
                    .collect();
                if !missing.is_empty() {
                    return Step::Need(missing);
                }
                for span in spans {
                    let Some(rows) = self.shard(span).and_then(parse_day) else {
                        return Step::Invalid;
                    };
                    for row in starts(&rows) {
                        if subject::series(&row.from, &row.subject) == Some(key) {
                            let patch = subject::parse(&row.subject).patch;
                            versions.push(Version {
                                version: patch.map_or(1, |p| p.version),
                                id: row.id.clone(),
                                time: row.time,
                            });
                        }
                    }
                }
                versions
                    .sort_by(|a, b| (a.version, a.time, &a.id).cmp(&(b.version, b.time, &b.id)));
            }
            self.versions = Some(versions);
        }
        Step::Ready
    }

    /// Takes the bytes that `token` names. False when they are not what
    /// the index promised.
    pub fn deliver(&mut self, token: &str, bytes: Vec<u8>) -> bool {
        let Ok(text) = String::from_utf8(bytes) else {
            return false;
        };
        let mut words = token.split(' ');
        let kind = words.next().unwrap_or_default();
        let mut number = || words.next()?.parse::<u64>().ok();
        match (kind, number(), number()) {
            ("root", None, None) => {
                let fits = self.place.is_some_and(|at| at.size == text.len() as u64);
                let root = Root::parse(&text).filter(|root| {
                    fits && self.place.is_some_and(|at| at.offset >= root.pack_len())
                });
                root.map(|root| self.root = Some(root)).is_some()
            }
            ("s", Some(offset), Some(size)) if size == text.len() as u64 => {
                self.shards.retain(|s| s.0 != offset);
                // The shards of one lookup are never more than are kept.
                if self.shards.len() == KEPT + DAYS {
                    self.shards.remove(0);
                }
                self.shards.push((offset, text));
                true
            }
            _ => false,
        }
    }

    /// The thread that was looked up, as HTML to put below the commit that
    /// links the mail. Empty before the lookup is finished.
    pub fn thread(&self) -> String {
        let (Some(mails), Some(versions)) = (&self.thread, &self.versions) else {
            return String::new();
        };
        if mails.is_empty() {
            return "<p class='status'>This mail is not in the index of threads.</p>".into();
        }
        let mut html = String::new();
        if versions.len() > 1 {
            html.push_str("<p class='versions'>Versions: ");
            let shown = &mails[0].id;
            for v in versions {
                let date = iso_date(v.time);
                if v.id == *shown {
                    write!(html, "<b title='{date}'>v{}</b> ", v.version).unwrap();
                } else {
                    write!(
                        html,
                        "<button data-thread='{}' title='{date}'>v{}</button> ",
                        attr(&v.id),
                        v.version
                    )
                    .unwrap();
                }
            }
            html.push_str("</p>");
        }
        let count = match mails.len() {
            1 => "1 mail".to_string(),
            n => format!("{n} mails"),
        };
        write!(html, "<p class='status'>{count} in the thread.</p>").unwrap();
        for mail in mails.iter().take(LISTED) {
            // The name alone: the address follows it in angle brackets.
            let name = mail.from.split('<').next().unwrap_or_default().trim();
            let name = if name.is_empty() {
                mail.from.as_str()
            } else {
                name
            };
            let here = if mail.id == self.id {
                " aria-current='true'"
            } else {
                ""
            };
            write!(
                html,
                "<a class='meta' style='--depth:{}'{here} target='_blank' rel='noreferrer' href='{}' title='{}'>{} · {} · {}</a>",
                mail.depth.min(8),
                lore::url(&mail.id),
                attr(&mail.subject),
                escape(name.trim_matches('"')),
                iso_date(mail.time),
                escape(&mail.subject)
            )
            .unwrap();
        }
        if mails.len() > LISTED {
            write!(
                html,
                "<p class='status'>{} more mails are not listed.</p>",
                mails.len() - LISTED
            )
            .unwrap();
        }
        if let Some(parent) = mails[0].parent.as_deref() {
            write!(
                html,
                "<a class='meta' target='_blank' rel='noreferrer' href='{}'>The mail before the first one is not in the index</a>",
                lore::url(parent)
            )
            .unwrap();
        }
        html
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use kex_mail::build::{Shard, build, unique};
    use kex_mail::index::Record;

    fn record(time: i64, id: &str, parent: Option<&str>, from: &str, subject: &str) -> Record {
        Record {
            time,
            id: id.into(),
            parent: parent.map(String::from),
            from: from.into(),
            subject: subject.into(),
        }
    }

    pub(crate) fn records() -> Vec<Record> {
        let day = 86_400;
        let ada = "Ada <ada@example.org>";
        vec![
            record(10 * day, "v1@x", None, ada, "[PATCH 0/2] sched: tidy"),
            record(
                10 * day + 5,
                "v1.1@x",
                Some("v1@x"),
                ada,
                "[PATCH 1/2] sched: one",
            ),
            record(12 * day, "v2@x", None, ada, "[PATCH v2 0/2] sched: tidy"),
            record(
                12 * day + 1,
                "v2.1@x",
                Some("v2@x"),
                ada,
                "[PATCH v2 1/2] sched: one",
            ),
            record(
                13 * day,
                "re@x",
                Some("v2.1@x"),
                "\"Bob, B\" <bob@example.org>",
                "Re: [PATCH v2 1/2] sched: one <&> it's",
            ),
            record(
                12 * day + 2,
                "v2.2@x",
                Some("v2@x"),
                ada,
                "[PATCH v2 2/2] sched: two",
            ),
            record(
                20 * day,
                "lost@x",
                Some("gone@x"),
                "c@example.org",
                "Re: something",
            ),
        ]
    }

    /// An index of `records` as it lies in the pack from `first` on,
    /// uncompressed: the shards, then the root. Returns the pack bytes and
    /// where the root is.
    pub(crate) fn publish(records: Vec<Record>, first: u64) -> (Vec<u8>, At) {
        let records = unique(records, &Default::default());
        let mut pack = Vec::new();
        let mut root = Root::default();
        let counts = build(&records, &mut |shard, text| {
            pack.extend(text.bytes());
            match shard {
                Shard::Day(day) => root.days.push((day, text.len(), text.len())),
                Shard::Ids(_) => root.ids.push((text.len(), text.len())),
                Shard::Series(_) => root.series.push((text.len(), text.len())),
            }
        });
        (root.messages, root.threads) = (counts.messages, counts.threads);
        (root.id_digits, root.series_digits) = (counts.id_digits, counts.series_digits);
        let text = root.write().unwrap();
        let at = At {
            offset: first + pack.len() as u64,
            packed: text.len() as u64,
            size: text.len() as u64,
        };
        pack.extend(text.bytes());
        (pack, at)
    }

    fn lookup(index: &mut Index, pack: &[u8], place: At, first: u64, id: &str) -> usize {
        let mut rounds = 0;
        loop {
            match index.step(place, id) {
                Step::Ready => return rounds,
                Step::Invalid => panic!("invalid"),
                Step::Need(objects) => {
                    rounds += 1;
                    for (at, token) in objects {
                        let from = (at.offset - first) as usize;
                        let bytes = pack[from..from + at.packed as usize].to_vec();
                        assert!(index.deliver(&token, bytes), "{token}");
                    }
                }
            }
        }
    }

    #[test]
    fn reads_the_sender_the_date_and_the_subject_of_one_mail() {
        let first = 5000;
        let (pack, place) = publish(records(), first);
        let mut index = Index::default();
        assert_eq!(index.line("re@x"), "");
        let mut rounds = 0;
        let mut ask = |index: &mut Index, id: &str| loop {
            match index.mail(place, id) {
                Step::Ready => break,
                Step::Invalid => panic!("invalid"),
                Step::Need(objects) => {
                    for (at, token) in objects {
                        rounds += 1;
                        let from = (at.offset - first) as usize;
                        let bytes = pack[from..from + at.packed as usize].to_vec();
                        assert!(index.deliver(&token, bytes), "{token}");
                    }
                }
            }
        };
        ask(&mut index, "re@x");
        let line = index.line("re@x");
        assert!(
            line.starts_with("From: ") && line.contains("&lt;") && line.contains(" · 1970-01-")
        );
        assert!(!line.contains('<'), "{line}");
        // A mail the index lacks is remembered as missing, and says nothing.
        ask(&mut index, "nobody@x");
        assert_eq!(index.line("nobody@x"), "");
        assert_eq!(index.mail(place, "nobody@x"), Step::Ready);
        // The thread that was looked up stays apart from the single mails.
        assert_eq!(index.thread(), "");
        let _ = rounds;
    }

    #[test]
    fn reads_the_thread_of_a_mail_and_the_versions_of_its_series() {
        let first = 5000;
        let (pack, place) = publish(records(), first);
        let mut index = Index::default();
        assert_eq!(index.thread(), "");
        // The root, the IDs, the day, the series, the day of the other version.
        assert_eq!(lookup(&mut index, &pack, place, first, "re@x"), 5);
        let html = index.thread();
        assert!(html.contains("<p class='versions'>Versions: <button data-thread='v1@x' title='1970-01-11'>v1</button> <b title='1970-01-13'>v2</b> </p>"));
        assert!(html.contains("4 mails in the thread."));
        let order: Vec<usize> = ["/v2@x/", "/v2.1@x/", "/re@x/", "/v2.2@x/"]
            .iter()
            .map(|id| html.find(id).unwrap())
            .collect();
        assert!(order.is_sorted());
        assert!(html.contains("style='--depth:2' aria-current='true'"));
        assert!(html.contains(
            ">Bob, B · 1970-01-14 · Re: [PATCH v2 1/2] sched: one &lt;&amp;&gt; it's</a>"
        ));
        // A quote in a subject does not end the attribute that holds it.
        assert!(html.contains("title='Re: [PATCH v2 1/2] sched: one &lt;&amp;&gt; it&#39;s'>"));
        // The other version is in shards that are held already.
        assert_eq!(lookup(&mut index, &pack, place, first, "v1@x"), 0);
        assert!(index.thread().contains("2 mails in the thread."));
        // A thread that starts with an answer to a mail outside the index.
        lookup(&mut index, &pack, place, first, "lost@x");
        let html = index.thread();
        assert!(html.contains("1 mail in the thread.") && !html.contains("Versions"));
        assert!(html.contains("/gone@x/'>The mail before the first one is not in the index</a>"));
        lookup(&mut index, &pack, place, first, "nobody@x");
        assert!(index.thread().contains("not in the index of threads"));
        // Bytes that are not what was asked for are refused.
        assert!(!index.deliver("s 0 3", b"ab".to_vec()));
        assert!(!index.deliver("root 1", Vec::new()));
        let mut other = Index::default();
        other.step(place, "v1@x");
        assert!(!other.deliver("root", b"kex-mail 9\n".to_vec()));
    }
}
