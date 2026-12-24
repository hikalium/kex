//! `kex search`: the lines that contain a text.

use crate::{Options, Outcome, SCHEMA, json, usage};
use kex_data::text::{Cursor, fold};
use kex_data::{Error, Site};
use std::io::Write;

/// Prints the lines that contain `text` as `path:line:text`, in path
/// order: the first 20, or `-n` of them. When more may follow, a last row
/// says how to continue with `--after`. `--cost` adds what the search
/// fetched.
pub(crate) fn search(
    out: &mut dyn Write,
    o: &Options,
    site: &Site,
    rev: &str,
    text: &str,
) -> Outcome {
    let Some(needle) = fold(text) else {
        return usage("the text must be 1 to 256 bytes on one line");
    };
    let after = match o.after.as_deref().map(|a| a.split_once(':')) {
        None => None,
        Some(Some((doc, line))) => match (doc.parse(), line.parse()) {
            (Ok(doc), Ok(line)) => Some(Cursor { doc, line }),
            _ => return usage("--after needs the position that the last page printed"),
        },
        Some(None) => return usage("--after needs the position that the last page printed"),
    };
    let r = site.release(rev)?;
    let index = r.text_index()?;
    let page = index.search(&needle, after, o.limit.unwrap_or(20))?;
    let head = format!("{{\"v\":{SCHEMA},\"commit\":{}", json(r.commit()));
    for hit in &page.hits {
        if o.json {
            writeln!(
                out,
                "{head},\"path\":{},\"line\":{},\"column\":{},\"text\":{}}}",
                json(&hit.path),
                hit.line,
                hit.column,
                json(&hit.text)
            )?;
        } else {
            writeln!(out, "{}:{}:{}", hit.path, hit.line, hit.text)?;
        }
    }
    if let Some(next) = page.next {
        if o.json {
            writeln!(out, "{head},\"after\":\"{}:{}\"}}", next.doc, next.line)?;
        } else {
            writeln!(out, "... --after {}:{}", next.doc, next.line)?;
        }
    }
    if o.cost {
        let t = page.trace;
        let cost = format!(
            "\"candidates\":{},\"scanned\":{},\"rounds\":{},\"requests\":{},\"index_bytes\":{},\"file_bytes\":{},\"root_bytes\":{}",
            page.candidates,
            page.scanned,
            t.rounds,
            t.requests,
            t.index_bytes,
            t.file_bytes,
            index.root_bytes
        );
        if o.json {
            writeln!(out, "{head},{cost}}}")?;
        } else {
            writeln!(
                out,
                "... {}",
                cost.replace('"', "").replace(',', " ").replace(':', "=")
            )?;
        }
    }
    if page.hits.is_empty() {
        return Err(Error::NotFound(format!("{text:?} in {}", r.name)).into());
    }
    Ok(())
}
