//! Builds the data that kex publishes (see `docs/format.md`) from a Git
//! repository.
//!
//! ```text
//! kex-build --git <git dir> --out <data dir> [--chunk <bytes>] [--text] <name>=<rev>...
//! ```
//!
//! `--text` also writes the text index of each commit
//! (`docs/text-index.md`). It is as large as the sources, so it is opt-in.
//!
//! Each `<name>=<rev>` publishes the commit `<rev>` as the latest of the
//! series `<name>`. When the data directory already holds a build, the new
//! commits are added to it: files that are already stored are reused, new
//! ones go into new chunk files, and no existing chunk file changes.

use kex_data::{Directory, Entry, Sink, Store, Writer};
use kex_format::index::valid_path;
use kex_format::paths;
use kex_format::site::{self, Location, Releases};
use kex_format::text::classify;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Instant;

mod defs;
mod text;
mod uses;

/// Key of the builder's own record: where every Git blob is stored.
const STATE: &str = "build/blobs";

type Failure = Box<dyn std::error::Error>;

/// Blobs are compressed together once this many bytes or blobs are read.
const BATCH_BYTES: usize = 16 << 20;
const BATCH_BLOBS: usize = 1024;

/// A stored blob, as one tree entry shows it.
#[derive(Clone, Copy)]
struct Stored {
    at: Location,
    lines: u64,
    kind: &'static str,
}

/// Blob ID and whether the tree entry is a symbolic link.
type BlobKey = (String, bool);

fn git(dir: &str) -> Command {
    let mut cmd = Command::new("git");
    cmd.args(["--no-replace-objects", "--git-dir", dir]);
    cmd
}

fn output(cmd: &mut Command) -> Result<Vec<u8>, Failure> {
    let out = cmd.output()?;
    if !out.status.success() {
        return Err(format!("{cmd:?}: {}", String::from_utf8_lossy(&out.stderr).trim()).into());
    }
    Ok(out.stdout)
}

/// The builder's record as text: the end of the pack, then one row per
/// stored blob.
fn format_state(end: u64, blobs: &HashMap<BlobKey, Stored>) -> String {
    let mut rows: Vec<String> = blobs
        .iter()
        .map(|((id, link), s)| {
            format!(
                "{id} {} {} {} {} {} {}\n",
                u8::from(*link),
                s.at.offset,
                s.at.packed,
                s.at.size,
                s.lines,
                s.kind
            )
        })
        .collect();
    rows.sort();
    format!("end {end}\n{}", rows.concat())
}

fn parse_state(text: &str) -> Option<(u64, HashMap<BlobKey, Stored>)> {
    let mut lines = text.lines();
    let end = lines.next()?.strip_prefix("end ")?.parse().ok()?;
    let mut blobs = HashMap::new();
    for line in lines {
        let fields: Vec<&str> = line.split(' ').collect();
        let [id, link, offset, packed, size, lines, kind] = fields[..] else {
            return None;
        };
        let at = Location {
            offset: offset.parse().ok()?,
            packed: packed.parse().ok()?,
            size: size.parse().ok()?,
        };
        let kind = kex_format::index::KINDS.iter().find(|k| **k == kind)?;
        let stored = Stored {
            at,
            lines: lines.parse().ok()?,
            kind,
        };
        blobs.insert((id.to_string(), link == "1"), stored);
    }
    Some((end, blobs))
}

/// Reads the blobs `ids` from Git in order and hands each to `each`.
fn read_blobs(
    git_dir: &str,
    ids: &[&BlobKey],
    mut each: impl FnMut(&BlobKey, &[u8]) -> Result<(), Failure>,
) -> Result<(), Failure> {
    if ids.is_empty() {
        return Ok(());
    }
    let mut batch = git(git_dir)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut stdin = batch.stdin.take().expect("piped");
    let request: String = ids.iter().map(|(id, _)| format!("{id}\n")).collect();
    let writer = std::thread::spawn(move || stdin.write_all(request.as_bytes()));
    let mut input = BufReader::new(batch.stdout.take().expect("piped"));
    let mut header = String::new();
    let mut raw = Vec::new();
    for key in ids {
        header.clear();
        input.read_line(&mut header)?;
        let size: usize = header
            .trim_end()
            .strip_prefix(&format!("{} blob ", key.0))
            .and_then(|size| size.parse().ok())
            .ok_or_else(|| format!("unexpected answer from git cat-file: {}", header.trim_end()))?;
        raw.resize(size + 1, 0);
        input.read_exact(&mut raw)?;
        if raw.pop() != Some(b'\n') {
            return Err(format!("blob {} is not followed by a newline", key.0).into());
        }
        each(key, &raw)?;
    }
    writer.join().expect("writer thread")?;
    if !batch.wait()?.success() {
        return Err("git cat-file failed".into());
    }
    Ok(())
}

fn build(
    git_dir: &str,
    out: &str,
    chunk: Option<u64>,
    text: bool,
    targets: &[(String, String)],
) -> Result<(), Failure> {
    let start = Instant::now();
    let dir = Directory(out.into());
    let (mut writer, mut blobs) = if Path::new(out).join(site::RELEASES).is_file() {
        let list = String::from_utf8(dir.get(site::RELEASES)?)?;
        let list = site::parse_releases(&list).ok_or("malformed release list")?;
        if chunk.is_some_and(|c| c != list.chunk) {
            return Err(format!("{out} uses chunks of {} bytes", list.chunk).into());
        }
        let state = String::from_utf8(dir.get(STATE)?)?;
        let (end, blobs) = parse_state(&state).ok_or("malformed build/blobs")?;
        (Writer::resume(dir, list, end)?, blobs)
    } else {
        let list = Releases {
            chunk: chunk.unwrap_or(site::DEFAULT_CHUNK),
            rows: Vec::new(),
        };
        (Writer::resume(dir, list, 0)?, HashMap::new())
    };
    let first = writer.end();
    for (name, rev) in targets {
        if !site::valid_name(name) {
            return Err(format!("{name} is not a valid release name").into());
        }
        let commit = output(git(git_dir).args([
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{rev}^{{commit}}"),
        ]))
        .map_err(|_| format!("{rev} is not a commit in {git_dir}"))?;
        let commit = String::from_utf8(commit)?.trim().to_string();
        if writer.releases().iter().any(|r| r.commit == commit) {
            println!("{name}: {commit} is already published");
            continue;
        }
        let listing = String::from_utf8(output(git(git_dir).args(["ls-tree", "-rz", &commit]))?)?;
        let mut tree: Vec<(&str, BlobKey)> = Vec::new();
        for row in listing.split_terminator('\0') {
            let (info, path) = row
                .split_once('\t')
                .ok_or("unexpected row from git ls-tree")?;
            let (mode, id) = info
                .split_once(" blob ")
                .ok_or_else(|| format!("{path}: not a file ({info})"))?;
            if !matches!(mode, "100644" | "100755" | "120000") {
                return Err(format!("{path}: unsupported mode {mode}").into());
            }
            if !valid_path(path) {
                return Err(
                    format!("{path:?}: the path has a character that links cannot carry").into(),
                );
            }
            tree.push((path, (id.to_string(), mode == "120000")));
        }
        let mut wanted: Vec<&BlobKey> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for (_, key) in &tree {
            if !blobs.contains_key(key) && seen.insert(key) {
                wanted.push(key);
            }
        }
        let before = writer.end();
        let mut added = HashMap::new();
        // The sources are scanned on other threads while this one stores
        // the files.
        let started = Instant::now();
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
        let plan = defs::plan(&Directory(out.into()), writer.releases(), &tree)?;
        let (stored, definitions, rules) = std::thread::scope(|scope| {
            let definitions =
                scope.spawn(|| defs::scan(git_dir, &plan, threads.saturating_sub(1).max(1)));
            let rules = scope.spawn(|| defs::build_rules(git_dir, &commit));
            // Blobs are compressed a batch at a time, on every processor.
            let mut batch: Vec<(&BlobKey, Vec<u8>)> = Vec::new();
            let mut held = 0;
            let mut store = |batch: &mut Vec<(&BlobKey, Vec<u8>)>| -> Result<(), Failure> {
                let raws: Vec<&[u8]> = batch.iter().map(|(_, raw)| raw.as_slice()).collect();
                let at = writer.append_all(&raws)?;
                for ((key, raw), at) in batch.drain(..).zip(at) {
                    let (kind, lines) = classify(&raw, key.1);
                    added.insert(key.clone(), Stored { at, lines, kind });
                }
                Ok(())
            };
            let mut next = wanted.iter();
            let stored = read_blobs(git_dir, &wanted, |_, raw| {
                let key = next.next().expect("one answer per blob");
                held += raw.len();
                batch.push((key, raw.to_vec()));
                if held >= BATCH_BYTES || batch.len() >= BATCH_BLOBS {
                    held = 0;
                    store(&mut batch)?;
                }
                Ok(())
            })
            .and_then(|()| store(&mut batch));
            (
                stored,
                definitions.join().expect("the scan does not panic"),
                rules.join().expect("the scan does not panic"),
            )
        });
        stored?;
        let (definitions, rules) = (definitions?, rules?);
        let new = added.len();
        blobs.extend(added);
        let entries: Vec<Entry> = tree
            .iter()
            .map(|(path, key)| {
                let s = blobs[key];
                Entry {
                    path: path.to_string(),
                    at: s.at,
                    lines: s.lines,
                    kind: s.kind,
                }
            })
            .collect();
        let files_end = writer.end();
        // Indexes of the commit, by their tag in the release list.
        let mut extra: Vec<(&str, Location)> = Vec::new();
        let scanned = started.elapsed().as_secs_f64();
        if let Some(built) = definitions.write(&plan, &commit, &mut writer)? {
            extra.extend(built.tags);
            match built.base {
                Some((base, changed, gone)) => println!(
                    "{name}: definitions based on {base}: {changed} sources differ ({gone} void), {} definitions in {} bytes ({} left out)",
                    built.definitions,
                    writer.end() - files_end,
                    built.skipped
                ),
                None => println!(
                    "{name}: {} definitions in {} bytes ({} left out)",
                    built.definitions,
                    writer.end() - files_end,
                    built.skipped
                ),
            }
        }
        let defs_end = writer.end();
        if let Some(table) = defs::write_build_rules(&rules, &mut writer)? {
            extra.push((kex_format::kbuild::TAG, table));
            println!(
                "{name}: {} Kbuild rules in {} bytes",
                rules.len(),
                writer.end() - defs_end
            );
        }
        println!(
            "{name}: files stored and sources scanned in {scanned:.1}s, indexes written in {:.1}s",
            started.elapsed().as_secs_f64() - scanned
        );
        extra.extend(uses::add(
            git_dir,
            out,
            name,
            &commit,
            &tree,
            |key| blobs[key].kind,
            &mut writer,
        )?);
        if text {
            extra.extend(text::add(
                git_dir,
                out,
                name,
                &commit,
                &tree,
                &entries,
                &mut writer,
            )?);
        }
        let parts = paths::format_parts(tree.iter().map(|(path, _)| *path))
            .ok_or_else(|| format!("{name}: a path appears twice"))?;
        let mut path_parts = Vec::new();
        let before_paths = writer.end();
        for (n, part) in parts.iter().enumerate() {
            path_parts.push((paths::tag(n), writer.append(part.as_bytes())?));
        }
        extra.extend(path_parts.iter().map(|(tag, at)| (&**tag, *at)));
        println!(
            "{name}: path index {} bytes in {} parts",
            writer.end() - before_paths,
            path_parts.len()
        );
        let tables_start = writer.end();
        writer.release(name, &commit, &entries, &extra)?;
        println!(
            "{name}: {commit} {} files, {new} new blobs in {} bytes, tables {} bytes",
            entries.len(),
            files_end - before,
            writer.end() - tables_start
        );
    }
    writer.flush()?;
    let end = writer.end();
    writer
        .sink()
        .put(STATE, format_state(end, &blobs).as_bytes())?;
    writer.finish()?;
    println!(
        "{out}: {} bytes added in {:.1}s, pack ends at {end}",
        end - first,
        start.elapsed().as_secs_f64()
    );
    Ok(())
}

const USAGE: &str =
    "Usage: kex-build --git <git dir> --out <data dir> [--chunk <bytes>] [--text] <name>=<rev>...";

fn main() {
    let mut args = std::env::args().skip(1);
    let (mut git_dir, mut out, mut chunk, mut targets) = (None, None, None, Vec::new());
    let mut text = false;
    let mut bad = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--git" => git_dir = args.next(),
            "--out" => out = args.next(),
            "--text" => text = true,
            "--chunk" => {
                chunk = args
                    .next()
                    .and_then(|n| n.parse::<u64>().ok())
                    .filter(|n| *n != 0);
                bad |= chunk.is_none();
            }
            other => match other.split_once('=') {
                Some((name, rev)) if !other.starts_with('-') && !rev.is_empty() => {
                    targets.push((name.to_string(), rev.to_string()))
                }
                _ => bad = true,
            },
        }
    }
    let (Some(git_dir), Some(out), false, false) = (git_dir, out, bad, targets.is_empty()) else {
        eprintln!("{USAGE}");
        std::process::exit(2);
    };
    if let Err(e) = build(&git_dir, &out, chunk, text, &targets) {
        eprintln!("kex-build: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_build_record_round_trips() {
        let mut blobs = HashMap::new();
        let id = "0123456789abcdef0123456789abcdef01234567".to_string();
        let at = Location {
            offset: 4,
            packed: 9,
            size: 20,
        };
        blobs.insert(
            (id.clone(), false),
            Stored {
                at,
                lines: 3,
                kind: "text",
            },
        );
        blobs.insert(
            (id.clone(), true),
            Stored {
                at,
                lines: 1,
                kind: "link",
            },
        );
        let text = format_state(1024, &blobs);
        assert_eq!(
            text,
            format!("end 1024\n{id} 0 4 9 20 3 text\n{id} 1 4 9 20 1 link\n")
        );
        let (end, read) = parse_state(&text).unwrap();
        assert_eq!(end, 1024);
        assert_eq!(read.len(), 2);
        assert_eq!(read[&(id.clone(), true)].kind, "link");
        assert_eq!(read[&(id, false)].at, at);
        assert!(parse_state("").is_none());
        assert!(parse_state("end 5\nabc 0 1 2\n").is_none());
    }
}
