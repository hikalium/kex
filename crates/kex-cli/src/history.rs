//! `kex log`, `kex commit` and `kex mail`: the history index on the command
//! line.

use super::{Failure, Options, Outcome, SCHEMA, json, position, usage};
use kex_data::history::History;
use kex_data::{Error, Site, Store};
use kex_history::index::{Commit, Kind, Ref, Target};
use kex_history::{iso_date, lore};
use std::io::{self, Write};

/// The index of the commit `rev` names, continued by the index of its base
/// release when that is published too.
fn open<'s>(site: &'s Site<'s>, store: &'s dyn Store, rev: &str) -> Result<History<'s>, Failure> {
    let release = site.release(rev)?;
    let row = (site.releases().iter())
        .find(|r| r.commit == release.commit())
        .ok_or_else(|| Error::NotFound(format!("release {rev}")))?;
    Ok(History::of(site, store, row)?)
}

/// The histories to search: the one `rev` names, or every published one,
/// each without its base so that no commit is found twice.
fn histories<'s>(
    site: &'s Site<'s>,
    store: &'s dyn Store,
    rev: Option<&str>,
) -> Result<Vec<History<'s>>, Failure> {
    if let Some(rev) = rev {
        return Ok(vec![open(site, store, rev)?]);
    }
    let mut found: Vec<History> = Vec::new();
    for row in site.releases() {
        if found.iter().any(|h| h.name == row.name) {
            continue;
        }
        match History::alone(site, store, row) {
            Ok(history) => found.push(history),
            Err(Error::NotFound(_)) => {}
            Err(e) => return Err(e.into()),
        }
    }
    if found.is_empty() {
        return Err(Error::NotFound("releases with a history index".into()).into());
    }
    Ok(found)
}

/// What a relation points at, as text and as a JSON object.
pub(super) fn target(r: &Ref) -> (String, String) {
    match r.kind.target() {
        Target::Mail => {
            let url = lore::url(&r.target);
            let object = format!(
                "{{\"message-id\":{},\"url\":{}}}",
                json(&r.target),
                json(&url)
            );
            (url, object)
        }
        Target::Url => (r.target.clone(), format!("{{\"url\":{}}}", json(&r.target))),
        Target::Commit => (
            r.target.clone(),
            format!("{{\"commit\":{}}}", json(&r.target)),
        ),
    }
}

/// Where the relation is stated: which commit message, and which part of it.
fn evidence(c: &Commit, r: &Ref) -> String {
    let upstream = || {
        c.refs
            .iter()
            .find(|r| r.kind == Kind::BackportOf)
            .map_or(c.id.as_str(), |r| r.target.as_str())
    };
    let (commit, key, value) = match r.kind {
        Kind::Link | Kind::WebLink => (c.id.as_str(), "trailer", "Link"),
        Kind::UpstreamLink => (upstream(), "trailer", "Link"),
        Kind::Closes | Kind::ClosesUrl => (c.id.as_str(), "trailer", "Closes"),
        Kind::Fixes => (c.id.as_str(), "trailer", "Fixes"),
        Kind::FixedBy => (r.target.as_str(), "trailer", "Fixes"),
        Kind::Reverts => (c.id.as_str(), "text", "This reverts commit"),
        Kind::RevertedBy => (r.target.as_str(), "text", "This reverts commit"),
        Kind::BackportOf => (c.id.as_str(), "text", "commit <id> upstream"),
    };
    format!("{{\"commit\":{},\"{key}\":{}}}", json(commit), json(value))
}

pub(super) fn commit_json(release: &str, path: Option<&str>, c: &Commit) -> String {
    let mut out = format!("{{\"v\":{SCHEMA},\"commit\":{}", json(release));
    if let Some(path) = path {
        out.push_str(&format!(",\"path\":{}", json(path)));
    }
    out.push_str(&format!(
        ",\"id\":{},\"time\":{},\"date\":{},\"author\":{},\"subject\":{},\"refs\":[",
        json(&c.id),
        c.time,
        json(&iso_date(c.time)),
        json(&c.author),
        json(&c.subject)
    ));
    for (n, r) in c.refs.iter().enumerate() {
        if n > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"kind\":{},\"to\":{},\"evidence\":{}}}",
            json(r.kind.name()),
            target(r).1,
            evidence(c, r)
        ));
    }
    out.push(']');
    if path.is_none() {
        out.push_str(",\"paths\":[");
        for (n, t) in c.paths.iter().enumerate() {
            if n > 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"status\":\"{}\",\"path\":{}}}",
                t.status,
                json(&t.path)
            ));
        }
        out.push_str(&format!("],\"more_paths\":{}", c.more_paths));
    }
    out.push('}');
    out
}

/// One commit with everything the index knows about it.
fn commit_text(out: &mut dyn Write, c: &Commit) -> io::Result<()> {
    writeln!(out, "commit\t{}", c.id)?;
    writeln!(out, "author\t{}", c.author)?;
    writeln!(out, "date\t{}", iso_date(c.time))?;
    writeln!(out, "subject\t{}", c.subject)?;
    for r in &c.refs {
        writeln!(out, "{}\t{}", r.kind.name(), target(r).0)?;
    }
    for t in &c.paths {
        writeln!(out, "{}\t{}", t.status, t.path)?;
    }
    if c.more_paths > 0 {
        writeln!(out, "+\t{} more paths", c.more_paths)?;
    }
    Ok(())
}

fn print(out: &mut dyn Write, o: &Options, h: &History, commits: &[Commit]) -> io::Result<()> {
    for (n, c) in commits.iter().enumerate() {
        if o.json {
            writeln!(out, "{}", commit_json(&h.root.commit, None, c))?;
        } else {
            if n > 0 {
                writeln!(out)?;
            }
            commit_text(out, c)?;
        }
    }
    Ok(())
}

/// `kex log <rev>:<path>`: the commits that changed a file, newest first,
/// each followed by the mails it links to.
pub fn log(out: &mut dyn Write, o: &Options, site: &Site, store: &dyn Store, arg: &str) -> Outcome {
    let Some(p) = position(arg).filter(|p| !p.path.is_empty()) else {
        return usage("log takes <rev>:<path>");
    };
    if let Some(range) = p.lines {
        return super::lines::log(out, o, site, store, &p, range);
    }
    let h = open(site, store, &p.rev)?;
    let log = h.log(&p.path)?;
    for c in &log.commits {
        if o.json {
            writeln!(out, "{}", commit_json(&h.root.commit, Some(&p.path), c))?;
            continue;
        }
        writeln!(
            out,
            "{}\t{}\t{}\t{}",
            c.id,
            iso_date(c.time),
            c.author,
            c.subject
        )?;
        for r in &c.refs {
            writeln!(out, "\t{}\t{}", r.kind.name(), target(r).0)?;
        }
    }
    let older = log.total.saturating_sub(log.commits.len());
    if o.json {
        writeln!(
            out,
            "{{\"v\":{SCHEMA},\"commit\":{},\"path\":{},\"listed\":{},\"total\":{}}}",
            json(&h.root.commit),
            json(&p.path),
            log.commits.len(),
            log.total
        )?;
    } else if older > 0 {
        writeln!(out, "({older} older commits are not listed)")?;
    }
    Ok(())
}

/// `kex commit [<rev>] <id>`: one commit, or the backports of a mainline
/// commit when the release holds those instead.
pub fn commit(
    out: &mut dyn Write,
    o: &Options,
    site: &Site,
    store: &dyn Store,
    words: &[&str],
) -> Outcome {
    let (rev, id) = match words {
        [id] => (None, *id),
        [rev, id] => (Some(*rev), *id),
        _ => return usage("commit takes [<rev>] <commit>"),
    };
    let id = id.to_ascii_lowercase();
    let mut missing = Error::NotFound(format!("commit {id}"));
    for h in histories(site, store, rev)? {
        let mut found = h.commits(&id)?;
        if found.is_empty() {
            for (_, backport) in h.backports(&id)? {
                found.push(h.commit(&backport)?);
            }
        } else if found.len() > 1 {
            missing = Error::NotFound(format!(
                "commit {id} is ambiguous in {}: {} commits",
                h.name,
                found.len()
            ));
            continue;
        }
        if !found.is_empty() {
            return Ok(print(out, o, &h, &found)?);
        }
    }
    Err(missing.into())
}

/// `kex mail [<rev>] <Message-ID or archive URL>`: the commits that link to
/// a mail, with the files they changed.
pub fn mail(
    out: &mut dyn Write,
    o: &Options,
    site: &Site,
    store: &dyn Store,
    words: &[&str],
) -> Outcome {
    let (rev, text) = match words {
        [text] => (None, *text),
        [rev, text] => (Some(*rev), *text),
        _ => return usage("mail takes [<rev>] <Message-ID or lore URL>"),
    };
    let Some(id) = lore::from_input(text) else {
        return usage(format!("{text} is not a Message-ID or a lore URL"));
    };
    for h in histories(site, store, rev)? {
        match h.mail(&id) {
            Ok(found) => return Ok(print(out, o, &h, &found)?),
            Err(Error::NotFound(_)) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Err(Error::NotFound(format!("mail {id}")).into())
}
