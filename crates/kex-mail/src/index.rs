//! The text formats of the mail index: the records taken from an archive,
//! the shards and the root. `docs/mail-index.md` describes them.

use kex_history::lore;

/// The format number in the first line of the root.
pub const FORMAT: u32 = 1;
/// Largest decompressed shard a reader accepts, in bytes.
pub const MAX_SHARD: usize = 64 * 1024 * 1024;
/// Seconds in a day. A day number is a Unix time divided by this.
pub const DAY: i64 = 86_400;
/// Most leading hex digits of a hash that choose a shard.
pub const MAX_DIGITS: u32 = 5;

/// The FNV-1a hash of `text`, 64 bits.
pub fn hash(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// The shard that holds `hash` when the first `digits` hex digits choose it.
pub fn slot(hash: u64, digits: u32) -> usize {
    if digits == 0 {
        0
    } else {
        (hash >> (64 - 4 * digits)) as usize
    }
}

fn field(text: &str) -> bool {
    !text.chars().any(|c| c.is_control())
}

/// One mail as the builder takes it from an archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// When the mail was sent, as a Unix time.
    pub time: i64,
    pub id: String,
    /// The Message-ID of the mail this one answers.
    pub parent: Option<String>,
    pub from: String,
    pub subject: String,
}

impl Record {
    /// `<time>\t<id>\t<parent or empty>\t<from>\t<subject>`, without a
    /// line end. `None` when a field cannot be stored.
    pub fn write(&self) -> Option<String> {
        let parent = self.parent.as_deref().unwrap_or("");
        let ok = lore::valid(&self.id)
            && (parent.is_empty() || lore::valid(parent))
            && field(&self.from)
            && field(&self.subject);
        ok.then(|| {
            format!(
                "{}\t{}\t{parent}\t{}\t{}",
                self.time, self.id, self.from, self.subject
            )
        })
    }

    pub fn parse(line: &str) -> Option<Record> {
        let mut parts = line.splitn(5, '\t');
        let time = number(parts.next()?)?;
        let id = parts.next().filter(|id| lore::valid(id))?;
        let parent = parts.next()?;
        let from = parts.next().filter(|f| field(f))?;
        let subject = parts.next().filter(|s| field(s))?;
        (parent.is_empty() || lore::valid(parent)).then(|| Record {
            time,
            id: id.into(),
            parent: (!parent.is_empty()).then(|| parent.into()),
            from: from.into(),
            subject: subject.into(),
        })
    }
}

/// A decimal number without a sign other than one leading `-`, and without
/// leading zeros.
fn number(text: &str) -> Option<i64> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let plain = !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0'))
        && text != "-0";
    plain.then(|| text.parse().ok()).flatten()
}

fn count(text: &str) -> Option<usize> {
    number(text).and_then(|n| usize::try_from(n).ok())
}

/// How a row of a day shard hangs in its thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    /// The mail starts a thread and answers nothing.
    Root,
    /// The mail starts a thread here because the mail it answers, named by
    /// this Message-ID, is not in the index.
    Missing(String),
    /// The mail answers the row this many rows above it.
    Up(usize),
}

/// One mail in a day shard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub time: i64,
    pub link: Link,
    pub id: String,
    pub from: String,
    pub subject: String,
}

/// One mail of a thread, as a reader gets it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub id: String,
    pub time: i64,
    pub from: String,
    pub subject: String,
    /// The Message-ID of the mail this one answers, in the index or not.
    pub parent: Option<String>,
    /// 0 for the mail that starts the thread, 1 for an answer to it.
    pub depth: usize,
}

/// `<time> <link> <id>\t<from>\t<subject>` per row. The link is `-`,
/// `^<Message-ID>` or the distance to the parent row. `None` when a row
/// cannot be stored or a distance points outside its thread.
pub fn write_day(rows: &[Row]) -> Option<String> {
    let mut out = String::new();
    let mut start = 0;
    for (at, row) in rows.iter().enumerate() {
        let link = match &row.link {
            Link::Root => "-".to_string(),
            Link::Missing(id) if lore::valid(id) => format!("^{id}"),
            Link::Up(n) if *n >= 1 && *n <= at - start => n.to_string(),
            _ => return None,
        };
        if !matches!(row.link, Link::Up(_)) {
            start = at;
        }
        if !lore::valid(&row.id) || !field(&row.from) || !field(&row.subject) {
            return None;
        }
        out.push_str(&format!(
            "{} {link} {}\t{}\t{}\n",
            row.time, row.id, row.from, row.subject
        ));
    }
    Some(out)
}

/// Reads a day shard. A malformed row makes the whole shard malformed.
pub fn parse_day(text: &str) -> Option<Vec<Row>> {
    let mut rows = Vec::new();
    let mut start = 0;
    for line in text.lines() {
        let mut tabs = line.splitn(3, '\t');
        let mut head = tabs.next()?.splitn(3, ' ');
        let time = number(head.next()?)?;
        let link = head.next()?;
        let id = head.next().filter(|id| lore::valid(id))?;
        let at = rows.len();
        let link = if link == "-" {
            Link::Root
        } else if let Some(parent) = link.strip_prefix('^') {
            Link::Missing(Some(parent).filter(|p| lore::valid(p))?.into())
        } else {
            Link::Up(count(link).filter(|&n| n >= 1 && at > 0 && n <= at - start)?)
        };
        if !matches!(link, Link::Up(_)) {
            start = at;
        }
        rows.push(Row {
            time,
            link,
            id: id.into(),
            from: tabs.next()?.into(),
            subject: tabs.next()?.into(),
        });
    }
    Some(rows)
}

/// The rows of the thread that contains row `at`, as a range.
fn thread_range(rows: &[Row], at: usize) -> std::ops::Range<usize> {
    let is_start = |row: &Row| !matches!(row.link, Link::Up(_));
    let start = (0..=at).rev().find(|&i| is_start(&rows[i])).unwrap_or(0);
    let end = (at + 1..rows.len())
        .find(|&i| is_start(&rows[i]))
        .unwrap_or(rows.len());
    start..end
}

fn messages(rows: &[Row]) -> Vec<Message> {
    let mut out: Vec<Message> = Vec::with_capacity(rows.len());
    for (at, row) in rows.iter().enumerate() {
        let (parent, depth) = match &row.link {
            Link::Root => (None, 0),
            Link::Missing(id) => (Some(id.clone()), 0),
            // `parse_day` and `write_day` keep the distance inside the thread.
            Link::Up(n) => (Some(out[at - n].id.clone()), out[at - n].depth + 1),
        };
        out.push(Message {
            id: row.id.clone(),
            time: row.time,
            from: row.from.clone(),
            subject: row.subject.clone(),
            parent,
            depth,
        });
    }
    out
}

/// The whole thread of the mail `id`: the mail that starts it first, every
/// answer after the mail it answers. `None` when the day has no such mail.
pub fn thread(rows: &[Row], id: &str) -> Option<Vec<Message>> {
    let at = rows.iter().position(|row| row.id == id)?;
    Some(messages(&rows[thread_range(rows, at)]))
}

/// The mails that start the threads of a day.
pub fn starts(rows: &[Row]) -> impl Iterator<Item = &Row> {
    rows.iter().filter(|row| !matches!(row.link, Link::Up(_)))
}

/// A shard that maps hashes to days: `<hex digits> <day>` per row, sorted.
/// `digits` leading hex digits of each hash are left out because the
/// shard's place implies them.
pub fn write_days(pairs: &[(u64, i64)], digits: u32) -> String {
    let mut out = String::new();
    for (hash, day) in pairs {
        let hex = format!("{hash:016x}");
        out.push_str(&format!("{} {day}\n", &hex[digits as usize..]));
    }
    out
}

/// The days a hash shard gives for `hash`, in the order written. `None`
/// when the shard is malformed.
pub fn find_days(text: &str, hash: u64, digits: u32) -> Option<Vec<i64>> {
    let hex = format!("{hash:016x}");
    let want = &hex[digits as usize..];
    let mut days = Vec::new();
    for line in text.lines() {
        let (key, day) = line.split_once(' ')?;
        let lower_hex = key.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        if key.len() != want.len() || !lower_hex {
            return None;
        }
        let day = number(day)?;
        if key == want {
            days.push(day);
        }
    }
    Some(days)
}

/// Where a shard lies in `mail.pack`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub offset: u64,
    /// Bytes in the pack. 0 means the shard is empty and nothing is stored.
    pub packed: usize,
    /// Bytes after decompression.
    pub size: usize,
}

/// One archive epoch the index was built from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    /// The list's name in the archive, such as `lkml`.
    pub list: String,
    pub epoch: u32,
    /// The newest commit of the epoch that the index has seen.
    pub head: String,
    /// How many mails the epoch gave.
    pub mails: usize,
}

/// The root of the index. The pack holds the day shards in ascending order
/// of day, then the ID shards, then the series shards.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Root {
    pub messages: usize,
    pub threads: usize,
    /// Mails older than this Unix time were left out. 0 for no limit.
    pub since: i64,
    pub sources: Vec<Source>,
    /// (day, packed, size) per day that starts a thread, ascending.
    pub days: Vec<(i64, usize, usize)>,
    pub id_digits: u32,
    /// (packed, size) per ID shard; 16^`id_digits` of them.
    pub ids: Vec<(usize, usize)>,
    pub series_digits: u32,
    /// (packed, size) per series shard; 16^`series_digits` of them.
    pub series: Vec<(usize, usize)>,
}

fn list_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        && !name.starts_with(['.', '-'])
}

fn commit_id(id: &str) -> bool {
    id.len() == 40 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl Source {
    pub fn valid(&self) -> bool {
        list_name(&self.list) && commit_id(&self.head)
    }
}

impl Root {
    fn sized(&self) -> bool {
        let fits = |digits: u32, len: usize| digits <= MAX_DIGITS && len == 1usize << (4 * digits);
        fits(self.id_digits, self.ids.len())
            && fits(self.series_digits, self.series.len())
            && self.days.windows(2).all(|pair| pair[0].0 < pair[1].0)
            && self.sources.iter().all(Source::valid)
            && self.packed().try_fold(0u64, u64::checked_add).is_some()
    }

    /// The length in the pack of every shard, in pack order.
    fn packed(&self) -> impl Iterator<Item = u64> + '_ {
        let days = self.days.iter().map(|&(_, packed, _)| packed as u64);
        let rest = self.ids.iter().chain(&self.series).map(|&(p, _)| p as u64);
        days.chain(rest)
    }

    /// Bytes in the pack.
    pub fn pack_len(&self) -> u64 {
        self.packed().sum()
    }

    pub fn write(&self) -> Option<String> {
        if !self.sized() {
            return None;
        }
        let mut out = format!(
            "kex-mail {FORMAT}\nmessages {}\nthreads {}\nsince {}\n",
            self.messages, self.threads, self.since
        );
        for s in &self.sources {
            out.push_str(&format!(
                "source {} {} {} {}\n",
                s.list, s.epoch, s.head, s.mails
            ));
        }
        out.push_str(&format!(
            "days {}\nids {}\nseries {}\n",
            self.days.len(),
            self.id_digits,
            self.series_digits
        ));
        for (day, packed, size) in &self.days {
            out.push_str(&format!("{day} {packed} {size}\n"));
        }
        for (packed, size) in self.ids.iter().chain(&self.series) {
            out.push_str(&format!("{packed} {size}\n"));
        }
        Some(out)
    }

    pub fn parse(text: &str) -> Option<Root> {
        let mut lines = text.lines().peekable();
        if lines.next()? != format!("kex-mail {FORMAT}") {
            return None;
        }
        let mut named = |name: &str| -> Option<i64> {
            let (key, value) = lines.next()?.split_once(' ')?;
            (key == name).then(|| number(value)).flatten()
        };
        let mut root = Root {
            messages: usize::try_from(named("messages")?).ok()?,
            threads: usize::try_from(named("threads")?).ok()?,
            since: named("since")?,
            ..Root::default()
        };
        while let Some(rest) = lines.peek().and_then(|l| l.strip_prefix("source ")) {
            let mut words = rest.split(' ');
            root.sources.push(Source {
                list: words.next()?.into(),
                epoch: u32::try_from(number(words.next()?)?).ok()?,
                head: words.next()?.into(),
                mails: count(words.next()?)?,
            });
            if words.next().is_some() {
                return None;
            }
            lines.next();
        }
        let mut named = |name: &str| -> Option<usize> {
            let (key, value) = lines.next()?.split_once(' ')?;
            (key == name).then(|| count(value)).flatten()
        };
        let days = named("days")?;
        root.id_digits = u32::try_from(named("ids")?).ok()?;
        root.series_digits = u32::try_from(named("series")?).ok()?;
        if root.id_digits > MAX_DIGITS || root.series_digits > MAX_DIGITS {
            return None;
        }
        let pair = |words: &mut std::str::Split<'_, char>| -> Option<(usize, usize)> {
            let pair = (count(words.next()?)?, count(words.next()?)?);
            // An empty shard takes no bytes; any other takes some.
            ((pair.0 == 0) == (pair.1 == 0) && pair.1 <= MAX_SHARD && words.next().is_none())
                .then_some(pair)
        };
        for _ in 0..days {
            let mut words = lines.next()?.split(' ');
            let day = number(words.next()?)?;
            let (packed, size) = pair(&mut words)?;
            root.days.push((day, packed, size));
        }
        for _ in 0..1usize << (4 * root.id_digits) {
            root.ids.push(pair(&mut lines.next()?.split(' '))?);
        }
        for _ in 0..1usize << (4 * root.series_digits) {
            root.series.push(pair(&mut lines.next()?.split(' '))?);
        }
        (lines.next().is_none() && root.sized()).then_some(root)
    }

    fn days_len(&self) -> u64 {
        self.days.iter().map(|&(_, packed, _)| packed as u64).sum()
    }

    /// The shard of the threads that started on `day`.
    pub fn day_shard(&self, day: i64) -> Option<Span> {
        let at = self.days.binary_search_by_key(&day, |&(d, _, _)| d).ok()?;
        let offset = self.days[..at].iter().map(|&(_, p, _)| p as u64).sum();
        let (_, packed, size) = self.days[at];
        (packed > 0).then_some(Span {
            offset,
            packed,
            size,
        })
    }

    fn hashed(table: &[(usize, usize)], before: u64, at: usize) -> Option<Span> {
        let &(packed, size) = table.get(at)?;
        let offset = before + table[..at].iter().map(|&(p, _)| p as u64).sum::<u64>();
        (packed > 0).then_some(Span {
            offset,
            packed,
            size,
        })
    }

    /// The shard that says on which day the thread of the mail `id` started.
    /// `None` when that shard is empty, so the index has no such mail.
    pub fn id_shard(&self, id: &str) -> Option<Span> {
        Self::hashed(&self.ids, self.days_len(), slot(hash(id), self.id_digits))
    }

    /// The shard that says on which days the versions of a series started.
    pub fn series_shard(&self, series: u64) -> Option<Span> {
        let before = self.days_len() + self.ids.iter().map(|&(p, _)| p as u64).sum::<u64>();
        Self::hashed(&self.series, before, slot(series, self.series_digits))
    }

    /// Every shard in pack order.
    pub fn spans(&self) -> impl Iterator<Item = Span> + '_ {
        let days = self.days.iter().map(|&(_, packed, size)| (packed, size));
        let rest = self.ids.iter().chain(&self.series).copied();
        days.chain(rest)
            .scan(0u64, |offset, (packed, size)| {
                let span = Span {
                    offset: *offset,
                    packed,
                    size,
                };
                *offset += packed as u64;
                Some(span)
            })
            .filter(|span| span.packed > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(time: i64, link: Link, id: &str) -> Row {
        Row {
            time,
            link,
            id: id.into(),
            from: format!("{id} <{id}>"),
            subject: format!("about {id}"),
        }
    }

    fn sample() -> Vec<Row> {
        vec![
            row(100, Link::Root, "a@x"),
            row(110, Link::Up(1), "b@x"),
            row(130, Link::Up(1), "c@x"),
            row(120, Link::Up(3), "d@x"),
            row(90, Link::Missing("gone@x".into()), "e@x"),
            row(95, Link::Up(1), "f@x"),
            row(-5, Link::Root, "g@x"),
        ]
    }

    #[test]
    fn hashes_and_slots() {
        assert_eq!(hash(""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(hash("a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(slot(0xabcd_0000_0000_0000, 0), 0);
        assert_eq!(slot(0xabcd_0000_0000_0000, 1), 0xa);
        assert_eq!(slot(0xabcd_0000_0000_0000, 3), 0xabc);
        assert_eq!(slot(u64::MAX, MAX_DIGITS), (1 << 20) - 1);
    }

    #[test]
    fn records_read_back() {
        let full = Record {
            time: -3,
            id: "a@x".into(),
            parent: Some("p@x".into()),
            from: "A <a@x>".into(),
            subject: "tabs are\u{a0}gone".into(),
        };
        let bare = Record {
            parent: None,
            from: String::new(),
            subject: String::new(),
            ..full.clone()
        };
        for record in [full.clone(), bare] {
            let line = record.write().expect("writes");
            assert_eq!(Record::parse(&line), Some(record));
        }
        for bad in [
            Record {
                id: "no at".into(),
                ..full.clone()
            },
            Record {
                parent: Some("x".into()),
                ..full.clone()
            },
            Record {
                from: "a\tb".into(),
                ..full.clone()
            },
            Record {
                subject: "a\nb".into(),
                ..full.clone()
            },
        ] {
            assert_eq!(bad.write(), None);
        }
        for bad in [
            "",
            "1\ta@x",
            "x\ta@x\t\t\t",
            "1\tax\t\t\t",
            "1\ta@x\tp\t\t",
            "01\ta@x\t\t\t",
            "1\ta@x\t\t\t\u{1}",
            "1\ta@x\t\t\u{1}\t",
        ] {
            assert_eq!(Record::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn day_shards_read_back() {
        let rows = sample();
        let text = write_day(&rows).expect("writes");
        assert!(text.starts_with("100 - a@x\ta@x <a@x>\tabout a@x\n110 1 b@x\t"));
        assert!(text.contains("\n90 ^gone@x e@x\t"));
        assert_eq!(parse_day(&text), Some(rows));
        assert_eq!(parse_day(""), Some(Vec::new()));
    }

    #[test]
    fn day_shards_reject_links_that_leave_the_thread() {
        let up = |n| row(1, Link::Up(n), "b@x");
        assert_eq!(write_day(&[up(1)]), None);
        assert_eq!(write_day(&[row(1, Link::Root, "a@x"), up(0)]), None);
        assert_eq!(write_day(&[row(1, Link::Root, "a@x"), up(2)]), None);
        assert_eq!(
            write_day(&[row(1, Link::Root, "a@x"), row(1, Link::Root, "c@x"), up(2)]),
            None
        );
        assert_eq!(
            write_day(&[row(1, Link::Missing("bad".into()), "a@x")]),
            None
        );
        assert_eq!(write_day(&[row(1, Link::Root, "bad")]), None);
        for bad in [
            "1 1 b@x\t\t\n",
            "1 - a@x\t\t\n1 0 b@x\t\t\n",
            "1 - a@x\t\t\n1 2 b@x\t\t\n",
            "1 - a@x\t\t\n1 - c@x\t\t\n1 2 b@x\t\t\n",
            "1 - a@x\t\n",
            "1 - a@x\n",
            "1 ^bad a@x\t\t\n",
            "1 -  a@x\t\t\n",
            "x - a@x\t\t\n",
            "1 +1 a@x\t\t\n",
        ] {
            assert_eq!(parse_day(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn threads_come_out_whole_with_depths() {
        let rows = sample();
        for id in ["a@x", "b@x", "c@x", "d@x"] {
            let thread = thread(&rows, id).expect("found");
            let shape: Vec<_> = thread
                .iter()
                .map(|m| (m.id.as_str(), m.depth, m.parent.as_deref()))
                .collect();
            assert_eq!(
                shape,
                [
                    ("a@x", 0, None),
                    ("b@x", 1, Some("a@x")),
                    ("c@x", 2, Some("b@x")),
                    ("d@x", 1, Some("a@x")),
                ]
            );
        }
        let thread_e = thread(&rows, "f@x").expect("found");
        assert_eq!(thread_e[0].parent.as_deref(), Some("gone@x"));
        assert_eq!((thread_e.len(), thread_e[1].depth), (2, 1));
        assert_eq!(thread(&rows, "g@x").expect("found").len(), 1);
        assert_eq!(thread(&rows, "gone@x"), None);
        let ids: Vec<_> = starts(&rows).map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["a@x", "e@x", "g@x"]);
    }

    #[test]
    fn hash_shards_find_days() {
        let pairs = [
            (0xab00_0000_0000_0001, 7),
            (0xab00_0000_0000_0001, 9),
            (0xabff_ffff_ffff_ffff, -2),
        ];
        let text = write_days(&pairs, 2);
        assert_eq!(
            text,
            "00000000000001 7\n00000000000001 9\nffffffffffffff -2\n"
        );
        assert_eq!(find_days(&text, 0xab00_0000_0000_0001, 2), Some(vec![7, 9]));
        assert_eq!(find_days(&text, 0xabff_ffff_ffff_ffff, 2), Some(vec![-2]));
        assert_eq!(find_days(&text, 0xab00_0000_0000_0002, 2), Some(vec![]));
        assert_eq!(find_days("", 1, 0), Some(vec![]));
        for bad in [
            "0001 7\n",
            "0000000000000G 7\n",
            "00000000000001 x\n",
            "00000000000001\n",
        ] {
            assert_eq!(find_days(bad, 0xab00_0000_0000_0001, 2), None, "{bad:?}");
        }
    }

    fn root() -> Root {
        Root {
            messages: 9,
            threads: 4,
            since: 0,
            sources: vec![Source {
                list: "lkml".into(),
                epoch: 18,
                head: "a".repeat(40),
                mails: 9,
            }],
            days: vec![(-1, 10, 30), (19_000, 20, 50), (19_002, 5, 6)],
            id_digits: 1,
            ids: (0..16)
                .map(|n| if n == 3 { (0, 0) } else { (n + 1, 2 * n + 2) })
                .collect(),
            series_digits: 0,
            series: vec![(7, 8)],
        }
    }

    #[test]
    fn roots_read_back_and_place_shards() {
        let root = root();
        let text = root.write().expect("writes");
        assert_eq!(Root::parse(&text), Some(root.clone()));
        assert_eq!(
            root.day_shard(19_000),
            Some(Span {
                offset: 10,
                packed: 20,
                size: 50
            })
        );
        assert_eq!(root.day_shard(19_001), None);
        // IDs follow the 35 bytes of days; slot 0 is first.
        let id = (0..)
            .map(|n| format!("{n}@x"))
            .find(|id| slot(hash(id), 1) == 2)
            .expect("some");
        assert_eq!(
            root.id_shard(&id),
            Some(Span {
                offset: 35 + 1 + 2,
                packed: 3,
                size: 6
            })
        );
        let id = (0..)
            .map(|n| format!("{n}@x"))
            .find(|id| slot(hash(id), 1) == 3)
            .expect("some");
        assert_eq!(root.id_shard(&id), None);
        let ids: u64 = root.ids.iter().map(|&(p, _)| p as u64).sum();
        assert_eq!(
            root.series_shard(5),
            Some(Span {
                offset: 35 + ids,
                packed: 7,
                size: 8
            })
        );
        assert_eq!(root.pack_len(), 35 + ids + 7);
        let spans: Vec<_> = root.spans().collect();
        assert_eq!(spans.len(), 3 + 15 + 1);
        assert_eq!(
            spans.last().map(|s| s.offset + s.packed as u64),
            Some(root.pack_len())
        );
        assert!(
            spans
                .windows(2)
                .all(|w| w[0].offset + w[0].packed as u64 <= w[1].offset)
        );
    }

    #[test]
    fn roots_reject_malformed_text() {
        let good = root().write().expect("writes");
        assert!(Root::parse(&good).is_some());
        for (from, to) in [
            ("kex-mail 1", "kex-mail 2"),
            ("messages 9", "messages -9"),
            ("messages 9", "messages 09"),
            ("since 0\n", ""),
            ("source lkml 18", "source .lkml 18"),
            (&"a".repeat(40), &"A".repeat(40)),
            (" 9\ndays", " 9 1\ndays"),
            ("days 3", "days 4"),
            ("days 3", "days 2"),
            ("ids 1", "ids 6"),
            ("ids 1", "ids 0"),
            ("19000 20 50", "-2 20 50"),
            ("19000 20 50", "19000 0 50"),
            ("19000 20 50", "19000 20 0"),
            ("19000 20 50", "19000 20 50 1"),
            ("19000 20 50", "19000 20 67108865"),
            ("\n7 8\n", "\n7 8\n1 1\n"),
        ] {
            assert!(good.contains(from), "{from}");
            assert_eq!(
                Root::parse(&good.replacen(from, to, 1)),
                None,
                "{from} -> {to}"
            );
        }
        // Three shards whose lengths do not add up in 64 bits.
        let huge = i64::MAX.to_string();
        let mut long = good.clone();
        for packed in ["10", "20", "5"] {
            long = long.replacen(&format!(" {packed} "), &format!(" {huge} "), 1);
        }
        assert_ne!(long, good);
        assert_eq!(Root::parse(&long), None);
        let mut bad = root();
        bad.ids.pop();
        assert_eq!(bad.write(), None);
        let mut bad = root();
        bad.days.swap(0, 1);
        assert_eq!(bad.write(), None);
    }
}
