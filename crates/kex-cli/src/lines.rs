//! `kex log <rev>:<path>:L<first>[-L<last>]`: the commits that last changed
//! the given lines (the `changed-by` relation), with the mails they link to.

use super::history::{commit_json, target};
use super::{Options, Outcome, Position, SCHEMA, json};
use kex_data::history::History;
use kex_data::lines::{Change, Lines};
use kex_data::{Error, Site, Store};
use kex_history::index::Commit;
use kex_history::iso_date;
use std::io::Write;

/// `L3-L5,L9` for text, `[[3,5],[9,9]]` for JSON.
fn ranges(list: &[(usize, usize)], as_json: bool) -> String {
    let words: Vec<String> = list
        .iter()
        .map(|&(a, b)| match (as_json, a == b) {
            (true, _) => format!("[{a},{b}]"),
            (false, true) => format!("L{a}"),
            (false, false) => format!("L{a}-L{b}"),
        })
        .collect();
    if as_json {
        format!("[{}]", words.join(","))
    } else {
        words.join(",")
    }
}

/// What the history index says about the commit of `change`, when it holds
/// exactly that commit. It lacks merges, and commits older than a base
/// whose index is not published.
fn describe(history: Option<&History>, change: &Change) -> Result<Option<Commit>, Error> {
    let (Some(history), Some(id)) = (history, &change.commit) else {
        return Ok(None);
    };
    let mut found = history.commits(id)?;
    Ok(found.pop().filter(|_| found.is_empty()))
}

pub fn log(
    out: &mut dyn Write,
    o: &Options,
    site: &Site,
    store: &dyn Store,
    p: &Position,
    (first, last): (usize, usize),
) -> Outcome {
    let release = site.release(&p.rev)?;
    // The index of a stable release leaves out files its base has, so ask
    // the release itself whether the file exists.
    release.stat(&p.path)?;
    let row = (site.releases().iter())
        .find(|r| r.commit == release.commit())
        .ok_or_else(|| Error::NotFound(format!("release {}", p.rev)))?;
    let lines = Lines::of(site, store, row)?;
    let changes = lines.changed_by(&p.path, first, last)?;
    // The line index answers on its own; without a history index the
    // answer is the bare commit IDs.
    let history = match History::of(site, store, row) {
        Ok(history) => Some(history),
        Err(Error::NotFound(_)) => None,
        Err(e) => return Err(e.into()),
    };
    let mut rows: Vec<(Change, Option<Commit>)> = Vec::new();
    for change in changes {
        let commit = describe(history.as_ref(), &change)?;
        rows.push((change, commit));
    }
    // Newest first; commits without a date after those, older lines last.
    rows.sort_by_key(|(change, commit)| {
        let time = commit.as_ref().map(|c| std::cmp::Reverse(c.time));
        (change.commit.is_none(), time.is_none(), time)
    });

    // The base below which no published index reaches.
    let mut deepest = &lines;
    while let Some(base) = deepest.base() {
        deepest = base;
    }
    let floor = deepest.root.base.as_deref().unwrap_or("");
    let head = format!(
        "{{\"v\":{SCHEMA},\"commit\":{},\"path\":{}",
        json(&lines.root.commit),
        json(&p.path)
    );
    let evidence = "\"evidence\":{\"tool\":\"git blame\"}";
    for (change, commit) in &rows {
        if o.json {
            let row = match (commit, &change.commit) {
                (Some(c), _) => {
                    let whole = commit_json(&lines.root.commit, Some(&p.path), c);
                    whole.strip_suffix('}').unwrap_or(&whole).to_string()
                }
                (None, Some(id)) => format!("{head},\"id\":{}", json(id)),
                (None, None) => format!("{head},\"id\":null,\"before\":{}", json(floor)),
            };
            writeln!(
                out,
                "{row},\"kind\":\"changed-by\",\"lines\":{},{evidence}}}",
                ranges(&change.ranges, true)
            )?;
            continue;
        }
        match (commit, &change.commit) {
            (Some(c), _) => writeln!(
                out,
                "{}\t{}\t{}\t{}",
                c.id,
                iso_date(c.time),
                c.author,
                c.subject
            )?,
            (None, Some(id)) => writeln!(out, "{id}\t\t\t")?,
            (None, None) => writeln!(out, "-\t\t\t")?,
        }
        writeln!(out, "\tlines\t{}", ranges(&change.ranges, false))?;
        if change.commit.is_none() {
            writeln!(out, "\tbefore\t{floor}")?;
        }
        for r in commit.iter().flat_map(|c| &c.refs) {
            writeln!(out, "\t{}\t{}", r.kind.name(), target(r).0)?;
        }
    }
    Ok(())
}
