//! The text formats of the history index: shards and the root.
//!
//! A shard is lines of text. The first character of a line says what it is:
//!
//! ```text
//! C <commit> <author time> <author>\t<subject>   a commit; the lines up to the next C belong to it
//! L <message-id>                                 one relation of that commit, see [`Kind`]
//! T <status> <path>                              a path the commit changed (A, M, D or T)
//! + <count>                                      changed paths left out of the T lines
//! P <total> <n>,<n>,... <path>                   the commits that changed a path, newest first,
//!                                                as positions in this shard's C lines
//! A <mainline commit> <commit>                   <commit> is a backport of <mainline commit>
//! ```
//!
//! A mail shard has one line per Message-ID: `<message-id> <commit> ...`.

use std::fmt::Write;

/// How a commit relates to a mail, a URL or another commit.
///
/// The index stores only these kinds. Each one is read mechanically from the
/// commit message, or is the reverse of one that is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// `Link:` naming a mail.
    Link,
    /// A `Link:` of the mainline commit this commit backports.
    UpstreamLink,
    /// `Link:` naming any other web page.
    WebLink,
    /// `Closes:` naming a mail.
    Closes,
    /// `Closes:` naming any other web page.
    ClosesUrl,
    /// `Fixes:`.
    Fixes,
    /// The reverse of [`Kind::Fixes`].
    FixedBy,
    /// `This reverts commit <id>`.
    Reverts,
    /// The reverse of [`Kind::Reverts`].
    RevertedBy,
    /// `commit <id> upstream.` in a stable commit.
    BackportOf,
}

/// What the target of a relation is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// A Message-ID.
    Mail,
    /// An http or https URL.
    Url,
    /// A commit ID: 40 hex digits, or fewer when the index does not hold the
    /// commit the message names.
    Commit,
}

impl Kind {
    pub const ALL: [Kind; 10] = [
        Kind::Link,
        Kind::UpstreamLink,
        Kind::WebLink,
        Kind::Closes,
        Kind::ClosesUrl,
        Kind::Fixes,
        Kind::FixedBy,
        Kind::Reverts,
        Kind::RevertedBy,
        Kind::BackportOf,
    ];

    /// The character that starts the relation's line in a shard.
    pub fn tag(self) -> char {
        match self {
            Kind::Link => 'L',
            Kind::UpstreamLink => 'l',
            Kind::WebLink => 'W',
            Kind::Closes => 'X',
            Kind::ClosesUrl => 'x',
            Kind::Fixes => 'F',
            Kind::FixedBy => 'f',
            Kind::Reverts => 'R',
            Kind::RevertedBy => 'r',
            Kind::BackportOf => 'U',
        }
    }

    pub fn from_tag(tag: char) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.tag() == tag)
    }

    /// The name shown to people and written by `kex --json`.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Link | Kind::UpstreamLink | Kind::WebLink => "link",
            Kind::Closes | Kind::ClosesUrl => "closes",
            Kind::Fixes => "fixes",
            Kind::FixedBy => "fixed-by",
            Kind::Reverts => "reverts",
            Kind::RevertedBy => "reverted-by",
            Kind::BackportOf => "backport-of",
        }
    }

    pub fn target(self) -> Target {
        match self {
            Kind::Link | Kind::UpstreamLink | Kind::Closes => Target::Mail,
            Kind::WebLink | Kind::ClosesUrl => Target::Url,
            _ => Target::Commit,
        }
    }
}

/// One relation of a commit.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Ref {
    pub kind: Kind,
    pub target: String,
}

/// A path a commit changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Touch {
    /// `A` added, `M` modified, `D` deleted, `T` type changed.
    pub status: char,
    pub path: String,
}

/// A commit as the index stores it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Commit {
    /// 40 lowercase hex digits.
    pub id: String,
    /// Author time in seconds since 1970-01-01 UTC.
    pub time: i64,
    pub author: String,
    pub subject: String,
    pub refs: Vec<Ref>,
    pub paths: Vec<Touch>,
    /// Changed paths that `paths` leaves out.
    pub more_paths: usize,
}

impl Commit {
    /// The Message-IDs of the mails this commit links to, without repeats.
    pub fn mails(&self) -> Vec<&str> {
        let mut ids: Vec<&str> = Vec::new();
        for r in &self.refs {
            if r.kind.target() == Target::Mail && !ids.contains(&r.target.as_str()) {
                ids.push(&r.target);
            }
        }
        ids
    }
}

/// The commits that changed one path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathLog {
    pub path: String,
    /// How many indexed commits changed the path. `commits` holds the newest.
    pub total: usize,
    /// Positions in [`Shard::commits`], newest first.
    pub commits: Vec<usize>,
}

/// One parsed shard.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Shard {
    pub commits: Vec<Commit>,
    pub paths: Vec<PathLog>,
    /// (mainline commit, the commit here that backports it).
    pub aliases: Vec<(String, String)>,
}

/// Whether `id` is 40 lowercase hex digits.
pub fn full_id(id: &str) -> bool {
    id.len() == 40 && hex(id)
}

/// Whether `s` is lowercase hex digits only.
pub fn hex(s: &str) -> bool {
    s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn one_line(s: &str) -> bool {
    !s.contains(['\n', '\r'])
}

/// A number as the writers print it: digits after at most one `-`, with no
/// zero before them and no `-0`.
fn number<T: std::str::FromStr>(s: &str) -> Option<T> {
    let digits = s.strip_prefix('-').unwrap_or(s);
    let plain =
        digits.bytes().all(|b| b.is_ascii_digit()) && !(digits.starts_with('0') && s != "0");
    s.parse().ok().filter(|_| plain)
}

impl Shard {
    /// Writes the shard. Returns `None` when a field cannot be written
    /// without changing how the text reads back.
    pub fn write(&self) -> Option<String> {
        let mut out = String::new();
        for c in &self.commits {
            let ok = full_id(&c.id)
                && one_line(&c.author)
                && !c.author.contains('\t')
                && one_line(&c.subject);
            if !ok {
                return None;
            }
            let _ = writeln!(out, "C {} {} {}\t{}", c.id, c.time, c.author, c.subject);
            for r in &c.refs {
                if r.target.is_empty() || !one_line(&r.target) {
                    return None;
                }
                let _ = writeln!(out, "{} {}", r.kind.tag(), r.target);
            }
            for t in &c.paths {
                if !matches!(t.status, 'A' | 'M' | 'D' | 'T') || !one_line(&t.path) {
                    return None;
                }
                let _ = writeln!(out, "T {} {}", t.status, t.path);
            }
            if c.more_paths > 0 {
                let _ = writeln!(out, "+ {}", c.more_paths);
            }
        }
        for p in &self.paths {
            let ok = one_line(&p.path)
                && !p.commits.is_empty()
                && p.commits.len() <= p.total
                && p.commits.iter().all(|&n| n < self.commits.len());
            if !ok {
                return None;
            }
            let _ = write!(out, "P {} ", p.total);
            for (i, n) in p.commits.iter().enumerate() {
                let _ = write!(out, "{}{n}", if i > 0 { "," } else { "" });
            }
            let _ = writeln!(out, " {}", p.path);
        }
        for (from, to) in &self.aliases {
            if !full_id(from) || !full_id(to) {
                return None;
            }
            let _ = writeln!(out, "A {from} {to}");
        }
        Some(out)
    }

    /// Reads a shard. Returns `None` unless every line is well formed.
    pub fn parse(text: &str) -> Option<Shard> {
        let mut shard = Shard::default();
        for line in text.lines() {
            let (tag, rest) = line.split_once(' ')?;
            let mut tag_chars = tag.chars();
            let (tag, None) = (tag_chars.next()?, tag_chars.next()) else {
                return None;
            };
            match tag {
                'C' => {
                    let mut parts = rest.splitn(3, ' ');
                    let (id, time, names) = (parts.next()?, parts.next()?, parts.next()?);
                    let (author, subject) = names.split_once('\t')?;
                    if !full_id(id) || !shard.paths.is_empty() || !shard.aliases.is_empty() {
                        return None;
                    }
                    shard.commits.push(Commit {
                        id: id.into(),
                        time: number(time)?,
                        author: author.into(),
                        subject: subject.into(),
                        ..Commit::default()
                    });
                }
                'T' => {
                    let commit = shard.commits.last_mut()?;
                    let (status, path) = rest.split_once(' ')?;
                    let status = match status {
                        "A" => 'A',
                        "M" => 'M',
                        "D" => 'D',
                        "T" => 'T',
                        _ => return None,
                    };
                    if !shard.paths.is_empty()
                        || !shard.aliases.is_empty()
                        || commit.more_paths != 0
                    {
                        return None;
                    }
                    commit.paths.push(Touch {
                        status,
                        path: path.into(),
                    });
                }
                '+' => {
                    let commit = shard.commits.last_mut()?;
                    if commit.more_paths != 0
                        || !shard.paths.is_empty()
                        || !shard.aliases.is_empty()
                    {
                        return None;
                    }
                    commit.more_paths = number(rest).filter(|&n: &usize| n > 0)?;
                }
                'P' => {
                    let mut parts = rest.splitn(3, ' ');
                    let (total, list, path) = (parts.next()?, parts.next()?, parts.next()?);
                    let total: usize = number(total)?;
                    let commits = list
                        .split(',')
                        .map(|n| number(n).filter(|&n: &usize| n < shard.commits.len()))
                        .collect::<Option<Vec<usize>>>()?;
                    if commits.len() > total || !shard.aliases.is_empty() {
                        return None;
                    }
                    shard.paths.push(PathLog {
                        path: path.into(),
                        total,
                        commits,
                    });
                }
                'A' => {
                    let (from, to) = rest.split_once(' ')?;
                    if !full_id(from) || !full_id(to) {
                        return None;
                    }
                    shard.aliases.push((from.into(), to.into()));
                }
                tag => {
                    let kind = Kind::from_tag(tag)?;
                    let commit = shard.commits.last_mut()?;
                    let started_paths = !commit.paths.is_empty() || commit.more_paths != 0;
                    let later = !shard.paths.is_empty() || !shard.aliases.is_empty();
                    if rest.is_empty() || started_paths || later {
                        return None;
                    }
                    commit.refs.push(Ref {
                        kind,
                        target: rest.into(),
                    });
                }
            }
        }
        Some(shard)
    }

    /// The log of exactly `path`, when this shard holds it.
    pub fn path(&self, path: &str) -> Option<&PathLog> {
        self.paths.iter().find(|p| p.path == path)
    }

    /// The commits whose ID starts with `prefix`.
    pub fn commits_with_prefix(&self, prefix: &str) -> Vec<&Commit> {
        self.commits
            .iter()
            .filter(|c| c.id.starts_with(prefix))
            .collect()
    }

    /// The commits here that backport a mainline commit whose ID starts with
    /// `prefix`, as (mainline commit, backport).
    pub fn backports_of(&self, prefix: &str) -> Vec<(&str, &str)> {
        self.aliases
            .iter()
            .filter(|(from, _)| from.starts_with(prefix))
            .map(|(from, to)| (from.as_str(), to.as_str()))
            .collect()
    }
}

/// Writes a mail shard from (Message-ID, commits) rows.
pub fn write_mails(rows: &[(&str, Vec<&str>)]) -> Option<String> {
    let mut out = String::new();
    for (id, commits) in rows {
        if !crate::lore::valid(id) || commits.is_empty() || !commits.iter().all(|c| full_id(c)) {
            return None;
        }
        out.push_str(id);
        for c in commits {
            out.push(' ');
            out.push_str(c);
        }
        out.push('\n');
    }
    Some(out)
}

/// Reads a mail shard and returns the commits that link to `id`.
/// `None` means the shard is malformed; an empty list means no commit links
/// to the mail.
pub fn find_mail<'a>(text: &'a str, id: &str) -> Option<Vec<&'a str>> {
    let mut found = Vec::new();
    for line in text.lines() {
        let mut words = line.split(' ');
        let key = words.next()?;
        let mut count = 0;
        for commit in words {
            if !full_id(commit) {
                return None;
            }
            count += 1;
            if key == id {
                found.push(commit);
            }
        }
        if key.is_empty() || count == 0 {
            return None;
        }
    }
    Some(found)
}

/// Which mail shard holds `id` when there are `count` of them (FNV-1a).
pub fn mail_slot(id: &str, count: usize) -> usize {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in id.bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    (hash % count.max(1) as u64) as usize
}

/// Where one shard lies in `history.pack`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Span {
    pub offset: usize,
    /// Compressed length in bytes. Zero means the shard is empty.
    pub packed: usize,
    /// Length after decompression, in bytes.
    pub size: usize,
}

/// Version of the formats in this module.
pub const FORMAT: u32 = 1;
/// Largest shard a reader accepts after decompression, in bytes.
pub const MAX_SHARD: usize = 64 * 1024 * 1024;
/// Shortest commit ID prefix a reader looks up.
pub const MIN_PREFIX: usize = 7;

/// The root of the index: what it covers and where each shard is.
///
/// ```text
/// kex-history 1
/// commit <id>          the release the index was built for
/// base <id>|-          commits reachable from base are left out; - means none are
/// commits <count>
/// mails <count>        distinct Message-IDs
/// per-path <count>     at most this many commits are listed per path
/// digits <count>       commit shards are chosen by this many leading hex digits
/// P <packed> <size> <first path>   one per path shard, in path order
/// C <packed> <size>                16^digits of them, in prefix order
/// M <packed> <size>                one per mail shard
/// ```
///
/// Shards lie in the pack in the order of these lines, each right after the
/// one before.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Root {
    pub commit: String,
    pub base: Option<String>,
    pub commits: usize,
    pub mails: usize,
    pub per_path: usize,
    pub digits: usize,
    /// (first path, where), sorted by path bytes.
    pub path_shards: Vec<(String, Span)>,
    pub commit_shards: Vec<Span>,
    pub mail_shards: Vec<Span>,
}

impl Root {
    /// Every shard in pack order.
    pub fn spans(&self) -> impl Iterator<Item = Span> + '_ {
        (self.path_shards.iter().map(|(_, s)| *s))
            .chain(self.commit_shards.iter().copied())
            .chain(self.mail_shards.iter().copied())
    }

    /// Length of the pack in bytes.
    pub fn pack_len(&self) -> usize {
        self.spans().map(|s| s.packed).sum()
    }

    /// Writes the root. The offsets in the spans are ignored; a reader
    /// recomputes them from the lengths.
    pub fn write(&self) -> Option<String> {
        let ok = full_id(&self.commit)
            && self.base.as_deref().is_none_or(full_id)
            && (1..=5).contains(&self.digits)
            && self.commit_shards.len() == 1 << (4 * self.digits)
            && !self.mail_shards.is_empty()
            && self.path_shards.iter().all(|(p, _)| one_line(p))
            && self.path_shards.windows(2).all(|w| w[0].0 < w[1].0);
        if !ok {
            return None;
        }
        let mut out = format!(
            "kex-history {FORMAT}\ncommit {}\nbase {}\ncommits {}\nmails {}\nper-path {}\ndigits {}\n",
            self.commit,
            self.base.as_deref().unwrap_or("-"),
            self.commits,
            self.mails,
            self.per_path,
            self.digits
        );
        for (path, s) in &self.path_shards {
            let _ = writeln!(out, "P {} {} {path}", s.packed, s.size);
        }
        for s in &self.commit_shards {
            let _ = writeln!(out, "C {} {}", s.packed, s.size);
        }
        for s in &self.mail_shards {
            out.push_str(&format!("M {} {}\n", s.packed, s.size));
        }
        Some(out)
    }

    /// Reads a root. Returns `None` unless every line is well formed, the
    /// shard counts match the header and no offset overflows.
    pub fn parse(text: &str) -> Option<Root> {
        let mut lines = text.lines();
        let mut field = |name: &str| lines.next()?.strip_prefix(name)?.strip_prefix(' ');
        if number::<u32>(field("kex-history")?)? != FORMAT {
            return None;
        }
        let commit = field("commit")?;
        let base = field("base")?;
        let mut root = Root {
            commit: commit.into(),
            base: (base != "-").then(|| base.into()),
            commits: number(field("commits")?)?,
            mails: number(field("mails")?)?,
            per_path: number(field("per-path")?)?,
            digits: number(field("digits")?)?,
            ..Root::default()
        };
        if !full_id(commit) || !root.base.as_deref().is_none_or(full_id) {
            return None;
        }
        if !(1..=5).contains(&root.digits) {
            return None;
        }
        let mut offset = 0usize;
        let mut stage = 0;
        for line in lines {
            let (tag, rest) = line.split_once(' ')?;
            let mut parts = rest.splitn(3, ' ');
            let packed: usize = number(parts.next()?)?;
            let size: usize = number(parts.next()?)?;
            if size > MAX_SHARD || (packed == 0) != (size == 0) {
                return None;
            }
            let span = Span {
                offset,
                packed,
                size,
            };
            offset = offset.checked_add(packed)?;
            let (at, path) = match tag {
                "P" => (0, Some(parts.next()?)),
                "C" => (1, parts.next()),
                "M" => (2, parts.next()),
                _ => return None,
            };
            if at < stage || (at != 0 && path.is_some()) {
                return None;
            }
            stage = at;
            match (at, path) {
                (0, Some(path)) => {
                    if root
                        .path_shards
                        .last()
                        .is_some_and(|(p, _)| p.as_str() >= path)
                    {
                        return None;
                    }
                    root.path_shards.push((path.into(), span));
                }
                (1, _) => root.commit_shards.push(span),
                _ => root.mail_shards.push(span),
            }
        }
        let complete =
            root.commit_shards.len() == 1 << (4 * root.digits) && !root.mail_shards.is_empty();
        complete.then_some(root)
    }

    /// The shard that holds the log of `path`, if any shard can.
    pub fn path_shard(&self, path: &str) -> Option<Span> {
        let after = self
            .path_shards
            .partition_point(|(first, _)| first.as_str() <= path);
        let span = self.path_shards.get(after.checked_sub(1)?)?.1;
        (span.packed > 0).then_some(span)
    }

    /// The shard that holds commits whose ID starts with `prefix`, which
    /// must be at least [`MIN_PREFIX`] lowercase hex digits. `None` when the
    /// prefix is not one, or when no commit starts that way.
    pub fn commit_shard(&self, prefix: &str) -> Option<Span> {
        if prefix.len() < MIN_PREFIX.max(self.digits) || prefix.len() > 40 || !hex(prefix) {
            return None;
        }
        let slot = usize::from_str_radix(&prefix[..self.digits], 16).ok()?;
        let span = *self.commit_shards.get(slot)?;
        (span.packed > 0).then_some(span)
    }

    /// The shard that lists the commits linking to the mail `id`.
    pub fn mail_shard(&self, id: &str) -> Option<Span> {
        let span = *self
            .mail_shards
            .get(mail_slot(id, self.mail_shards.len()))?;
        (span.packed > 0).then_some(span)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u8) -> String {
        format!("{n:02x}").repeat(20)
    }

    fn sample() -> Shard {
        Shard {
            commits: vec![
                Commit {
                    id: id(1),
                    time: 1_694_190_174,
                    author: "Thomas Gleixner".into(),
                    subject: "sched: Extract __schedule_loop()".into(),
                    refs: vec![
                        Ref {
                            kind: Kind::Link,
                            target: "a@b".into(),
                        },
                        Ref {
                            kind: Kind::Fixes,
                            target: id(2),
                        },
                        Ref {
                            kind: Kind::WebLink,
                            target: "https://example.org/x y".replace(' ', "%20"),
                        },
                    ],
                    paths: vec![
                        Touch {
                            status: 'M',
                            path: "kernel/sched/core.c".into(),
                        },
                        Touch {
                            status: 'A',
                            path: "a b\tc".into(),
                        },
                    ],
                    more_paths: 3,
                },
                Commit {
                    id: id(2),
                    time: -5,
                    author: String::new(),
                    subject: String::new(),
                    ..Commit::default()
                },
            ],
            paths: vec![PathLog {
                path: "kernel/sched/core.c".into(),
                total: 9,
                commits: vec![1, 0],
            }],
            aliases: vec![(id(9), id(1))],
        }
    }

    #[test]
    fn every_kind_has_its_own_tag() {
        for kind in Kind::ALL {
            assert_eq!(Kind::from_tag(kind.tag()), Some(kind));
            assert!(!"CTPA+".contains(kind.tag()));
        }
        assert_eq!(Kind::from_tag('C'), None);
    }

    #[test]
    fn shards_read_back_exactly() {
        let shard = sample();
        let text = shard.write().unwrap();
        assert_eq!(Shard::parse(&text), Some(shard.clone()));
        assert_eq!(Shard::parse(""), Some(Shard::default()));
        assert_eq!(shard.path("kernel/sched/core.c").unwrap().total, 9);
        assert!(shard.path("kernel/sched").is_none());
        assert_eq!(shard.commits_with_prefix("0101").len(), 1);
        assert_eq!(shard.commits_with_prefix("0").len(), 2);
        assert_eq!(
            shard.backports_of("0909"),
            [(id(9).as_str(), id(1).as_str())]
        );
        assert_eq!(shard.commits[0].mails(), ["a@b"]);
    }

    #[test]
    fn shards_that_would_not_read_back_are_not_written() {
        let broken: [fn(&mut Shard); 8] = [
            |s| s.commits[0].id = "xyz".into(),
            |s| s.commits[0].author = "a\tb".into(),
            |s| s.commits[0].subject = "a\nb".into(),
            |s| s.commits[0].refs[0].target = String::new(),
            |s| s.commits[0].paths[0].status = 'R',
            |s| s.paths[0].commits = vec![2],
            |s| s.paths[0].total = 1,
            |s| s.aliases[0].0 = "1".into(),
        ];
        for (n, change) in broken.into_iter().enumerate() {
            let mut shard = sample();
            change(&mut shard);
            assert_eq!(shard.write(), None, "case {n}");
        }
    }

    #[test]
    fn malformed_shards_are_rejected() {
        let a = id(1);
        for bad in [
            "x".to_string(),
            "C".to_string(),
            format!("C {a} 1 no-tab"),
            format!("C {} 1 a\tb", &a[..39]),
            format!("C {a} 01 a\tb"),
            format!("C {a} x a\tb"),
            "L a@b".to_string(),
            "T M path".to_string(),
            format!("C {a} 1 a\tb\nT R path"),
            format!("C {a} 1 a\tb\nT M"),
            format!("C {a} 1 a\tb\nT M p\nL a@b"),
            format!("C {a} 1 a\tb\n+ 0"),
            format!("C {a} 1 a\tb\n+ 1\n+ 1"),
            format!("C {a} 1 a\tb\n+ 1\nT M p"),
            format!("C {a} 1 a\tb\nZ what"),
            format!("C {a} 1 a\tb\nLL a@b"),
            format!("C {a} 1 a\tb\nL "),
            format!("C {a} 1 a\tb\nP 1 1 path"),
            format!("C {a} 1 a\tb\nP 1 0,0 path"),
            format!("C {a} 1 a\tb\nP 1 0"),
            format!("C {a} 1 a\tb\nP 1  path"),
            format!("C {a} 1 a\tb\nP 1 0 path\nC {a} 1 a\tb"),
            format!("C {a} 1 a\tb\nA {a} short"),
            format!("A {a} {a}\nC {a} 1 a\tb"),
        ] {
            assert_eq!(Shard::parse(&bad), None, "{bad:?}");
        }
    }

    #[test]
    fn mail_shards_find_every_commit_of_an_id() {
        let (a, b) = (id(1), id(2));
        let text = write_mails(&[("a@b", vec![&a, &b]), ("c@d", vec![&b])]).unwrap();
        assert_eq!(find_mail(&text, "a@b"), Some(vec![a.as_str(), b.as_str()]));
        assert_eq!(find_mail(&text, "c@d"), Some(vec![b.as_str()]));
        assert_eq!(find_mail(&text, "a@"), Some(vec![]));
        assert_eq!(find_mail("a@b", "a@b"), None);
        assert_eq!(find_mail("a@b short", "a@b"), None);
        assert_eq!(write_mails(&[("a b@c", vec![&a])]), None);
        assert_eq!(write_mails(&[("a@b", vec![])]), None);
        assert_eq!(mail_slot("a@b", 1), 0);
        assert_eq!(mail_slot("a@b", 0), 0);
        assert!(mail_slot("a@b", 16) < 16);
        assert_ne!(mail_slot("a@b", 1 << 20), mail_slot("a@c", 1 << 20));
    }

    fn root() -> Root {
        let span = |packed, size| Span {
            offset: 0,
            packed,
            size,
        };
        let mut commit_shards = vec![span(0, 0); 16];
        commit_shards[0xd] = span(7, 70);
        Root {
            commit: id(1),
            base: Some(id(2)),
            commits: 3,
            mails: 2,
            per_path: 200,
            digits: 1,
            path_shards: vec![
                ("b".into(), span(10, 100)),
                ("kernel/a b".into(), span(20, 200)),
            ],
            commit_shards,
            mail_shards: vec![span(5, 50), span(0, 0)],
        }
    }

    #[test]
    fn roots_read_back_with_running_offsets() {
        let text = root().write().unwrap();
        let got = Root::parse(&text).unwrap();
        assert_eq!(got.write().unwrap(), text);
        assert_eq!(got.pack_len(), 42);
        assert_eq!(got.path_shards[1].1.offset, 10);
        assert_eq!(got.commit_shards[0xd].offset, 30);
        assert_eq!(got.mail_shards[0].offset, 37);
        let mut last = 0;
        for span in got.spans() {
            assert_eq!(span.offset, last);
            last += span.packed;
        }
        let mut whole = root();
        whole.base = None;
        assert_eq!(Root::parse(&whole.write().unwrap()).unwrap().base, None);
    }

    #[test]
    fn roots_choose_the_shard_for_each_question() {
        let r = Root::parse(&root().write().unwrap()).unwrap();
        assert_eq!(r.path_shard("a"), None);
        assert_eq!(r.path_shard("b").unwrap().offset, 0);
        assert_eq!(r.path_shard("kernel/a").unwrap().offset, 0);
        assert_eq!(r.path_shard("kernel/a b").unwrap().offset, 10);
        assert_eq!(r.path_shard("zzz").unwrap().offset, 10);
        assert_eq!(r.commit_shard("de1474b").unwrap().offset, 30);
        assert_eq!(r.commit_shard(&"d".repeat(40)).unwrap().packed, 7);
        for bad in ["de1474", "DE1474B", "ge1474b", "", &"d".repeat(41)] {
            assert_eq!(r.commit_shard(bad), None, "{bad}");
        }
        assert_eq!(r.commit_shard("ae1474b"), None);
        let slot = mail_slot("a@b", 2);
        assert_eq!(r.mail_shard("a@b").is_some(), slot == 0);
    }

    #[test]
    fn malformed_roots_are_rejected() {
        let good = root().write().unwrap();
        assert!(Root::parse(&good).is_some());
        let edits: [(&str, &str); 12] = [
            ("kex-history 1", "kex-history 2"),
            ("kex-history 1", "kex-history 01"),
            ("commit 01", "commit 0g"),
            ("base 02", "base 0"),
            ("commits 3", "commits -3"),
            ("digits 1", "digits 0"),
            ("digits 1", "digits 2"),
            ("P 10 100 b", "P 10 100 z"),
            ("P 10 100 b", "P 0 100 b"),
            ("P 10 100 b", "P 10 99999999999 b"),
            ("C 7 70", "C 7 70 path"),
            ("M 5 50", "Q 5 50"),
        ];
        for (from, to) in edits {
            assert!(good.contains(from), "{from}");
            assert_eq!(Root::parse(&good.replacen(from, to, 1)), None, "{to}");
        }
        let reordered = good
            .replacen("M 5 50\n", "", 1)
            .replacen("C 0 0\n", "M 5 50\nC 0 0\n", 1);
        assert_eq!(Root::parse(&reordered), None);
        assert_eq!(Root::parse(&good.replace("M 5 50\nM 0 0\n", "")), None);
        let huge = good.replacen("P 10 100 b", &format!("P {} 1 b", usize::MAX), 1);
        assert_eq!(Root::parse(&huge), None);
        assert_eq!(Root::parse(""), None);
    }
}
