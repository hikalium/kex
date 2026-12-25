//! The definition index of a commit: where each name is defined, and under
//! which condition. `docs/format.md` describes the layout.
//!
//! ```text
//! definition table   <key>\t<offset> <packed> <size>
//! bucket             <name>\t<kind>\t<path>\t<line>\t<condition>
//! ```
//!
//! The table has one row per bucket, sorted by key; the first row has the
//! empty key. All definitions of a name are in the bucket of the last row
//! whose key is not greater. A key is the first name of its bucket or a
//! start of that name (see [`table_key`]).

use crate::index::valid_path;
use crate::site::{Location, number};

/// Tag of the definition table in a row of the release list.
pub const TAG: &str = "defs";

/// Tag of the definition table of the files that differ from the base, in
/// an index laid over the index of another commit: `defs` then names the
/// table of that commit.
pub const DELTA_TAG: &str = "defs.d";

/// Tag of the list of paths whose rows in the base index are void.
pub const GONE_TAG: &str = "defs.d.gone";

/// Reads a list of void paths: one path per line, ascending. `None` unless
/// it is well formed and not empty.
pub fn parse_gone(text: &str) -> Option<Vec<&str>> {
    let paths: Vec<&str> = text.lines().collect();
    let sorted = paths
        .windows(2)
        .all(|pair| pair[0].as_bytes() < pair[1].as_bytes());
    let whole = text.ends_with('\n') && paths.iter().all(|path| valid_path(path));
    (sorted && whole).then_some(paths)
}

/// What a definition can be, as written in a bucket.
pub const KINDS: [&str; 9] = [
    "function",
    "variable",
    "struct",
    "union",
    "enum",
    "enumerator",
    "typedef",
    "macro",
    "label",
];

/// One definition candidate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Def<'a> {
    pub name: &'a str,
    /// Path from the root of the tree.
    pub path: &'a str,
    /// Line of the name, counted from 1.
    pub line: u64,
    pub kind: &'static str,
    /// The `#if` condition of the line as a C preprocessor expression, or
    /// the empty text when the line is unconditional.
    pub condition: &'a str,
}

/// True for names the index can hold: C identifiers, at most 255 bytes.
pub fn valid_name(name: &str) -> bool {
    (1..=255).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$')
        && !name.as_bytes()[0].is_ascii_digit()
}

/// True for text a condition can be: printable, without tabs or line ends.
pub fn valid_condition(condition: &str) -> bool {
    condition.chars().all(|c| !c.is_control())
}

/// True when the builder starts a new bucket at `name`. The choice depends
/// on the name alone, so a range of names that does not change between two
/// commits gives the same bucket bytes in both. About one name in 1024
/// starts a bucket.
pub fn starts_bucket(name: &str) -> bool {
    fnv1a(name) >> 22 == 0
}

/// FNV-1a, 32 bits.
pub(crate) fn fnv1a(text: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for b in text.bytes() {
        hash = (hash ^ u32::from(b)).wrapping_mul(0x0100_0193);
    }
    hash
}

/// Reads a definition table. `None` unless every row is well formed, the
/// first name is empty and the names are sorted and distinct.
pub fn parse_table(text: &str) -> Option<Vec<(&str, Location)>> {
    parse_table_of(text, valid_name)
}

/// Reads a table whose keys satisfy `valid`.
pub(crate) fn parse_table_of(text: &str, valid: fn(&str) -> bool) -> Option<Vec<(&str, Location)>> {
    let mut rows: Vec<(&str, Location)> = Vec::new();
    for line in text.lines() {
        let (name, at) = line.split_once('\t')?;
        let mut fields = at.split(' ');
        let offset = number(fields.next()?)?;
        let packed = number(fields.next()?)?;
        let size = number(fields.next()?)?;
        crate::checked::location_end(offset, packed, size, 1)?;
        let ordered = match rows.last() {
            None => name.is_empty(),
            Some((before, _)) => valid(name) && *before < name,
        };
        if !ordered || size == 0 || fields.next().is_some() {
            return None;
        }
        rows.push((
            name,
            Location {
                offset,
                packed,
                size,
            },
        ));
    }
    (!rows.is_empty()).then_some(rows)
}

/// The key of the table row of a bucket whose first name is `first`, when
/// the bucket before ends with the name `before`: the shortest start of
/// `first` that sorts after `before`. A reader only compares keys with
/// names, so any key between the two finds the same bucket, and a short
/// one keeps the table small.
pub fn table_key<'a>(before: &str, first: &'a str) -> &'a str {
    let shared = before
        .bytes()
        .zip(first.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    first.get(..shared + 1).unwrap_or(first)
}

/// One row of a definition table.
pub fn format_table_row(first: &str, at: Location) -> String {
    format!("{first}\t{} {} {}\n", at.offset, at.packed, at.size)
}

/// The bucket that holds every definition of `name`.
pub fn bucket_of(table: &[(&str, Location)], name: &str) -> Option<Location> {
    let after = table.partition_point(|row| row.0 <= name);
    table.get(after.checked_sub(1)?).map(|row| row.1)
}

/// Reads a bucket. `None` unless every row is well formed and the rows are
/// sorted by name, path, line and kind, without repeats.
pub fn parse_bucket(text: &str) -> Option<Vec<Def<'_>>> {
    let mut rows: Vec<Def> = Vec::new();
    for line in text.lines() {
        let mut cols = line.split('\t');
        let (name, kind, path) = (cols.next()?, cols.next()?, cols.next()?);
        let line = number(cols.next()?).filter(|&n| n != 0)?;
        let condition = cols.next()?;
        let kind = KINDS.iter().find(|k| **k == kind)?;
        let def = Def {
            name,
            path,
            line,
            kind,
            condition,
        };
        if cols.next().is_some()
            || !valid_name(name)
            || !valid_path(path)
            || !valid_condition(condition)
            || rows.last().is_some_and(|before| *before >= def)
        {
            return None;
        }
        rows.push(def);
    }
    (!rows.is_empty()).then_some(rows)
}

/// One row of a bucket.
pub fn format_def(def: &Def) -> String {
    format!(
        "{}\t{}\t{}\t{}\t{}\n",
        def.name, def.kind, def.path, def.line, def.condition
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_key_is_the_shortest_start_that_sorts_after_the_name_before() {
        for (before, first, key) in [
            ("abc", "abd", "abd"),
            ("abc", "abcd", "abcd"),
            ("abc", "b_long_name", "b"),
            ("a", "ab_long", "ab"),
            ("Z", "_x", "_"),
        ] {
            assert_eq!(table_key(before, first), key);
            assert!(before < key && key <= first && valid_name(key));
        }
    }

    fn at(offset: u64) -> Location {
        Location {
            offset,
            packed: 2,
            size: 9,
        }
    }

    #[test]
    fn tables_find_the_bucket_of_a_name() {
        let text = [
            format_table_row("", at(0)),
            format_table_row("b", at(10)),
            format_table_row("d", at(20)),
        ]
        .concat();
        let table = parse_table(&text).unwrap();
        for (name, offset) in [
            ("a", 0),
            ("b", 10),
            ("c", 10),
            ("d", 20),
            ("zz", 20),
            ("B", 0),
        ] {
            assert_eq!(bucket_of(&table, name), Some(at(offset)), "{name}");
        }
        for bad in [
            "",
            "a\t0 2 9\n",
            "\t0 2 9\nb\t0 2 9\na\t0 2 9\n",
            "\t0 2 9\nb\t0 2 9\nb\t0 2 9\n",
            "\t0 2 9\nb c\t0 2 9\n",
            "\t0 0 9\n",
            "\t0 2 0\n",
            "\t0 2\n",
            "\t0 2 9 1\n",
            "\t00 2 9\n",
        ] {
            assert_eq!(parse_table(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn void_paths_are_valid_and_ascend() {
        assert_eq!(parse_gone("a/b.c\nc.h\n"), Some(vec!["a/b.c", "c.h"]));
        for bad in ["", "a.c", "b.c\na.c\n", "a.c\na.c\n", "/a.c\n", "a.c\n\n"] {
            assert_eq!(parse_gone(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn buckets_round_trip_and_reject_damage() {
        let defs = [
            Def {
                name: "schedule",
                path: "kernel/sched/core.c",
                line: 6775,
                kind: "function",
                condition: "",
            },
            Def {
                name: "schedule",
                path: "kernel/sched/core.c",
                line: 6775,
                kind: "macro",
                condition: "defined(CONFIG_X) && A > 1",
            },
            Def {
                name: "task_struct",
                path: "include/linux/sched.h",
                line: 778,
                kind: "struct",
                condition: "",
            },
        ];
        let text: String = defs.iter().map(format_def).collect();
        assert_eq!(parse_bucket(&text).unwrap(), defs);
        let row = "a\tfunction\tf.c\t3\t\n";
        assert!(parse_bucket(row).is_some());
        for bad in [
            String::new(),
            format!("{row}{row}"),
            format!("b\tmacro\tf.c\t1\t\n{row}"),
            row.replace("function", "method"),
            row.replace("f.c", "../f.c"),
            row.replace("\t3\t", "\t0\t"),
            row.replace("\t3\t", "\t03\t"),
            row.replace("a\t", "1a\t"),
            row.replace("a\t", "\t"),
            row.replace("\t\n", "\n"),
            row.replace("\t\n", "\tx\ty\n"),
            row.replace("\t\n", "\t\u{1}\n"),
        ] {
            assert_eq!(parse_bucket(&bad), None, "{bad:?}");
        }
    }

    #[test]
    fn bucket_starts_depend_on_the_name_only() {
        let starts = (0..100_000)
            .filter(|n| starts_bucket(&format!("name_{n}")))
            .count();
        assert!((50..200).contains(&starts), "{starts}");
        assert_eq!(starts_bucket("schedule"), starts_bucket("schedule"));
    }
}
