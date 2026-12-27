//! The line index in the browser: the panel that names the commits which
//! last changed the selected lines.
//!
//! JavaScript fetches bytes; everything here decides which bytes are needed
//! and turns them into HTML. Subjects, authors and mails come from the
//! history shard of the same file, which the Mailing list panel fetches.

use crate::mail::{View, commit_url, entry};
use crate::render::icon;
use crate::source::Location;
use kex_history::index::{Commit, Span};
use kex_lines::index::{Root, Shard};
use std::fmt::Write;

/// Commits shown before the rest are folded away.
const SHOWN: usize = 20;

fn text(bytes: Vec<u8>) -> Option<String> {
    String::from_utf8(bytes).ok()
}

/// The line index of one release, as far as it has been fetched.
#[derive(Default)]
pub struct Lines {
    root: Option<Root>,
    /// Where the first shard is in the pack of the published data, when
    /// the index is stored there and not in a pack of its own.
    first: Option<u64>,
    /// The shard fetched last, with its offset in the pack.
    shard: Option<(usize, Shard)>,
}

/// The lines of a selection that one commit changed last.
struct Row<'a> {
    /// `None` when the lines are older than the base of the index and no
    /// index of the base names their commit.
    commit: Option<&'a str>,
    /// The place in the chain of the index that named the commit.
    depth: usize,
    /// Inclusive line ranges of the selection, lines counted from 1.
    ranges: Vec<(usize, usize)>,
}

/// Why a selection has no rows yet.
#[derive(Debug, PartialEq, Eq)]
enum Stop {
    /// The index at this place of the chain needs this shard first.
    Need(usize, Span),
    /// No index has these lines.
    Missing,
}

/// Adds `range` to the ranges of `commit`, which the index at `depth` of
/// the chain named.
fn add<'a>(rows: &mut Vec<Row<'a>>, commit: Option<&'a str>, depth: usize, range: (usize, usize)) {
    match rows.iter_mut().find(|r| r.commit == commit) {
        Some(row) => row.ranges.push(range),
        None => rows.push(Row {
            commit,
            depth,
            ranges: vec![range],
        }),
    }
}

/// Adds to `rows` who last changed lines `first` to `last` of `path`
/// according to the index `chain[depth]`, shifting every line number by
/// `shift`: the caller's lines are this index's lines plus `shift`. An
/// index with a base leaves the lines the base already had to the next
/// index of the chain. This is `Lines::collect` of `kex-data`, for shards
/// that arrive one at a time.
fn collect<'a>(
    chain: &[&'a Lines],
    depth: usize,
    path: &str,
    (first, last): (usize, usize),
    shift: isize,
    rows: &mut Vec<Row<'a>>,
) -> Result<(), Stop> {
    let lines = chain[depth];
    let moved = |n: usize| n.wrapping_add_signed(shift);
    let shard = match lines.span(path) {
        Some(span) => match &lines.shard {
            Some((offset, shard)) if *offset == span.offset => Some(shard),
            _ => return Err(Stop::Need(depth, span)),
        },
        None => None,
    };
    let Some((shard, file)) = shard.and_then(|s| Some((s, s.file(path)?))) else {
        // The base has the file unchanged, so it answers for the same lines.
        return match chain.get(depth + 1) {
            Some(_) => collect(chain, depth + 1, path, (first, last), shift, rows),
            None => Err(Stop::Missing),
        };
    };
    let found = (shard.changed_by(file, first, last)).ok_or(Stop::Missing)?;
    for change in found.changes {
        for (a, b) in change.ranges {
            add(rows, Some(change.commit), depth, (moved(a), moved(b)));
        }
    }
    for older in found.older {
        let unknown = (moved(older.first), moved(older.last));
        // A shard may name any base line, also one with no such range.
        let range = older
            .base_line
            .and_then(|line| Some((line, line.checked_add(older.last - older.first)?)));
        let (Some(_), Some(range)) = (chain.get(depth + 1), range) else {
            add(rows, None, depth, unknown);
            continue;
        };
        // Wraps like `moved`: a shard may name any base line.
        let shift = shift
            .wrapping_add_unsigned(older.first)
            .wrapping_sub_unsigned(range.0);
        match collect(chain, depth + 1, path, range, shift, rows) {
            // The base index does not have these lines after all.
            Err(Stop::Missing) => add(rows, None, depth, unknown),
            other => other?,
        }
    }
    Ok(())
}

/// The commits that last changed the selection `loc`, read from the index
/// of its commit and the indexes that continue it.
fn changed_by<'a>(chain: &[&'a Lines], loc: Location) -> Result<Vec<Row<'a>>, Stop> {
    let mut rows = Vec::new();
    collect(chain, 0, loc.path, (loc.start, loc.end), 0, &mut rows)?;
    for row in &mut rows {
        row.ranges.sort();
        // Neighbouring pieces of one run that was split on the way.
        let mut joined: Vec<(usize, usize)> = Vec::new();
        for &(a, b) in &row.ranges {
            match joined.last_mut() {
                Some(last) if last.1.checked_add(1) == Some(a) => last.1 = b,
                _ => joined.push((a, b)),
            }
        }
        row.ranges = joined;
    }
    // In the order of the lines, until the dates of the commits are known.
    rows.sort_by_key(|row| row.ranges[0]);
    Ok(rows)
}

/// The commits that last changed the selection `loc`, in the order of
/// their lines, each with the place in `chain` of the index that named it.
/// Empty while a shard is still to be fetched.
pub fn commits<'a>(chain: &[&'a Lines], loc: Location) -> Vec<(usize, &'a str)> {
    let rows = changed_by(chain, loc).unwrap_or_default();
    (rows.iter())
        .filter_map(|row| Some((row.depth, row.commit?)))
        .collect()
}

/// The index of `chain` that still needs a shard before the lines of `loc`
/// can be shown, as its place in the chain, and the byte range of its pack.
pub fn need(chain: &[&Lines], loc: Location) -> Option<(usize, String)> {
    match changed_by(chain, loc) {
        Err(Stop::Need(at, span)) => {
            let range = format!("{}-{}", span.offset, span.offset + span.packed - 1);
            Some((at, range))
        }
        _ => None,
    }
}

impl Lines {
    /// Installs the root. `sha` is the commit the release is published at.
    pub fn install(&mut self, sha: &str, bytes: Vec<u8>) -> bool {
        let root = text(bytes).and_then(|t| Root::parse(&t));
        self.root = root.filter(|r| r.commit == sha);
        self.shard = None;
        self.first = None;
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

    /// Whether the root is installed.
    pub fn installed(&self) -> bool {
        self.root.is_some()
    }

    /// Where the first shard is in the pack of the published data, when
    /// the index was installed from there.
    pub fn first(&self) -> Option<u64> {
        self.first
    }

    fn span(&self, path: &str) -> Option<Span> {
        self.root.as_ref().and_then(|r| r.shard(path))
    }

    /// Takes the shard that holds `path`.
    pub fn feed(&mut self, path: &str, bytes: Vec<u8>) -> bool {
        let span = self.span(path);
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
}

/// Links that select each of `ranges` in the file of `loc`.
fn range_links(loc: Location, ranges: &[(usize, usize)]) -> String {
    let mut html = String::from("<span class='meta'>Lines ");
    for (n, &(a, b)) in ranges.iter().enumerate() {
        let label = if a == b {
            a.to_string()
        } else {
            format!("{a}–{b}")
        };
        let href = kex_format::address::format(loc.sha, loc.path, a, b);
        let comma = if n > 0 { ", " } else { "" };
        write!(html, "{comma}<a href='{href}'>{label}</a>").unwrap();
    }
    html.push_str("</span>");
    html
}

/// The panel for the selection `loc`: the commits that last changed its
/// lines, newest first. `chain` is the index of the commit and the indexes
/// that continue it. `mail` is what the Mailing list panel has for the same
/// file, and `named` answers for the commits that were looked up one by
/// one; a commit that neither holds is shown by its ID alone, after the
/// others.
pub fn section<'a>(
    loc: Location,
    chain: &[&Lines],
    mail: &View<'a>,
    named: &dyn Fn(&str) -> Option<&'a Commit>,
) -> String {
    // The element is always there, so that the page can replace it.
    let hidden = "<details id='changes' hidden></details>".to_string();
    if !chain[0].installed() {
        return hidden;
    }
    let mut html = String::from(
        "<details open id='changes'><summary title='Commits that last changed the selected lines'>",
    );
    let head = |html: &mut String, count: &str| {
        write!(
            html,
            "{}Last changed by {count}{}</summary>",
            icon("commit"),
            icon("right")
        )
        .unwrap();
    };
    let found = match changed_by(chain, loc) {
        Ok(found) => found,
        Err(Stop::Need(..)) => {
            head(&mut html, "");
            html.push_str("<p class='status' aria-busy='true'>Loading commits…</p></details>");
            return html;
        }
        // No index has the file, it has no lines, as an empty file, or
        // these are not the lines the page shows.
        Err(Stop::Missing) => return hidden,
    };
    let (changes, older): (Vec<_>, Vec<_>) = found.iter().partition(|row| row.commit.is_some());
    let known = |id: &str| -> Option<&Commit> { mail.commit(id).or_else(|| named(id)) };
    let mut rows: Vec<_> = (changes.iter())
        .map(|change| (known(change.commit.unwrap()), change))
        .collect();
    // Newest first; commits without a date keep the order of their lines.
    rows.sort_by_key(|(commit, _)| {
        let time = commit.map(|c| std::cmp::Reverse(c.time));
        (time.is_none(), time)
    });
    head(
        &mut html,
        &format!("<span class='count'>{}</span>", rows.len()),
    );
    for (n, (commit, change)) in rows.iter().enumerate() {
        if n == SHOWN {
            write!(
                html,
                "<details class='more'><summary>{} more commits</summary>",
                rows.len() - SHOWN
            )
            .unwrap();
        }
        let lines = range_links(loc, &change.ranges);
        let id = change.commit.unwrap();
        match commit {
            Some(c) => entry(&mut html, c, false, &lines),
            None => write!(
                html,
                "<article><a target='_blank' rel='noreferrer' title='View commit {id}' href='{}'>Commit {}{}</a>{lines}</article>",
                commit_url(id),
                &id[..12],
                icon("external")
            )
            .unwrap(),
        }
    }
    if rows.len() > SHOWN {
        html.push_str("</details>");
    }
    if let Some(older) = older.first() {
        let ranges = &older.ranges;
        write!(
            html,
            "<p class='status'>Older than this index: {}</p>",
            range_links(loc, ranges)
        )
        .unwrap();
    }
    html.push_str("</details>");
    html
}
