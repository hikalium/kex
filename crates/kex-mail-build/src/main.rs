//! Builds `mail.z` and `mail.pack` from public-inbox archives.
//!
//! An archive in public-inbox's v2 layout is a row of Git repositories,
//! called epochs. Every commit of an epoch adds one mail as the file `m`,
//! or removes one and names it in the file `d`. `extract` reads the header
//! of each new mail of one epoch into a state file, and `index` builds the
//! index from all state files. Git is called as a child process; no mail
//! body is stored and nothing from the archive is run.

use kex_data::mail::{Mail, TAG};
use kex_data::{Directory, Sink, Site, Store, Writer};
use kex_format::site::{self, Releases};
use kex_git::{git, other, pipe};
use kex_mail::build::{self, Counts, Shard};
use kex_mail::header;
use kex_mail::index::{
    self, DAY, MAX_SHARD, Record, Root, Source, find_days, hash, parse_day, slot,
};
use miniz_oxide::deflate::compress_to_vec_zlib;
use miniz_oxide::inflate::decompress_to_vec_zlib_with_limit;
use std::collections::HashSet;
use std::fs;
use std::io::{self, BufRead, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Instant;

const USAGE: &str = "\
kex-mail-build - index the mails of public-inbox archives

Usage: kex-mail-build extract --repo <git dir> --list <name> --epoch <n>
                              --state <dir>
       kex-mail-build fetch --list <name> --state <dir> --work <dir>
                            [--since <YYYY-MM-DD>] [--archive <URL>]
       kex-mail-build index (--state <dir> | --records <file>)
                            (--out <dir> | --data <dir> [--rev <rev>])
                            [--since <YYYY-MM-DD>]
       kex-mail-build covers --state <dir> --ids <file> [--missing <file>]

extract  reads the mails that one epoch of a list gained since the last run
         and adds their header fields to <state>/<name>.<n>.z, which
         continues in <name>.<n>.z.1 and so on once it passes 16 MiB
fetch    clones the epochs of a list from the archive into <work>, one at
         a time, runs extract on each and removes the clone. It starts
         with the newest epoch and stops after the first one whose mails
         are mostly from before --since. An epoch that was read before and has a
         later epoch after it is not cloned again
index    builds the index from every file in <state>. --out writes it to
         <out>/mail.z and <out>/mail.pack. --data appends it to the pack of
         a data directory that kex-build wrote and names it in the release
         list on --rev (a series name or a full commit ID), or on the first
         commit of the list. When
         the data directory already holds the index of the same state, the
         pack does not grow. --records takes the mails from a text file in
         place of <state>: one mail a line in the form of the state files,
         with lines that start with # left out
covers   counts how many of the Message-IDs in <file>, one per line, each
         list's state files hold and how many each list adds to the lists
         before it, and writes the Message-IDs none holds to --missing

--since    leave out mails sent before this day (UTC)
--archive  where the lists are (default: https://lore.kernel.org)
";

/// The first line of a state file starts with this.
const STATE: &str = "kex-mail-extract 1";
/// Largest part of a compressed state file, in bytes (16 MiB). The data
/// site takes no file over 25 MiB.
const MAX_PART: usize = 16 << 20;
/// Largest decompressed state file `index` accepts, in bytes.
const MAX_STATE: usize = 4 << 30;
/// A sender's clock may be this far from the archive's, in seconds, before
/// the time the archive received the mail is used instead.
const MAX_SKEW: i64 = 30 * DAY;
/// Largest mail read into memory. Longer ones are skipped.
const MAX_MAIL: usize = 64 << 20;

/// The values of `names` in the command line, in that order.
fn options(words: &[String], names: &[&str]) -> Result<Vec<Option<String>>, String> {
    let mut found = vec![None; names.len()];
    let mut words = words.iter();
    while let Some(word) = words.next() {
        let at = names
            .iter()
            .position(|n| n == word)
            .ok_or_else(|| format!("unknown argument {word}"))?;
        let value = words
            .next()
            .ok_or_else(|| format!("{word} needs a value"))?;
        found[at] = Some(value.clone());
    }
    Ok(found)
}

fn need(value: &Option<String>, name: &str) -> Result<String, String> {
    value.clone().ok_or_else(|| format!("{name} is required"))
}

/// The Unix time at which the UTC day `YYYY-MM-DD` starts.
fn day_start(text: &str) -> Option<i64> {
    let mut parts = text.split('-');
    let digits = |part: Option<&str>, len: usize| -> Option<i64> {
        let part = part?;
        (part.len() == len && part.bytes().all(|b| b.is_ascii_digit()))
            .then(|| part.parse().ok())
            .flatten()
    };
    let (y, m, d) = (
        digits(parts.next(), 4)?,
        digits(parts.next(), 2)?,
        digits(parts.next(), 2)?,
    );
    if parts.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let time = (era * 146_097 + doe - 719_468) * DAY;
    // A day such as 02-31 does not read back.
    (kex_history::iso_date(time) == text).then_some(time)
}

/// The header fields and deletions taken from one epoch so far.
struct State {
    list: String,
    epoch: u32,
    /// The newest commit already read; empty before the first run.
    head: String,
    /// The lines after the first: records, and `D <Message-ID>` for a mail
    /// the archive removed.
    lines: String,
}

fn list_name(name: &str) -> bool {
    Source {
        list: name.into(),
        epoch: 0,
        head: "0".repeat(40),
        mails: 0,
    }
    .valid()
}

impl State {
    fn path(dir: &Path, list: &str, epoch: u32) -> PathBuf {
        dir.join(format!("{list}.{epoch}.z"))
    }

    fn parse(text: &str) -> Option<State> {
        let (first, lines) = text.split_once('\n')?;
        let mut words = first.strip_prefix(STATE)?.strip_prefix(' ')?.split(' ');
        let state = State {
            list: words.next().filter(|name| list_name(name))?.into(),
            epoch: words.next()?.parse().ok()?,
            head: words.next()?.into(),
            lines: lines.into(),
        };
        let source = Source {
            list: state.list.clone(),
            epoch: state.epoch,
            head: state.head.clone(),
            mails: 0,
        };
        (words.next().is_none() && source.valid()).then_some(state)
    }

    /// Where part `n` of a state file is: the file itself for 0, and the
    /// file's name with `.<n>` after it for the parts that follow.
    fn part(path: &Path, n: usize) -> PathBuf {
        if n == 0 {
            return path.to_path_buf();
        }
        let mut name = path.as_os_str().to_os_string();
        name.push(format!(".{n}"));
        name.into()
    }

    /// The compressed bytes of a state file: its parts in order, up to the
    /// first one that is not there.
    fn packed(path: &Path) -> io::Result<Vec<u8>> {
        let mut packed = fs::read(path)?;
        for n in 1.. {
            match fs::read(State::part(path, n)) {
                Ok(bytes) => packed.extend(bytes),
                Err(e) if e.kind() == io::ErrorKind::NotFound => break,
                Err(e) => return Err(e),
            }
        }
        Ok(packed)
    }

    fn read(path: &Path) -> io::Result<State> {
        let packed = State::packed(path)?;
        let bytes = decompress_to_vec_zlib_with_limit(&packed, MAX_STATE)
            .map_err(|e| other(format!("{}: {e}", path.display())))?;
        String::from_utf8(bytes)
            .ok()
            .and_then(|text| State::parse(&text))
            .ok_or_else(|| other(format!("{}: malformed state file", path.display())))
    }

    fn write(&self, dir: &Path) -> io::Result<()> {
        self.write_parts(dir, MAX_PART)
    }

    /// Writes the compressed state in parts of at most `max` bytes, so
    /// that no file outgrows what the site may hold however many mails an
    /// epoch has. Each part is written under a temporary name first, and
    /// the first part, which names the others by being there, is put in
    /// place last. A run that stops between two parts leaves parts of two
    /// states, which do not decompress, so the mix is refused when read.
    fn write_parts(&self, dir: &Path, max: usize) -> io::Result<()> {
        let text = format!(
            "{STATE} {} {} {}\n{}",
            self.list, self.epoch, self.head, self.lines
        );
        let packed = compress_to_vec_zlib(text.as_bytes(), 6);
        let path = State::path(dir, &self.list, self.epoch);
        let tmp = path.with_extension("tmp");
        let parts: Vec<&[u8]> = packed.chunks(max).collect();
        for (n, bytes) in parts.iter().enumerate().rev() {
            fs::write(&tmp, bytes)?;
            fs::rename(&tmp, State::part(&path, n))?;
        }
        // The parts a longer state left behind.
        for n in parts.len().. {
            match fs::remove_file(State::part(&path, n)) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => break,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

/// One answer of `git cat-file --batch`: the object's bytes, or `None`
/// when it is missing. Objects over `MAX_MAIL` are read past and reported
/// as empty.
fn object(out: &mut dyn BufRead, buffer: &mut Vec<u8>) -> io::Result<Option<()>> {
    let mut line = String::new();
    out.read_line(&mut line)?;
    let line = line.trim_end();
    if line.ends_with(" missing") {
        return Ok(None);
    }
    let size: usize = line
        .rsplit_once(' ')
        .filter(|(head, _)| head.ends_with(" blob"))
        .and_then(|(_, size)| size.parse().ok())
        .ok_or_else(|| other(format!("git cat-file: unexpected answer {line:?}")))?;
    buffer.clear();
    if size > MAX_MAIL {
        let all = size as u64 + 1;
        if io::copy(&mut out.take(all), &mut io::sink())? != all {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        return Ok(Some(()));
    }
    buffer.resize(size + 1, 0);
    out.read_exact(buffer)?;
    buffer.truncate(size);
    Ok(Some(()))
}

fn extract(words: &[String]) -> Result<io::Result<()>, String> {
    let found = options(words, &["--repo", "--list", "--epoch", "--state"])?;
    let repo = PathBuf::from(need(&found[0], "--repo")?);
    let list = need(&found[1], "--list")?;
    let epoch: u32 = need(&found[2], "--epoch")?
        .parse()
        .map_err(|_| "--epoch needs a number")?;
    let dir = PathBuf::from(need(&found[3], "--state")?);
    if !list_name(&list) {
        return Err(format!(
            "--list {list}: use letters, digits, '.', '_' and '-'"
        ));
    }
    Ok(extract_epoch(&repo, &list, epoch, &dir).map(|said| println!("{said}")))
}

/// Adds the mails that the epoch in `repo` gained since the last run to
/// its state file in `dir`. Returns what to tell the caller.
fn extract_epoch(repo: &Path, list: &str, epoch: u32, dir: &Path) -> io::Result<String> {
    let started = Instant::now();
    fs::create_dir_all(dir)?;
    let path = State::path(dir, list, epoch);
    let mut state = if path.exists() {
        State::read(&path)?
    } else {
        State {
            list: list.to_string(),
            epoch,
            head: String::new(),
            lines: String::new(),
        }
    };

    let mut cmd = git(repo);
    cmd.args(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]);
    let head = kex_git::text(cmd)
        .map_err(|_| other(format!("{}: HEAD is not a commit", repo.display())))?
        .trim()
        .to_string();
    let mut cmd = git(repo);
    cmd.args(["log", "--reverse", "--format=%H %at %ct"]);
    if state.head.is_empty() {
        cmd.arg(&head);
    } else {
        // A fetch that is too shallow lacks the commit read last time.
        let mut check = git(repo);
        check.args(["merge-base", "--is-ancestor", &state.head, &head]);
        if !check.stderr(Stdio::null()).status()?.success() {
            return Err(other(format!(
                "{}: {head} does not continue {}, which was read last time; \
                 fetch more history or remove {}",
                repo.display(),
                state.head,
                path.display()
            )));
        }
        cmd.arg(format!("{}..{head}", state.head));
    }
    let commits: Vec<(String, i64)> = kex_git::text(cmd)?
        .lines()
        .map(|line| {
            let mut words = line.split(' ');
            let id = words.next()?;
            let sent: i64 = words.next()?.parse().ok()?;
            let received: i64 = words.next()?.parse().ok()?;
            let time = if sent.abs_diff(received) <= MAX_SKEW.unsigned_abs() {
                sent
            } else {
                received
            };
            Some((id.to_string(), time))
        })
        .collect::<Option<_>>()
        .ok_or_else(|| other("git log: unexpected output"))?;

    let mut input = String::with_capacity(commits.len() * 88);
    for (id, _) in &commits {
        input.push_str(&format!("{id}:m\n{id}:d\n"));
    }
    let mut cmd = git(repo);
    cmd.args(["cat-file", "--batch"]);
    let (mut added, mut removed, mut skipped) = (0usize, 0usize, 0usize);
    let lines = &mut state.lines;
    pipe(cmd, input.into_bytes(), |out| {
        let mut mail = Vec::new();
        let mut gone = Vec::new();
        for (_, time) in &commits {
            let has_mail = object(out, &mut mail)?.is_some();
            let has_gone = object(out, &mut gone)?.is_some();
            let record = has_mail.then(|| header::parse(&mail)).and_then(|h| {
                Record {
                    time: *time,
                    id: h.id?,
                    parent: h.parent,
                    from: h.from,
                    subject: h.subject,
                }
                .write()
            });
            if let Some(line) = record {
                lines.push_str(&line);
                lines.push('\n');
                added += 1;
            } else if let Some(id) = has_gone.then(|| header::parse(&gone).id).flatten() {
                lines.push_str(&format!("D {id}\n"));
                removed += 1;
            } else {
                skipped += 1;
            }
        }
        Ok(())
    })?;
    state.head = head.clone();
    state.write(dir)?;
    Ok(format!(
        "{list} {epoch} {head}: {} commits, {added} mails, {removed} removals, \
         {skipped} skipped, {:.1} s",
        commits.len(),
        started.elapsed().as_secs_f64()
    ))
}

/// Whether more than half of the mails of a state file say they were sent
/// before `since`. A few mails of every epoch carry a wrong date, often one
/// years in the past, so the earliest mail says nothing about the epoch.
fn mostly_before(state: &State, since: i64) -> bool {
    let times = (state.lines.lines()).filter_map(|line| Record::parse(line).map(|r| r.time));
    let (mut all, mut before) = (0usize, 0usize);
    for time in times {
        all += 1;
        before += usize::from(time < since);
    }
    before * 2 > all
}

fn fetch(words: &[String]) -> Result<io::Result<()>, String> {
    let found = options(
        words,
        &["--list", "--state", "--work", "--since", "--archive"],
    )?;
    let list = need(&found[0], "--list")?;
    let dir = PathBuf::from(need(&found[1], "--state")?);
    let work = PathBuf::from(need(&found[2], "--work")?);
    let since = match &found[3] {
        Some(day) => day_start(day).ok_or("--since needs a day as YYYY-MM-DD")?,
        None => 0,
    };
    let archive = found[4].clone().unwrap_or("https://lore.kernel.org".into());
    if !list_name(&list) {
        return Err(format!(
            "--list {list}: use letters, digits, '.', '_' and '-'"
        ));
    }
    if archive.is_empty() || archive.starts_with('-') {
        return Err(format!("bad --archive {archive:?}"));
    }
    Ok((|| {
        fs::create_dir_all(&work)?;
        let url = |epoch: u32| format!("{}/{list}/{epoch}", archive.trim_end_matches('/'));
        let exists = |epoch: u32| -> io::Result<bool> {
            let mut cmd = Command::new("git");
            cmd.args(["ls-remote", "--exit-code", "--quiet"])
                .arg(url(epoch))
                .arg("HEAD");
            Ok(cmd
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()?
                .success())
        };
        let read = |epoch: u32| State::path(&dir, &list, epoch).exists();
        // The newest epoch read before exists; later ones may have come.
        let mut last = match (0..4096).rev().find(|&epoch| read(epoch)) {
            Some(known) => known,
            None if exists(0)? => 0,
            None => return Err(other(format!("{} is not a public-inbox epoch", url(0)))),
        };
        while exists(last + 1)? {
            last += 1;
        }
        // An epoch gains no mail once a later one exists. It is closed for
        // us when an earlier run read it after it saw the later one.
        let closed: Vec<bool> = (0..=last)
            .map(|epoch| read(epoch) && read(epoch + 1))
            .collect();
        for epoch in (0..=last).rev() {
            if !closed[epoch as usize] {
                let repo = work.join(format!("{list}.{epoch}.git"));
                if repo.exists() {
                    fs::remove_dir_all(&repo)?;
                }
                let started = Instant::now();
                let mut cmd = Command::new("git");
                cmd.args(["clone", "--quiet", "--mirror"])
                    .arg(url(epoch))
                    .arg(&repo);
                if !cmd.stdout(Stdio::null()).status()?.success() {
                    return Err(other(format!("cannot clone {}", url(epoch))));
                }
                let clone = started.elapsed().as_secs_f64();
                let said = extract_epoch(&repo, &list, epoch, &dir);
                fs::remove_dir_all(&repo)?;
                println!("{}, clone {clone:.1} s", said?);
            }
            let state = State::read(&State::path(&dir, &list, epoch))?;
            if since != 0 && mostly_before(&state, since) {
                break;
            }
        }
        Ok(())
    })())
}

/// Compresses shards on every CPU and appends them to the pack in order.
struct Packer {
    pack: BufWriter<fs::File>,
    waiting: Vec<(Shard, String)>,
    waiting_bytes: usize,
    /// (shard, packed, size) of every shard written so far.
    done: Vec<(Shard, usize, usize)>,
}

impl Packer {
    const BATCH: usize = 64 << 20;

    fn add(&mut self, shard: Shard, text: &str) -> io::Result<()> {
        if text.len() > MAX_SHARD {
            return Err(other(format!(
                "{shard:?}: {} bytes is too large",
                text.len()
            )));
        }
        self.waiting_bytes += text.len();
        self.waiting.push((shard, text.to_string()));
        if self.waiting_bytes >= Self::BATCH {
            self.flush()?;
        }
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        let workers = thread::available_parallelism().map_or(1, |n| n.get());
        let batch = std::mem::take(&mut self.waiting);
        self.waiting_bytes = 0;
        let per = batch.len().div_ceil(workers).max(1);
        let packed: Vec<Vec<u8>> = thread::scope(|scope| {
            let handles: Vec<_> = batch
                .chunks(per)
                .map(|part| {
                    scope.spawn(move || {
                        part.iter()
                            .map(|(_, text)| {
                                if text.is_empty() {
                                    Vec::new()
                                } else {
                                    compress_to_vec_zlib(text.as_bytes(), 9)
                                }
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            handles
                .into_iter()
                .flat_map(|h| h.join().expect("compressor panicked"))
                .collect()
        });
        for ((shard, text), bytes) in batch.iter().zip(&packed) {
            self.pack.write_all(bytes)?;
            self.done.push((*shard, bytes.len(), text.len()));
        }
        Ok(())
    }
}

/// Reads the files back from disk and checks them against the records.
fn verify(out: &Path, records: &[Record], counts: Counts) -> io::Result<()> {
    let bad = |what: String| other(format!("verification failed: {what}"));
    let unzip = |bytes: &[u8], limit: usize, what: &str| {
        decompress_to_vec_zlib_with_limit(bytes, limit)
            .ok()
            .and_then(|raw| String::from_utf8(raw).ok())
            .ok_or_else(|| bad(format!("{what} does not decompress to UTF-8")))
    };
    let root = unzip(&fs::read(out.join("mail.z"))?, MAX_SHARD, "mail.z")?;
    let root = Root::parse(&root).ok_or_else(|| bad("mail.z is malformed".into()))?;
    let pack = fs::read(out.join("mail.pack"))?;
    if root.pack_len() != pack.len() as u64 {
        return Err(bad(format!(
            "mail.pack has {} bytes, mail.z says {}",
            pack.len(),
            root.pack_len()
        )));
    }
    let text = |span: index::Span| {
        let bytes = &pack[span.offset as usize..span.offset as usize + span.packed];
        let text = unzip(bytes, span.size, &format!("the shard at {}", span.offset))?;
        if text.len() == span.size {
            Ok(text)
        } else {
            Err(bad(format!(
                "the shard at {} has the wrong size",
                span.offset
            )))
        }
    };
    let (mut messages, mut threads) = (0, 0);
    for &(day, _, _) in &root.days {
        let span = root
            .day_shard(day)
            .ok_or_else(|| bad(format!("day {day} is empty")))?;
        let rows = parse_day(&text(span)?).ok_or_else(|| bad(format!("day {day} is malformed")))?;
        messages += rows.len();
        threads += index::starts(&rows).count();
    }
    if (messages, threads) != (counts.messages, counts.threads)
        || (root.messages, root.threads) != (counts.messages, counts.threads)
    {
        return Err(bad(format!(
            "{messages} mails in {threads} threads on disk, {} in {} built",
            counts.messages, counts.threads
        )));
    }
    // Every ID shard parses, and a sample of mails is found through it.
    let mut cache: Option<(usize, String)> = None;
    let step = (records.len() / 1000).max(1);
    let mut sample: Vec<&Record> = records.iter().step_by(step).collect();
    sample.sort_by_key(|r| slot(hash(&r.id), root.id_digits));
    for record in sample {
        let h = hash(&record.id);
        let at = slot(h, root.id_digits);
        if cache.as_ref().is_none_or(|(cached, _)| *cached != at) {
            let span = root
                .id_shard(&record.id)
                .ok_or_else(|| bad(format!("no ID shard for {}", record.id)))?;
            cache = Some((at, text(span)?));
        }
        let days = find_days(&cache.as_ref().expect("set").1, h, root.id_digits)
            .ok_or_else(|| bad(format!("ID shard {at} is malformed")))?;
        let found = days.iter().any(|&day| {
            root.day_shard(day)
                .and_then(|span| text(span).ok())
                .and_then(|t| parse_day(&t))
                .is_some_and(|rows| rows.iter().any(|row| row.id == record.id))
        });
        if !found {
            return Err(bad(format!("{} is not where its ID shard says", record.id)));
        }
    }
    let days: u64 = root.days.iter().map(|&(_, packed, _)| packed as u64).sum();
    let ids: u64 = root.ids.iter().map(|&(packed, _)| packed as u64).sum();
    for span in root.spans().filter(|span| span.offset >= days) {
        let digits = if span.offset < days + ids {
            root.id_digits
        } else {
            root.series_digits
        };
        find_days(&text(span)?, 0, digits)
            .ok_or_else(|| bad(format!("the hash shard at {} is malformed", span.offset)))?;
    }
    Ok(())
}

fn data_error(e: kex_data::Error) -> io::Error {
    other(e.to_string())
}

/// kex-build's record of the data directory; its first line is the end of
/// the pack.
const PACK_END: &str = "build/blobs";

/// Builds the index into the pack of the data directory `data` and names
/// it on a commit of the release list. Returns what to tell the caller.
fn in_data(
    data: &Path,
    rev: Option<&str>,
    since: i64,
    sources: Vec<Source>,
    records: Vec<Record>,
    deleted: &HashSet<String>,
) -> io::Result<String> {
    let dir = Directory(data.to_path_buf());
    let (list, commit, old) = {
        let site = Site::open(&dir).map_err(data_error)?;
        // Found in the list alone: the files of the commit may not be here.
        let rows = site.releases();
        let row = match rev {
            Some(rev) => (rows.iter().find(|row| row.name == rev))
                .or_else(|| rows.iter().find(|row| row.commit == rev))
                .ok_or_else(|| other(format!("the data directory publishes no {rev}")))?,
            None => {
                (rows.first()).ok_or_else(|| other("the data directory publishes no commit"))?
            }
        };
        let commit = row.commit.clone();
        let tagged = |row: &site::Release| {
            let at = row.extra.iter().find(|(tag, _)| tag == TAG)?.1;
            Some((row.commit.clone(), at))
        };
        // The index of the same state is already there: name it again.
        // The commit itself is asked first, then every other release.
        let same = |(_, at): &(String, _)| {
            Mail::in_pack(&site, *at)
                .is_ok_and(|mail| mail.root.since == since && mail.root.sources == sources)
        };
        let old = tagged(row)
            .filter(same)
            .or_else(|| site.releases().iter().filter_map(tagged).find(same));
        let list = site::parse_releases(&site::format_releases(&Releases {
            chunk: site.chunk(),
            rows: site.releases().to_vec(),
        }))
        .ok_or_else(|| other("malformed release list"))?;
        (list, commit, old)
    };
    if let Some((on, _)) = &old
        && *on == commit
    {
        return Ok(format!("unchanged: {commit} already names this index"));
    }
    let state = String::from_utf8(dir.get(PACK_END).map_err(data_error)?)
        .map_err(|_| other(format!("{PACK_END} is not UTF-8")))?;
    let (first, blobs) = state.split_once('\n').unwrap_or((&state, ""));
    let end: u64 = first
        .strip_prefix("end ")
        .and_then(|n| n.parse().ok())
        .ok_or_else(|| other(format!("malformed {PACK_END}")))?;
    let mut writer = Writer::resume(dir, list, end).map_err(data_error)?;

    let records = build::unique(records, deleted);
    let (at, said) = match old {
        Some((on, at)) => (at, format!("carried the index from {on} to {commit}")),
        None => {
            let mut shards = Vec::new();
            let counts = build::build(&records, &mut |shard, text| {
                shards.push((shard, text.to_string()));
            });
            let root = Root {
                messages: counts.messages,
                threads: counts.threads,
                since,
                sources,
                id_digits: counts.id_digits,
                series_digits: counts.series_digits,
                ..Root::default()
            };
            let shards: Vec<(Shard, &str)> = shards.iter().map(|(s, t)| (*s, t.as_str())).collect();
            let at = writer.mail(&root, &shards).map_err(data_error)?;
            let said = format!(
                "mails: {}\nthreads: {}\nin the pack: {} bytes, named on {commit}",
                counts.messages,
                counts.threads,
                writer.end() - end
            );
            (at, said)
        }
    };
    writer.attach(&commit, TAG, at).map_err(data_error)?;
    writer.flush().map_err(data_error)?;
    // kex-build continues the pack where this record says it ends.
    let state = format!("end {}\n{blobs}", writer.end());
    (writer.sink().put(PACK_END, state.as_bytes())).map_err(data_error)?;
    let dir = writer.finish().map_err(data_error)?;

    // Read back what a reader will see.
    let site = Site::open(&dir).map_err(data_error)?;
    let mail = Mail::of(&site, &dir).map_err(data_error)?;
    let step = (records.len() / 1000).max(1);
    for record in records.iter().step_by(step) {
        let thread = mail.thread(&record.id).map_err(data_error)?;
        if !thread.iter().any(|m| m.id == record.id) {
            return Err(other(format!("{} is not in its thread", record.id)));
        }
    }
    if mail.root.messages != records.len() {
        return Err(other("the stored index is not the one that was built"));
    }
    Ok(said)
}

fn index(words: &[String]) -> Result<io::Result<()>, String> {
    let found = options(
        words,
        &[
            "--state",
            "--out",
            "--since",
            "--data",
            "--rev",
            "--records",
        ],
    )?;
    let (dir, sample) = match (&found[0], &found[5]) {
        (Some(dir), None) => (PathBuf::from(dir), None),
        (None, Some(file)) => (PathBuf::new(), Some(PathBuf::from(file))),
        _ => return Err("give one of --state and --records".into()),
    };
    let (out, data) = match (&found[1], &found[3]) {
        (Some(out), None) if found[4].is_none() => (PathBuf::from(out), None),
        (None, Some(data)) => (PathBuf::new(), Some(PathBuf::from(data))),
        (Some(_), None) => return Err("--rev goes with --data".into()),
        _ => return Err("give one of --out and --data".into()),
    };
    let rev = found[4].clone();
    let since = match &found[2] {
        Some(day) => day_start(day).ok_or("--since needs a day as YYYY-MM-DD")?,
        None => 0,
    };
    Ok((|| {
        let started = Instant::now();
        let states = match &sample {
            Some(file) => vec![sample_state(file)?],
            None => states(&dir)?,
        };

        let mut records = Vec::new();
        let mut deleted: HashSet<String> = HashSet::new();
        let mut sources = Vec::new();
        let mut early = 0usize;
        // What a list removed and did not bring back in a later epoch is
        // gone from every list, in whatever order the lists are read.
        let mut removed: HashSet<&str> = HashSet::new();
        for (n, state) in states.iter().enumerate() {
            let before = records.len();
            for line in state.lines.lines() {
                if let Some(id) = line.strip_prefix("D ") {
                    removed.insert(id);
                    continue;
                }
                let record = Record::parse(line).ok_or_else(|| {
                    other(format!(
                        "{} {}: malformed record {line:?}",
                        state.list, state.epoch
                    ))
                })?;
                // A mail that comes back after its removal stays.
                removed.remove(record.id.as_str());
                if since != 0 && record.time < since {
                    early += 1;
                } else {
                    records.push(record);
                }
            }
            sources.push(Source {
                list: state.list.clone(),
                epoch: state.epoch,
                head: state.head.clone(),
                mails: records.len() - before,
            });
            if states.get(n + 1).is_none_or(|next| next.list != state.list) {
                deleted.extend(removed.drain().map(String::from));
            }
        }
        drop(states);
        let read = records.len();
        if let Some(data) = &data {
            let said = in_data(data, rev.as_deref(), since, sources, records, &deleted)?;
            println!("{said}");
            println!("time: {:.1} s", started.elapsed().as_secs_f64());
            return Ok(());
        }
        let records = build::unique(records, &deleted);

        fs::create_dir_all(&out)?;
        let mut packer = Packer {
            pack: BufWriter::new(fs::File::create(out.join("mail.pack"))?),
            waiting: Vec::new(),
            waiting_bytes: 0,
            done: Vec::new(),
        };
        let mut failed = None;
        let counts = build::build(&records, &mut |shard, text| {
            if failed.is_none() {
                failed = packer.add(shard, text).err();
            }
        });
        if let Some(e) = failed {
            return Err(e);
        }
        packer.flush()?;
        packer.pack.flush()?;

        let mut root = Root {
            messages: counts.messages,
            threads: counts.threads,
            since,
            sources,
            id_digits: counts.id_digits,
            series_digits: counts.series_digits,
            ..Root::default()
        };
        let mut bytes = [0u64; 3];
        for &(shard, packed, size) in &packer.done {
            match shard {
                Shard::Day(day) => {
                    root.days.push((day, packed, size));
                    bytes[0] += packed as u64;
                }
                Shard::Ids(_) => {
                    root.ids.push((packed, size));
                    bytes[1] += packed as u64;
                }
                Shard::Series(_) => {
                    root.series.push((packed, size));
                    bytes[2] += packed as u64;
                }
            }
        }
        let text = root
            .write()
            .ok_or_else(|| other("the root does not fit the format"))?;
        let root_packed = compress_to_vec_zlib(text.as_bytes(), 9);
        fs::write(out.join("mail.z"), &root_packed)?;
        drop(packer);
        verify(&out, &records, counts)?;

        let largest = root.days.iter().map(|&(_, p, _)| p).max().unwrap_or(0);
        println!(
            "mails: {} ({} read, {early} before --since, {} removed or repeated)",
            counts.messages,
            read + early,
            read - counts.messages
        );
        println!("threads: {}", counts.threads);
        println!(
            "mail.pack: {} bytes (days {} in {} shards, largest {largest}; ids {} in {}; \
             series {} in {})",
            root.pack_len(),
            bytes[0],
            root.days.len(),
            bytes[1],
            root.ids.len(),
            bytes[2],
            root.series.len()
        );
        println!("mail.z: {} bytes", root_packed.len());
        println!("time: {:.1} s", started.elapsed().as_secs_f64());
        Ok(())
    })())
}

/// Every state file in `dir`, in order of list and epoch.
fn states(dir: &Path) -> io::Result<Vec<State>> {
    let mut states = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "z") {
            let state = State::read(&path)?;
            if path != State::path(dir, &state.list, state.epoch) {
                return Err(other(format!(
                    "{}: holds {} {}",
                    path.display(),
                    state.list,
                    state.epoch
                )));
            }
            states.push(state);
        }
    }
    if states.is_empty() {
        return Err(other(format!("{}: no state files", dir.display())));
    }
    states.sort_by(|a, b| (&a.list, a.epoch).cmp(&(&b.list, b.epoch)));
    Ok(states)
}

/// The mails of a text file as the state of a list named `sample`.
fn sample_state(file: &Path) -> io::Result<State> {
    let text = fs::read_to_string(file)?;
    let mut lines = String::new();
    for line in text
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
    {
        lines.push_str(line);
        lines.push('\n');
    }
    Ok(State {
        list: "sample".into(),
        epoch: 0,
        head: "0".repeat(40),
        lines,
    })
}

fn covers(words: &[String]) -> Result<io::Result<()>, String> {
    let found = options(words, &["--state", "--ids", "--missing"])?;
    let dir = PathBuf::from(need(&found[0], "--state")?);
    let ids = PathBuf::from(need(&found[1], "--ids")?);
    let missing = found[2].clone().map(PathBuf::from);
    Ok((|| {
        let text = fs::read_to_string(&ids)?;
        let wanted: HashSet<&str> = text.lines().filter(|id| !id.is_empty()).collect();
        // The wanted Message-IDs each list holds.
        let mut lists: Vec<(String, HashSet<&str>)> = Vec::new();
        for state in states(&dir)? {
            if lists.last().is_none_or(|(list, _)| *list != state.list) {
                lists.push((state.list.clone(), HashSet::new()));
            }
            let mine = &mut lists.last_mut().expect("pushed").1;
            for line in state.lines.lines() {
                let id = line.split('\t').nth(1).unwrap_or("");
                if let Some(&id) = wanted.get(id) {
                    mine.insert(id);
                }
            }
        }
        println!("Message-IDs: {}", wanted.len());
        for (list, mine) in &lists {
            println!("held by {list}: {}", mine.len());
        }
        // The list that adds the most comes first, then the list that adds
        // the most to that, and so on.
        let mut held: HashSet<&str> = HashSet::new();
        loop {
            let gain = |mine: &HashSet<&str>| mine.iter().filter(|id| !held.contains(*id)).count();
            let best = lists
                .iter()
                .enumerate()
                .map(|(at, (list, mine))| (gain(mine), list, at))
                .max_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(a.1)))
                .map(|(added, _, at)| (added, at));
            let Some((added, at)) = best.filter(|(added, _)| *added > 0) else {
                break;
            };
            let (list, mine) = lists.remove(at);
            held.extend(mine);
            println!("adds {list}: {added}, {} held", held.len());
        }
        println!("held: {}", held.len());
        if let Some(path) = missing {
            let mut rest: Vec<&str> = wanted.difference(&held).copied().collect();
            rest.sort_unstable();
            fs::write(path, rest.join("\n") + "\n")?;
        }
        Ok(())
    })())
}

fn main() {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let run = match words.first().map(String::as_str) {
        Some("extract") => extract(&words[1..]),
        Some("fetch") => fetch(&words[1..]),
        Some("index") => index(&words[1..]),
        Some("covers") => covers(&words[1..]),
        Some("--help" | "-h") => {
            print!("{USAGE}");
            return;
        }
        Some(other) => Err(format!("unknown command {other}")),
        None => Err("a command is required".into()),
    };
    match run {
        Err(message) => {
            eprintln!("kex-mail-build: {message}\n\n{USAGE}");
            std::process::exit(2);
        }
        Ok(Err(e)) => {
            eprintln!("kex-mail-build: {e}");
            std::process::exit(1);
        }
        Ok(Ok(())) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_days() {
        assert_eq!(day_start("1970-01-01"), Some(0));
        assert_eq!(day_start("1969-12-31"), Some(-DAY));
        assert_eq!(day_start("2000-02-29"), Some(951_782_400));
        assert_eq!(day_start("2024-03-01"), Some(1_709_251_200));
        for bad in [
            "",
            "2024",
            "2024-3-1",
            "2024-02-30",
            "2024-13-01",
            "2024-00-10",
            "2024-01-00",
            "2024-01-01-01",
            "x024-01-01",
        ] {
            assert_eq!(day_start(bad), None, "{bad}");
        }
    }

    #[test]
    fn reads_state_files() {
        let head = "a".repeat(40);
        let state = State::parse(&format!("{STATE} lkml 18 {head}\n1\ta@x\t\t\t\nD b@x\n"));
        let state = state.expect("parses");
        assert_eq!((state.list.as_str(), state.epoch), ("lkml", 18));
        assert_eq!(state.lines, "1\ta@x\t\t\t\nD b@x\n");
        for bad in [
            String::new(),
            format!("{STATE} lkml 18 {head}"),
            format!("kex-mail-extract 2 lkml 18 {head}\n"),
            format!("{STATE} lk/ml 18 {head}\n"),
            format!("{STATE} lkml x {head}\n"),
            format!("{STATE} lkml 18 abc\n"),
            format!("{STATE} lkml 18 {head} more\n"),
        ] {
            assert!(State::parse(&bad).is_none(), "{bad:?}");
        }
    }
    #[test]
    fn splits_state_files_into_parts() {
        let dir = std::env::temp_dir().join(format!("kex-mail-parts-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let state = |mails: usize| State {
            list: "lkml".into(),
            epoch: 3,
            head: "a".repeat(40),
            // Lines that do not compress to nothing.
            lines: (0..mails)
                .map(|n| format!("{n}\t{:x}@x\t\t\t\n", hash(&n.to_string())))
                .collect(),
        };
        let path = State::path(&dir, "lkml", 3);
        let sizes = || -> Vec<u64> {
            (0..)
                .map_while(|n| fs::metadata(State::part(&path, n)).ok())
                .map(|meta| meta.len())
                .collect()
        };

        let long = state(4000);
        long.write_parts(&dir, 1000).unwrap();
        let parts = sizes();
        assert!(parts.len() > 2, "{parts:?}");
        assert!(parts.iter().all(|&size| size <= 1000), "{parts:?}");
        assert!(parts[..parts.len() - 1].iter().all(|&size| size == 1000));
        assert_eq!(State::read(&path).unwrap().lines, long.lines);
        // The parts are not state files of their own.
        assert_eq!(states(&dir).unwrap().len(), 1);

        // A part that is missing or belongs to another state is refused.
        let last = State::part(&path, parts.len() - 1);
        let bytes = fs::read(&last).unwrap();
        fs::remove_file(&last).unwrap();
        assert!(State::read(&path).is_err());
        fs::write(&last, vec![0; bytes.len()]).unwrap();
        assert!(State::read(&path).is_err());

        // A shorter state leaves no part of the longer one behind, and a
        // state under the limit is one file, as before.
        let short = state(2000);
        short.write_parts(&dir, 1000).unwrap();
        assert!(sizes().len() < parts.len());
        assert_eq!(State::read(&path).unwrap().lines, short.lines);
        short.write(&dir).unwrap();
        assert_eq!(sizes().len(), 1);
        assert_eq!(State::read(&path).unwrap().lines, short.lines);
        let names: Vec<_> = fs::read_dir(&dir).unwrap().collect();
        assert_eq!(names.len(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }
}
