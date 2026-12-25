//! A record of the builder that grows by a few rows with each build, kept
//! so that a build writes about as much as it adds.
//!
//! ```text
//! <name>.<hex digit>   <ID> <fields>     the base, sorted
//! <name>.new           rows              the first line, then rows like the base's, sorted
//! ```
//!
//! A row starts with an ID of hex digits and belongs to the base file of
//! the ID's first digit. A build leaves the base files as they are and
//! writes the rows that are not in them to `<name>.new`. The base files are
//! written again, and `<name>.new` emptied, only when the new rows are more
//! than one in [`MERGE`] of the base's: a publisher uploads the files that
//! changed, so a day of Linux costs a few kilobytes instead of the whole
//! record. `<name>.new` keeps its first line when it has no rows, because a
//! static host may not take an empty file.

use crate::Failure;
use kex_data::{Sink, Store};
use std::path::Path;

/// Number of base files, by the first hex digit of the ID.
pub const PARTS: usize = 16;

/// The base is written again when it has fewer than this many rows for
/// each new row.
const MERGE: usize = 8;

/// First line of `<name>.new`.
const HEADER: &str = "rows";

/// Key of the base file with the rows whose ID starts with hex digit `part`.
pub fn part_key(name: &str, part: usize) -> String {
    format!("{name}.{part:x}")
}

/// Key of the file with the rows that the base files do not hold.
pub fn new_key(name: &str) -> String {
    format!("{name}.new")
}

/// The rows of a record as they are stored: the text of the base files
/// that exist, and the rows of `<name>.new`.
pub struct Loaded {
    pub base: Vec<String>,
    pub new: String,
}

/// Reads the record `name` from the data directory `out`. A record that
/// was never written is empty.
pub fn load(store: &impl Store, out: &Path, name: &str) -> Result<Loaded, Failure> {
    let mut base = Vec::new();
    for key in (0..PARTS).map(|part| part_key(name, part)) {
        if out.join(&key).is_file() {
            base.push(String::from_utf8(store.get(&key)?)?);
        }
    }
    let key = new_key(name);
    let new = if out.join(&key).is_file() {
        let text = String::from_utf8(store.get(&key)?)?;
        let rows = text
            .strip_prefix(HEADER)
            .and_then(|rest| rest.strip_prefix('\n'))
            .ok_or_else(|| format!("malformed {key}"))?;
        rows.to_string()
    } else {
        String::new()
    };
    Ok(Loaded { base, new })
}

/// What [`save`] is to write: `Some(parts)` is the text of every base file
/// when the base takes the new rows in, with `new` empty.
fn plan(
    base_rows: usize,
    mut new: Vec<String>,
    all: impl FnOnce() -> Vec<String>,
) -> (Option<Vec<String>>, String) {
    if new.len().saturating_mul(MERGE) <= base_rows {
        new.sort();
        return (None, format!("{HEADER}\n{}", new.concat()));
    }
    let mut parts = vec![Vec::new(); PARTS];
    for row in all() {
        let digit = row.get(..1).and_then(|d| usize::from_str_radix(d, 16).ok());
        parts[digit.unwrap_or(0)].push(row);
    }
    let parts = parts.into_iter().map(|mut rows| {
        rows.sort();
        rows.concat()
    });
    (Some(parts.collect()), format!("{HEADER}\n"))
}

/// Stores the record `name`. `base_rows` is the number of rows in the base
/// files as [`load`] read them, `new` the rows that are not among them, and
/// `all` gives every row; each row ends with a line break.
pub fn save(
    sink: &mut impl Sink,
    name: &str,
    base_rows: usize,
    new: Vec<String>,
    all: impl FnOnce() -> Vec<String>,
) -> Result<(), Failure> {
    let (parts, new) = plan(base_rows, new, all);
    for (part, rows) in parts.iter().flatten().enumerate() {
        if !rows.is_empty() {
            sink.put(&part_key(name, part), rows.as_bytes())?;
        }
    }
    sink.put(&new_key(name), new.as_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| format!("{id} 1\n")).collect()
    }

    #[test]
    fn few_new_rows_leave_the_base_as_it_is() {
        let (parts, new) = plan(16, rows(&["b2", "a1"]), || unreachable!());
        assert!(parts.is_none());
        assert_eq!(new, "rows\na1 1\nb2 1\n");
        let (parts, new) = plan(16, Vec::new(), || unreachable!());
        assert!(parts.is_none());
        assert_eq!(new, "rows\n");
    }

    #[test]
    fn many_new_rows_go_into_the_base() {
        let all = || rows(&["f0", "a1", "a0", "0c"]);
        let (parts, new) = plan(16, rows(&["a1", "a0", "0c"]), all);
        let parts = parts.unwrap();
        assert_eq!(new, "rows\n");
        assert_eq!(parts.len(), PARTS);
        assert_eq!(parts[0], "0c 1\n");
        assert_eq!(parts[10], "a0 1\na1 1\n");
        assert_eq!(parts[15], "f0 1\n");
        // The first rows of a record have no base to stay out of.
        let (parts, _) = plan(0, rows(&["a1"]), || rows(&["a1"]));
        assert_eq!(parts.unwrap()[10], "a1 1\n");
    }

    #[test]
    fn reads_back_what_it_stored() {
        let dir = std::env::temp_dir().join(format!("kex-record-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("build")).unwrap();
        let mut store = kex_data::Directory(dir.clone());
        let name = "build/sample";
        assert!(load(&store, &dir, name).unwrap().base.is_empty());
        save(&mut store, name, 0, rows(&["a1", "0c"]), || {
            rows(&["a1", "0c"])
        })
        .unwrap();
        let loaded = load(&store, &dir, name).unwrap();
        assert_eq!(loaded.base, ["0c 1\n", "a1 1\n"]);
        assert_eq!(loaded.new, "");
        save(&mut store, name, 16, rows(&["b2"]), || unreachable!()).unwrap();
        let loaded = load(&store, &dir, name).unwrap();
        assert_eq!(loaded.base, ["0c 1\n", "a1 1\n"]);
        assert_eq!(loaded.new, "b2 1\n");
        std::fs::write(dir.join("build/sample.new"), "b2 1\n").unwrap();
        assert!(load(&store, &dir, name).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
