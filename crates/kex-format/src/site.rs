//! The published data: a list of releases, and one pack that holds every
//! file, directory listing and directory table. `docs/format.md` describes
//! the layout; this module reads and writes its three text formats.
//!
//! ```text
//! releases          kex 2 <chunk size>
//!                   <name>\t<commit>\t<offset> <packed> <size>[\t<tag>:<offset> <packed> <size>]...
//! directory table   <directory>\t<offset> <packed> <size>
//! listing           <name>/
//!                   <name>\t<offset> <packed> <size> <lines> <kind>
//! ```

use crate::checked;
use crate::index::{KINDS, valid_path};

/// The format number in the first line of the release list.
pub const VERSION: u64 = 2;
/// Key of the release list, relative to the data root.
pub const RELEASES: &str = "releases";
/// Chunk size the builder uses unless told otherwise (1 MiB).
pub const DEFAULT_CHUNK: u64 = 1 << 20;
/// Largest release list, directory table or listing a reader accepts,
/// after decompression (32 MiB).
pub const MAX_TABLE: u64 = checked::MAX_FILE;

/// Key of chunk number `n` of the pack.
pub fn chunk_key(n: u64) -> String {
    format!("pack/{n}")
}

/// Compressed bytes in the pack and their length after decompression.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Location {
    pub offset: u64,
    pub packed: u64,
    pub size: u64,
}

/// One published commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    /// The series the commit belongs to, such as `v6.12` or `master`.
    pub name: String,
    /// The 40-digit commit ID.
    pub commit: String,
    /// The commit's directory table.
    pub dirs: Location,
    /// Further objects of the commit, such as search indexes: a tag and a
    /// location each. Readers skip tags they do not know.
    pub extra: Vec<(String, Location)>,
}

/// Where a series stands in the version menu. A name that is no version
/// number, such as `master`, is a branch that is ahead of every release and
/// comes first. Then the newest version comes first: a stable series
/// (`6.12`) before the release it continues (`v6.12`), and a release before
/// its candidates (`v6.12-rc1`).
pub fn rank(name: &str) -> (bool, std::cmp::Reverse<Vec<u32>>, bool, bool) {
    let (version, candidate) = name.split_once('-').unwrap_or((name, ""));
    let digits = version.strip_prefix('v');
    let numbers: Option<Vec<u32>> = digits
        .unwrap_or(version)
        .split('.')
        .map(|n| n.parse().ok())
        .collect();
    match numbers {
        Some(numbers) => (
            true,
            std::cmp::Reverse(numbers),
            !candidate.is_empty(),
            digits.is_some(),
        ),
        None => (false, std::cmp::Reverse(Vec::new()), false, false),
    }
}

/// The commit that a reader opens when none is named: the latest commit of
/// the series that [`rank`] puts first, and of the one listed first when
/// several rank the same.
pub fn newest(rows: &[Release]) -> Option<&Release> {
    rows.iter().min_by_key(|row| rank(&row.name))
}

/// The release list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Releases {
    /// Bytes per chunk file. Never zero.
    pub chunk: u64,
    /// Newest first within a name: the first row of a name is its latest
    /// commit, later rows keep older permalinks working.
    pub rows: Vec<Release>,
}

/// One file in a listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    /// Path from the root of the tree.
    pub path: String,
    pub at: Location,
    /// Number of lines shown for the file. Never zero.
    pub lines: u64,
    pub kind: &'static str,
}

/// One row of a listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Child {
    /// A directory: its path from the root, without a trailing slash.
    Dir(String),
    File(File),
}

/// A decimal number without a sign or leading zeros.
pub fn number(s: &str) -> Option<u64> {
    let plain = (s == "0" || !s.starts_with('0')) && s.bytes().all(|b| b.is_ascii_digit());
    plain.then(|| s.parse().ok())?
}

fn hex40(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// True for names a release may carry: 1 to 64 of `A-Z a-z 0-9 . _ -`,
/// not starting with `.` or `-`, and not 40 hex digits (a commit ID).
pub fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        && !name.starts_with(['.', '-'])
        && !hex40(name)
}

/// True for tags of extra objects: 1 to 32 of `a-z 0-9 . -`.
pub fn valid_tag(tag: &str) -> bool {
    (1..=32).contains(&tag.len())
        && tag
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
}

/// `<offset> <packed> <size>` of a table or listing: text of at least one
/// byte and at most [`MAX_TABLE`].
fn table_location(fields: &mut std::str::Split<'_, char>) -> Option<Location> {
    let offset = number(fields.next()?)?;
    let packed = number(fields.next()?)?;
    let size = number(fields.next()?)?;
    if size == 0 {
        return None;
    }
    checked::location_end(offset, packed, size, 1)?;
    Some(Location {
        offset,
        packed,
        size,
    })
}

/// Reads the release list. `None` unless every row is well formed and no
/// commit appears twice.
pub fn parse_releases(text: &str) -> Option<Releases> {
    let mut lines = text.lines();
    let mut header = lines.next()?.split(' ');
    if header.next()? != "kex" || number(header.next()?)? != VERSION {
        return None;
    }
    let chunk = number(header.next()?).filter(|&c| c != 0)?;
    if header.next().is_some() {
        return None;
    }
    let mut rows: Vec<Release> = Vec::new();
    for line in lines {
        let mut cols = line.split('\t');
        let (name, commit, at) = (cols.next()?, cols.next()?, cols.next()?);
        let mut fields = at.split(' ');
        let dirs = table_location(&mut fields)?;
        if fields.next().is_some()
            || !valid_name(name)
            || !hex40(commit)
            || rows.iter().any(|r| r.commit == commit)
        {
            return None;
        }
        let mut extra: Vec<(String, Location)> = Vec::new();
        for col in cols {
            let (tag, at) = col.split_once(':')?;
            let mut fields = at.split(' ');
            let at = table_location(&mut fields)?;
            if fields.next().is_some() || !valid_tag(tag) || extra.iter().any(|e| e.0 == tag) {
                return None;
            }
            extra.push((tag.into(), at));
        }
        rows.push(Release {
            name: name.into(),
            commit: commit.into(),
            dirs,
            extra,
        });
    }
    Some(Releases { chunk, rows })
}

/// Writes the release list that [`parse_releases`] reads.
pub fn format_releases(releases: &Releases) -> String {
    let mut out = format!("kex {VERSION} {}\n", releases.chunk);
    for r in &releases.rows {
        out.push_str(&format!(
            "{}\t{}\t{} {} {}",
            r.name, r.commit, r.dirs.offset, r.dirs.packed, r.dirs.size
        ));
        for (tag, at) in &r.extra {
            out.push_str(&format!("\t{tag}:{} {} {}", at.offset, at.packed, at.size));
        }
        out.push('\n');
    }
    out
}

/// Reads a directory table: every directory of a commit with the location
/// of its listing, the root as the empty path, sorted by path. `None`
/// unless the table is well formed, sorted and starts with the root.
pub fn parse_dirs(text: &str) -> Option<Vec<(&str, Location)>> {
    let mut rows: Vec<(&str, Location)> = Vec::new();
    for line in text.lines() {
        let (path, at) = line.split_once('\t')?;
        let mut fields = at.split(' ');
        let at = table_location(&mut fields)?;
        let ordered = match rows.last() {
            None => path.is_empty(),
            Some((before, _)) => valid_path(path) && *before < path,
        };
        if !ordered || fields.next().is_some() {
            return None;
        }
        rows.push((path, at));
    }
    (!rows.is_empty()).then_some(rows)
}

/// One row of a directory table.
pub fn format_dir(path: &str, at: Location) -> String {
    format!("{path}\t{} {} {}\n", at.offset, at.packed, at.size)
}

/// Reads the listing of directory `dir` (the empty path for the root).
/// `None` unless every row is well formed and the names are sorted and
/// distinct.
pub fn parse_listing(dir: &str, text: &str) -> Option<Vec<Child>> {
    let join = |name: &str| {
        if dir.is_empty() {
            name.to_string()
        } else {
            format!("{dir}/{name}")
        }
    };
    let mut children = Vec::new();
    let mut before: Option<&str> = None;
    for line in text.lines() {
        let (name, child) = match line.split_once('\t') {
            None => {
                let name = line.strip_suffix('/')?;
                (name, Child::Dir(join(name)))
            }
            Some((name, record)) => {
                let mut fields = record.split(' ');
                let offset = number(fields.next()?)?;
                let packed = number(fields.next()?)?;
                let size = number(fields.next()?)?;
                let lines = number(fields.next()?)?;
                let kind = fields.next()?;
                let kind = KINDS.iter().find(|k| **k == kind)?;
                if fields.next().is_some() {
                    return None;
                }
                checked::location_end(offset, packed, size, lines)?;
                let at = Location {
                    offset,
                    packed,
                    size,
                };
                (
                    name,
                    Child::File(File {
                        path: join(name),
                        at,
                        lines,
                        kind,
                    }),
                )
            }
        };
        if name.contains('/') || !valid_path(name) || before.is_some_and(|b| b >= name) {
            return None;
        }
        before = Some(name);
        children.push(child);
    }
    (!children.is_empty()).then_some(children)
}

/// The listing row of a subdirectory called `name`.
pub fn format_subdir(name: &str) -> String {
    format!("{name}/\n")
}

/// The listing row of a file called `name`.
pub fn format_file(name: &str, at: Location, lines: u64, kind: &str) -> String {
    format!(
        "{name}\t{} {} {} {lines} {kind}\n",
        at.offset, at.packed, at.size
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_release_is_a_branch_or_the_highest_version() {
        let row = |name: &str, commit: &str| Release {
            name: name.into(),
            commit: commit.into(),
            dirs: Location {
                offset: 0,
                packed: 1,
                size: 1,
            },
            extra: Vec::new(),
        };
        let pick = |rows: &[Release]| newest(rows).map(|r| r.commit.clone());
        assert_eq!(pick(&[]), None);
        let releases = [row("v6.6", "a"), row("v6.12", "b"), row("v6.12-rc1", "c")];
        assert_eq!(pick(&releases).as_deref(), Some("b"));
        // A branch is ahead of every release; its first row is its latest commit.
        let mut with_branch = releases.to_vec();
        with_branch.extend([row("master", "d"), row("master", "e"), row("next", "f")]);
        assert_eq!(pick(&with_branch).as_deref(), Some("d"));
    }

    const COMMIT: &str = "adc218676eef25575469234709c2d87185ca223a";

    #[test]
    fn release_lists_round_trip_and_reject_damage() {
        let releases = Releases {
            chunk: 1024,
            rows: vec![
                Release {
                    name: "v6.12".into(),
                    commit: COMMIT.into(),
                    dirs: Location {
                        offset: 9,
                        packed: 4,
                        size: 30,
                    },
                    extra: vec![(
                        "paths.0".into(),
                        Location {
                            offset: 40,
                            packed: 2,
                            size: 5,
                        },
                    )],
                },
                Release {
                    name: "v6.12".into(),
                    commit: COMMIT.replace('a', "b"),
                    dirs: Location {
                        offset: 0,
                        packed: 4,
                        size: 30,
                    },
                    extra: Vec::new(),
                },
            ],
        };
        let text = format_releases(&releases);
        assert_eq!(text.lines().next(), Some("kex 2 1024"));
        assert_eq!(parse_releases(&text), Some(releases));
        assert_eq!(
            parse_releases("kex 2 1024\n").map(|r| r.rows.len()),
            Some(0)
        );
        let row = format!("v6.12\t{COMMIT}\t0 4 30\n");
        for bad in [
            String::new(),
            format!("kex 1 1024\n{row}"),
            format!("kex 2 0\n{row}"),
            format!("kex 2 1024 x\n{row}"),
            format!("kex 2 1024\n{row}{row}"),
            format!("kex 2 1024\n{}", row.replace("0 4 30", "0 0 30")),
            format!("kex 2 1024\n{}", row.replace("0 4 30", "0 4 0")),
            format!("kex 2 1024\n{}", row.replace("0 4 30", "0 4 30 1")),
            format!("kex 2 1024\n{}", row.replace("0 4 30", "00 4 30")),
            format!("kex 2 1024\n{}", row.replace("v6.12", "../x")),
            format!("kex 2 1024\n{}", row.replace("v6.12", COMMIT)),
            format!("kex 2 1024\n{}", row.replace(COMMIT, "abc")),
            format!("kex 2 1024\n{}", row.replace("30\n", "30\tPaths:1 2 3\n")),
            format!(
                "kex 2 1024\n{}",
                row.replace("30\n", "30\tp:1 2 3\tp:4 2 3\n")
            ),
            format!("kex 2 1024\n{}", row.replace("30\n", "30\tp:1 0 3\n")),
            format!("kex 2 1024\n{}", row.replace("30\n", "30\tp\n")),
        ] {
            assert_eq!(parse_releases(&bad), None, "{bad:?}");
        }
    }

    #[test]
    fn directory_tables_start_at_the_root_and_are_sorted() {
        let at = Location {
            offset: 3,
            packed: 2,
            size: 9,
        };
        let text = [
            format_dir("", at),
            format_dir("a", at),
            format_dir("a/b", at),
            format_dir("b", at),
        ]
        .concat();
        let rows = parse_dirs(&text).unwrap();
        assert_eq!(
            rows.iter().map(|r| r.0).collect::<Vec<_>>(),
            ["", "a", "a/b", "b"]
        );
        assert_eq!(rows[2].1, at);
        for bad in [
            "",
            "a\t3 2 9\n",
            "\t3 2 9\nb\t3 2 9\na\t3 2 9\n",
            "\t3 2 9\na\t3 2 9\na\t3 2 9\n",
            "\t3 2 9\n../a\t3 2 9\n",
            "\t3 2\n",
            "\t3 0 9\n",
        ] {
            assert_eq!(parse_dirs(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn listings_hold_sorted_directories_and_files() {
        let at = Location {
            offset: 5,
            packed: 7,
            size: 11,
        };
        let text = [
            format_file("Makefile", at, 2, "text"),
            format_subdir("kernel"),
            format_file("x y.bin", at, 1, "hex"),
        ]
        .concat();
        let rows = parse_listing("a", &text).unwrap();
        assert_eq!(rows[1], Child::Dir("a/kernel".into()));
        assert_eq!(
            rows[0],
            Child::File(File {
                path: "a/Makefile".into(),
                at,
                lines: 2,
                kind: "text"
            })
        );
        assert_eq!(
            parse_listing("", &text).unwrap()[1],
            Child::Dir("kernel".into())
        );
        for bad in [
            "",
            "b/\na/\n",
            "a/\na/\n",
            "a\n",
            "a/b/\n",
            "../\n",
            "f\t5 7 11 2 nope\n",
            "f\t5 7 11 0 text\n",
            "f\t5 7 11 13 text\n",
            "f\t5 0 11 2 text\n",
            "f\t5 7 11 2 text x\n",
            "f\t5 7 11 2\n",
        ] {
            assert_eq!(parse_listing("", bad), None, "{bad:?}");
        }
    }
}
