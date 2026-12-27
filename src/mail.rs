//! The history index in the browser: the Mailing list panel, and looking up
//! a commit or a mail from the search box.
//!
//! JavaScript fetches bytes; everything here decides which bytes are needed
//! and turns them into HTML.

use crate::catalog::encode;
use crate::render::{attr, bookmark, escape, icon, saved};
use crate::source::{Location, Tree};
use kex_history::index::{Commit, PathLog, Root, Shard, Span, find_mail, hex};
use kex_history::{iso_date, lore};
use std::fmt::Write;

/// Commits shown before the rest are folded away.
const SHOWN: usize = 20;
/// Shortest commit ID the search box looks up. Shorter hex words are far
/// more often numbers or identifiers.
const MIN_QUERY_ID: usize = 12;

fn text(bytes: Vec<u8>) -> Option<String> {
    String::from_utf8(bytes).ok()
}

fn slice(span: Span) -> String {
    format!("{}-{}", span.offset, span.offset + span.packed - 1)
}

/// The history index of one release, as far as it has been fetched.
#[derive(Default)]
pub struct History {
    root: Option<Root>,
    /// The path shard fetched last, with its offset in the pack.
    shard: Option<(usize, Shard)>,
    /// Where the first shard is in the pack of the published data, when
    /// the index is stored there and not in a pack of its own.
    first: Option<u64>,
    /// Commits that were looked up by ID, for the lines they changed last.
    /// `None` is a commit that this index does not hold.
    named: Vec<(String, Option<Commit>)>,
}

/// What the Mailing list panel can show for a file.
pub enum View<'a> {
    /// The release has no history index, or it has not arrived yet.
    Unindexed,
    /// The index has a shard for the file that has not been fetched.
    Loading,
    /// No indexed commit changed the file.
    Empty,
    Log(&'a Shard, &'a PathLog),
    /// The commits of a stable series and then those of the releases it
    /// continues, newest index first. The number is how many are listed.
    Joined(Vec<(&'a Shard, &'a PathLog)>, usize),
}

impl<'a> View<'a> {
    /// One view of a file from the views of the indexes that continue each
    /// other, newest first. An index that has nothing for the file is
    /// passed over. While an older index is still to be fetched, the
    /// commits of the newer ones are shown. `limit` is how many commits a
    /// file lists.
    pub fn join(views: Vec<View<'a>>, limit: usize) -> View<'a> {
        if matches!(views.first(), None | Some(View::Unindexed)) {
            return View::Unindexed;
        }
        let mut logs = Vec::new();
        for view in views {
            match view {
                View::Log(shard, log) => logs.push((shard, log)),
                View::Joined(more, _) => logs.extend(more),
                View::Loading if logs.is_empty() => return View::Loading,
                View::Loading => break,
                View::Unindexed | View::Empty => {}
            }
        }
        match logs.len() {
            0 => View::Empty,
            1 => View::Log(logs[0].0, logs[0].1),
            _ => View::Joined(logs, limit),
        }
    }

    /// The commits to list, newest first, and how many changed the file.
    fn commits(&self) -> Option<(Vec<&'a Commit>, usize)> {
        let (logs, limit) = match self {
            View::Log(shard, log) => (vec![(*shard, *log)], usize::MAX),
            View::Joined(logs, limit) => (logs.clone(), *limit),
            _ => return None,
        };
        let total = logs.iter().map(|(_, log)| log.total).sum();
        let listed = logs
            .iter()
            .flat_map(|(shard, log)| log.commits.iter().map(|&at| &shard.commits[at]));
        Some((listed.take(limit).collect(), total))
    }

    /// The commit `id` when a fetched shard of the file holds it.
    pub fn commit(&self, id: &str) -> Option<&'a Commit> {
        let find = |shard: &'a Shard| shard.commits.iter().find(|c| c.id == id);
        match self {
            View::Log(shard, _) => find(shard),
            View::Joined(logs, _) => logs.iter().find_map(|(shard, _)| find(shard)),
            _ => None,
        }
    }
}

impl History {
    /// Installs the root. `sha` is the commit the release is published at.
    pub fn install(&mut self, sha: &str, bytes: Vec<u8>) -> bool {
        let root = text(bytes).and_then(|t| Root::parse(&t));
        self.root = root.filter(|r| r.commit == sha);
        self.shard = None;
        self.first = None;
        self.named.clear();
        self.root.is_some()
    }

    /// Installs a root that was read from the pack of the published data
    /// at `offset`. Its shards lie right before it.
    pub fn install_at(&mut self, sha: &str, bytes: Vec<u8>, offset: u64) -> bool {
        if !self.install(sha, bytes) {
            return false;
        }
        let len = self.root.as_ref().map_or(0, |r| r.pack_len() as u64);
        self.first = offset.checked_sub(len);
        if self.first.is_none() {
            self.root = None;
        }
        self.root.is_some()
    }

    /// The commit whose index continues this one: the release a stable
    /// series was branched from.
    pub fn base(&self) -> Option<&str> {
        self.root.as_ref()?.base.as_deref()
    }

    /// How many commits the index lists for a file.
    pub fn per_path(&self) -> usize {
        self.root.as_ref().map_or(0, |r| r.per_path)
    }

    /// The offset in the pack of the published data that the byte ranges
    /// of this index count from, when the index is stored there.
    pub fn first(&self) -> Option<u64> {
        self.first
    }

    /// The byte range of the pack to fetch before `path` can be shown, or
    /// an empty string when nothing is missing.
    pub fn need(&self, path: &str) -> String {
        let span = self.root.as_ref().and_then(|r| r.path_shard(path));
        match (span, &self.shard) {
            (Some(span), Some((offset, _))) if span.offset == *offset => String::new(),
            (Some(span), _) => slice(span),
            (None, _) => String::new(),
        }
    }

    /// Takes the bytes [`History::need`] asked for.
    pub fn feed(&mut self, path: &str, bytes: Vec<u8>) -> bool {
        let span = self.root.as_ref().and_then(|r| r.path_shard(path));
        let shard = text(bytes)
            .filter(|t| span.is_some_and(|s| s.size == t.len()))
            .and_then(|t| Shard::parse(&t));
        match (span, shard) {
            (Some(span), Some(shard)) => {
                self.shard = Some((span.offset, shard));
                true
            }
            _ => false,
        }
    }

    /// What looking up the commit `id` found: `None` before it was looked
    /// up, `Some(None)` when this index does not hold it.
    pub fn named(&self, id: &str) -> Option<Option<&Commit>> {
        let found = self.named.iter().find(|(named, _)| named == id);
        found.map(|(_, commit)| commit.as_ref())
    }

    /// The byte range of the pack to fetch before the commit `id` can be
    /// named, or `None` when nothing is to be fetched: it was looked up,
    /// or the index has no commit that starts as it does.
    pub fn need_commit(&self, id: &str) -> Option<String> {
        if self.named(id).is_some() {
            return None;
        }
        self.root.as_ref()?.commit_shard(id).map(slice)
    }

    /// Takes the bytes [`History::need_commit`] asked for on behalf of
    /// `id`, and looks up every commit of `ids` that the same shard holds.
    pub fn name(&mut self, id: &str, ids: &[String], bytes: Vec<u8>) -> bool {
        let Some(root) = &self.root else {
            return false;
        };
        let span = root.commit_shard(id);
        let shard = text(bytes)
            .filter(|t| span.is_some_and(|s| s.size == t.len()))
            .and_then(|t| Shard::parse(&t));
        let Some(shard) = shard else {
            return false;
        };
        for id in ids.iter().filter(|id| root.commit_shard(id) == span) {
            if !self.named.iter().any(|(named, _)| named == id) {
                let found = shard.commits.iter().find(|c| c.id == *id).cloned();
                self.named.push((id.clone(), found));
            }
        }
        true
    }

    pub fn view(&self, path: &str) -> View<'_> {
        let Some(root) = &self.root else {
            return View::Unindexed;
        };
        let Some(span) = root.path_shard(path) else {
            return View::Empty;
        };
        match &self.shard {
            Some((offset, shard)) if *offset == span.offset => shard
                .path(path)
                .map_or(View::Empty, |log| View::Log(shard, log)),
            _ => View::Loading,
        }
    }
}

pub(crate) fn commit_url(id: &str) -> String {
    format!("https://github.com/torvalds/linux/commit/{id}")
}

/// One commit as an article. `tail` is HTML to put at its end.
///
/// The title opens the mail the commit links to. A commit without a `Link:`
/// has no mail that can be named, so its title opens the commit itself and
/// never a search. With `mail`, the article reads as a mail: the line below
/// the title names the sender, and the commit has a link of its own.
pub(crate) fn entry(html: &mut String, c: &Commit, mail: bool, tail: &str) {
    let subject = escape(&c.subject);
    let mails = c.mails();
    let commit = commit_url(&c.id);
    let (href, title) = match mails.first() {
        Some(id) => (lore::url(id), "Mail linked from the commit"),
        None => (commit.clone(), "No Link: in the commit; view the commit"),
    };
    write!(
        html,
        "<article><a target='_blank' rel='noreferrer' title='{title}' href='{href}'>{subject}{}</a>",
        icon("external")
    )
    .unwrap();
    for (n, id) in mails.iter().enumerate().skip(1) {
        write!(
            html,
            "<a class='meta' target='_blank' rel='noreferrer' href='{}'>Mail {}</a>",
            lore::url(id),
            n + 1
        )
        .unwrap();
    }
    let (author, date) = (escape(&c.author), iso_date(c.time));
    if mail {
        // `git am` takes the author and the author date from the mail.
        write!(
            html,
            "<a class='meta' target='_blank' rel='noreferrer' href='{href}' title='Sender and date of the patch'>From: {author} · {date}</a>\
             <a class='meta' target='_blank' rel='noreferrer' href='{commit}' title='View commit {}'>Commit {}</a>",
            c.id,
            &c.id[..12]
        )
        .unwrap();
    } else {
        write!(
            html,
            "<a class='meta' target='_blank' rel='noreferrer' href='{commit}' title='Commit author and date · {}'>Commit: {author} · {date}</a>",
            c.id
        )
        .unwrap();
    }
    write!(html, "{tail}</article>").unwrap();
}

/// The Mailing list panel for the file at `loc`.
pub fn section(t: &Tree, loc: Location, view: &View) -> String {
    let listed = view.commits();
    let count = match (&listed, view) {
        (Some((_, total)), _) => format!("<span class='count'>{total}</span>"),
        (None, View::Empty) => "<span class='count'>0</span>".into(),
        _ => String::new(),
    };
    let mut html = format!(
        "<details open id='mails'><summary title='Commits that changed this file, and the mails they link to'>{}Mailing list {count}{}</summary>",
        icon("mail"),
        icon("right")
    );
    match view {
        View::Unindexed => {}
        View::Loading => html.push_str("<p class='status' aria-busy='true'>Loading commits…</p>"),
        View::Empty => html.push_str("<p class='status'>No indexed commit changed this file.</p>"),
        View::Log(..) | View::Joined(..) => {
            let (commits, total) = listed.unwrap();
            for (n, c) in commits.iter().enumerate() {
                if n == SHOWN {
                    write!(
                        html,
                        "<details class='more'><summary>{} more commits</summary>",
                        commits.len() - SHOWN
                    )
                    .unwrap();
                }
                // The page shows the button when a mail index is published.
                let thread = c.mails().first().map(|id| {
                    format!(
                        "<button class='meta thread-open' data-thread='{}'>Show thread</button>",
                        attr(id)
                    )
                });
                entry(&mut html, c, true, &thread.unwrap_or_default());
            }
            if commits.len() > SHOWN {
                html.push_str("</details>");
            }
            if total > commits.len() {
                write!(
                    html,
                    "<p class='status'>{} older commits are not listed.</p>",
                    total - commits.len()
                )
                .unwrap();
            }
        }
    }
    let query = encode(t.nearest(loc).unwrap_or(loc.path)).replace('/', "%2F");
    write!(html,"<a class='lore' href='https://lore.kernel.org/all/?q={query}' target='_blank' rel='noreferrer'>Search lore.kernel.org {}</a></details>",icon("external")).unwrap();
    html
}

/// A commit or mail lookup started from the search box.
pub struct Lookup {
    /// What the person asked for, for the heading.
    label: String,
    /// The Message-ID, while its mail shard is still to be read.
    mail: Option<String>,
    /// Commit IDs or prefixes still to be read.
    want: Vec<String>,
    /// Whether a prefix that matches no commit may still name a backport.
    backports: bool,
    found: Vec<Commit>,
}

/// What a lookup needs next.
pub enum Step {
    /// These bytes of the pack.
    Fetch(Span),
    Done,
}

impl Lookup {
    /// Adds what the same lookup found in the index that this one
    /// continues, after the commits found here.
    pub fn then(&mut self, newer: Lookup) {
        self.found.extend(newer.found);
    }
}

impl History {
    /// Starts a lookup when `query` is a Message-ID, an archive URL or a
    /// commit ID, and the release has an index.
    pub fn lookup(&self, query: &str) -> Option<Lookup> {
        self.root.as_ref()?;
        let query = query.trim();
        let lower = query.to_ascii_lowercase();
        let is_commit = (MIN_QUERY_ID..=40).contains(&lower.len()) && hex(&lower);
        let mail = if is_commit {
            None
        } else {
            Some(lore::from_input(query)?)
        };
        Some(Lookup {
            label: mail.clone().unwrap_or_else(|| lower.clone()),
            want: if is_commit { vec![lower] } else { Vec::new() },
            backports: is_commit,
            mail,
            found: Vec::new(),
        })
    }

    pub fn step(&self, lookup: &mut Lookup) -> Step {
        let Some(root) = &self.root else {
            return Step::Done;
        };
        if let Some(id) = &lookup.mail {
            return root.mail_shard(id).map_or(Step::Done, Step::Fetch);
        }
        while let Some(id) = lookup.want.first() {
            if let Some(span) = root.commit_shard(id) {
                return Step::Fetch(span);
            }
            lookup.want.remove(0);
        }
        Step::Done
    }

    /// Takes the bytes the last [`Step::Fetch`] asked for. Returns `false`
    /// when they are not the shard that was asked for.
    pub fn advance(&self, lookup: &mut Lookup, bytes: Vec<u8>) -> bool {
        let (Some(root), Some(text)) = (&self.root, text(bytes)) else {
            return false;
        };
        if let Some(id) = lookup.mail.take() {
            let whole = root
                .mail_shard(&id)
                .is_some_and(|span| text.len() == span.size);
            let Some(commits) = find_mail(&text, &id).filter(|_| whole) else {
                return false;
            };
            lookup.want = commits.into_iter().map(String::from).collect();
            return true;
        }
        let Some(span) = lookup.want.first().and_then(|id| root.commit_shard(id)) else {
            return false;
        };
        let Some(shard) = Shard::parse(&text).filter(|_| text.len() == span.size) else {
            return false;
        };
        let (here, later): (Vec<String>, Vec<String>) = std::mem::take(&mut lookup.want)
            .into_iter()
            .partition(|id| root.commit_shard(id) == Some(span));
        lookup.want = later;
        for id in here {
            let commits = shard.commits_with_prefix(&id);
            if commits.is_empty() && lookup.backports {
                for (_, backport) in shard.backports_of(&id) {
                    lookup.want.push(backport.to_string());
                }
            }
            lookup.found.extend(commits.into_iter().cloned());
        }
        lookup.backports = false;
        true
    }
}

/// The byte range a step asks for, `html` when the lookup is finished.
pub fn step_text(step: Step) -> String {
    match step {
        Step::Fetch(span) => slice(span),
        Step::Done => "html".into(),
    }
}

/// Search results for a finished lookup: each commit, its mails, and the
/// files it changed that the release still has.
pub fn results(t: &Tree, lookup: &Lookup) -> String {
    let label = escape(&lookup.label);
    let what = if lookup.label.contains('@') {
        "mail"
    } else {
        "commit"
    };
    if lookup.found.is_empty() {
        return format!(
            "<h3>No indexed commit for {what} {label} · {}</h3>",
            t.version
        );
    }
    let mut html = format!(
        "<h3>{} commits for {what} {label} · {}</h3>",
        lookup.found.len(),
        t.version
    );
    for c in &lookup.found {
        write!(
            html,
            "<a target='_blank' rel='noreferrer' href='{}'>{}<span>{}<small>{} · {} · {}</small></span></a>",
            commit_url(&c.id),
            icon("commit"),
            escape(&c.subject),
            &c.id[..12],
            escape(&c.author),
            iso_date(c.time)
        )
        .unwrap();
        for id in c.mails() {
            write!(
                html,
                "<a target='_blank' rel='noreferrer' href='{}'>{}<span>{}<small>lore.kernel.org</small></span></a>",
                lore::url(id),
                icon("mail"),
                escape(id)
            )
            .unwrap();
        }
        let mut missing = c.more_paths;
        for touch in &c.paths {
            let path = touch.path.as_str();
            if let Some(index) = &t.catalog {
                // Listings arrive as directories are opened, so the link is
                // built from the path and checked when it is opened.
                if index.offers(path) {
                    let first = kex_format::address::format(t.sha, path, 1, 1);
                    html.push_str(&saved(t, &first, path));
                } else {
                    missing += 1;
                }
                continue;
            }
            match t.parts.iter().map(|p| p.path).find(|p| *p == path) {
                Some(path) => html.push_str(&bookmark(t, t.open(path))),
                None => missing += 1,
            }
        }
        if missing > 0 {
            write!(
                html,
                "<p>{missing} changed paths are not in {}.</p>",
                t.version
            )
            .unwrap();
        }
    }
    html
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use kex_history::build::{Options, build};
    use kex_history::index::{Kind, Ref, Touch};

    const SHA: &str = "id";

    pub(crate) fn id(n: u8) -> String {
        format!("{n:02x}").repeat(20)
    }

    pub(crate) fn commit(n: u8, mails: &[&str], paths: &[&str]) -> Commit {
        Commit {
            id: id(n),
            time: 1_694_190_170,
            author: "A <b>".into(),
            subject: format!("subject {n} <&>"),
            refs: mails
                .iter()
                .map(|m| Ref {
                    kind: Kind::Link,
                    target: m.to_string(),
                })
                .collect(),
            paths: paths
                .iter()
                .map(|p| Touch {
                    status: 'M',
                    path: p.to_string(),
                })
                .collect(),
            more_paths: 0,
        }
    }

    /// An uncompressed index: the pack is the shard texts end to end.
    fn index(commits: Vec<Commit>) -> (Vec<u8>, String) {
        index_of(&"ab".repeat(20), None, commits)
    }

    /// The same for the release `release`, whose index continues in the
    /// index of `base`.
    pub(crate) fn index_of(
        release: &str,
        base: Option<&str>,
        commits: Vec<Commit>,
    ) -> (Vec<u8>, String) {
        let built = build(commits, &|_| true, Options::default()).unwrap();
        let lens: Vec<usize> = built.texts().iter().map(|t| t.len()).collect();
        let root = built.root(release, base, 200, &lens).unwrap();
        (root.write().unwrap().into_bytes(), built.texts().concat())
    }

    fn fetch(pack: &str, range: &str) -> Vec<u8> {
        let (a, b) = range.split_once('-').unwrap();
        pack.as_bytes()[a.parse().unwrap()..=b.parse().unwrap()].to_vec()
    }

    fn tree() -> Tree {
        Tree::parse("vX", SHA, "@@ a.c 1 foo:1\nvoid foo() {}\n")
    }

    #[test]
    fn the_panel_follows_the_index_as_it_arrives() {
        let t = tree();
        let loc = t.open("a.c");
        let commits: Vec<Commit> = (0..30)
            .rev()
            .map(|n| {
                commit(
                    n,
                    if n % 2 == 0 { &["m'1@x", "m2@x"] } else { &[] },
                    &["a.c"],
                )
            })
            .collect();
        let (root, pack) = index(commits);
        let mut h = History::default();
        assert!(matches!(h.view("a.c"), View::Unindexed));
        let bare = section(&t, loc, &h.view("a.c"));
        assert!(bare.contains("Search lore.kernel.org") && !bare.contains("count"));
        assert_eq!(h.need("a.c"), "");

        assert!(!h.install("wrong", root.clone()));
        assert!(h.install(&"ab".repeat(20), root));
        assert!(matches!(h.view("a.c"), View::Loading));
        assert!(section(&t, loc, &h.view("a.c")).contains("aria-busy"));
        assert!(matches!(h.view("0"), View::Empty));
        let range = h.need("a.c");
        assert!(!h.feed("a.c", b"C broken".to_vec()));
        assert!(h.feed("a.c", fetch(&pack, &range)));
        assert_eq!(h.need("a.c"), "");
        assert!(matches!(h.view("zzz"), View::Empty));

        let html = section(&t, loc, &h.view("a.c"));
        assert!(html.contains("<span class='count'>30</span>"));
        assert_eq!(html.matches("<article>").count(), 30);
        assert!(html.contains("<details class='more'><summary>10 more commits</summary>"));
        // Linked mails open on lore; commits without one open the commit, not a search.
        assert!(
            html.contains("href='https://lore.kernel.org/all/m%271@x/'>subject 28 &lt;&amp;&gt;")
        );
        assert!(html.contains("href='https://lore.kernel.org/all/m2@x/'>Mail 2</a>"));
        assert!(html.contains("'>subject 29 &lt;&amp;&gt;") && !html.contains("?q=subject"));
        assert!(html.contains(
            "href='https://lore.kernel.org/all/m%271@x/' title='Sender and date of the patch'>From: A &lt;b&gt; · 2023-09-08"
        ));
        assert!(!html.contains("Commit: "));
        assert_eq!(html.matches("'>Commit ").count(), 30);
        assert!(!html.contains("<b>") && !html.contains("m'1"));
    }

    #[test]
    fn lookups_walk_from_a_mail_or_an_id_to_commits_and_files() {
        let t = tree();
        let upstream = "f".repeat(40);
        let mut backport = commit(3, &[], &["a.c"]);
        backport.refs.push(Ref {
            kind: Kind::BackportOf,
            target: upstream.clone(),
        });
        let (root, pack) = index(vec![
            backport,
            commit(2, &["m@x"], &["a.c", "gone.c"]),
            commit(1, &["m@x"], &["b.c"]),
        ]);
        let mut h = History::default();
        assert!(h.lookup("m@x").is_none());
        assert!(h.install(&"ab".repeat(20), root));
        let run = |query: &str| {
            let mut lookup = h.lookup(query)?;
            let mut fetches = 0;
            while let Step::Fetch(span) = h.step(&mut lookup) {
                assert!(h.advance(&mut lookup, fetch(&pack, &slice(span))));
                fetches += 1;
                assert!(fetches < 10);
            }
            Some(results(&t, &lookup))
        };
        for query in ["m@x", " <m@x> ", "https://lore.kernel.org/r/m@x"] {
            let html = run(query).unwrap();
            assert!(
                html.starts_with("<h3>2 commits for mail m@x · vX</h3>"),
                "{html}"
            );
            assert!(html.contains("subject 1 &lt;&amp;&gt;") && html.contains("subject 2"));
            assert_eq!(html.matches("href='#/linux/id/a.c:L1'").count(), 1);
            assert_eq!(html.matches("changed paths are not in vX").count(), 2);
        }
        assert!(
            run("none@x")
                .unwrap()
                .starts_with("<h3>No indexed commit for mail none@x")
        );
        let by_id = run(&id(2).to_uppercase()[..12]).unwrap();
        assert!(by_id.starts_with("<h3>1 commits for commit 020202020202 · vX</h3>"));
        assert!(by_id.contains("https://lore.kernel.org/all/m@x/"));
        assert!(run(&upstream).unwrap().contains("subject 3"));
        assert!(
            run(&"e".repeat(40))
                .unwrap()
                .starts_with("<h3>No indexed commit for commit")
        );
        for plain in ["schedule", "deadbeef", "0202020", "a b@c", ""] {
            assert!(run(plain).is_none(), "{plain}");
        }
        let mut lookup = h.lookup(&id(2)).unwrap();
        assert!(matches!(h.step(&mut lookup), Step::Fetch(_)));
        assert!(!h.advance(&mut lookup, b"C broken".to_vec()));
    }
}
