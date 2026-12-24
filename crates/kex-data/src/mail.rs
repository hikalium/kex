//! Mailing list threads, read through a [`Store`] from `mail.z` and
//! `mail.pack` at the root of the data.
//!
//! A mail is named by its Message-ID, the same string the history index
//! stores for a commit's `Link:`, so the two indexes join on it.

use crate::{Error, Memory, Result, Store};
use kex_mail::build::{self, Shard};
use kex_mail::index::{
    MAX_SHARD, Message, Record, Root, Row, Span, find_days, hash, parse_day, starts, thread,
};
use kex_mail::subject;

/// The mail index of a data root.
pub struct Mail<'s> {
    store: &'s dyn Store,
    pub root: Root,
}

/// One version of a patch series: the mail that starts its thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    /// The version the subject names; 1 when it names none.
    pub version: u32,
    pub id: String,
    pub time: i64,
    pub from: String,
    pub subject: String,
}

fn unzip(bytes: &[u8], limit: usize, what: &str) -> Result<String> {
    let raw = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(bytes, limit)
        .map_err(|e| Error::Data(format!("{what}: {e}")))?;
    String::from_utf8(raw).map_err(|_| Error::Data(format!("{what}: not UTF-8")))
}

impl<'s> Mail<'s> {
    /// Opens the mail index. A store without one fails with [`Error::Data`].
    pub fn open(store: &'s dyn Store) -> Result<Self> {
        let text = unzip(&store.get("mail.z")?, MAX_SHARD, "mail index")?;
        let root = Root::parse(&text).ok_or_else(|| Error::Data("malformed mail index".into()))?;
        Ok(Self { store, root })
    }

    fn text(&self, span: Span) -> Result<String> {
        let packed = self
            .store
            .range("mail.pack", span.offset, span.packed as u64)?;
        let what = format!("mail.pack at {}", span.offset);
        let text = unzip(&packed, span.size, &what)?;
        if text.len() != span.size {
            return Err(Error::Data(format!(
                "{what}: {} bytes, index says {}",
                text.len(),
                span.size
            )));
        }
        Ok(text)
    }

    /// The threads that started on `day`.
    fn day(&self, day: i64) -> Result<Vec<Row>> {
        let lost = || Error::Data(format!("mail index: day {day} is named but not stored"));
        let span = self.root.day_shard(day).ok_or_else(lost)?;
        parse_day(&self.text(span)?)
            .ok_or_else(|| Error::Data(format!("mail.pack at {}: malformed", span.offset)))
    }

    fn days(&self, span: Option<Span>, hash: u64, digits: u32) -> Result<Vec<i64>> {
        let Some(span) = span else {
            return Ok(Vec::new());
        };
        find_days(&self.text(span)?, hash, digits)
            .ok_or_else(|| Error::Data(format!("mail.pack at {}: malformed", span.offset)))
    }

    /// The whole thread of the mail `id`: the mail that starts it first,
    /// every answer after the mail it answers.
    pub fn thread(&self, id: &str) -> Result<Vec<Message>> {
        let digits = self.root.id_digits;
        for day in self.days(self.root.id_shard(id), hash(id), digits)? {
            if let Some(found) = thread(&self.day(day)?, id) {
                return Ok(found);
            }
        }
        Err(Error::NotFound(format!("mail {id}")))
    }

    /// Every version of the patch series whose thread holds the mail `id`,
    /// oldest version first, the thread of `id` included. Two threads are
    /// versions of one series when the same address started both under the
    /// same title. Empty when the thread does not start with a patch.
    pub fn versions(&self, id: &str) -> Result<Vec<Version>> {
        let thread = self.thread(id)?;
        let head = &thread[0];
        let Some(key) = subject::series(&head.from, &head.subject) else {
            return Ok(Vec::new());
        };
        let digits = self.root.series_digits;
        let mut days = self.days(self.root.series_shard(key), key, digits)?;
        days.sort_unstable();
        days.dedup();
        let mut found = Vec::new();
        for day in days {
            for row in starts(&self.day(day)?) {
                if subject::series(&row.from, &row.subject) == Some(key) {
                    let patch = subject::parse(&row.subject).patch;
                    found.push(Version {
                        version: patch.map_or(1, |p| p.version),
                        id: row.id.clone(),
                        time: row.time,
                        from: row.from.clone(),
                        subject: row.subject.clone(),
                    });
                }
            }
        }
        found.sort_by(|a, b| (a.version, a.time, &a.id).cmp(&(b.version, b.time, &b.id)));
        Ok(found)
    }
}

impl Memory {
    /// Publishes a mail index built from `records`. Of the records that
    /// share a Message-ID only the earliest is kept.
    pub fn publish_mail(&mut self, records: Vec<Record>) {
        let records = build::unique(records, &Default::default());
        let mut pack = Vec::new();
        let mut root = Root::default();
        let counts = build::build(&records, &mut |shard, text| {
            let packed = if text.is_empty() {
                Vec::new()
            } else {
                miniz_oxide::deflate::compress_to_vec_zlib(text.as_bytes(), 6)
            };
            match shard {
                Shard::Day(day) => root.days.push((day, packed.len(), text.len())),
                Shard::Ids(_) => root.ids.push((packed.len(), text.len())),
                Shard::Series(_) => root.series.push((packed.len(), text.len())),
            }
            pack.extend(packed);
        });
        root.messages = counts.messages;
        root.threads = counts.threads;
        root.id_digits = counts.id_digits;
        root.series_digits = counts.series_digits;
        let text = root.write().expect("valid root");
        let packed = miniz_oxide::deflate::compress_to_vec_zlib(text.as_bytes(), 6);
        self.objects.insert("mail.z".into(), packed);
        self.objects.insert("mail.pack".into(), pack);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kex_mail::index::DAY;

    fn mail(time: i64, id: &str, parent: Option<&str>, subject: &str) -> Record {
        Record {
            time,
            id: id.into(),
            parent: parent.map(str::to_string),
            from: "Ada <ada@example.org>".into(),
            subject: subject.into(),
        }
    }

    fn store() -> Memory {
        let mut store = Memory::default();
        store.publish_mail(vec![
            mail(10, "v1@x", None, "[PATCH 0/2] sched: Add a thing"),
            mail(20, "v1-1@x", Some("v1@x"), "[PATCH 1/2] sched: Prepare"),
            mail(
                30,
                "review@x",
                Some("v1-1@x"),
                "Re: [PATCH 1/2] sched: Prepare",
            ),
            mail(5 * DAY, "v2@x", None, "[PATCH v2 0/3] sched: add a thing"),
            mail(
                5 * DAY + 9,
                "v2-1@x",
                Some("v2@x"),
                "[PATCH v2 1/3] sched: Prepare",
            ),
            mail(
                9 * DAY,
                "v3@x",
                None,
                "[RFC PATCH v3 0/3] sched: Add a thing",
            ),
            mail(9 * DAY, "other@x", None, "[PATCH] mm: Fix a thing"),
            mail(9 * DAY + 1, "talk@x", None, "Linux 6.12"),
        ]);
        store
    }

    #[test]
    fn reads_a_thread_from_any_of_its_mails() {
        let store = store();
        let mail = Mail::open(&store).expect("opens");
        assert_eq!((mail.root.messages, mail.root.threads), (8, 5));
        for id in ["v1@x", "v1-1@x", "review@x"] {
            let thread = mail.thread(id).expect("found");
            let shape: Vec<_> = thread.iter().map(|m| (m.id.as_str(), m.depth)).collect();
            assert_eq!(shape, [("v1@x", 0), ("v1-1@x", 1), ("review@x", 2)]);
            assert_eq!(thread[2].parent.as_deref(), Some("v1-1@x"));
            assert_eq!(thread[2].from, "Ada <ada@example.org>");
        }
        assert_eq!(
            mail.thread("nobody@x"),
            Err(Error::NotFound("mail nobody@x".into()))
        );
    }

    #[test]
    fn lists_the_versions_of_a_series() {
        let store = store();
        let mail = Mail::open(&store).expect("opens");
        for id in ["review@x", "v2-1@x", "v3@x"] {
            let versions = mail.versions(id).expect("found");
            let shape: Vec<_> = versions
                .iter()
                .map(|v| (v.version, v.id.as_str()))
                .collect();
            assert_eq!(shape, [(1, "v1@x"), (2, "v2@x"), (3, "v3@x")], "{id}");
        }
        let alone = mail.versions("other@x").expect("found");
        assert_eq!(alone.len(), 1);
        assert_eq!(mail.versions("talk@x"), Ok(Vec::new()));
        assert!(matches!(mail.versions("nobody@x"), Err(Error::NotFound(_))));
    }

    #[test]
    fn tells_missing_data_from_a_missing_mail() {
        assert!(matches!(
            Mail::open(&Memory::default()),
            Err(Error::Data(_))
        ));
        let mut store = store();
        store.objects.insert("mail.z".into(), b"junk".to_vec());
        assert!(matches!(Mail::open(&store), Err(Error::Data(_))));

        let mut store = self::store();
        let len = store.objects["mail.pack"].len();
        store
            .objects
            .get_mut("mail.pack")
            .expect("pack")
            .truncate(len / 4);
        let mail = Mail::open(&store).expect("opens");
        let results = ["v1@x", "v3@x", "talk@x"].map(|id| mail.thread(id));
        assert!(results.iter().any(|r| matches!(r, Err(Error::Data(_)))));
        assert!(!results.iter().any(|r| matches!(r, Err(Error::NotFound(_)))));

        let mut store = self::store();
        for byte in store.objects.get_mut("mail.pack").expect("pack").iter_mut() {
            *byte ^= 0x55;
        }
        let mail = Mail::open(&store).expect("opens");
        assert!(matches!(mail.thread("v1@x"), Err(Error::Data(_))));
    }
}
