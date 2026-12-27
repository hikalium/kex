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
         or `unindexed` (published without an index that update would add: the
         definitions and uses of kex-build, or the index of --history-build
         or --lines-build)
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
  --lines-build <path>  the kex-lines-build program; implies --with-bases and gives
                        master, every stable release and the releases under
                        those a line index
  --lines-git <dir>     bare git dir with complete history and file contents
                        (required with --lines-build)
  --lines-limit <n>     build at most <n> line indexes from nothing in one run
                        and leave the rest to the next run (default: no limit)
  --mail-build <path>   the kex-mail-build program; names the mail index built from
                        the state files in <data dir>/build/mail on the latest
                        commit of master
  --mail-work <dir>     where to clone the epochs of the mail archive; without it
                        no mail is fetched and the index stays as it is
  --mail-list <name>    a list of the archive to fetch (default: lkml); repeatable
  --mail-since <day>    leave out mails sent before this day, as YYYY-MM-DD
  --mail-archive <url>  where the lists are (default: lore.kernel.org)
  --kex-build-arg <arg> an extra argument for kex-build, such as --text, when it
                        builds master and the stable series; base releases get
                        definitions and uses only and are built without it;
                        repeatable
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
    lines_build: Option<PathBuf>,
    lines_git: Option<PathBuf>,
    lines_limit: Option<usize>,
    kex_build_args: Vec<String>,
    mail_build: Option<PathBuf>,
    mail_work: Option<PathBuf>,
    mail_lists: Vec<String>,
    mail_since: Option<String>,
    mail_archive: Option<String>,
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
            "--lines-build" => options.lines_build = Some(value()?.into()),
            "--lines-git" => options.lines_git = Some(value()?.into()),
            "--lines-limit" => {
                let count = value()?;
                let count = count
                    .parse()
                    .map_err(|_| Failure::Usage(format!("bad --lines-limit {count:?}")))?;
                options.lines_limit = Some(count);
            }
            "--kex-build-arg" => options.kex_build_args.push(value()?),
            "--mail-build" => options.mail_build = Some(value()?.into()),
            "--mail-work" => options.mail_work = Some(value()?.into()),
            "--mail-list" => options.mail_lists.push(value()?),
            "--mail-since" => options.mail_since = Some(value()?),
            "--mail-archive" => options.mail_archive = Some(value()?),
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
    options.with_bases |= options.history_build.is_some() || options.lines_build.is_some();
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

/// The commits that refs point at in a remote repository, in the order of
/// `refs` and from one request. An annotated tag is followed to its commit.
fn resolve(url: &str, refs: &[&str]) -> Result<Vec<String>, String> {
    let peeled = |refname: &str| format!("{refname}^{{}}");
    let mut command = Command::new("git");
    command.args(["ls-remote", "--", url]);
    for refname in refs {
        command.arg(refname).arg(peeled(refname));
    }
    let text = output(&mut command, &format!("git ls-remote {url}"))?;
    let find = |name: &str| {
        text.lines()
            .filter_map(|line| line.split_once('\t'))
            .find(|(_, found)| *found == name)
            .map(|(id, _)| id.to_string())
    };
    (refs.iter())
        .map(|refname| {
            find(&peeled(refname))
                .or_else(|| find(refname))
                .filter(|id| is_commit(id))
                .ok_or_else(|| format!("{url} has no {refname}"))
        })
        .collect()
}

/// The tag of the history index in a row of the release list, as
/// `kex-history-build` writes it.
const HISTORY: &str = "history";

/// The commits in the data directory's `releases` file, and whether each
/// has a history index. A directory without the file has published nothing.
fn published(out: &Path) -> Result<Vec<(String, bool)>, String> {
    let rows = release_list(out)?.map_or(Vec::new(), |list| list.rows);
    Ok(rows
        .into_iter()
        .map(|r| {
            let indexed = r.extra.iter().any(|(tag, _)| tag == HISTORY);
            (r.commit, indexed)
        })
        .collect())
}

/// The published commits that `kex def` and `kex uses` can answer for:
/// `kex-build` gives every commit it indexes an index of uses.
fn searchable(out: &Path) -> Result<Vec<String>, String> {
    let rows = release_list(out)?.map_or(Vec::new(), |list| list.rows);
    Ok((rows.into_iter())
        .filter(|r| r.extra.iter().any(|(tag, _)| tag == kex_uses::TAG))
        .map(|r| r.commit)
        .collect())
}

/// The tag of the line index in a row of the release list, as
/// `kex-lines-build` writes it.
const LINES: &str = "lines";

/// The rows of the release list that have a line index.
fn lined(out: &Path) -> Result<Vec<kex_format::site::Release>, String> {
    let mut rows = release_list(out)?.map_or(Vec::new(), |list| list.rows);
    rows.retain(|row| row.extra.iter().any(|(tag, _)| tag == LINES));
    Ok(rows)
}

struct Planned {
    target: Target,
    url: String,
    commit: String,
    published: bool,
    /// Published with a history index.
    indexed: bool,
    /// Published with the indexes of `kex-build`: definitions and uses.
    /// Every target has them, base releases too, because people ask for a
    /// release by its tag (`kex def v6.12 schedule`).
    searchable: bool,
    /// Published with a line index.
    lined: bool,
    /// A line index is kept for this target: for a series people follow,
    /// and for a base release that a stable series continues into. The
    /// index of `master` is complete, so the release under it has none.
    wants_lines: bool,
}

/// Which indexes `update` builds.
#[derive(Clone, Copy)]
struct Indexes {
    history: bool,
    lines: bool,
}

impl Indexes {
    fn of(options: &Options) -> Self {
        Indexes {
            history: options.history_build.is_some(),
            lines: options.lines_build.is_some(),
        }
    }
}

impl Planned {
    fn state(&self, indexes: Indexes) -> &'static str {
        let unindexed = !self.searchable
            || (indexes.history && !self.indexed)
            || (indexes.lines && self.wants_lines && !self.lined);
        match (self.published, unindexed) {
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
    let searchable = searchable(out)?;
    let lined = lined(out)?;
    let stable_bases: Vec<String> = (targets.iter())
        .filter(|t| t.remote == Remote::Stable)
        .filter_map(|t| t.base.clone())
        .collect();
    let url_of = |remote: Remote| match remote {
        Remote::Mainline => options.mainline.as_deref().unwrap_or(MAINLINE),
        Remote::Stable => options.stable.as_deref().unwrap_or(STABLE),
    };
    // Each repository is asked once for all its refs.
    let mut commits: Vec<Option<String>> = vec![None; targets.len()];
    for remote in [Remote::Mainline, Remote::Stable] {
        let of: Vec<usize> = (0..targets.len())
            .filter(|&at| targets[at].remote == remote)
            .collect();
        if of.is_empty() {
            continue;
        }
        let refs: Vec<&str> = of.iter().map(|&at| targets[at].refname.as_str()).collect();
        for (at, commit) in of.iter().zip(resolve(url_of(remote), &refs)?) {
            commits[*at] = Some(commit);
        }
    }
    let mut planned = Vec::new();
    for (target, commit) in targets.into_iter().zip(commits) {
        let url = url_of(target.remote).to_string();
        let commit = commit.expect("every target has one of the two remotes");
        // The release list holds a commit once, whichever series brought
        // it in, and keeps the older commits of a series. So any row counts.
        let row = done.iter().find(|(id, _)| *id == commit);
        planned.push(Planned {
            wants_lines: !series::is_base(&target.series) || stable_bases.contains(&target.series),
            lined: lined.iter().any(|row| row.commit == commit),
            searchable: searchable.contains(&commit),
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
    /// Nothing: `git blame` reads every version of every file.
    Nothing,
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
            .args(["fetch", "-q"])
            .args(match without {
                Without::History => Some("--depth=1"),
                Without::Blobs => Some("--filter=blob:none"),
                Without::Nothing => None,
            })
            .args(["--no-tags", "--", url])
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
    // A base release has one commit, which keeps its indexes like the
    // latest commit of any other series.
    let kept = retain::newest(site.releases(), keep, |_| true);
    let plan = retain::plan(&site, &index, &kept)
        .map_err(|e| format!("cannot tell which indexes are still needed: {e}"))?;
    // kex-build's records say where every file, listing and part of the
    // path index is stored: `build/blobs` and `build/tables`, each as
    // files named by a hex digit and one named `new`. None of those
    // objects may lie in a chunk that goes.
    let mut keys = vec!["build/blobs".to_string()];
    for (name, skip) in [("build/blobs", 2), ("build/tables", 1)] {
        for part in (0..16)
            .map(|part| format!("{part:x}"))
            .chain(["new".into()])
        {
            keys.push(format!("{name}.{part}"));
        }
        for key in std::mem::take(&mut keys) {
            let Some(rows) = read_if_present(&out.join(&key))? else {
                continue;
            };
            let text = String::from_utf8(rows).map_err(|_| format!("{key} is not UTF-8"))?;
            // `end <offset>` is the first line of `build/blobs`, and `rows`
            // that of a file named `new`.
            let rows = text
                .lines()
                .filter(|row| !row.starts_with("end ") && *row != "rows");
            for row in rows {
                let mut fields = row.split(' ').skip(skip).map(str::parse::<u64>);
                let (Some(Ok(offset)), Some(Ok(packed))) = (fields.next(), fields.next()) else {
                    return Err(format!("{key}: bad row {row:?}"));
                };
                if plan.deletes(offset, packed) {
                    return Err(format!(
                        "refusing to delete index chunks: one holds the object of {row:?} in {key}"
                    ));
                }
            }
        }
    }
    let mut gone: Vec<String> = (plan.delete.iter())
        .map(|n| kex_format::site::chunk_key(*n))
        .collect();
    // Records of commits that no later index can be based on. A commit
    // built in this run is not in the listing yet.
    let mut records: Vec<String> = listing(out)?.unwrap_or_default().into_keys().collect();
    for kind in ["build/uses", "build/defs", "build/text"] {
        let Ok(local) = std::fs::read_dir(out.join(kind)) else {
            continue;
        };
        for entry in local.flatten() {
            records.push(format!("{kind}/{}", entry.file_name().to_string_lossy()));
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

fn print_plan(planned: &[Planned], indexes: Indexes, out: &mut dyn Write) -> Result<(), String> {
    for p in planned {
        writeln!(
            out,
            "{}\t{}\t{}\t{}",
            p.target.series,
            p.commit,
            p.target.refname,
            p.state(indexes)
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
    let indexed = |done: &[(String, bool)], commit: &String| {
        done.iter().any(|(id, indexed)| id == commit && *indexed)
    };
    let mut done = published(out)?;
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
        .filter(|&at| !indexed(&done, &commits[at]))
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
        // A series before its first point release is the commit of its
        // base, which the run has indexed by now.
        if indexed(&done, &commits[at]) {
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
        done = published(out)?;
        if !indexed(&done, &commits[at]) {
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

/// Whether a Git command that answers with its exit status said yes.
fn holds(git_dir: &Path, args: &[&str]) -> Result<bool, String> {
    let status = Command::new("git")
        .arg("--git-dir")
        .arg(git_dir)
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|e| format!("git {}: {e}", args.join(" ")))?;
    Ok(status.success())
}

/// The published commit with a complete line index that is the nearest
/// ancestor of `commit`: `kex-lines-build --previous` copies from it the
/// files that did not change. Complete indexes are those of `master` and
/// of base releases.
fn previous_lines(git_dir: &Path, out: &Path, commit: &str) -> Result<Option<String>, String> {
    let mut nearest: Option<(u64, String)> = None;
    for row in lined(out)? {
        let complete = row.name == "master" || series::is_base(&row.name);
        let exists = format!("{}^{{commit}}", row.commit);
        if !complete
            || row.commit == commit
            || !holds(git_dir, &["cat-file", "-e", &exists])?
            || !holds(
                git_dir,
                &["merge-base", "--is-ancestor", &row.commit, commit],
            )?
        {
            continue;
        }
        let range = format!("{}..{commit}", row.commit);
        let count = output(
            Command::new("git")
                .arg("--git-dir")
                .arg(git_dir)
                .args(["rev-list", "--count", &range]),
            &format!("git rev-list --count {range}"),
        )?;
        let count: u64 = (count.trim().parse()).map_err(|_| format!("bad count {count:?}"))?;
        if nearest.as_ref().is_none_or(|(least, _)| count < *least) {
            nearest = Some((count, row.commit));
        }
    }
    Ok(nearest.map(|(_, commit)| commit))
}

/// Gives `master`, every stable release and the base release under each
/// stable release a line index, where one is missing.
///
/// A base release keeps its index only while a stable release continues
/// into it (`docs/retention.md`), so the two are built in the same run.
/// `--lines-limit` bounds the indexes built from nothing, which take about
/// an hour each: a base release, and master when no earlier master has an
/// index. What is left shows as `unindexed` in the next plan.
fn index_lines(
    options: &Options,
    program: &Path,
    planned: &[Planned],
    commits: &[String],
    stderr: &mut dyn Write,
) -> Result<(), Failure> {
    let git_dir = need(&options.lines_git, "--lines-git")?;
    let out = need(&options.out, "--out")?;
    let rows = lined(out)?;
    // The index of an earlier master is near enough to copy most files.
    let near = rows.iter().any(|row| row.name == "master");
    let mut done: Vec<String> = rows.into_iter().map(|row| row.commit).collect();
    let position = |series: &str| planned.iter().position(|p| p.target.series == series);
    let master = planned
        .iter()
        .position(|p| p.target.refname.starts_with("refs/heads/"));

    // Master comes first when the limit is short, then each stable
    // release with its base. The builds run in the other order, so that
    // master can copy from a base release when that is all there is.
    let mut limit = options.lines_limit.unwrap_or(usize::MAX);
    let mut later = Vec::new();
    let mut master = master.filter(|&at| !done.contains(&commits[at]));
    if master.is_some() && !near {
        match limit {
            0 => {
                later.push("master");
                master = None;
            }
            _ => limit -= 1,
        }
    }
    // Target, and the target whose commit goes to --base.
    let mut steps: Vec<(usize, Option<usize>)> = Vec::new();
    for (at, p) in planned.iter().enumerate() {
        if p.target.remote != Remote::Stable {
            continue;
        }
        let base = p.target.base.as_deref().and_then(position);
        let base = base.ok_or_else(|| format!("{} has no base release", p.target.series))?;
        if !done.contains(&commits[base]) {
            if limit == 0 {
                later.push(p.target.series.as_str());
                continue;
            }
            limit -= 1;
            steps.push((base, None));
        }
        // A series before its first point release is its base release.
        if commits[at] != commits[base] && !done.contains(&commits[at]) {
            steps.push((at, Some(base)));
        }
    }
    if !later.is_empty() {
        writeln!(
            stderr,
            "kex-ingest: the line indexes of {} are left for the next run",
            later.join(", ")
        )
        .map_err(|e| e.to_string())?;
    }
    if steps.is_empty() && master.is_none() {
        return Ok(());
    }

    // One request per repository, then a ref for each commit: the
    // commit-graph is written for what the refs reach.
    let wanted: Vec<usize> = steps.iter().map(|s| s.0).chain(master).collect();
    for remote in [Remote::Mainline, Remote::Stable] {
        let from: Vec<&Planned> = (wanted.iter())
            .map(|&at| &planned[at])
            .filter(|p| p.target.remote == remote)
            .collect();
        let Some(first) = from.first() else { continue };
        let refs: Vec<&str> = from.iter().map(|p| p.target.refname.as_str()).collect();
        fetch_refs(git_dir, &first.url, &refs, Without::Nothing)?;
    }
    let git = || {
        let mut command = Command::new("git");
        command.arg("--git-dir").arg(git_dir);
        command
    };
    for &at in &wanted {
        // A branch that moved since `plan` stops the run here.
        let name = format!("refs/kex/{}", planned[at].target.series);
        output(
            git().args(["update-ref", &name, &commits[at]]),
            &format!("git update-ref {name} {}", commits[at]),
        )?;
    }
    // Without the changed paths of the new commits, git blame is several
    // times slower.
    output(
        git().args(["commit-graph", "write", "--reachable", "--changed-paths"]),
        "git commit-graph write",
    )?;

    let run = |at: usize, more: &[&str], done: &mut Vec<String>| -> Result<(), Failure> {
        let mut command = Command::new(program);
        command.arg("--repo").arg(git_dir);
        command.args(["--rev", &commits[at]]).arg("--data").arg(out);
        build(program, command.args(more))?;
        *done = lined(out)?.into_iter().map(|row| row.commit).collect();
        if !done.contains(&commits[at]) {
            return Err(format!(
                "{} did not index {} at {}",
                program.display(),
                planned[at].target.series,
                commits[at]
            )
            .into());
        }
        Ok(())
    };
    for (at, base) in steps {
        match base {
            Some(base) => run(at, &["--base", &commits[base]], &mut done)?,
            None => run(at, &[], &mut done)?,
        }
    }
    if let Some(at) = master {
        match previous_lines(git_dir, out, &commits[at])? {
            Some(previous) => run(at, &["--previous", &previous], &mut done)?,
            None => run(at, &[], &mut done)?,
        }
    }
    Ok(())
}

/// Where `kex-mail-build` keeps what it read of each epoch. It is under
/// `build/`, so a run gets it back from the site like the other records.
const MAIL_STATE: &str = "build/mail";

/// Fetches the new mails when `--mail-work` says where to, and names the
/// mail index on the latest commit of master. The index is not
/// tied to a commit, but a commit that stops being the latest of its
/// series loses its tags, so every run names the index again;
/// `kex-mail-build` writes nothing when the mails are the same.
fn index_mail(options: &Options, program: &Path) -> Result<(), Failure> {
    let out = need(&options.out, "--out")?;
    let state = out.join(MAIL_STATE);
    let since = options.mail_since.iter().flat_map(|day| ["--since", day]);
    if let Some(work) = &options.mail_work {
        let lists = match options.mail_lists.as_slice() {
            [] => &["lkml".to_string()][..],
            lists => lists,
        };
        for list in lists {
            let mut command = Command::new(program);
            command.args(["fetch", "--list", list]);
            command.arg("--state").arg(&state).arg("--work").arg(work);
            command.args(since.clone());
            if let Some(archive) = &options.mail_archive {
                command.args(["--archive", archive]);
            }
            build(program, &mut command)?;
        }
    }
    // Before the first fetch there is nothing to index.
    let read = std::fs::read_dir(&state).is_ok_and(|mut files| files.next().is_some());
    if !read || published(out)?.is_empty() {
        return Ok(());
    }
    let mut command = Command::new(program);
    command.arg("index").arg("--state").arg(&state);
    // Master is always a series, and the latest commit of a series keeps
    // its tags.
    command.arg("--data").arg(out).args(["--rev", "master"]);
    command.args(since);
    Ok(build(program, &mut command)?)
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
    if options.lines_build.is_some() {
        need(&options.lines_git, "--lines-git")?;
    }
    let planned = plan(options)?;
    print_plan(&planned, Indexes::of(options), stdout)?;
    let mut commits: Vec<String> = planned.iter().map(|p| p.commit.clone()).collect();
    let mut builds = Vec::new();
    // A published commit without the indexes of kex-build goes to kex-build
    // again, which adds them: the base releases lost theirs while only the
    // latest commit of a series kept them.
    let unbuilt = |p: &Planned| !p.published || !p.searchable;
    for (at, p) in planned.iter().enumerate().filter(|(_, p)| unbuilt(p)) {
        commits[at] = fetch(git_dir, &p.url, &p.target.refname, Without::History)?;
        builds.push((series::is_base(&p.target.series), at));
    }
    // A series before its first point release, and `master` on the day of
    // a release, are at the commit of their base. The release list holds a
    // commit once, so it gets the name and the indexes of the series.
    let heads: Vec<&String> = (builds.iter())
        .filter(|(is_base, _)| !is_base)
        .map(|(_, at)| &commits[*at])
        .collect();
    let builds: Vec<(bool, String)> = (builds.iter())
        .filter(|(is_base, at)| !(*is_base && heads.contains(&&commits[*at])))
        .map(|&(is_base, at)| {
            let name = format!("{}={}", planned[at].target.series, commits[at]);
            (is_base, name)
        })
        .collect();
    // A branch can move between `plan` and the fetch, onto a commit that is
    // already published under another name; kex-build then skips it.
    if !builds.is_empty() {
        let program = options
            .kex_build
            .clone()
            .unwrap_or_else(|| "kex-build".into());
        // Base releases first and without the extra arguments: they get
        // definitions and uses, and not the indexes the arguments ask for,
        // such as the text index, which is as large as the sources.
        for base in [true, false] {
            let names: Vec<&String> = builds
                .iter()
                .filter(|(is_base, _)| *is_base == base)
                .map(|(_, name)| name)
                .collect();
            if names.is_empty() {
                continue;
            }
            let mut command = Command::new(&program);
            command.arg("--git").arg(git_dir).arg("--out").arg(out);
            if !base {
                command.args(&options.kex_build_args);
            }
            build(&program, command.args(names))?;
        }
        let done = searchable(out)?;
        for (at, p) in planned.iter().enumerate().filter(|(_, p)| unbuilt(p)) {
            if !done.contains(&commits[at]) {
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
    if let Some(program) = &options.lines_build {
        index_lines(options, program, &planned, &commits, stderr)?;
    }
    if let Some(program) = &options.mail_build {
        index_mail(options, program)?;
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
    let mut list =
        listing(out)?.ok_or_else(|| format!("{} has no {}", out.display(), files::LISTING))?;
    // A restore has no way to fetch what the delivery target does not serve.
    list.retain(|path, _| files::is_served(path));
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
            "plan" => {
                plan(&options).and_then(|p| Ok(print_plan(&p, Indexes::of(&options), stdout)?))
            }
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
