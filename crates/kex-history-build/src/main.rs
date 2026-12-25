//! Builds the history index of one release from a Git repository, as
//! `history.z` and `history.pack` or inside the pack of a data directory.
//!
//! The repository needs commits and trees only, so a clone made with
//! `--filter=blob:none` is enough, but a shallow one is refused. Git is
//! called as a child process; no source file is read or run.

use kex_data::history::{History, TAG};
use kex_data::{Directory, Sink, Site, Store, Writer};
use kex_format::{parallel, site};
use kex_history::build::{self, Built, Options};
use kex_history::index::{Commit, Kind, Ref, Root, Shard, Target, Touch, full_id};
use kex_history::message::{self, Message};
use miniz_oxide::deflate::compress_to_vec_zlib;
use miniz_oxide::inflate::decompress_to_vec_zlib_with_limit;
use std::collections::HashSet;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Instant;

const USAGE: &str = "\
kex-history-build - index commits, mail links and commit relations

Usage: kex-history-build --repo <git dir> --rev <commit> (--out <dir> | --data <dir>)
                         [--base <commit>] [--upstream <commit>]
                         [--per-path <n>]
       kex-history-build --commits <file> --rev <commit ID> (--out <dir> | --data <dir>)

--out   write <dir>/history.z and <dir>/history.pack for the history of --rev
--data  a data directory that kex-build wrote and that publishes --rev:
        append the index to its pack and name it in the release list

--commits   read commits from a text file in the shard format (C, relation
            and T lines, newest first) instead of from Git; --rev is then
            the 40-digit commit ID the index is published for

--base      leave out commits reachable from this commit
--upstream  a mainline commit; backports copy the Link: of the mainline
            commit they name when it is reachable from here
--per-path  commits listed per file, newest first (default 200)
";

struct Args {
    /// A Git directory, or with `commits` a text file of commits.
    repo: PathBuf,
    commits: bool,
    rev: String,
    /// Where the index goes, and whether that is a data directory.
    out: PathBuf,
    data: bool,
    base: Option<String>,
    upstream: Option<String>,
    per_path: usize,
}

fn args() -> Result<Args, String> {
    let mut found: [Option<String>; 8] = Default::default();
    let names = [
        "--repo",
        "--rev",
        "--out",
        "--base",
        "--upstream",
        "--per-path",
        "--commits",
        "--data",
    ];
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
    let [repo, rev, out, base, upstream, per_path, commits, data] = found;
    if out.is_some() && data.is_some() {
        return Err("--out and --data cannot be combined".into());
    }
    let into_data = data.is_some();
    let out = data.or(out);
    if commits.is_some() && (repo.is_some() || base.is_some() || upstream.is_some()) {
        return Err("--commits cannot be combined with --repo, --base or --upstream".into());
    }
    let from_file = commits.is_some();
    let repo = commits.or(repo);
    let need =
        |value: Option<String>, name: &str| value.ok_or_else(|| format!("{name} is required"));
    let per_path = match per_path {
        Some(n) => n
            .parse()
            .ok()
            .filter(|&n: &usize| n > 0)
            .ok_or("--per-path needs a positive number")?,
        None => Options::default().per_path,
    };
    Ok(Args {
        repo: need(repo, "--repo")?.into(),
        commits: from_file,
        rev: need(rev, "--rev")?,
        out: need(out, "--out or --data")?.into(),
        data: into_data,
        base,
        upstream,
        per_path,
    })
}

fn other(message: impl Into<String>) -> io::Error {
    io::Error::other(message.into())
}

fn git(repo: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("--no-replace-objects").arg("--git-dir").arg(repo);
    cmd
}

/// Runs a Git command and returns what it printed.
fn output(mut cmd: Command) -> io::Result<String> {
    let out = cmd.stderr(Stdio::inherit()).output()?;
    if !out.status.success() {
        return Err(other(format!("{cmd:?} failed")));
    }
    String::from_utf8(out.stdout).map_err(|_| other(format!("{cmd:?}: output is not UTF-8")))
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

fn commit_id(repo: &Path, rev: &str) -> io::Result<String> {
    let mut cmd = git(repo);
    cmd.args(["rev-parse", "--verify", "--quiet"])
        .arg(format!("{rev}^{{commit}}"));
    let id = output(cmd)
        .map_err(|_| other(format!("{rev} is not a commit in the repository")))?
        .trim()
        .to_string();
    if full_id(&id) {
        Ok(id)
    } else {
        Err(other(format!("{rev}: unexpected commit ID {id}")))
    }
}

/// Non-merge commits reachable from `rev` but not from `not`, newest first.
fn rev_list(repo: &Path, rev: &str, not: Option<&str>) -> io::Result<Vec<String>> {
    let mut cmd = git(repo);
    cmd.args(["rev-list", "--no-merges", rev]);
    if let Some(not) = not {
        cmd.arg(format!("^{not}"));
    }
    Ok(output(cmd)?.lines().map(String::from).collect())
}

/// Text as Git stores it: UTF-8 when it is valid, Latin-1 otherwise.
fn decode(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        Err(_) => bytes.iter().map(|&b| b as char).collect(),
    }
}

/// The author name, author time and message of a raw commit object.
fn commit_object(raw: &[u8]) -> Option<(String, i64, String)> {
    let text = decode(raw);
    let (headers, message) = text.split_once("\n\n").unwrap_or((&text, ""));
    let author = headers.lines().find_map(|l| l.strip_prefix("author "))?;
    let mut parts = author.rsplitn(3, ' ');
    let (_zone, time, who) = (parts.next()?, parts.next()?, parts.next()?);
    let name = who.rfind('<').map_or(who, |at| &who[..at]);
    Some((
        message::clean(name, 100),
        time.parse().ok()?,
        message.to_string(),
    ))
}

/// Reads the commit objects `ids` in order: the author name, the author
/// time and what the message says.
fn read_commits(repo: &Path, ids: &[String]) -> io::Result<Vec<(String, i64, Message)>> {
    let mut cmd = git(repo);
    cmd.args(["cat-file", "--batch"]);
    pipe(cmd, (ids.join("\n") + "\n").into_bytes(), |out| {
        let mut commits = Vec::with_capacity(ids.len());
        let mut header = String::new();
        let mut raw = Vec::new();
        for id in ids {
            header.clear();
            out.read_line(&mut header)?;
            let size = header
                .trim_end()
                .strip_prefix(id.as_str())
                .and_then(|rest| rest.strip_prefix(" commit "))
                .and_then(|size| size.parse::<usize>().ok())
                .ok_or_else(|| other(format!("{id}: not a commit: {}", header.trim_end())))?;
            raw.resize(size + 1, 0);
            out.read_exact(&mut raw)?;
            let (author, time, text) = commit_object(&raw[..size])
                .ok_or_else(|| other(format!("{id}: cannot read the author line")))?;
            commits.push((author, time, message::parse(&text)));
        }
        Ok(commits)
    })
}

/// Reads the paths each commit changed against its parent. Returns one list
/// per ID, and how many paths were skipped because they hold a line break
/// or are not UTF-8.
fn read_paths(repo: &Path, ids: &[String]) -> io::Result<(Vec<Vec<Touch>>, usize)> {
    let mut cmd = git(repo);
    cmd.args([
        "diff-tree",
        "--stdin",
        "--root",
        "-r",
        "--raw",
        "-z",
        "--no-renames",
    ]);
    pipe(cmd, (ids.join("\n") + "\n").into_bytes(), |out| {
        let mut paths: Vec<Vec<Touch>> = vec![Vec::new(); ids.len()];
        let mut skipped = 0;
        let mut at = 0usize;
        let mut started = false;
        let mut token = Vec::new();
        let mut next = |token: &mut Vec<u8>| -> io::Result<bool> {
            token.clear();
            let n = out.read_until(0, token)?;
            if token.last() == Some(&0) {
                token.pop();
            }
            Ok(n > 0)
        };
        while next(&mut token)? {
            if token.first() != Some(&b':') {
                let id = std::str::from_utf8(&token).unwrap_or("").trim();
                if started {
                    at += 1;
                }
                started = true;
                while ids.get(at).is_some_and(|expected| expected != id) {
                    at += 1;
                }
                if at >= ids.len() {
                    return Err(other(format!("diff-tree printed an unexpected ID {id:?}")));
                }
                continue;
            }
            let status = match token.last() {
                Some(b'A') => 'A',
                Some(b'M') => 'M',
                Some(b'D') => 'D',
                Some(b'T') => 'T',
                _ => return Err(other("diff-tree printed an unexpected status")),
            };
            if !started || !next(&mut token)? {
                return Err(other("diff-tree output ended inside a record"));
            }
            match std::str::from_utf8(&token) {
                Ok(path) if !path.contains(['\n', '\r']) => paths[at].push(Touch {
                    status,
                    path: path.to_string(),
                }),
                _ => skipped += 1,
            }
        }
        Ok((paths, skipped))
    })
}

/// The paths of every file in the tree of `rev`.
fn live_paths(repo: &Path, rev: &str) -> io::Result<HashSet<String>> {
    let mut cmd = git(repo);
    cmd.args(["ls-tree", "-r", "-z", "--name-only", rev]);
    let out = cmd.stderr(Stdio::inherit()).output()?;
    if !out.status.success() {
        return Err(other("git ls-tree failed"));
    }
    Ok(out
        .stdout
        .split(|&b| b == 0)
        .filter_map(|p| std::str::from_utf8(p).ok())
        .filter(|p| !p.is_empty())
        .map(String::from)
        .collect())
}

/// Gives backports the mail links of the mainline commits they name.
/// Only commits reachable from `upstream` are looked up, so a partial clone
/// is never asked for an object it does not have.
fn inherit_links(
    repo: &Path,
    commits: &mut [Commit],
    rev: &str,
    upstream: &str,
) -> io::Result<usize> {
    let known: HashSet<String> = rev_list(repo, upstream, Some(rev))?.into_iter().collect();
    let mut wanted: Vec<String> = commits
        .iter()
        .flat_map(|c| &c.refs)
        .filter(|r| r.kind == Kind::BackportOf && known.contains(&r.target))
        .map(|r| r.target.clone())
        .collect();
    wanted.sort_unstable();
    wanted.dedup();
    let objects = read_commits(repo, &wanted)?;
    let mut added = 0;
    for c in commits.iter_mut() {
        let targets: Vec<String> = c
            .refs
            .iter()
            .filter(|r| r.kind == Kind::BackportOf)
            .map(|r| r.target.clone())
            .collect();
        for target in targets {
            let Ok(at) = wanted.binary_search(&target) else {
                continue;
            };
            for r in &objects[at].2.refs {
                let has = c
                    .refs
                    .iter()
                    .any(|own| own.kind.target() == Target::Mail && own.target == r.target);
                if r.kind == Kind::Link && !has {
                    c.refs.push(Ref {
                        kind: Kind::UpstreamLink,
                        target: r.target.clone(),
                    });
                    added += 1;
                }
            }
        }
    }
    Ok(added)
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
                            if text.is_empty() {
                                return Ok(Vec::new());
                            }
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
    base: Option<String>,
    per_path: usize,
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

    let texts = built.texts();
    let root = built
        .root(commit, base.as_deref(), per_path, &vec![0; texts.len()])
        .ok_or_else(|| other("cannot describe the shards"))?;
    let mut writer = Writer::resume(dir, list, end).map_err(data_error)?;
    let at = writer.history(&root, &texts).map_err(data_error)?;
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
    let read = History::alone(&site, &dir, row).map_err(data_error)?;
    if read.root.commits != built.commits || read.root.base != base {
        return Err(other("the stored index is not the one that was built"));
    }
    for (path, _) in read.root.path_shards.iter().take(1) {
        read.log(path).map_err(data_error)?;
    }
    Ok((at.packed as usize, read.root.pack_len()))
}

/// Writes the pack and the root, then reads both back from disk.
fn publish(
    out: &Path,
    commit: &str,
    base: Option<String>,
    per_path: usize,
    built: &Built,
    data: bool,
) -> io::Result<(usize, usize)> {
    if data {
        return publish_in_data(out, commit, base, per_path, built);
    }
    let texts = built.texts();
    let packed = compress(&texts)?;
    let lens: Vec<usize> = packed.iter().map(Vec::len).collect();
    let root = built
        .root(commit, base.as_deref(), per_path, &lens)
        .ok_or_else(|| other("cannot describe the shards"))?;
    let text = root.write().ok_or_else(|| other("cannot write the root"))?;
    let root_packed = compress_to_vec_zlib(text.as_bytes(), 9);
    fs::create_dir_all(out)?;
    let pack_path = out.join("history.pack");
    let mut pack = io::BufWriter::new(fs::File::create(&pack_path)?);
    for bytes in &packed {
        pack.write_all(bytes)?;
    }
    pack.flush()?;
    fs::write(out.join("history.z"), &root_packed)?;

    // Read back what a reader will see.
    let stored = fs::read(out.join("history.z"))?;
    let stored = decompress_to_vec_zlib_with_limit(&stored, text.len())
        .map_err(|_| other("history.z does not decompress"))?;
    let read = std::str::from_utf8(&stored)
        .ok()
        .and_then(Root::parse)
        .ok_or_else(|| other("history.z does not parse"))?;
    let pack = fs::read(&pack_path)?;
    if read.pack_len() != pack.len() {
        return Err(other("history.pack has the wrong length"));
    }
    let mut commits = 0;
    for (n, span) in read.spans().enumerate() {
        if span.packed == 0 {
            continue;
        }
        let bytes = &pack[span.offset..span.offset + span.packed];
        let raw = decompress_to_vec_zlib_with_limit(bytes, span.size)
            .map_err(|_| other(format!("shard {n} does not decompress")))?;
        let is_commit_shard = (read.path_shards.len()
            ..read.path_shards.len() + read.commit_shards.len())
            .contains(&n);
        if is_commit_shard {
            let shard = std::str::from_utf8(&raw).ok().and_then(Shard::parse);
            commits += shard
                .ok_or_else(|| other(format!("shard {n} does not parse")))?
                .commits
                .len();
        }
    }
    if commits != built.commits {
        return Err(other(format!(
            "the pack holds {commits} commits, expected {}",
            built.commits
        )));
    }
    Ok((root_packed.len(), pack.len()))
}

/// Builds an index from commits written in the shard format. Every path
/// they change gets a log.
fn run_from_file(a: &Args) -> io::Result<()> {
    let text = fs::read_to_string(&a.repo)?;
    let shard = Shard::parse(&text)
        .filter(|s| s.paths.is_empty() && s.aliases.is_empty())
        .ok_or_else(|| other(format!("{}: not a list of commits", a.repo.display())))?;
    if !full_id(&a.rev) {
        return Err(other("--rev must be a 40-digit commit ID with --commits"));
    }
    let options = Options {
        per_path: a.per_path,
        ..Options::default()
    };
    let built = build::build(shard.commits, &|_| true, options).map_err(other_from)?;
    let (root_len, pack_len) = publish(&a.out, &a.rev, None, a.per_path, &built, a.data)?;
    println!(
        "{} commits, {} Message-IDs: root ({root_len} bytes) and shards ({pack_len} bytes) in {}",
        built.commits,
        built.mails,
        a.out.display()
    );
    Ok(())
}

fn run(a: &Args) -> io::Result<()> {
    if a.commits {
        return run_from_file(a);
    }
    let start = Instant::now();
    let mut shallow = git(&a.repo);
    shallow.args(["rev-parse", "--is-shallow-repository"]);
    if output(shallow)?.trim() != "false" {
        // A shallow boundary looks like a commit that adds every file.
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
    let ids = rev_list(&a.repo, &commit, base.as_deref())?;
    let live = live_paths(&a.repo, &commit)?;
    println!(
        "{} commits, {} files at {commit} ({:.1}s)",
        ids.len(),
        live.len(),
        start.elapsed().as_secs_f64()
    );

    // Comparing trees is most of the work, so the commits are spread over
    // more Git processes than there are processors, which evens out runs
    // of commits that change many paths. The messages are read meanwhile.
    let parts: Vec<&[String]> = ids
        .chunks(ids.len().div_ceil(8 * parallel::threads()).max(1))
        .collect();
    let (objects, changed) = thread::scope(|scope| {
        let objects = scope.spawn(|| read_commits(&a.repo, &ids));
        let changed = parallel::map(parts.len(), |part| read_paths(&a.repo, parts[part]));
        (objects.join().expect("the reader does not panic"), changed)
    });
    let objects = objects?;
    let mut paths = Vec::with_capacity(ids.len());
    let mut skipped = 0;
    for part in changed {
        let (changed, unprintable) = part?;
        paths.extend(changed);
        skipped += unprintable;
    }
    let mut commits: Vec<Commit> = Vec::with_capacity(ids.len());
    for ((id, (author, time, parsed)), paths) in ids.iter().zip(objects).zip(paths) {
        commits.push(Commit {
            id: id.clone(),
            time,
            author,
            subject: parsed.subject,
            refs: parsed.refs,
            paths,
            more_paths: 0,
        });
    }
    println!(
        "Read messages and changed paths ({:.1}s); skipped {skipped} unprintable paths",
        start.elapsed().as_secs_f64()
    );
    if let Some(upstream) = &a.upstream {
        let upstream = commit_id(&a.repo, upstream)?;
        let added = inherit_links(&a.repo, &mut commits, &commit, &upstream)?;
        println!("Copied {added} mail links from mainline commits");
    }

    let with_mail = commits.iter().filter(|c| !c.mails().is_empty()).count();
    let options = Options {
        per_path: a.per_path,
        ..Options::default()
    };
    let built = build::build(commits, &|path| live.contains(path), options).map_err(other_from)?;
    let (root_len, pack_len) = publish(&a.out, &commit, base, a.per_path, &built, a.data)?;
    println!(
        "{} commits ({with_mail} with a mail link), {} Message-IDs",
        built.commits, built.mails
    );
    println!(
        "{} path shards, {} commit shards, {} mail shards",
        built.path_shards.len(),
        built.commit_shards.len(),
        built.mail_shards.len()
    );
    let size = |shards: &mut dyn Iterator<Item = &str>| shards.map(str::len).sum::<usize>();
    println!(
        "Uncompressed: paths {} + commits {} + mails {} bytes",
        size(&mut built.path_shards.iter().map(|(_, t)| t.as_str())),
        size(&mut built.commit_shards.iter().map(String::as_str)),
        size(&mut built.mail_shards.iter().map(String::as_str))
    );
    println!(
        "Wrote the root ({root_len} bytes) and the shards ({pack_len} bytes) to {} in {:.1}s",
        a.out.display(),
        start.elapsed().as_secs_f64()
    );
    Ok(())
}

fn other_from(e: build::Error) -> io::Error {
    other(e.to_string())
}

fn main() {
    let args = match args() {
        Ok(args) => args,
        Err(message) => {
            eprintln!("kex-history-build: {message}\n\n{USAGE}");
            std::process::exit(2);
        }
    };
    if let Err(e) = run(&args) {
        eprintln!("kex-history-build: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_author_time_and_message_from_a_commit_object() {
        let raw = b"tree 0123\nparent 4567\nauthor Thomas  Gleixner <tglx@example.org> 1694190174 +0200\n\
                    committer P Z <pz@example.org> 1694190999 +0200\n\nsubject\n\nbody\n";
        assert_eq!(
            commit_object(raw),
            Some((
                "Thomas Gleixner".into(),
                1_694_190_174,
                "subject\n\nbody\n".into()
            ))
        );
        let latin = b"tree 0\nauthor J\xf6rg <j@example.org> 5 +0000\n\nGr\xfc\xdfe\n";
        assert_eq!(
            commit_object(latin),
            Some(("Jörg".into(), 5, "Grüße\n".into()))
        );
        let bare = b"tree 0\nauthor <a@example.org> -7 +0000";
        assert_eq!(
            commit_object(bare),
            Some((String::new(), -7, String::new()))
        );
        assert_eq!(commit_object(b"tree 0\n\nno author\n"), None);
        assert_eq!(commit_object(b"author A <a@b> soon +0000\n\n"), None);
    }
}
