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
    // Files are read a batch at a time, so that a store on a network gets
    // their requests together and `-n` still stops early.
    let mut rest = found.as_slice();
    while left != 0 && !rest.is_empty() {
        // As many files as the lines still to print need, as far as the
        // index can tell: it counts the lines of each file.
        let mut expected = 0usize;
        let wanted = |u: &&kex_data::uses::FileUse| {
            let more = expected < left;
            expected = expected.saturating_add(if o.files { 1 } else { u.lines.max(1) as usize });
            more
        };
        let batch = &rest[..rest.iter().take(64).take_while(wanted).count()];
        rest = &rest[batch.len()..];
        let paths = batch
            .iter()
            .map(|u| index.path(u.file))
            .collect::<Result<Vec<String>, _>>()?;
        if o.files {
            for (u, path) in batch.iter().zip(&paths).take(left) {
                left -= 1;
                if o.json {
                    writeln!(
                        out,
                        "{head},\"path\":{},\"lines\":{}}}",
                        json(path),
                        u.lines
                    )?;
                } else {
                    writeln!(out, "{}\t{path}", u.lines)?;
                }
            }
            continue;
        }
        let names: Vec<&str> = paths.iter().map(String::as_str).collect();
        let lines = index.lines_all(&names, name)?;
        for (path, (line, text)) in paths
            .iter()
            .zip(lines)
            .flat_map(|(path, lines)| lines.into_iter().map(move |row| (path, row)))
        {
            if left == 0 {
                break;
            }
            left -= 1;
            if o.json {
                writeln!(
                    out,
                    "{head},\"path\":{},\"line\":{line},\"text\":{}}}",
                    json(path),
                    json(&text)
                )?;
            } else {
                writeln!(out, "{path}:{line}:{text}")?;
            }
        }
    }
    Ok(())
}
