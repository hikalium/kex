//! The list of every file the data site has published, and the rules a new
//! set of files must meet before it is uploaded.
//!
//! ```text
//! kex-files 1
//! <40-hex Git blob ID of the file's bytes> <size in bytes> <path>
//! ```
//!
//! Rows are sorted by path. The list is published as [`LISTING`] next to the
//! data, so a later run can tell new files from published ones without
//! holding the published ones.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};

/// Where the list lives inside the data directory.
pub const LISTING: &str = "ingest/files";

/// What a later run may replace, as the error message names it.
const MUTABLE: &str = "releases, _headers and build/";

/// True for the builder's own records: `kex-build` writes them under
/// `build/` and reads them back on its next run. Readers do not use them.
fn is_record(path: &str) -> bool {
    path.starts_with("build/")
}

/// True for the files a later run may replace. Every other published file
/// is immutable.
pub fn is_mutable(path: &str) -> bool {
    matches!(path, "releases" | "_headers") || is_record(path)
}

/// True for the files `kex-build` needs from the previous run: the release
/// list and its own records. It needs no chunk.
pub fn is_state(path: &str) -> bool {
    path == "releases" || is_record(path)
}

/// Cloudflare Pages limits on the free plan.
pub const MAX_FILES: usize = 20_000;
pub const MAX_FILE_BYTES: u64 = 25 * 1024 * 1024;

const HEADER: &str = "kex-files 1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    /// The Git blob ID of the file's bytes.
    pub id: String,
    pub size: u64,
}

pub type Listing = BTreeMap<String, File>;

/// True for paths made of non-empty components of ASCII letters, digits,
/// `.`, `_` and `-`, none of them `.` or `..`.
pub fn valid_path(path: &str) -> bool {
    !path.is_empty()
        && path.split('/').all(|part| {
            !matches!(part, "" | "." | "..")
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        })
}

fn is_id(id: &str) -> bool {
    id.len() == 40 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn parse(text: &str) -> Result<Listing, String> {
    let mut rows = text.lines();
    if rows.next() != Some(HEADER) {
        return Err(format!("{LISTING}: the first line is not \"{HEADER}\""));
    }
    let mut listing = Listing::new();
    let mut last = "";
    for row in rows {
        let bad = || format!("{LISTING}: bad row {row:?}");
        let mut fields = row.splitn(3, ' ');
        let id = fields.next().filter(|id| is_id(id)).ok_or_else(bad)?;
        let size = fields.next().ok_or_else(bad)?;
        let path = fields.next().filter(|p| valid_path(p)).ok_or_else(bad)?;
        if size.starts_with('+') || path <= last || path == LISTING {
            return Err(bad());
        }
        let size = size.parse().map_err(|_| bad())?;
        listing.insert(
            path.to_string(),
            File {
                id: id.to_string(),
                size,
            },
        );
        last = path;
    }
    Ok(listing)
}

pub fn render(listing: &Listing) -> String {
    let mut text = format!("{HEADER}\n");
    for (path, file) in listing {
        text.push_str(&format!("{} {} {path}\n", file.id, file.size));
    }
    text
}

fn walk(root: &Path, prefix: &str, found: &mut Vec<(String, u64)>) -> Result<(), String> {
    let dir = if prefix.is_empty() {
        root.to_path_buf()
    } else {
        root.join(prefix)
    };
    let entries = std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
        let name = entry.file_name();
        let name = name.to_str().unwrap_or("");
        let path = if prefix.is_empty() {
            name.to_string()
        } else {
            format!("{prefix}/{name}")
        };
        if name.is_empty() || !valid_path(&path) {
            return Err(format!(
                "{}: the name cannot be published",
                entry.path().display()
            ));
        }
        // `symlink_metadata` so that a link is refused instead of followed.
        let meta = std::fs::symlink_metadata(entry.path())
            .map_err(|e| format!("{}: {e}", entry.path().display()))?;
        if meta.is_dir() {
            walk(root, &path, found)?;
        } else if meta.is_file() {
            if path != LISTING {
                found.push((path, meta.len()));
            }
        } else {
            return Err(format!("{path}: not a regular file"));
        }
    }
    Ok(())
}

/// Lists the files under `root` with the Git blob ID of each. The IDs come
/// from one `git hash-object` process.
pub fn scan(root: &Path) -> Result<Listing, String> {
    let mut found = Vec::new();
    walk(root, "", &mut found)?;
    found.sort();
    // Absolute paths: inside a Git work tree, `git hash-object` reads
    // relative ones from the top of that tree, not from its directory.
    let root = &root
        .canonicalize()
        .map_err(|e| format!("{}: {e}", root.display()))?;
    let base = root.to_str().ok_or("the data directory is not UTF-8")?;
    if base.contains('\n') {
        return Err("the data directory has a line break in its name".into());
    }
    let mut git = Command::new("git")
        .args(["hash-object", "--no-filters", "--stdin-paths"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("git hash-object: {e}"))?;
    let mut stdin = git.stdin.take().unwrap();
    let paths: String = found
        .iter()
        .map(|(path, _)| format!("{base}/{path}\n"))
        .collect();
    let writer = std::thread::spawn(move || stdin.write_all(paths.as_bytes()));
    let mut listing = Listing::new();
    let mut lines = BufReader::new(git.stdout.take().unwrap()).lines();
    for (path, size) in found {
        let id = lines
            .next()
            .and_then(Result::ok)
            .filter(|id| is_id(id))
            .ok_or_else(|| format!("git hash-object gave no ID for {path}"))?;
        listing.insert(path, File { id, size });
    }
    let wrote = writer
        .join()
        .map_err(|_| "git hash-object: writer failed")?;
    let status = git.wait().map_err(|e| format!("git hash-object: {e}"))?;
    if wrote.is_err() || !status.success() {
        return Err("git hash-object failed".into());
    }
    Ok(listing)
}

/// The result of comparing the local files with the published list.
#[derive(Debug, PartialEq, Eq)]
pub struct Staged {
    /// The published list after this run: every published file, including
    /// the ones not held locally, plus the new local files.
    pub listing: Listing,
    /// Paths to upload, in upload order. `releases` comes last, so readers
    /// never see a release whose data is not there yet. Does not include
    /// [`LISTING`] itself.
    pub upload: Vec<String>,
}

fn upload_rank(path: &str) -> u8 {
    match path {
        "releases" => 2,
        p if is_mutable(p) => 1,
        _ => 0,
    }
}

/// Merges the local files into the published list.
///
/// Fails when a published immutable file differs locally, when a file is
/// larger than [`MAX_FILE_BYTES`], or when the site would hold more than
/// [`MAX_FILES`] files counting the list itself.
pub fn stage(published: &Listing, local: &Listing) -> Result<Staged, String> {
    let mut listing = published.clone();
    let mut upload = Vec::new();
    for (path, file) in local {
        if file.size > MAX_FILE_BYTES {
            return Err(format!(
                "{path}: {} bytes is over the {MAX_FILE_BYTES} byte limit of one file",
                file.size
            ));
        }
        match published.get(path) {
            Some(old) if old == file => continue,
            Some(_) if !is_mutable(path) => {
                return Err(format!(
                    "{path}: a published file changed; published files other than {MUTABLE} must stay as they are"
                ));
            }
            _ => {}
        }
        listing.insert(path.clone(), file.clone());
        upload.push(path.clone());
    }
    if listing.len() + 1 > MAX_FILES {
        return Err(format!(
            "the site would hold {} files, over the limit of {MAX_FILES}",
            listing.len() + 1
        ));
    }
    upload.sort_by(|a, b| (upload_rank(a), a).cmp(&(upload_rank(b), b)));
    Ok(Staged { listing, upload })
}

/// Whether the delivery target serves the file. Cloudflare Pages reads
/// `_headers` as its configuration and answers 404 for it, so a restore
/// cannot fetch it and each run copies it from the repository instead.
pub fn is_served(path: &str) -> bool {
    path != "_headers"
}

/// Compares local files with the list. Returns the paths that are listed
/// but absent locally, and fails on the first file whose bytes differ.
pub fn verify(listing: &Listing, local: &Listing) -> Result<Vec<String>, String> {
    let mut absent = Vec::new();
    for (path, file) in listing {
        match local.get(path) {
            None => absent.push(path.clone()),
            Some(found) if found == file => {}
            Some(found) => {
                return Err(format!(
                    "{path}: expected {} ({} bytes), found {} ({} bytes)",
                    file.id, file.size, found.id, found.size
                ));
            }
        }
    }
    Ok(absent)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(n: u8, size: u64) -> File {
        File {
            id: format!("{n:02x}").repeat(20),
            size,
        }
    }

    fn listing(rows: &[(&str, u8, u64)]) -> Listing {
        rows.iter()
            .map(|(path, n, size)| (path.to_string(), file(*n, *size)))
            .collect()
    }

    #[test]
    fn the_list_survives_a_round_trip() {
        let list = listing(&[
            ("pack/0", 1, 10),
            ("releases", 2, 20),
            ("build/blobs", 3, 0),
        ]);
        let text = render(&list);
        assert_eq!(
            text,
            format!(
                "kex-files 1\n{} 0 build/blobs\n{} 10 pack/0\n{} 20 releases\n",
                "03".repeat(20),
                "01".repeat(20),
                "02".repeat(20)
            )
        );
        assert_eq!(parse(&text), Ok(list));
        assert_eq!(parse("kex-files 1\n"), Ok(Listing::new()));
    }

    #[test]
    fn rejects_malformed_lists() {
        let id = "ab".repeat(20);
        for body in [
            format!("{id} 1 b\n{id} 1 a\n"),      // not sorted
            format!("{id} 1 a\n{id} 1 a\n"),      // repeated
            format!("{id} 1 ../a\n"),             // parent component
            format!("{id} 1 a//b\n"),             // empty component
            format!("{id} 1 a b\n"),              // space in the path
            format!("{id} -1 a\n"),               // negative size
            format!("{id} +1 a\n"),               // signed size
            format!("{id} 1\n"),                  // no path
            format!("{} 1 a\n", "AB".repeat(20)), // upper-case ID
            format!("{id} 1 {LISTING}\n"),        // the list itself
        ] {
            assert!(parse(&format!("kex-files 1\n{body}")).is_err(), "{body}");
        }
        assert!(parse("").is_err());
        assert!(parse("kex-files 2\n").is_err());
    }

    #[test]
    fn stages_new_and_replaced_files_with_releases_last() {
        let published = listing(&[
            ("pack/0", 1, 10),
            ("releases", 2, 20),
            ("build/blobs", 3, 5),
        ]);
        // pack/0 is not held locally; pack/1 and pack/10 are new.
        let local = listing(&[
            ("releases", 4, 30),
            ("pack/10", 6, 10),
            ("pack/1", 5, 10),
            ("build/blobs", 3, 5),
            ("_headers", 7, 1),
        ]);
        let staged = stage(&published, &local).unwrap();
        assert_eq!(staged.upload, ["pack/1", "pack/10", "_headers", "releases"]);
        assert_eq!(staged.listing.len(), 6);
        assert_eq!(staged.listing["pack/0"], file(1, 10));
        assert_eq!(staged.listing["releases"], file(4, 30));
        assert!(is_state("build/uses/0123") && is_mutable("build/uses/0123"));
        assert!(is_state("releases") && !is_state("_headers") && !is_state("pack/0"));
        assert!(is_served("releases") && is_served("pack/0") && !is_served("_headers"));
        assert!(!is_mutable("pack/0") && !is_mutable("ingest/files"));
        // A second run with nothing new uploads nothing.
        let again = stage(&staged.listing, &local).unwrap();
        assert_eq!(again.upload, Vec::<String>::new());
        assert_eq!(again.listing, staged.listing);
    }

    #[test]
    fn refuses_to_change_a_published_chunk_or_break_a_limit() {
        let published = listing(&[("pack/0", 1, 10)]);
        let changed = stage(&published, &listing(&[("pack/0", 9, 10)])).unwrap_err();
        assert!(
            changed.contains("pack/0: a published file changed"),
            "{changed}"
        );
        let large = stage(&published, &listing(&[("pack/1", 2, MAX_FILE_BYTES + 1)]));
        assert!(large.unwrap_err().contains("over the 26214400 byte limit"));
        assert!(stage(&published, &listing(&[("pack/1", 2, MAX_FILE_BYTES)])).is_ok());

        let mut full = Listing::new();
        for n in 0..MAX_FILES - 2 {
            full.insert(format!("pack/{n}"), file(1, 1));
        }
        assert!(stage(&full, &listing(&[("releases", 2, 1)])).is_ok());
        let over = stage(&full, &listing(&[("releases", 2, 1), ("x", 3, 1)]));
        assert!(over.unwrap_err().contains("20001 files"));
    }

    #[test]
    fn verifies_local_files_against_the_list() {
        let list = listing(&[("pack/0", 1, 10), ("releases", 2, 20)]);
        assert_eq!(
            verify(&list, &listing(&[("releases", 2, 20), ("extra", 5, 1)])),
            Ok(vec!["pack/0".to_string()])
        );
        assert!(verify(&list, &listing(&[("releases", 3, 20)])).is_err());
        assert!(verify(&list, &listing(&[("releases", 2, 21)])).is_err());
    }
}
