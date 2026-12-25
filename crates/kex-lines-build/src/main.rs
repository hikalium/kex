//! Builds the line index of one release from a Git repository, as
//! `lines.z` and `lines.pack` or inside the pack of a data directory.
//!
//! The repository needs the complete history with file contents. Git is
//! called as a child process, once per file for `git blame`; no source file
//! is run.

use kex_data::lines::{Lines, TAG};
use kex_data::{Directory, Sink, Site, Store, Writer};
use kex_format::site;
use kex_history::index::full_id;
use kex_lines::blame;
use kex_lines::index::{self, Blamed, Built, By, Root, Shard};
use miniz_oxide::deflate::compress_to_vec_zlib;
use miniz_oxide::inflate::decompress_to_vec_zlib_with_limit;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

const USAGE: &str = "\
kex-lines-build - index the commit that last changed each line

Usage: kex-lines-build --repo <git dir> --rev <commit> (--out <dir> | --data <dir>)
                       [--base <commit> | --previous <commit>] [--jobs <n>]
                       [--journal <file>]
       kex-lines-build --from <file> --rev <commit ID> (--out <dir> | --data <dir>)

--out   write <dir>/lines.z and <dir>/lines.pack
--data  a data directory that kex-build wrote and that publishes --rev:
        append the index to its pack and name it in the release list

--from     read the result from a text file in the shard format (C and F
           lines) instead of running git blame; --rev is then the 40-digit
           commit ID the index is published for

--base     stop at this commit: index only files changed since then, and
           for lines that are older record where they are in this commit
           instead of who changed them
--previous with --data: copy the files that did not change since this
           commit from its index in the data directory and run git blame
           on the others. The result is the same complete index. Without
           such an index, or when the commit is not a first-parent
           ancestor of --rev, every file is blamed
--jobs     git blame processes to run at once (default: one per CPU)
--journal  append every finished file to this file, and on the next run
           skip the files it already holds
";

struct Args {
    /// A Git directory, or with `from` a text file in the shard format.
    repo: PathBuf,
    from: bool,
    rev: String,
    /// Where the index goes, and whether that is a data directory.
    out: PathBuf,
    data: bool,
    base: Option<String>,
    previous: Option<String>,
    jobs: usize,
    journal: Option<PathBuf>,
}

fn args() -> Result<Args, String> {
    let names = [
        "--repo",
        "--rev",
        "--out",
        "--base",
        "--jobs",
        "--journal",
        "--from",
        "--data",
        "--previous",
    ];
    let mut found: [Option<String>; 9] = Default::default();
    let mut words = std::env::args().skip(1);
    while let Some(word) = words.next() {
        let at = names
            .iter()
            .position(|n| *n == word)
            .ok_or_else(|| format!("unknown argument {word}"))?;
        found[at] = Some(
            words
                .next()
                .ok_or_else(|| format!("{word} needs a value"))?,
        );
    }
    let [repo, rev, out, base, jobs, journal, from, data, previous] = found;
    if previous.is_some() && (base.is_some() || from.is_some() || data.is_none()) {
        return Err("--previous needs --data and cannot be combined with --base or --from".into());
    }
    if out.is_some() && data.is_some() {
        return Err("--out and --data cannot be combined".into());
    }
    let into_data = data.is_some();
    let out = data.or(out);
    if from.is_some() && (repo.is_some() || base.is_some() || jobs.is_some() || journal.is_some()) {
        return Err("--from cannot be combined with --repo, --base, --jobs or --journal".into());
    }
    let from_file = from.is_some();
    let need =
        |value: Option<String>, name: &str| value.ok_or_else(|| format!("{name} is required"));
    let jobs = match jobs {
        Some(n) => n
            .parse()
            .ok()
            .filter(|&n: &usize| n > 0)
            .ok_or("--jobs needs a positive number")?,
        None => thread::available_parallelism().map_or(1, |n| n.get()),
    };
    Ok(Args {
        repo: need(from.or(repo), "--repo")?.into(),
        from: from_file,
        rev: need(rev, "--rev")?,
        out: need(out, "--out or --data")?.into(),
        data: into_data,
        base,
        previous,
        jobs,
        journal: journal.map(PathBuf::from),
    })
}

fn other(message: impl Into<String>) -> io::Error {
    io::Error::other(message.into())
}

fn git(repo: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("--no-replace-objects").arg("--git-dir").arg(repo);
    // A path is a name, never a pattern.
    cmd.env("GIT_LITERAL_PATHSPECS", "1");
    cmd
}

/// Runs a Git command and returns what it printed.
fn output(mut cmd: Command) -> io::Result<Vec<u8>> {
    let out = cmd.stderr(Stdio::inherit()).output()?;
    if !out.status.success() {
        return Err(other(format!("{cmd:?} failed")));
    }
    Ok(out.stdout)
}

fn text(cmd: Command) -> io::Result<String> {
    String::from_utf8(output(cmd)?).map_err(|_| other("Git printed text that is not UTF-8"))
}

fn commit_id(repo: &Path, rev: &str) -> io::Result<String> {
    let mut cmd = git(repo);
    cmd.args(["rev-parse", "--verify", "--quiet", "--end-of-options"])
        .arg(format!("{rev}^{{commit}}"));
    let id = text(cmd)
        .map_err(|_| other(format!("{rev} does not name a commit")))?
        .trim()
        .to_string();
    if !full_id(&id) {
        return Err(other(format!("{rev} resolves to {id:?}")));
    }
    Ok(id)
}

/// A path the index can hold: one line of UTF-8.
fn printable(path: &[u8]) -> Option<String> {
    let path = std::str::from_utf8(path).ok()?;
    (!path.is_empty() && !path.contains(['\n', '\r'])).then(|| path.to_string())
}

/// Feeds `input` to a Git command while `read` consumes what it prints.
fn pipe<T>(
    mut cmd: Command,
    input: Vec<u8>,
    read: impl FnOnce(&mut dyn BufRead) -> io::Result<T>,
) -> io::Result<T> {
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    let mut stdin = child.stdin.take().expect("piped");
    let writer = thread::spawn(move || stdin.write_all(&input));
    let mut out = BufReader::with_capacity(1 << 20, child.stdout.take().expect("piped"));
    let result = read(&mut out);
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    let wrote = writer.join().map_err(|_| other("writer panicked"))?;
    let value = result?;
    wrote?;
    if !status.success() {
        return Err(other(format!("{cmd:?} failed")));
    }
    Ok(value)
}

/// The regular files of `commit` as (path, blob ID), and how many were
/// skipped because their path cannot be written. Symbolic links and
/// submodules are not files with lines.
fn files(repo: &Path, commit: &str) -> io::Result<(Vec<(String, String)>, usize)> {
    let mut cmd = git(repo);
    cmd.args(["ls-tree", "-r", "-z", commit]);
    let (mut found, mut skipped) = (Vec::new(), 0);
    for row in output(cmd)?.split(|&b| b == 0).filter(|r| !r.is_empty()) {
        let bad = || other("unexpected ls-tree output");
        let tab = row.iter().position(|&b| b == b'\t').ok_or_else(bad)?;
        let mut words = row[..tab].split(|&b| b == b' ');
        let (mode, kind, blob) = (words.next(), words.next(), words.next());
        if !mode.is_some_and(|m| m.starts_with(b"100")) || kind != Some(b"blob") {
            continue;
        }
        let blob = blob
            .and_then(|b| std::str::from_utf8(b).ok())
            .ok_or_else(bad)?;
        match printable(&row[tab + 1..]) {
            Some(path) => found.push((path, blob.to_string())),
            None => skipped += 1,
        }
    }
    Ok((found, skipped))
}

/// How many lines text has: its line feeds, and one more for a last line
/// without one. `None` for bytes with a NUL, which kex shows as a hex dump
/// and not as lines.
fn count_lines(bytes: &[u8]) -> Option<usize> {
    if bytes.contains(&0) {
        return None;
    }
    let feeds = bytes.iter().filter(|&&b| b == b'\n').count();
    Some(feeds + usize::from(bytes.last().is_some_and(|&b| b != b'\n')))
}

/// [`count_lines`] of every blob in `blobs`.
fn line_counts(repo: &Path, blobs: &[&str]) -> io::Result<Vec<Option<usize>>> {
    let mut cmd = git(repo);
    cmd.args(["cat-file", "--batch"]);
    let input = blobs.join("\n").into_bytes();
    pipe(cmd, [input, b"\n".to_vec()].concat(), |out| {
        let mut counts = Vec::with_capacity(blobs.len());
        let mut head = String::new();
        let mut bytes = Vec::new();
        for blob in blobs {
            head.clear();
            out.read_line(&mut head)?;
            let size = (head.trim_end().strip_prefix(*blob))
                .and_then(|rest| rest.strip_prefix(" blob "))
                .and_then(|size| size.parse::<usize>().ok())
                .ok_or_else(|| other(format!("cannot read blob {blob}: {}", head.trim_end())))?;
            // The object is followed by a line feed.
            bytes.resize(size + 1, 0);
            out.read_exact(&mut bytes)?;
            counts.push(count_lines(&bytes[..size]));
        }
        Ok(counts)
    })
}

/// The paths that commits after `base` up to `commit` changed. For a merge
/// these are the paths that differ from every parent.
fn changed(repo: &Path, base: &str, commit: &str) -> io::Result<HashSet<String>> {
    let mut list = git(repo);
    list.args(["rev-list", &format!("{base}..{commit}")]);
    let ids = output(list)?;
    let mut cmd = git(repo);
    cmd.args([
        "diff-tree",
        "--stdin",
        "--root",
        "-r",
        "-c",
        "--name-only",
        "--no-commit-id",
        "--no-renames",
        "-z",
    ]);
    names(cmd, ids)
}

/// Feeds commit IDs to a `git diff-tree --stdin -z --name-only` command and
/// collects the paths it prints.
fn names(cmd: Command, ids: Vec<u8>) -> io::Result<HashSet<String>> {
    pipe(cmd, ids, |out| {
        let mut paths = HashSet::new();
        let mut name = Vec::new();
        while out.read_until(0, &mut name)? > 0 {
            if name.last() == Some(&0) {
                name.pop();
            }
            if let Some(path) = printable(&name) {
                paths.insert(path);
            }
            name.clear();
        }
        Ok(paths)
    })
}

/// The paths that differ between a commit and its first parent anywhere on
/// the first-parent chain from `commit` back to `previous`, or `None` when
/// `previous` is not on that chain.
///
/// For any other path every commit of the chain has the blob of its first
/// parent, and `git blame` passes all lines of a file to the first parent
/// that has the same blob. So it blames such a path at `commit` exactly as
/// it does at `previous`.
fn changed_on_chain(
    repo: &Path,
    previous: &str,
    commit: &str,
) -> io::Result<Option<HashSet<String>>> {
    let mut list = git(repo);
    list.args(["rev-list", "--first-parent"]);
    list.arg(format!("{previous}..{commit}"));
    let ids = output(list)?;
    let Some(last) = ids.split(|&b| b == b'\n').rfind(|id| !id.is_empty()) else {
        return Ok((previous == commit).then(HashSet::new));
    };
    let mut parent = git(repo);
    parent.args(["rev-parse", "--verify", "--quiet"]);
    parent.arg(format!("{}^1", String::from_utf8_lossy(last)));
    let parent = parent.stderr(Stdio::inherit()).output()?;
    if String::from_utf8_lossy(&parent.stdout).trim() != previous {
        return Ok(None);
    }
    let mut cmd = git(repo);
    cmd.args([
        "diff-tree",
        "--stdin",
        "--root",
        "-r",
        "--diff-merges=first-parent",
        "--name-only",
        "--no-commit-id",
        "--no-renames",
        "-z",
    ]);
    names(cmd, ids).map(Some)
}

/// The files of the complete index that the data directory `data` holds for
/// `previous` and that `commit` still has unchanged, or why there are none.
fn unchanged(
    repo: &Path,
    data: &Path,
    previous: &str,
    commit: &str,
) -> io::Result<Result<Vec<Blamed>, String>> {
    let Some(changed) = changed_on_chain(repo, previous, commit)? else {
        return Ok(Err("it is not a first-parent ancestor".into()));
    };
    let dir = Directory(data.to_path_buf());
    let site = Site::open(&dir).map_err(data_error)?;
    let Some(row) = site.releases().iter().find(|r| r.commit == previous) else {
        return Ok(Err("the data directory does not publish it".into()));
    };
    if !row.extra.iter().any(|(tag, _)| tag == TAG) {
        return Ok(Err("it has no line index".into()));
    }
    let lines = Lines::alone(&site, &dir, row).map_err(data_error)?;
    if lines.root.base.is_some() {
        return Ok(Err("its line index is not complete".into()));
    }
    // The same blob under the same path, as the chain implies.
    let (before, _) = files(repo, previous)?;
    let (after, _) = files(repo, commit)?;
    let before: HashSet<(String, String)> = before.into_iter().collect();
    let same: HashSet<String> = (after.into_iter())
        .filter(|file| !changed.contains(&file.0) && before.contains(file))
        .map(|(path, _)| path)
        .collect();
    let mut kept = lines.files().map_err(data_error)?;
    kept.retain(|file| same.contains(&file.path));
    Ok(Ok(kept))
}

/// What the workers share.
struct Job<'a> {
    repo: &'a Path,
    commit: &'a str,
    base: Option<&'a str>,
    /// Whether a commit Git stopped at is reachable from the base.
    older: Mutex<HashMap<String, bool>>,
}

impl Job<'_> {
    /// Whether `commit`, at which a blame stopped, is the base or older.
    /// Git also stops at a commit without parents, which may be newer.
    fn is_older(&self, commit: &str) -> io::Result<bool> {
        let Some(base) = self.base else {
            return Ok(false);
        };
        if let Some(&known) = self.older.lock().expect("lock").get(commit) {
            return Ok(known);
        }
        let mut cmd = git(self.repo);
        cmd.args(["merge-base", "--is-ancestor", commit, base]);
        let status = cmd.status()?;
        let older = match status.code() {
            Some(0) => true,
            Some(1) => false,
            _ => return Err(other(format!("{cmd:?} failed"))),
        };
        self.older
            .lock()
            .expect("lock")
            .insert(commit.to_string(), older);
        Ok(older)
    }

    /// Runs `git blame` on one file.
    fn blame(&self, path: &str) -> io::Result<Blamed> {
        let mut cmd = git(self.repo);
        // An empty value clears any list of commits to ignore.
        cmd.args(["-c", "blame.ignoreRevsFile=", "blame"])
            .args(["--incremental", "--no-textconv"]);
        match self.base {
            Some(base) => cmd.arg(format!("{base}..{}", self.commit)),
            None => cmd.arg(self.commit),
        };
        cmd.arg("--").arg(path);
        let entries = blame::parse(&output(cmd)?)
            .and_then(blame::runs)
            .ok_or_else(|| other(format!("{path}: cannot read what git blame printed")))?;
        let mut runs: Vec<(usize, By<String>)> = Vec::with_capacity(entries.len());
        for entry in entries {
            let by = if entry.boundary && self.is_older(&entry.commit)? {
                // Git stopped at the base itself: the lines are where it
                // says in that commit, unless the file had another name.
                let at_base = self.base == Some(entry.commit.as_str()) && entry.file == path;
                By::Older(at_base.then_some(entry.source))
            } else {
                By::Commit(entry.commit)
            };
            runs.push((entry.len, by));
        }
        Ok(Blamed {
            path: path.to_string(),
            runs,
        })
    }
}

/// One file as a shard of its own, which is how the journal stores it.
fn record(file: &Blamed) -> io::Result<String> {
    let built = index::build(vec![file.clone()], usize::MAX)
        .ok_or_else(|| other(format!("{}: cannot write its lines", file.path)))?;
    let shard = built.shards.first();
    let text = shard.ok_or_else(|| other(format!("{}: git blame found no lines", file.path)))?;
    Ok(text.1.clone())
}

/// Reads a journal written for `head`: its files, and how many bytes the
/// head and the complete records take. Text after the last complete record
/// is not counted: the run that wrote it was interrupted there, as was a
/// run that left only the start of the head.
fn read_journal(text: &str, head: &str) -> io::Result<(Vec<Blamed>, usize)> {
    if head.starts_with(text) && text != head {
        return Ok((Vec::new(), 0));
    }
    let Some(rest) = text.strip_prefix(head) else {
        return Err(other("the journal was written for another commit or base"));
    };
    let mut files = Vec::new();
    let mut complete = head.len();
    let mut pending = String::new();
    for line in rest.split_inclusive('\n') {
        if !line.ends_with('\n') {
            break;
        }
        pending.push_str(line);
        if !line.starts_with("F ") {
            continue;
        }
        let shard = Shard::parse(&pending)
            .filter(|s| s.files.len() == 1)
            .ok_or_else(|| other("the journal is damaged"))?;
        files.push(shard.blamed(&shard.files[0]));
        complete += pending.len();
        pending.clear();
    }
    Ok((files, complete))
}

/// Opens the journal at `path` to append to, with the files it holds. A
/// torn last record is cut off and the complete ones stay as they are, so
/// that a run interrupted here loses nothing an earlier run finished.
fn open_journal(path: &Path, head: &str) -> io::Result<(Vec<Blamed>, fs::File)> {
    let mut file = fs::OpenOptions::new()
        .read(true)
        .append(true)
        .create(true)
        .open(path)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    // A record cut inside a character is torn like any other.
    let text = match std::str::from_utf8(&bytes) {
        Ok(text) => text,
        Err(e) => std::str::from_utf8(&bytes[..e.valid_up_to()]).expect("valid up to here"),
    };
    let (blamed, complete) = read_journal(text, head)?;
    file.set_len(complete as u64)?;
    if complete == 0 {
        file.write_all(head.as_bytes())?;
    }
    Ok((blamed, file))
}

/// Blames every path of `todo` on `jobs` threads and hands each result to
/// `done` as it arrives.
fn blame_all(
    job: &Job,
    todo: &[String],
    jobs: usize,
    mut done: impl FnMut(Blamed) -> io::Result<()>,
) -> io::Result<()> {
    let next = AtomicUsize::new(0);
    let (send, receive) = mpsc::channel::<io::Result<Blamed>>();
    thread::scope(|scope| {
        for _ in 0..jobs.min(todo.len()) {
            let send = send.clone();
            let next = &next;
            scope.spawn(move || {
                while let Some(path) = todo.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let result = job.blame(path);
                    let failed = result.is_err();
                    if send.send(result).is_err() || failed {
                        // Stop every worker after the first failure.
                        next.store(todo.len(), Ordering::Relaxed);
                        break;
                    }
                }
            });
        }
        drop(send);
        let start = Instant::now();
        let mut shown = Duration::ZERO;
        let mut count = 0usize;
        let mut first_error = None;
        for result in receive {
            match result.and_then(&mut done) {
                Ok(()) => count += 1,
                Err(e) => {
                    next.store(todo.len(), Ordering::Relaxed);
                    first_error.get_or_insert(e);
                }
            }
            let elapsed = start.elapsed();
            if elapsed - shown >= Duration::from_secs(60) {
                shown = elapsed;
                println!(
                    "{count} of {} files ({:.0}s)",
                    todo.len(),
                    elapsed.as_secs_f64()
                );
            }
        }
        first_error.map_or(Ok(()), Err)
    })
}

/// Compresses every text on all CPUs and checks that each one reads back.
fn compress(texts: &[&str]) -> io::Result<Vec<Vec<u8>>> {
    let workers = thread::available_parallelism().map_or(1, |n| n.get());
    let chunk = texts.len().div_ceil(workers).max(1);
    let packed: Vec<io::Result<Vec<Vec<u8>>>> = thread::scope(|scope| {
        let handles: Vec<_> = texts
            .chunks(chunk)
            .map(|part| {
                scope.spawn(move || {
                    part.iter()
                        .map(|text| {
                            let packed = compress_to_vec_zlib(text.as_bytes(), 9);
                            let back = decompress_to_vec_zlib_with_limit(&packed, text.len());
                            if back.ok().as_deref() != Some(text.as_bytes()) {
                                return Err(other("a shard does not decompress to its text"));
                            }
                            Ok(packed)
                        })
                        .collect()
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or_else(|_| Err(other("worker panicked"))))
            .collect()
    });
    let mut all = Vec::with_capacity(texts.len());
    for part in packed {
        all.extend(part?);
    }
    Ok(all)
}

/// kex-build's record of the data directory; its first line is the end of
/// the pack.
const STATE: &str = "build/blobs";

fn data_error(e: kex_data::Error) -> io::Error {
    other(e.to_string())
}

/// Appends the index to the pack of the data directory `out`, names it in
/// the release list and reads it back. Returns the bytes of the root and of
/// the shards in the pack.
fn publish_in_data(
    out: &Path,
    commit: &str,
    base: Option<&str>,
    built: &Built,
) -> io::Result<(usize, usize)> {
    let dir = Directory(out.to_path_buf());
    let list = String::from_utf8(dir.get(site::RELEASES).map_err(data_error)?)
        .ok()
        .and_then(|text| site::parse_releases(&text))
        .ok_or_else(|| other("malformed release list"))?;
    if !list.rows.iter().any(|r| r.commit == commit) {
        return Err(other(format!(
            "{} does not publish commit {commit}",
            out.display()
        )));
    }
    let state = String::from_utf8(dir.get(STATE).map_err(data_error)?)
        .map_err(|_| other(format!("{STATE} is not UTF-8")))?;
    let (first, blobs) = state.split_once('\n').unwrap_or((&state, ""));
    let end: u64 = first
        .strip_prefix("end ")
        .and_then(|n| n.parse().ok())
        .ok_or_else(|| other(format!("malformed {STATE}")))?;

    let texts: Vec<&str> = built.shards.iter().map(|(_, text)| text.as_str()).collect();
    let root = built
        .root(commit, base, &vec![1; texts.len()])
        .ok_or_else(|| other("cannot describe the shards"))?;
    let mut writer = Writer::resume(dir, list, end).map_err(data_error)?;
    let at = writer.lines(&root, &texts).map_err(data_error)?;
    writer.attach(commit, TAG, at).map_err(data_error)?;
    writer.flush().map_err(data_error)?;
    // kex-build continues the pack where this record says it ends.
    let state = format!("end {}\n{blobs}", writer.end());
    writer
        .sink()
        .put(STATE, state.as_bytes())
        .map_err(data_error)?;
    let dir = writer.finish().map_err(data_error)?;

    // Read back what a reader will see.
    let site = Site::open(&dir).map_err(data_error)?;
    let row = (site.releases().iter())
        .find(|r| r.commit == commit)
        .ok_or_else(|| other("the release list lost the commit"))?;
    let read = Lines::alone(&site, &dir, row).map_err(data_error)?;
    let same = (read.root.files, read.root.lines) == (built.files, built.lines)
        && read.root.base.as_deref() == base;
    if !same {
        return Err(other("the stored index is not the one that was built"));
    }
    for (path, _) in &read.root.shards {
        read.changed_by(path, 1, 1).map_err(data_error)?;
    }
    Ok((at.packed as usize, read.root.pack_len()))
}

/// Writes the pack and the root, then reads both back from disk.
fn publish(
    out: &Path,
    commit: &str,
    base: Option<&str>,
    built: &Built,
    data: bool,
) -> io::Result<(usize, usize)> {
    if data {
        return publish_in_data(out, commit, base, built);
    }
    let texts: Vec<&str> = built.shards.iter().map(|(_, text)| text.as_str()).collect();
    let packed = compress(&texts)?;
    let lens: Vec<usize> = packed.iter().map(Vec::len).collect();
    let root = built
        .root(commit, base, &lens)
        .ok_or_else(|| other("cannot describe the shards"))?;
    let text = root.write().ok_or_else(|| other("cannot write the root"))?;
    let root_packed = compress_to_vec_zlib(text.as_bytes(), 9);
    fs::create_dir_all(out)?;
    let pack_path = out.join("lines.pack");
    let mut pack = io::BufWriter::new(fs::File::create(&pack_path)?);
    for bytes in &packed {
        pack.write_all(bytes)?;
    }
    pack.flush()?;
    drop(pack);
    fs::write(out.join("lines.z"), &root_packed)?;

    // Read back what a reader will see.
    let stored = fs::read(out.join("lines.z"))?;
    let stored = decompress_to_vec_zlib_with_limit(&stored, text.len())
        .map_err(|_| other("lines.z does not decompress"))?;
    let read = std::str::from_utf8(&stored)
        .ok()
        .and_then(Root::parse)
        .ok_or_else(|| other("lines.z does not parse"))?;
    let pack = fs::read(&pack_path)?;
    if read.pack_len() != pack.len() {
        return Err(other("lines.pack has the wrong length"));
    }
    let (mut files, mut lines) = (0, 0);
    for (n, (first, span)) in read.shards.iter().enumerate() {
        let bytes = &pack[span.offset..span.offset + span.packed];
        let raw = decompress_to_vec_zlib_with_limit(bytes, span.size)
            .map_err(|_| other(format!("shard {n} does not decompress")))?;
        let shard = std::str::from_utf8(&raw)
            .ok()
            .and_then(Shard::parse)
            .ok_or_else(|| other(format!("shard {n} does not parse")))?;
        if shard.files.first().map(|f| &f.path) != Some(first) {
            return Err(other(format!("shard {n} does not start with {first}")));
        }
        files += shard.files.len();
        lines += shard.files.iter().map(index::File::lines).sum::<usize>();
    }
    if (files, lines) != (built.files, built.lines) {
        return Err(other(format!(
            "the pack holds {files} files and {lines} lines, expected {} and {}",
            built.files, built.lines
        )));
    }
    Ok((root_packed.len(), pack.len()))
}

/// Builds an index from a text file in the shard format.
fn run_from_file(a: &Args) -> io::Result<()> {
    let text = fs::read_to_string(&a.repo)?;
    let shard = Shard::parse(&text)
        .ok_or_else(|| other(format!("{}: not in the shard format", a.repo.display())))?;
    if !full_id(&a.rev) {
        return Err(other("--rev must be a 40-digit commit ID with --from"));
    }
    let files = shard.files.iter().map(|f| shard.blamed(f)).collect();
    let built = index::build(files, SHARD_BYTES).ok_or_else(|| other("cannot build shards"))?;
    let (root_len, pack_len) = publish(&a.out, &a.rev, None, &built, a.data)?;
    println!(
        "{} files, {} lines: root ({root_len} bytes) and shards ({pack_len} bytes) in {}",
        built.files,
        built.lines,
        a.out.display()
    );
    Ok(())
}

/// A shard is closed once its text reaches this many bytes.
const SHARD_BYTES: usize = 128 * 1024;

fn run(a: &Args) -> io::Result<()> {
    if a.from {
        return run_from_file(a);
    }
    let start = Instant::now();
    let mut shallow = git(&a.repo);
    shallow.args(["rev-parse", "--is-shallow-repository"]);
    if text(shallow)?.trim() != "false" {
        // A shallow boundary looks like a commit that wrote every line.
        return Err(other(format!(
            "{} is a shallow repository; the index needs complete history",
            a.repo.display()
        )));
    }
    let commit = commit_id(&a.repo, &a.rev)?;
    let base = match &a.base {
        Some(base) => Some(commit_id(&a.repo, base)?),
        None => None,
    };
    let (mut found, skipped) = files(&a.repo, &commit)?;
    let all = found.len();
    if let Some(base) = &base {
        let changed = changed(&a.repo, base, &commit)?;
        found.retain(|(path, _)| changed.contains(path));
    }
    // Files with lines, and how many lines each must turn out to have.
    let blobs: Vec<&str> = found.iter().map(|(_, blob)| blob.as_str()).collect();
    let counts = line_counts(&a.repo, &blobs)?;
    let binary = counts.iter().filter(|c| c.is_none()).count();
    let empty = counts.iter().filter(|c| **c == Some(0)).count();
    let lines: HashMap<&str, usize> = (found.iter().zip(&counts))
        .filter_map(|((path, _), count)| Some((path.as_str(), count.filter(|&n| n > 0)?)))
        .collect();
    let paths: Vec<&str> = (found.iter())
        .map(|(path, _)| path.as_str())
        .filter(|path| lines.contains_key(path))
        .collect();
    println!(
        "{} of {all} files to index at {commit}: left out {binary} with a NUL byte, {empty} empty and {skipped} with unprintable paths ({:.1}s)",
        paths.len(),
        start.elapsed().as_secs_f64()
    );

    let head = format!(
        "kex-lines-journal {commit} {}\n",
        base.as_deref().unwrap_or("-")
    );
    let mut blamed: Vec<Blamed> = Vec::new();
    let mut journal = None;
    if let Some(path) = &a.journal {
        let (found, file) = open_journal(path, &head)?;
        blamed = found;
        journal = Some(file);
    }
    blamed.retain(|f| lines.contains_key(f.path.as_str()));
    if !blamed.is_empty() {
        println!("{} files are in the journal already", blamed.len());
    }
    if let Some(previous) = &a.previous {
        let previous = commit_id(&a.repo, previous)?;
        match unchanged(&a.repo, &a.out, &previous, &commit)? {
            Ok(mut kept) => {
                let have: HashSet<&str> = blamed.iter().map(|f| f.path.as_str()).collect();
                kept.retain(|f| {
                    lines.contains_key(f.path.as_str()) && !have.contains(f.path.as_str())
                });
                println!(
                    "{} files are unchanged since {previous} ({:.1}s)",
                    kept.len(),
                    start.elapsed().as_secs_f64()
                );
                blamed.extend(kept);
            }
            Err(why) => {
                println!("Blaming every file, not only those changed since {previous}: {why}")
            }
        }
    }
    let have: HashSet<&str> = blamed.iter().map(|f| f.path.as_str()).collect();
    let todo: Vec<String> = (paths.iter())
        .filter(|p| !have.contains(*p))
        .map(|p| p.to_string())
        .collect();

    let job = Job {
        repo: &a.repo,
        commit: &commit,
        base: base.as_deref(),
        older: Mutex::new(HashMap::new()),
    };
    let mut fresh = Vec::with_capacity(todo.len());
    blame_all(&job, &todo, a.jobs, |file| {
        if let Some(journal) = &mut journal {
            journal.write_all(record(&file)?.as_bytes())?;
        }
        fresh.push(file);
        Ok(())
    })?;
    blamed.extend(fresh);
    for f in &blamed {
        let got: usize = f.runs.iter().map(|(len, _)| len).sum();
        if lines.get(f.path.as_str()) != Some(&got) {
            return Err(other(format!(
                "{}: git blame covers {got} lines, the file has {:?}",
                f.path,
                lines.get(f.path.as_str())
            )));
        }
    }
    println!(
        "Blamed {} files with {} processes ({:.1}s)",
        todo.len(),
        a.jobs,
        start.elapsed().as_secs_f64()
    );

    let runs: usize = blamed.iter().map(|f| f.runs.len()).sum();
    let commits: HashSet<&str> = (blamed.iter())
        .flat_map(|f| &f.runs)
        .filter_map(|(_, by)| match by {
            By::Commit(id) => Some(id.as_str()),
            By::Older(_) => None,
        })
        .collect();
    let (runs, commits) = (runs, commits.len());
    let built = index::build(blamed, SHARD_BYTES).ok_or_else(|| other("cannot build shards"))?;
    let (root_len, pack_len) = publish(&a.out, &commit, base.as_deref(), &built, a.data)?;
    let size: usize = built.shards.iter().map(|(_, text)| text.len()).sum();
    println!(
        "{} files, {} lines, {runs} runs, {commits} commits",
        built.files, built.lines
    );
    println!("{} shards, {size} bytes uncompressed", built.shards.len());
    println!(
        "Wrote the root ({root_len} bytes) and the shards ({pack_len} bytes) to {} in {:.1}s",
        a.out.display(),
        start.elapsed().as_secs_f64()
    );
    Ok(())
}

fn main() {
    let args = match args() {
        Ok(args) => args,
        Err(message) => {
            eprintln!("kex-lines-build: {message}\n\n{USAGE}");
            std::process::exit(2);
        }
    };
    if let Err(e) = run(&args) {
        eprintln!("kex-lines-build: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    #[test]
    fn the_journal_reads_back_and_drops_a_torn_record() {
        let files = vec![
            Blamed {
                path: "b c".into(),
                runs: vec![
                    (2, By::Commit(A.into())),
                    (1, By::Older(None)),
                    (2, By::Older(Some(7))),
                    (3, By::Commit(B.into())),
                ],
            },
            Blamed {
                path: "a".into(),
                runs: vec![(1, By::Commit(B.into()))],
            },
        ];
        let head = format!("kex-lines-journal {A} -\n");
        let mut text = head.clone();
        for f in &files {
            text.push_str(&record(f).unwrap());
        }
        assert_eq!(
            read_journal(&text, &head).unwrap(),
            (files.clone(), text.len())
        );
        assert_eq!(
            read_journal(&head, &head).unwrap(),
            (Vec::new(), head.len())
        );

        // Cut anywhere, the complete records before the cut are kept.
        let whole = text.len();
        for cut in head.len()..whole {
            let (got, complete) = read_journal(&text[..cut], &head).unwrap();
            assert!(got.len() < files.len());
            assert_eq!(got, files[..got.len()]);
            assert_eq!(read_journal(&text[..complete], &head).unwrap().0, got);
        }
        // A run that stopped inside the head wrote nothing worth keeping.
        for cut in 0..head.len() {
            assert_eq!(read_journal(&text[..cut], &head).unwrap(), (Vec::new(), 0));
        }

        // Opening the journal again keeps the complete records in place,
        // cuts a torn one off and appends after them.
        let path = std::env::temp_dir().join(format!("kex-lines-journal-{}", std::process::id()));
        let _ = fs::remove_file(&path);
        let (got, mut file) = open_journal(&path, &head).unwrap();
        assert!(got.is_empty());
        file.write_all(record(&files[0]).unwrap().as_bytes())
            .unwrap();
        file.write_all(&record(&files[1]).unwrap().as_bytes()[..5])
            .unwrap();
        file.write_all(b"\xc3").unwrap();
        drop(file);
        let (got, mut file) = open_journal(&path, &head).unwrap();
        assert_eq!(got, files[..1]);
        file.write_all(record(&files[1]).unwrap().as_bytes())
            .unwrap();
        drop(file);
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        assert!(open_journal(&path, &format!("kex-lines-journal {B} -\n")).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        fs::remove_file(&path).unwrap();
        let other_head = format!("kex-lines-journal {B} -\n");
        assert!(read_journal(&text, &other_head).is_err());
        let damaged = text.replace("F 8", "F 7");
        assert!(read_journal(&damaged, &head).is_err());
        let empty = Blamed {
            path: "empty".into(),
            runs: Vec::new(),
        };
        assert!(record(&empty).is_err());
    }

    #[test]
    fn lines_are_counted_as_the_page_numbers_them() {
        assert_eq!(count_lines(b""), Some(0));
        assert_eq!(count_lines(b"\n"), Some(1));
        assert_eq!(count_lines(b"a"), Some(1));
        assert_eq!(count_lines(b"a\nb"), Some(2));
        assert_eq!(count_lines(b"a\r\nb\n\n"), Some(3));
        assert_eq!(count_lines(b"caf\xe9\n"), Some(1));
        assert_eq!(count_lines(b"a\n\0b\n"), None);
    }
}
