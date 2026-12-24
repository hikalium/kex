//! Brings the newest state of each kernel series into the kex data
//! directory and says which files a deployment has to upload.
//!
//! The steps are: choose the series from kernel.org's `releases.json`,
//! resolve each to a commit with `git ls-remote`, fetch the commits that are
//! not published yet, hand them to `kex-build`, and compare the result with
//! the list of published files.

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

plan     prints one row per series: name, commit, ref, and `new` or `published`
update   fetches the new commits, runs kex-build and stages the changed files
verify   checks local files against ingest/files; --all also requires every file
missing  prints the files of ingest/files that are absent locally (--all), or
         only the two that kex-build needs from the previous run

options for plan and update:
  --with-stable         also take the current stable series, which is not longterm
  --mainline <url>      repository of master (default: torvalds/linux.git on kernel.org)
  --stable <url>        repository of the vX.Y.Z tags (default: stable/linux.git on kernel.org)
options for update:
  --kex-build <path>    the kex-build program (default: kex-build)
  --upload-list <file>  write the paths to upload, one per line, in upload order
";

#[derive(Default)]
struct Options {
    releases: Option<PathBuf>,
    out: Option<PathBuf>,
    git: Option<PathBuf>,
    kex_build: Option<PathBuf>,
    upload_list: Option<PathBuf>,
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
            "--mainline" => options.mainline = Some(value()?),
            "--stable" => options.stable = Some(value()?),
            "--with-stable" => options.with_stable = true,
            "--all" => options.all = true,
            _ => return Err(Failure::Usage(format!("unknown argument {arg}"))),
        }
    }
    for url in [&options.mainline, &options.stable].into_iter().flatten() {
        if url.is_empty() || url.starts_with('-') {
            return Err(Failure::Usage(format!("bad repository {url:?}")));
        }
    }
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

/// The commits in the data directory's `releases` file. A directory
/// without the file has published nothing.
fn published(out: &Path) -> Result<Vec<String>, String> {
    let path = out.join("releases");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let site = kex_format::site::parse_releases(&text)
        .ok_or_else(|| format!("{}: not a kex release list", path.display()))?;
    Ok(site.rows.into_iter().map(|r| r.commit).collect())
}

struct Planned {
    target: Target,
    url: String,
    commit: String,
    published: bool,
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
    let targets = series::select(&text, options.with_stable)?;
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
        let published = done.contains(&commit);
        planned.push(Planned {
            target,
            url,
            commit,
            published,
        });
    }
    Ok(planned)
}

/// Fetches one ref without history into the bare repository and returns the
/// commit that arrived. `master` can move between `plan` and the fetch, so
/// the caller publishes the commit returned here.
fn fetch(git_dir: &Path, url: &str, refname: &str) -> Result<String, String> {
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
        git().args(["fetch", "-q", "--depth=1", "--no-tags", "--", url, refname]),
        &format!("git fetch {url} {refname}"),
    )?;
    let commit = output(
        git().args(["rev-parse", "--verify", "FETCH_HEAD^{commit}"]),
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
/// and returns the paths to upload in upload order.
fn stage(out: &Path) -> Result<Vec<String>, String> {
    let published = listing(out)?;
    let local = files::scan(out)?;
    let staged = files::stage(published.as_ref().unwrap_or(&files::Listing::new()), &local)?;
    let mut upload = staged.upload;
    if published.as_ref() != Some(&staged.listing) {
        write_atomically(&out.join(files::LISTING), &files::render(&staged.listing))?;
        // Before `releases`, which stays last.
        let at = upload.len() - usize::from(upload.last().is_some_and(|p| p == "releases"));
        upload.insert(at, files::LISTING.to_string());
    }
    Ok(upload)
}

fn print_plan(planned: &[Planned], out: &mut dyn Write) -> Result<(), String> {
    for p in planned {
        writeln!(
            out,
            "{}\t{}\t{}\t{}",
            p.target.series,
            p.commit,
            p.target.refname,
            if p.published { "published" } else { "new" }
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn update(options: &Options, stdout: &mut dyn Write) -> Result<(), Failure> {
    let git_dir = need(&options.git, "--git")?;
    let out = need(&options.out, "--out")?;
    let planned = plan(options)?;
    print_plan(&planned, stdout)?;
    let mut builds = Vec::new();
    for p in planned.iter().filter(|p| !p.published) {
        let commit = fetch(git_dir, &p.url, &p.target.refname)?;
        builds.push((p.target.series.as_str(), commit));
    }
    if !builds.is_empty() {
        let program = options
            .kex_build
            .clone()
            .unwrap_or_else(|| "kex-build".into());
        let mut command = Command::new(&program);
        command.arg("--git").arg(git_dir).arg("--out").arg(out);
        command.args(
            builds
                .iter()
                .map(|(series, commit)| format!("{series}={commit}")),
        );
        // kex-build reports on standard output; keep ours for the plan and
        // the upload list.
        let status = command
            .stdout(std::io::stderr())
            .status()
            .map_err(|e| format!("{}: {e}", program.display()))?;
        if !status.success() {
            return Err(format!("{} failed ({status})", program.display()).into());
        }
        let done = published(out)?;
        for (series, commit) in &builds {
            if !done.contains(commit) {
                return Err(format!("kex-build did not publish {series} at {commit}").into());
            }
        }
    }
    let upload = stage(out)?;
    for path in &upload {
        writeln!(stdout, "upload\t{path}").map_err(|e| e.to_string())?;
    }
    if let Some(file) = &options.upload_list {
        let text: String = upload.iter().map(|path| format!("{path}\n")).collect();
        write_atomically(file, &text)?;
    }
    Ok(())
}

/// `verify` and `missing`: both compare local files with the list.
fn check(options: &Options, print_missing: bool, stdout: &mut dyn Write) -> Result<(), Failure> {
    let out = need(&options.out, "--out")?;
    let list =
        listing(out)?.ok_or_else(|| format!("{} has no {}", out.display(), files::LISTING))?;
    let absent = files::verify(&list, &files::scan(out)?)?;
    let wanted: Vec<&String> = absent
        .iter()
        .filter(|path| options.all || files::STATE.contains(&path.as_str()))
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
            "plan" => plan(&options).and_then(|p| Ok(print_plan(&p, stdout)?)),
            "update" => update(&options, stdout),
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
