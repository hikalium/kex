//! Scans a kernel source tree.
//!
//! `kex-scan defs <tree>` prints one definition candidate per line as
//! `name<TAB>kind<TAB>path<TAB>line<TAB>condition`, ordered by path and line.
//! `kex-scan health <tree>` prints what the scanner could not follow and
//! fails when a file makes it panic. In place of `<tree>`, `--git-dir <dir>
//! --rev <commit>` reads the files of a commit without a checkout.

use kex_scan::{FileScan, Language};
use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::sync_channel;

const USAGE: &str = "usage: kex-scan (defs|health) (<tree> | --git-dir <dir> --rev <commit>)";

fn walk(root: &Path, dir: &str, out: &mut Vec<(String, Language)>) -> io::Result<()> {
    let full = if dir.is_empty() {
        root.to_path_buf()
    } else {
        root.join(dir)
    };
    for entry in std::fs::read_dir(full)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let path = if dir.is_empty() {
            name.clone()
        } else {
            format!("{dir}/{name}")
        };
        // Symbolic links are not followed: their targets are scanned under
        // their own paths.
        let kind = entry.file_type()?;
        if kind.is_dir() {
            if dir.is_empty() && name == ".git" {
                continue;
            }
            walk(root, &path, out)?;
        } else if kind.is_file()
            && let Some(language) = kex_scan::language(&path)
        {
            out.push((path, language));
        }
    }
    Ok(())
}

/// Scans in path order, or the paths whose scan panicked.
type Scanned = Result<Vec<(String, FileScan)>, Vec<String>>;

/// Where the sources come from: a checked-out tree, or a commit in a Git
/// repository read through `git cat-file`.
enum Source<'a> {
    Tree(&'a Path),
    Git { dir: &'a str, rev: &'a str },
}

fn git(dir: &str) -> Command {
    let mut command = Command::new("git");
    command.args(["--no-replace-objects", "--git-dir", dir]);
    command
}

/// Lists the regular files of `rev` that are scanned, with their blob IDs.
fn list_git(dir: &str, rev: &str) -> io::Result<Vec<(String, Language, String)>> {
    let tree = git(dir)
        .args(["ls-tree", "-rz", "--end-of-options", rev])
        .output()?;
    if !tree.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&tree.stderr).into_owned(),
        ));
    }
    let mut files = Vec::new();
    for row in tree.stdout.split(|&b| b == 0) {
        let Ok(row) = std::str::from_utf8(row) else {
            continue;
        };
        let Some((info, path)) = row.split_once('\t') else {
            continue;
        };
        // Symbolic links (mode 120000) are not followed: their targets are
        // scanned under their own paths.
        let Some((mode, id)) = info.split_once(" blob ") else {
            continue;
        };
        if mode != "120000"
            && let Some(language) = kex_scan::language(path)
        {
            files.push((path.to_string(), language, id.to_string()));
        }
    }
    Ok(files)
}

/// Scans every file, in parallel, and returns the results in path order.
fn scan_all(source: &Source) -> io::Result<Scanned> {
    let (files, ids): (Vec<(String, Language)>, Vec<String>) = match source {
        Source::Tree(root) => {
            let mut files = Vec::new();
            walk(root, "", &mut files)?;
            (files, Vec::new())
        }
        Source::Git { dir, rev } => list_git(dir, rev)?
            .into_iter()
            .map(|(path, language, id)| ((path, language), id))
            .unzip(),
    };
    let mut order: Vec<usize> = (0..files.len()).collect();
    order.sort_by(|&a, &b| files[a].0.as_bytes().cmp(files[b].0.as_bytes()));
    let results = Mutex::new(Vec::with_capacity(files.len()));
    let failed = Mutex::new(Vec::new());
    let error = Mutex::new(None);
    let scan_one = |at: usize, bytes: &[u8]| {
        let (path, language) = &files[at];
        match std::panic::catch_unwind(|| kex_scan::scan(*language, bytes)) {
            Ok(scan) => results.lock().unwrap().push((at, scan)),
            Err(_) => failed.lock().unwrap().push(path.clone()),
        }
    };
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get());
    match source {
        Source::Tree(root) => {
            let next = AtomicUsize::new(0);
            std::thread::scope(|scope| {
                for _ in 0..workers {
                    scope.spawn(|| {
                        loop {
                            let at = next.fetch_add(1, Ordering::Relaxed);
                            let Some((path, _)) = files.get(at) else {
                                break;
                            };
                            match std::fs::read(root.join(path)) {
                                Ok(bytes) => scan_one(at, &bytes),
                                Err(e) => {
                                    error.lock().unwrap().get_or_insert(e);
                                    break;
                                }
                            }
                        }
                    });
                }
            });
        }
        Source::Git { dir, .. } => {
            let mut batch = git(dir)
                .args(["cat-file", "--batch"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()?;
            let mut stdin = batch.stdin.take().unwrap();
            let mut stdout = BufReader::new(batch.stdout.take().unwrap());
            let (sender, receiver) = sync_channel::<(usize, Vec<u8>)>(workers * 4);
            let receiver = Mutex::new(receiver);
            let read = std::thread::scope(|scope| {
                scope.spawn(|| {
                    // A closed pipe shows up as a short read below.
                    let _ = stdin.write_all(ids.join("\n").as_bytes());
                    let _ = stdin.write_all(b"\n");
                    drop(stdin);
                });
                for _ in 0..workers {
                    scope.spawn(|| {
                        loop {
                            let job = receiver.lock().unwrap().recv();
                            match job {
                                Ok((at, bytes)) => scan_one(at, &bytes),
                                Err(_) => break,
                            }
                        }
                    });
                }
                let read = (|| {
                    let mut header = String::new();
                    for (at, id) in ids.iter().enumerate() {
                        header.clear();
                        stdout.read_line(&mut header)?;
                        let mut fields = header.split_whitespace();
                        let size = match (fields.next(), fields.next(), fields.next()) {
                            (Some(found), Some("blob"), Some(size)) if found == id => {
                                size.parse::<usize>().map_err(io::Error::other)?
                            }
                            _ => return Err(io::Error::other(format!("unexpected {header:?}"))),
                        };
                        let mut bytes = vec![0; size + 1];
                        stdout.read_exact(&mut bytes)?;
                        bytes.pop();
                        if sender.send((at, bytes)).is_err() {
                            break;
                        }
                    }
                    Ok(())
                })();
                drop(sender);
                // Git may be waiting for a reader, and the writer for Git.
                if read.is_err() {
                    let _ = batch.kill();
                }
                read
            });
            let status = batch.wait()?;
            read?;
            if !status.success() {
                return Err(io::Error::other("git cat-file failed"));
            }
        }
    }
    if let Some(e) = error.into_inner().unwrap() {
        return Err(e);
    }
    let mut failed = failed.into_inner().unwrap();
    if !failed.is_empty() {
        failed.sort();
        return Ok(Err(failed));
    }
    let mut results: Vec<Option<FileScan>> = {
        let mut slots: Vec<Option<FileScan>> = files.iter().map(|_| None).collect();
        for (at, scan) in results.into_inner().unwrap() {
            slots[at] = Some(scan);
        }
        slots
    };
    Ok(Ok(order
        .into_iter()
        .filter_map(|at| Some((files[at].0.clone(), results[at].take()?)))
        .collect()))
}

fn defs(scans: &[(String, FileScan)], out: &mut impl Write) -> io::Result<()> {
    for (path, scan) in scans {
        for def in &scan.defs {
            writeln!(
                out,
                "{}\t{}\t{}\t{}\t{}",
                def.name,
                def.kind.as_str(),
                path,
                def.line,
                scan.conds[def.cond as usize]
            )?;
        }
    }
    Ok(())
}

fn health(scans: &[(String, FileScan)], out: &mut impl Write) -> io::Result<()> {
    let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
    let mut macros: BTreeMap<&str, usize> = BTreeMap::new();
    let mut conditional = 0;
    for (_, scan) in scans {
        for def in &scan.defs {
            *kinds.entry(def.kind.as_str()).or_default() += 1;
            conditional += usize::from(def.cond != 0);
        }
        for name in &scan.health.unknown_macros {
            *macros.entry(name).or_default() += 1;
        }
    }
    let total: usize = kinds.values().sum();
    writeln!(out, "files\t{}", scans.len())?;
    writeln!(out, "definitions\t{total}")?;
    for (kind, count) in &kinds {
        writeln!(out, "definitions.{kind}\t{count}")?;
    }
    writeln!(out, "definitions.conditional\t{conditional}")?;
    let count = |f: &dyn Fn(&FileScan) -> bool| scans.iter().filter(|(_, scan)| f(scan)).count();
    writeln!(
        out,
        "files.unbalanced_if\t{}",
        count(&|s| !s.health.unbalanced.is_empty())
    )?;
    writeln!(
        out,
        "files.stray_close\t{}",
        count(&|s| s.health.stray_close > 0)
    )?;
    writeln!(out, "files.unclosed\t{}", count(&|s| s.health.unclosed > 0))?;
    writeln!(out, "files.overflow\t{}", count(&|s| s.health.overflow > 0))?;
    writeln!(
        out,
        "files.other_blocks\t{}",
        count(&|s| s.health.other_blocks > 0)
    )?;
    writeln!(out, "unknown_macros\t{}", macros.values().sum::<usize>())?;
    for (path, scan) in scans {
        for unbalanced in &scan.health.unbalanced {
            writeln!(
                out,
                "unbalanced_if\t{path}:{}\t#{}",
                unbalanced.line, unbalanced.directive
            )?;
        }
    }
    for (path, scan) in scans {
        let h = &scan.health;
        if h.stray_close + h.unclosed + h.overflow > 0 {
            writeln!(
                out,
                "braces\t{path}\tstray_close={} unclosed={} overflow={}",
                h.stray_close, h.unclosed, h.overflow
            )?;
        }
    }
    let mut macros: Vec<_> = macros.into_iter().collect();
    macros.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    for (name, count) in macros {
        writeln!(out, "unknown_macro\t{name}\t{count}")?;
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (command, source) = match args.as_slice() {
        [
            command @ ("defs" | "health"),
            "--git-dir",
            dir,
            "--rev",
            rev,
        ] => (*command, Source::Git { dir, rev }),
        [command @ ("defs" | "health"), tree] if !tree.starts_with('-') => {
            (*command, Source::Tree(Path::new(tree)))
        }
        _ => {
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    };
    let scans = match scan_all(&source) {
        Ok(Ok(scans)) => scans,
        Ok(Err(failed)) => {
            for path in failed {
                eprintln!("kex-scan: panicked on {path}");
            }
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("kex-scan: {e}");
            std::process::exit(3);
        }
    };
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    let written = match command {
        "defs" => defs(&scans, &mut out),
        _ => health(&scans, &mut out),
    };
    if let Err(e) = written.and_then(|()| out.flush()) {
        if e.kind() == io::ErrorKind::BrokenPipe {
            return;
        }
        eprintln!("kex-scan: {e}");
        std::process::exit(3);
    }
}
