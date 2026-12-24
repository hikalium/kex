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
    /// The shard fetched last, with its offset in the pack.
    shard: Option<(usize, Shard)>,
}

impl Lines {
    /// Installs the root. `sha` is the commit the release is published at.
    pub fn install(&mut self, sha: &str, bytes: Vec<u8>) -> bool {
        let root = text(bytes).and_then(|t| Root::parse(&t));
        self.root = root.filter(|r| r.commit == sha);
        self.shard = None;
        self.root.is_some()
    }

    fn span(&self, path: &str) -> Option<Span> {
        self.root.as_ref().and_then(|r| r.shard(path))
    }

    /// The byte range of the pack to fetch before the lines of `path` can
    /// be shown, or an empty string when nothing is missing.
    pub fn need(&self, path: &str) -> String {
        match (self.span(path), &self.shard) {
            (Some(span), Some((offset, _))) if span.offset == *offset => String::new(),
            (Some(span), _) => format!("{}-{}", span.offset, span.offset + span.packed - 1),
            (None, _) => String::new(),
        }
    }

    /// Takes the bytes [`Lines::need`] asked for.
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
/// lines, newest first. `mail` is what the Mailing list panel has for the
/// same file; a commit it does not hold is shown by its ID alone.
pub fn section(loc: Location, lines: &Lines, mail: &View) -> String {
    // The element is always there, so that the page can replace it.
    let hidden = "<details id='changes' hidden></details>".to_string();
    if lines.root.is_none() {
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
    let Some(span) = lines.span(loc.path) else {
        return hidden;
    };
    let shard = match &lines.shard {
        Some((offset, shard)) if *offset == span.offset => shard,
        _ => {
            head(&mut html, "");
            html.push_str("<p class='status' aria-busy='true'>Loading commits…</p></details>");
            return html;
        }
    };
    let found = (shard.file(loc.path)).and_then(|f| shard.changed_by(f, loc.start, loc.end));
    let Some(found) = found else {
        // No lines, as for an empty file, or not the lines the page shows.
        return hidden;
    };
    let known = |id: &str| -> Option<&Commit> {
        match mail {
            View::Log(history, _) => history.commits.iter().find(|c| c.id == id),
            _ => None,
        }
    };
    let mut rows: Vec<_> = (found.changes.iter())
        .map(|change| (known(change.commit), change))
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
        match commit {
            Some(c) => entry(&mut html, c, &lines),
            None => write!(
                html,
                "<article><a target='_blank' rel='noreferrer' title='View commit {}' href='{}'>Commit {}{}</a>{lines}</article>",
                change.commit,
                commit_url(change.commit),
                &change.commit[..12],
                icon("external")
            )
            .unwrap(),
        }
    }
    if rows.len() > SHOWN {
        html.push_str("</details>");
    }
    if !found.older.is_empty() {
        let ranges: Vec<(usize, usize)> = found.older.iter().map(|o| (o.first, o.last)).collect();
        write!(
            html,
            "<p class='status'>Older than this index: {}</p>",
            range_links(loc, &ranges)
        )
        .unwrap();
    }
    html.push_str("</details>");
    html
}
