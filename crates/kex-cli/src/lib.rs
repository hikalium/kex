//! The `kex` command: published kex data on the command line.
//!
//! Exit codes: 0 results, 1 nothing matches, 2 usage error, 3 data error.

use kex_data::{Child, Directory, Error, File, Release, Site, Store};
use kex_format::address;
use kex_format::checked;
use std::io::{self, Write};
use std::path::Path;

mod def;
mod history;
mod http;
mod lines;
mod mail;
mod refs;
mod text;
mod uses;

pub const USAGE: &str = "\
kex - read published kex data

Usage: kex [--data <dir or URL>] [--json] <command>
       kex --help | --version

Commands:
  revs                      list published commits, the latest of each name first
  ls [-r] <rev>[:<dir>]     list a directory (-r: every file below it)
  cat <position> [-C <n>]   print a file, or lines with <n> lines of context
  stat <position>           describe a file
  verify [<rev>]            read every file and check it against its listing
  refs <position> [--kind <kind>]
                            list cross references (kind: maintained-by)
  log <rev>:<path>          list the commits that changed a file, with mails
  log <position>            with lines: list the commits that last changed them
  commit [<rev>] <commit>   describe a commit and what it relates to
  mail [<rev>] <mail>       find the commits that link to a mail
  thread <mail>             show the thread of a mail and the versions of its series
  def <rev> <name> [--arch <arch>]
                            list where a name is defined: position, kind,
                            name, #if condition and Kbuild condition of
                            each candidate
  uses <rev> <name>         print the lines that mention an identifier, as
                            path:line:text (--files: lines per file, --count:
                            totals, both without reading sources; -n <n>:
                            stop after <n> rows)
  search <rev> <text>       print the lines that contain a text, as
                            path:line:text; letters match in either case
                            (-n <n>: lines per page, 20 unless given;
                            --after <position>: the page after the one that
                            ended with that position; --cost: also print
                            what the search fetched)

<mail> is a Message-ID or a lore.kernel.org URL. Without <rev>, commit and
mail search every release that has a history index.

def finds functions, variables, types, enumerators, macros and assembly
labels, including the ones that known kernel macros generate. It reads every
#if branch, so a name can have several candidates. The Kbuild condition is
the CONFIG_ condition under which the Makefiles compile the file (1: always;
empty: Kbuild does not compile it, as for a header); several rules are
separated by a semicolon. With --arch (x86_64, arm64, riscv64 or ppc64) the
candidates of that architecture come first and a last column says applies
or other; other marks a candidate in another architecture's directory, or
one whose #if condition or Kbuild condition is false on <arch>.

<rev> is a release name (v6.12), a commit ID, or a unique prefix of 7 or
more hex digits. <position> is <rev>:<path>, <rev>:<path>:L<first>[-L<last>],
or a kex permalink (anything containing #/linux/<commit>/<path>:L<first>).

--data defaults to $KEX_DATA. It names a directory that kex-build wrote, or
the https:// or http:// URL where one is served. With neither, kex reads
target/site/data if kex-build wrote it there (a kex checkout after make
build), and otherwise the published data at
https://kex-data.hikalium.dev/
HTTPS servers are checked against Mozilla's root certificates, or against
the PEM file $SSL_CERT_FILE names. A proxy is taken from $ALL_PROXY,
$HTTPS_PROXY or $HTTP_PROXY, unless $NO_PROXY matches.
--json prints one JSON object per line. After --, an argument that starts
with - is not an option: kex search v6.12 -- '->next'

Exit codes: 0 results, 1 nothing matches, 2 usage error, 3 data error.
";

/// Version of the `--json` record layout.
const SCHEMA: u32 = 1;

enum Failure {
    Usage(String),
    Query(Error),
    Output(io::Error),
}
impl From<Error> for Failure {
    fn from(e: Error) -> Self {
        Failure::Query(e)
    }
}
impl From<io::Error> for Failure {
    fn from(e: io::Error) -> Self {
        Failure::Output(e)
    }
}
type Outcome = Result<(), Failure>;

fn usage<T>(message: impl Into<String>) -> Result<T, Failure> {
    Err(Failure::Usage(message.into()))
}

/// A JSON string literal for `s`.
pub fn json(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => {
                out.push_str(&format!("\\u{:04x}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A parsed `<position>` argument.
#[derive(Debug, PartialEq, Eq)]
pub struct Position {
    pub rev: String,
    pub path: String,
    /// Inclusive line range, when the position names lines.
    pub lines: Option<(usize, usize)>,
}

fn number(s: &str) -> Option<usize> {
    s.parse().ok().filter(|n: &usize| n.to_string() == s)
}

/// Parses `<rev>[:<path>[:L<first>[-L<last>]]]` or a permalink.
pub fn position(arg: &str) -> Option<Position> {
    if let Some(at) = arg.find("#/linux/") {
        let hash = &arg[at..];
        let a = address::parse(hash)?;
        let path = address::decode(a.path);
        if hash.len() >= address::MAX_FRAGMENT
            || address::format(a.commit, &path, a.start, a.end) != hash
        {
            return None;
        }
        return Some(Position {
            rev: a.commit.into(),
            path,
            lines: Some((a.start, a.end)),
        });
    }
    let (rev, rest) = arg.split_once(':').unwrap_or((arg, ""));
    if rev.is_empty() {
        return None;
    }
    let ranged = rest.rsplit_once(":L").and_then(|(path, range)| {
        let (a, b) = range.split_once("-L").unwrap_or((range, range));
        Some((path, (number(a)?, number(b)?)))
    });
    let (path, lines) = match ranged {
        Some((path, lines)) => (path, Some(lines)),
        None => (rest, None),
    };
    Some(Position {
        rev: rev.into(),
        path: path.into(),
        lines,
    })
}

struct Options {
    data: String,
    json: bool,
    recursive: bool,
    context: usize,
    arch: Option<String>,
    /// `kex refs`: the kind of cross reference to list.
    kind: Option<String>,
    /// `kex uses`: one row per file.
    files: bool,
    /// `kex uses`: totals only.
    count: bool,
    /// `kex uses` and `kex search`: the most rows to print.
    limit: Option<usize>,
    /// `kex search`: where the last page ended.
    after: Option<String>,
    /// `kex search`: also print what the search fetched.
    cost: bool,
    words: Vec<String>,
}

fn options(args: &[String], env: Option<&str>) -> Result<Options, Failure> {
    let mut o = Options {
        data: source(env.filter(|e| !e.is_empty()), Path::new(LOCAL_DATA)),
        json: false,
        recursive: false,
        context: 0,
        arch: None,
        kind: None,
        files: false,
        count: false,
        limit: None,
        after: None,
        cost: false,
        words: Vec::new(),
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--" => o.words.extend(args.by_ref().cloned()),
            "--json" => o.json = true,
            "-r" | "--recursive" => o.recursive = true,
            "--files" => o.files = true,
            "--count" => o.count = true,
            "--cost" => o.cost = true,
            "--after" => match args.next() {
                Some(position) => o.after = Some(position.clone()),
                None => return usage("--after needs the position that the last page printed"),
            },
            "-n" | "--limit" => match args.next().and_then(|n| number(n)) {
                Some(n) => o.limit = Some(n),
                None => return usage("-n needs a number of rows"),
            },
            "--data" => match args.next() {
                Some(dir) => o.data = dir.clone(),
                None => return usage("--data needs a directory or a URL"),
            },
            "--arch" => match args.next() {
                Some(arch) => o.arch = Some(arch.clone()),
                None => return usage(format!("--arch needs one of {}", def::arch_names())),
            },
            "--kind" => match args.next() {
                Some(kind) => o.kind = Some(kind.clone()),
                None => return usage("--kind needs a kind of cross reference"),
            },
            "-C" | "--context" => match args.next().and_then(|n| number(n)) {
                Some(n) => o.context = n,
                None => return usage("-C needs a number of lines"),
            },
            flag if flag.starts_with('-') && flag.len() > 1 => {
                return usage(format!("unknown option {flag}"));
            }
            _ => o.words.push(arg.clone()),
        }
    }
    Ok(o)
}

fn file_row(out: &mut dyn Write, o: &Options, r: &Release, f: &File) -> io::Result<()> {
    if o.json {
        writeln!(
            out,
            "{{\"v\":{SCHEMA},\"commit\":{},\"path\":{},\"type\":\"file\",\"kind\":{},\"size\":{},\"lines\":{},\"pack_offset\":{},\"pack_length\":{}}}",
            json(r.commit()),
            json(&f.path),
            json(f.kind),
            f.at.size,
            f.lines,
            f.at.offset,
            f.at.packed
        )
    } else {
        writeln!(out, "{}\t{}\t{}\t{}", f.kind, f.lines, f.at.size, f.path)
    }
}

fn revs(out: &mut dyn Write, o: &Options, site: &Site) -> Outcome {
    if site.releases().is_empty() {
        return Err(Error::NotFound(format!("releases in {}", o.data)).into());
    }
    let mut seen = Vec::new();
    for row in site.releases() {
        let latest = !seen.contains(&&row.name);
        seen.push(&row.name);
        if o.json {
            writeln!(
                out,
                "{{\"v\":{SCHEMA},\"release\":{},\"commit\":{},\"latest\":{latest}}}",
                json(&row.name),
                json(&row.commit)
            )?;
        } else {
            let mark = if latest { "latest" } else { "older" };
            writeln!(out, "{}\t{}\t{mark}", row.name, row.commit)?;
        }
    }
    Ok(())
}

fn ls(out: &mut dyn Write, o: &Options, site: &Site, arg: &str) -> Outcome {
    let Some(p) = position(arg).filter(|p| p.lines.is_none()) else {
        return usage("ls takes <rev>[:<dir>]");
    };
    let r = site.release(&p.rev)?;
    if o.recursive {
        for f in r.walk(&p.path)? {
            file_row(out, o, &r, &f)?;
        }
        return Ok(());
    }
    for child in r.list(&p.path)? {
        match child {
            Child::File(f) => file_row(out, o, &r, &f)?,
            Child::Dir(path) if o.json => writeln!(
                out,
                "{{\"v\":{SCHEMA},\"commit\":{},\"path\":{},\"type\":\"dir\"}}",
                json(r.commit()),
                json(&format!("{path}/"))
            )?,
            Child::Dir(path) => writeln!(out, "dir\t-\t-\t{path}/")?,
        }
    }
    Ok(())
}

fn file(r: &Release, p: &Position) -> Result<File, Failure> {
    if p.path.is_empty() {
        return usage("a file path is required: <rev>:<path>");
    }
    Ok(r.stat(&p.path)?)
}

fn stat(out: &mut dyn Write, o: &Options, site: &Site, arg: &str) -> Outcome {
    let Some(p) = position(arg) else {
        return usage("stat takes <position>");
    };
    let r = site.release(&p.rev)?;
    let f = file(&r, &p)?;
    Ok(file_row(out, o, &r, &f)?)
}

fn cat(out: &mut dyn Write, o: &Options, site: &Site, arg: &str) -> Outcome {
    let Some(p) = position(arg) else {
        return usage("cat takes <position>");
    };
    let r = site.release(&p.rev)?;
    let f = file(&r, &p)?;
    let whole = p.lines.is_none();
    if whole && o.context != 0 {
        return usage("-C needs a line range: <rev>:<path>:L<first>[-L<last>]");
    }
    if whole && !o.json {
        return Ok(out.write_all(&r.bytes(&f)?)?);
    }
    let (start, end) = match p.lines {
        Some((start, end)) => (start as u64, end as u64),
        None => (1, f.lines),
    };
    if whole && f.lines == 0 {
        return Ok(());
    }
    if !checked::line_range_ok(start, end, f.lines) {
        return Err(Error::NotFound(format!(
            "{}:{}:L{start}-L{end} ({} lines)",
            r.name, f.path, f.lines
        ))
        .into());
    }
    let text = r.text(&f)?;
    let window = checked::context_window(start, end, o.context as u64, f.lines);
    for n in window.first..=window.last {
        let selected = whole || (start..=end).contains(&n);
        let line = text.line(n as usize);
        if o.json {
            writeln!(
                out,
                "{{\"v\":{SCHEMA},\"commit\":{},\"path\":{},\"line\":{n},\"selected\":{selected},\"text\":{}}}",
                json(r.commit()),
                json(&f.path),
                json(line)
            )?;
        } else {
            writeln!(out, "{n}{}{line}", if selected { ':' } else { '-' })?;
        }
    }
    Ok(())
}

fn verify(out: &mut dyn Write, o: &Options, site: &Site, rev: Option<&str>) -> Outcome {
    let commits: Vec<String> = match rev {
        Some(rev) => vec![site.release(rev)?.commit().into()],
        None => site.releases().iter().map(|r| r.commit.clone()).collect(),
    };
    if commits.is_empty() {
        return Err(Error::NotFound(format!("releases in {}", o.data)).into());
    }
    let mut bad = 0u64;
    for commit in commits {
        let r = site.release(&commit)?;
        let all = r.walk("")?;
        let (mut files, mut bytes, mut lines) = (0u64, 0u64, 0u64);
        // Batches bound the memory; neighbours in a batch share a request.
        let texts = all.chunks(256).flat_map(|files| {
            let bytes = r.bytes_all(files);
            files.iter().zip(bytes)
        });
        for (f, read) in texts {
            match read.and_then(|read| Release::decode(f, read)) {
                Ok(_) => {
                    files += 1;
                    bytes += f.at.size;
                    lines += f.lines;
                }
                Err(error) => {
                    bad += 1;
                    if o.json {
                        writeln!(
                            out,
                            "{{\"v\":{SCHEMA},\"commit\":{},\"path\":{},\"error\":{}}}",
                            json(r.commit()),
                            json(&f.path),
                            json(&error.to_string())
                        )?;
                    } else {
                        writeln!(out, "FAIL\t{}\t{error}", f.path)?;
                    }
                }
            }
        }
        if o.json {
            writeln!(
                out,
                "{{\"v\":{SCHEMA},\"release\":{},\"commit\":{},\"files\":{files},\"bytes\":{bytes},\"lines\":{lines},\"failed\":{}}}",
                json(&r.name),
                json(r.commit()),
                all.len() as u64 - files
            )?;
        } else {
            writeln!(
                out,
                "{}\t{}\t{files}/{} files\t{bytes} bytes\t{lines} lines",
                r.name,
                r.commit(),
                all.len()
            )?;
        }
    }
    if bad > 0 {
        return Err(Error::Data(format!("{bad} files failed verification")).into());
    }
    Ok(())
}

/// Where `make build` writes the data in a kex checkout.
const LOCAL_DATA: &str = "target/site/data";
/// The published data, for a command that runs outside a checkout.
pub const PUBLIC_DATA: &str = "https://kex-data.hikalium.dev/";

/// The data to read when `--data` names none: what `$KEX_DATA` names, then
/// the data a checkout built in `local`, then the published data.
fn source(env: Option<&str>, local: &Path) -> String {
    match env {
        Some(named) => named.into(),
        None if local.join("releases").is_file() => local.to_string_lossy().into_owned(),
        None => PUBLIC_DATA.into(),
    }
}

/// The store that `--data` names: a URL or a directory.
fn open(data: &str) -> Result<Box<dyn Store>, Error> {
    Ok(
        if data.starts_with("http://") || data.starts_with("https://") {
            let cert_file = std::env::var("SSL_CERT_FILE").ok();
            Box::new(http::Http::new(data, cert_file.as_deref())?)
        } else {
            if !std::path::Path::new(data).join("releases").is_file() {
                return Err(Error::Data(format!(
                    "no kex data in {data}: name a directory that kex-build wrote, or the \
                     URL where one is served, with --data or $KEX_DATA"
                )));
            }
            Box::new(Directory(data.into()))
        },
    )
}

fn dispatch(args: &[String], env: Option<&str>, out: &mut dyn Write) -> Outcome {
    let flags = || args.iter().take_while(|a| *a != "--");
    if flags().any(|a| a == "-h" || a == "--help") || args == ["help"] {
        return Ok(out.write_all(USAGE.as_bytes())?);
    }
    if flags().any(|a| a == "-V" || a == "--version") {
        return Ok(writeln!(out, "kex {}", env!("CARGO_PKG_VERSION"))?);
    }
    let o = options(args, env)?;
    let words: Vec<&str> = o.words.iter().map(String::as_str).collect();
    if words.is_empty() {
        return usage("a command is required");
    }
    let known = matches!(
        words[..],
        ["revs"]
            | ["ls", _]
            | ["cat", _]
            | ["stat", _]
            | ["verify"]
            | ["verify", _]
            | ["refs", _]
            | ["log", _]
            | ["commit", _]
            | ["commit", _, _]
            | ["mail", _]
            | ["mail", _, _]
            | ["thread", _]
            | ["def", _, _]
            | ["uses", _, _]
            | ["search", _, _]
    );
    if !known {
        return usage(format!(
            "unknown command or wrong arguments: {}",
            words.join(" ")
        ));
    }
    let store = open(&o.data)?;
    let site = &Site::open(store.as_ref())?;
    match words[..] {
        ["revs"] => revs(out, &o, site),
        ["ls", arg] => ls(out, &o, site, arg),
        ["cat", arg] => cat(out, &o, site, arg),
        ["stat", arg] => stat(out, &o, site, arg),
        ["verify"] => verify(out, &o, site, None),
        ["verify", rev] => verify(out, &o, site, Some(rev)),
        ["refs", arg] => refs::refs(out, &o, site, arg),
        ["uses", rev, name] => uses::uses(out, &o, site, rev, name),
        ["search", rev, words] => text::search(out, &o, site, rev, words),
        ["log", arg] => history::log(out, &o, site, store.as_ref(), arg),
        ["commit", ref rest @ ..] => history::commit(out, &o, site, store.as_ref(), rest),
        ["mail", ref rest @ ..] => history::mail(out, &o, site, store.as_ref(), rest),
        ["thread", arg] => mail::thread(out, &o, site, store.as_ref(), arg),
        ["def", rev, name] => def::def(out, &o, site, rev, name),
        _ => unreachable!("checked above"),
    }
}

/// Runs one command and returns its exit code. `env` is `$KEX_DATA`.
pub fn run(args: &[String], env: Option<&str>, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    match dispatch(args, env, out) {
        Ok(()) => 0,
        // A command line without a command gets the whole help. Any other
        // mistake gets its message, which the help would push out of view.
        Err(Failure::Usage(message)) if args.is_empty() => {
            let _ = writeln!(err, "kex: {message}\n\n{USAGE}");
            2
        }
        Err(Failure::Usage(message)) => {
            let _ = writeln!(err, "kex: {message}\nTry 'kex --help' for the commands.");
            2
        }
        Err(Failure::Query(e @ Error::NotFound(_))) => {
            let _ = writeln!(err, "kex: {e}");
            1
        }
        Err(Failure::Query(e)) => {
            let _ = writeln!(err, "kex: {e}");
            3
        }
        Err(Failure::Output(e)) if e.kind() == io::ErrorKind::BrokenPipe => 0,
        Err(Failure::Output(e)) => {
            let _ = writeln!(err, "kex: {e}");
            3
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unnamed_data_is_the_checkout_then_the_published_data() {
        let dir = std::env::temp_dir().join(format!("kex-cli-source-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(source(None, &dir), PUBLIC_DATA);
        std::fs::write(dir.join("releases"), "").unwrap();
        assert_eq!(source(None, &dir), dir.to_str().unwrap());
        assert_eq!(source(Some("elsewhere"), &dir), "elsewhere");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn positions_accept_revisions_paths_ranges_and_permalinks() {
        let p = |rev: &str, path: &str, lines| {
            Some(Position {
                rev: rev.into(),
                path: path.into(),
                lines,
            })
        };
        assert_eq!(position("v6.12"), p("v6.12", "", None));
        assert_eq!(
            position("v6.12:kernel/sched"),
            p("v6.12", "kernel/sched", None)
        );
        assert_eq!(
            position("v6.12:a/b.c:L7"),
            p("v6.12", "a/b.c", Some((7, 7)))
        );
        assert_eq!(
            position("abc1234:a/b.c:L7-L9"),
            p("abc1234", "a/b.c", Some((7, 9)))
        );
        assert_eq!(position("v1:a:L07"), p("v1", "a:L07", None));
        assert_eq!(
            position("https://example.org/kex/#/linux/abc/x%20y.c:L3-L4"),
            p("abc", "x y.c", Some((3, 4)))
        );
        assert_eq!(position("#/linux/abc/x y.c:L3"), None);
        assert_eq!(position("#/linux/abc/x.c:L03"), None);
        assert_eq!(position(":path"), None);
    }

    #[test]
    fn json_strings_escape_quotes_and_controls() {
        assert_eq!(json("a\"b\\c\n\t\u{1}é"), "\"a\\\"b\\\\c\\n\\t\\u0001é\"");
    }
}
