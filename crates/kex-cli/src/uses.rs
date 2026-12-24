//! `kex uses`: the places that mention a name.

use crate::{Options, Outcome, SCHEMA, json};
use kex_data::{Error, Site};
use std::io::Write;

/// Prints the lines that mention `name` as `path:line:text`, in path
/// order. `--files` prints `lines<TAB>path` per file and `--count` prints
/// `lines<TAB>files`, both from the index alone, without reading a source
/// file. `-n` stops after that many rows.
pub(crate) fn uses(
    out: &mut dyn Write,
    o: &Options,
    site: &Site,
    rev: &str,
    name: &str,
) -> Outcome {
    let r = site.release(rev)?;
    let index = r.uses()?;
    let found = index.find(name)?;
    if found.is_empty() {
        return Err(Error::NotFound(format!("uses of {name} in {}", r.name)).into());
    }
    let head = format!(
        "{{\"v\":{SCHEMA},\"commit\":{},\"name\":{}",
        json(r.commit()),
        json(name)
    );
    if o.count {
        let lines: u64 = found.iter().map(|u| u64::from(u.lines)).sum();
        if o.json {
            writeln!(out, "{head},\"lines\":{lines},\"files\":{}}}", found.len())?;
        } else {
            writeln!(out, "{lines}\t{}", found.len())?;
        }
        return Ok(());
    }
    let mut left = o.limit.unwrap_or(usize::MAX);
    for u in found {
        if left == 0 {
            break;
        }
        let path = index.path(u.file)?;
        if o.files {
            left -= 1;
            if o.json {
                writeln!(
                    out,
                    "{head},\"path\":{},\"lines\":{}}}",
                    json(&path),
                    u.lines
                )?;
            } else {
                writeln!(out, "{}\t{path}", u.lines)?;
            }
            continue;
        }
        for (line, text) in index.lines(&path, name)?.into_iter().take(left) {
            left -= 1;
            if o.json {
                writeln!(
                    out,
                    "{head},\"path\":{},\"line\":{line},\"text\":{}}}",
                    json(&path),
                    json(&text)
                )?;
            } else {
                writeln!(out, "{path}:{line}:{text}")?;
            }
        }
    }
    Ok(())
}
