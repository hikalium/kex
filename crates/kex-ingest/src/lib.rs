//! Brings the newest state of each kernel series into the kex data
//! directory and says which files a deployment has to upload.
//!
//! The steps are: choose the series from kernel.org's `releases.json`,
//! resolve each to a commit with `git ls-remote`, fetch the commits that are
//! not published yet, hand them to `kex-build`, drop the indexes of commits
//! that are no longer the latest of their series (see `docs/retention.md`),
//! and compare the result with the list of published files.
//!
//! With `--history-build` the mainline releases under each series are
//! published too, and every commit gets a history index (commits, mail
//! links and commit relations) from a second repository that holds the
//! complete history without file contents.

pub mod files;
pub mod json;
pub mod series;

use series::{Remote, Target};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

const MAINLINE: &str = "https://git.kernel.org/pub/scm/linux/kernel/git/torvalds/linux.git";
const STABLE: &str = "https://git.kernel.org/pub/scm/linux/kernel/git/stable/linux.git";

/// Largest `releases.json` the reader accepts, in bytes.
const MAX_RELEASES_JSON: u64 = 1024 * 1024;

const USAGE: &str = "\
usage: kex-ingest plan    --releases <releases.json> --out <data dir> [options]
       kex-ingest update  --releases <releases.json> --out <data dir> --git <bare git dir> [options]
       kex-ingest verify  --out <data dir> [--all]
       kex-ingest missing --out <data dir> [--all]

plan     prints one row per series: name, commit, ref, and `new`, `published`,
         or `unindexed` (published, and --history-build would add its index)
update   fetches the new commits, runs kex-build and stages the changed files
verify   checks local files against ingest/files; --all also requires every file
missing  prints the files of ingest/files that are absent locally (--all), or
         only the ones the next update needs: releases and build/, and, once
         releases is there, the chunks that hold the tables of the indexes

options for plan and update:
  --with-stable         also take the current stable series, which is not longterm
  --with-bases          also take the mainline release under each series (v6.12
                        for 6.12, the latest release for master)
  --mainline <url>      repository of master (default: torvalds/linux.git on kernel.org)
  --stable <url>        repository of the vX.Y.Z tags (default: stable/linux.git on kernel.org)
options for update:
  --kex-build <path>    the kex-build program (default: kex-build)
  --upload-list <file>  write the paths to upload, one per line, in upload order
  --history-build <path>  the kex-history-build program; implies --with-bases and
                          gives every commit a history index
  --history-git <dir>   bare git dir with complete history and no file contents
                        (required with --history-build)
  --history-mainline <url>, --history-stable <url>
                        where --history-git fetches from, when not the repositories
                        above: mirrors that can leave file contents out of a fetch
  --kex-build-arg <arg> an extra argument for kex-build, such as --text; repeatable
  --delete-list <file>  write the published paths to delete after the upload
  --keep-indexes <n>    commits per series that keep their indexes (default: 1);
                        0 deletes nothing
";

#[derive(Default)]
struct Options {
    releases: Option<PathBuf>,
    out: Option<PathBuf>,
    git: Option<PathBuf>,
    kex_build: Option<PathBuf>,
    upload_list: Option<PathBuf>,
    history_build: Option<PathBuf>,
    history_git: Option<PathBuf>,
    history_mainline: Option<String>,
    history_stable: Option<String>,
    kex_build_args: Vec<String>,
    with_bases: bool,
    delete_list: Option<PathBuf>,
    keep_indexes: Option<usize>,
    mainline: Option<String>,
    stable: Option<String>,
    with_stable: bool,
    all: bool,
}

enum Failure {
    Usage(String),
    Failed(String),
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Failure::Failed(message)
    }
}

fn options(args: &[String]) -> Result<Options, Failure> {
    let mut options = Options::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .cloned()
                .ok_or_else(|| Failure::Usage(format!("{arg} needs a value")))
        };
        match arg.as_str() {
            "--releases" => options.releases = Some(value()?.into()),
            "--out" => options.out = Some(value()?.into()),
            "--git" => options.git = Some(value()?.into()),
            "--kex-build" => options.kex_build = Some(value()?.into()),
            "--upload-list" => options.upload_list = Some(value()?.into()),
            "--delete-list" => options.delete_list = Some(value()?.into()),
            "--keep-indexes" => {
                let count = value()?;
                let count = count
                    .parse()
                    .map_err(|_| Failure::Usage(format!("bad --keep-indexes {count:?}")))?;
                options.keep_indexes = Some(count);
            }
            "--mainline" => options.mainline = Some(value()?),
            "--stable" => options.stable = Some(value()?),
            "--history-build" => options.history_build = Some(value()?.into()),
            "--history-git" => options.history_git = Some(value()?.into()),
            "--history-mainline" => options.history_mainline = Some(value()?),
            "--history-stable" => options.history_stable = Some(value()?),
            "--kex-build-arg" => options.kex_build_args.push(value()?),
            "--with-stable" => options.with_stable = true,
            "--with-bases" => options.with_bases = true,
            "--all" => options.all = true,
            _ => return Err(Failure::Usage(format!("unknown argument {arg}"))),
        }
    }
    for url in [
        &options.mainline,
        &options.stable,
        &options.history_mainline,
        &options.history_stable,
    ]
    .into_iter()
    .flatten()
    {
        if url.is_empty() || url.starts_with('-') {
            return Err(Failure::Usage(format!("bad repository {url:?}")));
        }
    }
    options.with_bases |= options.history_build.is_some();
    Ok(options)
}

fn need<'a, T>(value: &'a Option<T>, name: &str) -> Result<&'a T, Failure> {
    value
        .as_ref()
        .ok_or_else(|| Failure::Usage(format!("{name} is required")))
}

fn is_commit(id: &str) -> bool {
    id.len() == 40 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Runs a command and returns its standard output. Standard error goes to
/// the caller's terminal or log.
fn output(command: &mut Command, what: &str) -> Result<String, String> {
    let out = command
        .stderr(std::process::Stdio::inherit())
        .output()
        .map_err(|e| format!("{what}: {e}"))?;
    if !out.status.success() {
        return Err(format!("{what} failed ({})", out.status));
    }
    String::from_utf8(out.stdout).map_err(|_| format!("{what}: output is not UTF-8"))
}

/// The commit a ref points at in a remote repository. An annotated tag is
/// followed to its commit.
fn resolve(url: &str, refname: &str) -> Result<String, String> {
    let peeled = format!("{refname}^{{}}");
    let text = output(
        Command::new("git").args(["ls-remote", "--", url, refname, &peeled]),
        &format!("git ls-remote {url} {refname}"),
    )?;
    let find = |name: &str| {
        text.lines()
            .filter_map(|line| line.split_once('\t'))
            .find(|(_, found)| *found == name)
            .map(|(id, _)| id.to_string())
    };
    find(&peeled)
        .or_else(|| find(refname))
        .filter(|id| is_commit(id))
        .ok_or_else(|| format!("{url} has no {refname}"))
}

/// The tag of the history index in a row of the release list, as
/// `kex-history-build` writes it.
const HISTORY: &str = "history";

/// The commits in the data directory's `releases` file, and whether each
/// has a history index. A directory without the file has published nothing.
fn published(out: &Path) -> Result<Vec<(String, bool)>, String> {
    let path = out.join("releases");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let site = kex_format::site::parse_releases(&text)
        .ok_or_else(|| format!("{}: not a kex release list", path.display()))?;
    Ok(site
        .rows
        .into_iter()
        .map(|r| {
            let indexed = r.extra.iter().any(|(tag, _)| tag == HISTORY);
            (r.commit, indexed)
        })
        .collect())
}

struct Planned {
    target: Target,
    url: String,
    commit: String,
    published: bool,
    /// Published with a history index.
    indexed: bool,
}

impl Planned {
    fn state(&self, history: bool) -> &'static str {
        match (self.published, history && !self.indexed) {
            (false, _) => "new",
            (true, true) => "unindexed",
            (true, false) => "published",
        }
    }
}

fn plan(options: &Options) -> Result<Vec<Planned>, Failure> {
    let releases = need(&options.releases, "--releases")?;
    let out = need(&options.out, "--out")?;
    let size = std::fs::metadata(releases)
        .map_err(|e| format!("{}: {e}", releases.display()))?
        .len();
    if size > MAX_RELEASES_JSON {
        return Err(format!("{}: {size} bytes is too large", releases.display()).into());
    }
    let text =
        std::fs::read_to_string(releases).map_err(|e| format!("{}: {e}", releases.display()))?;
    let targets = series::select(&text, options.with_stable, options.with_bases)?;
    let done = published(out)?;
    let mut planned = Vec::new();
    for target in targets {
        let url = match target.remote {
            Remote::Mainline => options.mainline.as_deref().unwrap_or(MAINLINE),
            Remote::Stable => options.stable.as_deref().unwrap_or(STABLE),
        }
        .to_string();
        let commit = resolve(&url, &target.refname)?;
        // The release list holds a commit once, whichever series brought
        // it in, and keeps the older commits of a series. So any row counts.
        let row = done.iter().find(|(id, _)| *id == commit);
        planned.push(Planned {
            target,
            url,
            commit,
            published: row.is_some(),
            indexed: row.is_some_and(|(_, indexed)| *indexed),
        });
    }
    Ok(planned)
}

/// What a fetch leaves out.
#[derive(Clone, Copy)]
enum Without {
    /// Everything but the one commit: its files are all `kex-build` reads.
    History,
    /// File contents: commits and trees are all the history index reads.
    Blobs,
}

/// Fetches one ref into the bare repository and returns the commit that
/// arrived. `master` can move between `plan` and the fetch, so the caller
/// publishes the commit returned here.
fn fetch(git_dir: &Path, url: &str, refname: &str, without: Without) -> Result<String, String> {
    fetch_refs(git_dir, url, &[refname], without)?;
    let commit = output(
        Command::new("git").arg("--git-dir").arg(git_dir).args([
            "rev-parse",
            "--verify",
            "FETCH_HEAD^{commit}",
        ]),
        "git rev-parse FETCH_HEAD",
    )?;
    let commit = commit.trim_end().to_string();
    if !is_commit(&commit) {
        return Err(format!(
            "git fetch {url} {refname}: unexpected commit {commit:?}"
        ));
    }
    Ok(commit)
}

/// Fetches refs of one repository into the bare repository in one request,
/// creating the repository when it is not there.
fn fetch_refs(git_dir: &Path, url: &str, refs: &[&str], without: Without) -> Result<(), String> {
    let git = || {
        let mut command = Command::new("git");
        command.arg("--no-replace-objects");
        command.arg("--git-dir").arg(git_dir);
        command
    };
    if !git_dir.exists() {
        output(
            Command::new("git")
                .args(["init", "--bare", "-q", "--"])
                .arg(git_dir),
            "git init",
        )?;
    }
    output(
        git()
            .args([
                "fetch",
                "-q",
                match without {
                    Without::History => "--depth=1",
                    Without::Blobs => "--filter=blob:none",
                },
                "--no-tags",
                "--",
                url,
            ])
            .args(refs),
        &format!("git fetch {url} {}", refs.join(" ")),
    )?;
    Ok(())
}

fn write_atomically(path: &Path, text: &str) -> Result<(), String> {
    let fail = |e: std::io::Error| format!("{}: {e}", path.display());
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(fail)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text).map_err(fail)?;
    std::fs::rename(&tmp, path).map_err(fail)
}

fn listing(out: &Path) -> Result<Option<files::Listing>, String> {
    let path = out.join(files::LISTING);
    match std::fs::read_to_string(&path) {
        Ok(text) => files::parse(&text).map(Some),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Compares the data directory with the published list, rewrites the list
/// and returns the paths to upload in upload order, and then the published
/// paths to delete. `pruned` names the files that [`prune`] removed.
fn stage(out: &Path, pruned: &[String]) -> Result<(Vec<String>, Vec<String>), String> {
    let published = listing(out)?;
    let mut remaining = published.clone().unwrap_or_default();
    let delete: Vec<String> = pruned
        .iter()
        .filter(|path| remaining.remove(*path).is_some())
        .cloned()
        .collect();
    let local = files::scan(out)?;
    let staged = files::stage(&remaining, &local)?;
    let mut upload = staged.upload;
    if published.as_ref() != Some(&staged.listing) {
        write_atomically(&out.join(files::LISTING), &files::render(&staged.listing))?;
        // Before `releases`, which stays last.
        let at = upload.len() - usize::from(upload.last().is_some_and(|p| p == "releases"));
        upload.insert(at, files::LISTING.to_string());
    }
    Ok((upload, delete))
}

/// The release list of the data directory, when it has one.
fn release_list(out: &Path) -> Result<Option<kex_format::site::Releases>, String> {
    let path = out.join("releases");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    kex_format::site::parse_releases(&text)
        .map(Some)
        .ok_or_else(|| format!("{}: not a kex release list", path.display()))
}

fn read_if_present(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn remove_if_present(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("{}: {e}", path.display()))
        }
        _ => Ok(()),
    }
}

/// Drops the indexes that the newest `keep` commits of each series do not
/// need (see `docs/retention.md`). A series that is the base release of
/// others (`v6.12`) keeps only what their indexes continue into. Rewrites
/// `releases` and `build/index`,
/// removes the local copies of the files that go, and returns their paths.
/// The source of every published commit stays. Changes nothing when the
/// plan cannot be made, and nothing when `keep` is 0.
fn prune(out: &Path, keep: usize, stderr: &mut dyn Write) -> Result<Vec<String>, String> {
    use kex_data::retain;
    let (Some(list), true) = (release_list(out)?, keep != 0) else {
        return Ok(Vec::new());
    };
    let record_path = out.join(retain::RECORD);
    let index = match read_if_present(&record_path)? {
        Some(bytes) => retain::parse_record(&bytes)
            .ok_or_else(|| format!("{}: malformed", record_path.display()))?,
        // Nothing is known to be an index, so no chunk may go.
        None => Default::default(),
    };
    let dir = kex_data::Directory(out.into());
    let site = kex_data::Site::open(&dir).map_err(|e| e.to_string())?;
    // A base release is published for the indexes that continue into it,
    // and keeps only those.
    let kept = retain::newest(site.releases(), keep, |name| !series::is_base(name));
    let plan = retain::plan(&site, &index, &kept)
        .map_err(|e| format!("cannot tell which indexes are still needed: {e}"))?;
    // kex-build's records say where every file is stored: `build/blobs`
    // and its parts `build/blobs.<hex digit>`. None of the files may lie in
    // a chunk that goes.
    let parts = (0..16).map(|part| format!("build/blobs.{part:x}"));
    for key in std::iter::once("build/blobs".to_string()).chain(parts) {
        let Some(blobs) = read_if_present(&out.join(&key))? else {
            continue;
        };
        let text = String::from_utf8(blobs).map_err(|_| format!("{key} is not UTF-8"))?;
        for row in text.lines().filter(|row| !row.starts_with("end ")) {
            let mut fields = row.split(' ').skip(2).map(str::parse::<u64>);
            let (Some(Ok(offset)), Some(Ok(packed))) = (fields.next(), fields.next()) else {
                return Err(format!("{key}: bad row {row:?}"));
            };
            if plan.deletes(offset, packed) {
                return Err(format!(
                    "refusing to delete index chunks: one holds the file of {row:?} in {key}"
                ));
            }
        }
    }
    let mut gone: Vec<String> = (plan.delete.iter())
        .map(|n| kex_format::site::chunk_key(*n))
        .collect();
    // Records of commits that no later index of uses can be based on.
    let mut records: Vec<String> = listing(out)?.unwrap_or_default().into_keys().collect();
    if let Ok(local) = std::fs::read_dir(out.join("build/uses")) {
        for entry in local.flatten() {
            records.push(format!(
                "build/uses/{}",
                entry.file_name().to_string_lossy()
            ));
        }
    }
    records.sort();
    records.dedup();
    gone.extend((records.into_iter()).filter(|path| retain::stale_record(path, &plan.list)));
    if plan.list != list {
        let text = kex_format::site::format_releases(&plan.list);
        write_atomically(&out.join("releases"), &text)?;
    }
    if plan.index != index {
        write_atomically(&record_path, &retain::format_record(&plan.index))?;
    }
    for path in &gone {
        remove_if_present(&out.join(path))?;
    }
    let mut commits: Vec<&str> = plan.dropped.iter().map(|d| d.0.as_str()).collect();
    commits.dedup();
    writeln!(
        stderr,
        "kex-ingest: {} index chunks deleted and {} kept; {} older commits lost indexes",
        plan.delete.len(),
        plan.index.len(),
        commits.len()
    )
    .map_err(|e| e.to_string())?;
    Ok(gone)
}

fn print_plan(planned: &[Planned], history: bool, out: &mut dyn Write) -> Result<(), String> {
    for p in planned {
        writeln!(
            out,
            "{}\t{}\t{}\t{}",
            p.target.series,
            p.commit,
            p.target.refname,
            p.state(history)
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Runs a builder with its standard output on our standard error, which
/// keeps ours for the plan and the upload list.
fn build(program: &Path, command: &mut Command) -> Result<(), String> {
    let status = command
        .stdout(std::io::stderr())
        .status()
        .map_err(|e| format!("{}: {e}", program.display()))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{} failed ({status})", program.display()))
    }
}

/// Gives every planned commit that lacks one a history index.
///
/// `commits` holds the commit of each planned target, in plan order: bases
/// come before the targets that continue into them.
fn index_history(
    options: &Options,
    program: &Path,
    planned: &[Planned],
    commits: &[String],
) -> Result<(), Failure> {
    let git_dir = need(&options.history_git, "--history-git")?;
    let out = need(&options.out, "--out")?;
    let done = published(out)?;
    let indexed = |commit: &String| done.iter().any(|(id, indexed)| id == commit && *indexed);
    let commit_of = |series: &str| {
        planned
            .iter()
            .position(|p| p.target.series == series)
            .map(|at| &commits[at])
    };
    // A backport borrows the `Link:` of the mainline commit it names, so a
    // stable series is indexed against the newest mainline history at hand.
    let master = planned
        .iter()
        .position(|p| p.target.refname.starts_with("refs/heads/"));
    // What the indexes below read: the commits to index, and `master` when
    // a stable series is among them. One request per repository.
    let todo: Vec<usize> = (0..planned.len())
        .filter(|&at| !indexed(&commits[at]))
        .collect();
    let stable = todo
        .iter()
        .any(|&at| planned[at].target.remote == Remote::Stable);
    let wanted = |at: &usize| todo.contains(at) || (stable && master == Some(*at));
    for (remote, mirror) in [
        (Remote::Mainline, &options.history_mainline),
        (Remote::Stable, &options.history_stable),
    ] {
        let from: Vec<&Planned> = (0..planned.len())
            .filter(wanted)
            .map(|at| &planned[at])
            .filter(|p| p.target.remote == remote)
            .collect();
        let Some(first) = from.first() else { continue };
        let url = mirror.as_deref().unwrap_or(&first.url);
        let refs: Vec<&str> = from.iter().map(|p| p.target.refname.as_str()).collect();
        fetch_refs(git_dir, url, &refs, Without::Blobs)?;
    }
    // The commits were resolved at the primary repository, so a mirror that
    // lags behind, or a ref that moved backwards, stops the run here.
    for at in (0..planned.len()).filter(wanted) {
        let exists = format!("{}^{{commit}}", commits[at]);
        output(
            Command::new("git")
                .arg("--git-dir")
                .arg(git_dir)
                .args(["cat-file", "-e", &exists]),
            &format!("git cat-file -e {exists} in {}", git_dir.display()),
        )?;
    }
    for (at, p) in planned.iter().enumerate() {
        if indexed(&commits[at]) {
            continue;
        }
        let mut command = Command::new(program);
        command.arg("--repo").arg(git_dir);
        command.args(["--rev", &commits[at]]).arg("--data").arg(out);
        if let Some(base) = p.target.base.as_deref().and_then(commit_of) {
            // The base is an ancestor, so the fetch above brought it.
            command.args(["--base", base]);
        }
        if let Some(master) = master.filter(|_| p.target.remote == Remote::Stable) {
            command.args(["--upstream", &commits[master]]);
        }
        build(program, &mut command)?;
        let done = published(out)?;
        if !done
            .iter()
            .any(|(id, indexed)| *id == commits[at] && *indexed)
        {
            return Err(format!(
                "{} did not index {} at {}",
                program.display(),
                p.target.series,
                commits[at]
            )
            .into());
        }
    }
    Ok(())
}

fn update(
    options: &Options,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Result<(), Failure> {
    let git_dir = need(&options.git, "--git")?;
    let out = need(&options.out, "--out")?;
    if options.history_build.is_some() {
        need(&options.history_git, "--history-git")?;
    }
    let planned = plan(options)?;
    print_plan(&planned, options.history_build.is_some(), stdout)?;
    let mut commits: Vec<String> = planned.iter().map(|p| p.commit.clone()).collect();
    let mut builds = Vec::new();
    for (at, p) in planned.iter().enumerate().filter(|(_, p)| !p.published) {
        commits[at] = fetch(git_dir, &p.url, &p.target.refname, Without::History)?;
        builds.push(format!("{}={}", p.target.series, commits[at]));
    }
    // A branch can move between `plan` and the fetch, onto a commit that is
    // already published under another name; kex-build then skips it.
    if !builds.is_empty() {
        let program = options
            .kex_build
            .clone()
            .unwrap_or_else(|| "kex-build".into());
        let mut command = Command::new(&program);
        command.arg("--git").arg(git_dir).arg("--out").arg(out);
        command.args(&options.kex_build_args);
        build(&program, command.args(&builds))?;
        let done = published(out)?;
        for (at, p) in planned.iter().enumerate().filter(|(_, p)| !p.published) {
            if !done.iter().any(|(id, _)| *id == commits[at]) {
                return Err(format!(
                    "kex-build did not publish {} at {}",
                    p.target.series, commits[at]
                )
                .into());
            }
        }
    }
    if let Some(program) = &options.history_build {
        index_history(options, program, &planned, &commits)?;
    }
    let pruned = prune(out, options.keep_indexes.unwrap_or(1), stderr)?;
    let (upload, delete) = stage(out, &pruned)?;
    for (verb, paths, file) in [
        ("upload", &upload, &options.upload_list),
        ("delete", &delete, &options.delete_list),
    ] {
        for path in paths {
            writeln!(stdout, "{verb}\t{path}").map_err(|e| e.to_string())?;
        }
        if let Some(file) = file {
            let text: String = paths.iter().map(|path| format!("{path}\n")).collect();
            write_atomically(file, &text)?;
        }
    }
    Ok(())
}

/// `verify` and `missing`: both compare local files with the list.
fn check(options: &Options, print_missing: bool, stdout: &mut dyn Write) -> Result<(), Failure> {
    let out = need(&options.out, "--out")?;
    let list =
        listing(out)?.ok_or_else(|| format!("{} has no {}", out.display(), files::LISTING))?;
    let absent = files::verify(&list, &files::scan(out)?)?;
    // The chunks with the tables that `prune` reads. They are known once
    // the release list is there, so a restore asks twice.
    let tables: Vec<String> = release_list(out)?
        .map(|list| kex_data::retain::roots(&list))
        .unwrap_or_default()
        .into_iter()
        .map(kex_format::site::chunk_key)
        .collect();
    let wanted: Vec<&String> = absent
        .iter()
        .filter(|path| options.all || files::is_state(path) || tables.contains(path))
        .collect();
    if print_missing {
        for path in wanted {
            writeln!(stdout, "{path}").map_err(|e| e.to_string())?;
        }
    } else if let Some(path) = wanted.first() {
        return Err(format!("{path}: listed in {} but absent", files::LISTING).into());
    }
    Ok(())
}

/// Runs one command. Returns the exit code: 0 on success, 1 on failure and
/// 2 when the arguments are wrong.
pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let result = match args.split_first() {
        Some((command, rest)) => options(rest).and_then(|options| match command.as_str() {
            "plan" => plan(&options)
                .and_then(|p| Ok(print_plan(&p, options.history_build.is_some(), stdout)?)),
            "update" => update(&options, stdout, stderr),
            "verify" => check(&options, false, stdout),
            "missing" => check(&options, true, stdout),
            _ => Err(Failure::Usage(format!("unknown command {command}"))),
        }),
        None => Err(Failure::Usage("no command".into())),
    };
    match result {
        Ok(()) => 0,
        Err(Failure::Failed(message)) => {
            let _ = writeln!(stderr, "kex-ingest: {message}");
            1
        }
        Err(Failure::Usage(message)) => {
            let _ = writeln!(stderr, "kex-ingest: {message}\n{USAGE}");
            2
        }
    }
}
