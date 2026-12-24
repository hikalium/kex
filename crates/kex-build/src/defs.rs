//! Builds the definition index of one commit (see `docs/format.md`).

use crate::{BlobKey, Failure, read_blobs};
use kex_data::{Sink, Writer};
use kex_format::defs::{self, Def};
use kex_format::site::Location;
use kex_scan::FileScan;
use std::collections::HashMap;

/// What [`index`] wrote.
pub struct Built {
    /// Location of the definition table.
    pub table: Location,
    pub definitions: usize,
    /// Candidates left out because the format cannot carry their name or
    /// condition.
    pub skipped: usize,
}

/// Scans every C and assembly file of `tree`, reading the blobs from Git,
/// and appends the definition index to the pack. `None` when the tree
/// defines nothing.
pub fn index<S: Sink>(
    git_dir: &str,
    tree: &[(&str, BlobKey)],
    writer: &mut Writer<S>,
) -> Result<Option<Built>, Failure> {
    // Symbolic links are not followed: their targets are scanned under
    // their own paths.
    let sources: Vec<(&str, &BlobKey, kex_scan::Language)> = tree
        .iter()
        .filter(|(_, key)| !key.1)
        .filter_map(|(path, key)| Some((*path, key, kex_scan::language(path)?)))
        .collect();
    // A blob is scanned once per language, however many paths share it.
    let mut wanted: Vec<&BlobKey> = Vec::new();
    let mut languages = Vec::new();
    let mut slots: HashMap<(&BlobKey, bool), usize> = HashMap::new();
    let mut slot_of = Vec::with_capacity(sources.len());
    for (_, key, language) in &sources {
        let c = *language == kex_scan::Language::C;
        let next = wanted.len();
        let slot = *slots.entry((key, c)).or_insert(next);
        if slot == next {
            wanted.push(key);
            languages.push(*language);
        }
        slot_of.push(slot);
    }
    let mut scans: Vec<FileScan> = Vec::with_capacity(wanted.len());
    read_blobs(git_dir, &wanted, |_, raw| {
        scans.push(kex_scan::scan(languages[scans.len()], raw));
        Ok(())
    })?;
    let mut skipped = 0;
    let mut rows: Vec<Def> = Vec::new();
    for ((path, _, _), slot) in sources.iter().zip(slot_of) {
        let scan = &scans[slot];
        for def in &scan.defs {
            let condition = scan.conds[def.cond as usize].as_str();
            let kind = def.kind.as_str();
            let kind = defs::KINDS.iter().find(|k| **k == kind);
            match kind {
                Some(kind) if defs::valid_name(&def.name) && defs::valid_condition(condition) => {
                    rows.push(Def {
                        name: &def.name,
                        path,
                        line: u64::from(def.line),
                        kind,
                        condition,
                    });
                }
                _ => skipped += 1,
            }
        }
    }
    if rows.is_empty() {
        return Ok(None);
    }
    rows.sort_unstable();
    rows.dedup();
    let definitions = rows.len();
    let table = writer.definitions(rows)?;
    Ok(Some(Built {
        table,
        definitions,
        skipped,
    }))
}
