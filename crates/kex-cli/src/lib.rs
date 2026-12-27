//! The `kex` command: published kex data on the command line.
//!
//! Exit codes: 0 results, 1 nothing matches, 2 usage error, 3 data error.

use argh::{FromArgs, SubCommands};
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

/// Version of the `--json` record layout.
const SCHEMA: u32 = 1;

enum Failure {
    /// What is wrong, and where to read what is right.
    Usage(String, String),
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
    Err(Failure::Usage(
        message.into(),
        "Try 'kex --help' for the commands.".into(),
    ))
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

/// What the commands read of the command line, apart from their positions.
#[derive(Default)]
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
}

/// A count on the command line: digits only, without a sign.
fn row_count(text: &str) -> Result<usize, String> {
    number(text).ok_or_else(|| "a number is required".into())
}

/// Read published kex data: Linux kernel sources and their indexes.
#[derive(FromArgs)]
#[argh(
    name = "kex",
    help_triggers("-h", "--help", "help"),
    note = "\
<rev> is a release name (v6.12), a commit ID, or a unique prefix of 7 or
more hex digits. Without <rev>, a command reads the newest release: a
branch such as master if one is published, and the highest version
otherwise. kex revs lists the releases.

<position> is <rev>:<path>, <rev>:<path>:L<first>[-L<last>], or a kex
permalink (anything containing #/linux/<commit>/<path>:L<first>). :<path>
is a path in the newest release.

--data defaults to $KEX_DATA. It names a directory that kex-build wrote, or
the https:// or http:// URL where one is served. With neither, kex reads
target/site/data if kex-build wrote it there (a kex checkout after make
build), and otherwise the published data at
https://kex-data.hikalium.dev/
HTTPS servers are checked against Mozilla's root certificates, or against
the PEM file $SSL_CERT_FILE names. A proxy is taken from $ALL_PROXY,
$HTTPS_PROXY or $HTTP_PROXY, unless $NO_PROXY matches.

--data and --json are also read after the command. After --, an argument
that starts with - is not an option: kex search v6.12 -- '->next'

kex <command> --help describes the arguments of a command.

Exit codes: 0 results, 1 nothing matches, 2 usage error, 3 data error."
)]
struct Kex {
    /// the data to read: a directory that kex-build wrote, or its URL
    #[argh(option, arg_name = "dir or URL")]
    data: Option<String>,
    /// print one JSON object per line
    #[argh(switch)]
    json: bool,
    /// print the version of kex
    #[argh(switch, short = 'V')]
    version: bool,
    #[argh(subcommand)]
    command: Option<Command>,
}

#[derive(FromArgs)]
#[argh(subcommand)]
enum Command {
    Revs(Revs),
    Ls(Ls),
    Cat(Cat),
    Stat(Stat),
    Verify(Verify),
    Refs(Refs),
    Log(Log),
    Commit(Commit),
    Mail(Mail),
    Thread(Thread),
    Def(Def),
    Uses(Uses),
    Search(Search),
}

/// List the published commits, the latest of each name first.
#[derive(FromArgs)]
#[argh(subcommand, name = "revs", usage = "", help_triggers("-h", "--help"))]
struct Revs {}

/// List a directory: the root of the newest release unless one is named.
#[derive(FromArgs)]
#[argh(
    subcommand,
    name = "ls",
    usage = "[-r] [<rev>][:<dir>]",
    help_triggers("-h", "--help"),
    example = "kex ls\nkex ls v6.12:kernel/sched\nkex ls -r :kernel/sched",
    note = "Each row is the kind, the lines, the bytes and the path of a file."
)]
struct Ls {
    /// list every file below the directory
    #[argh(switch, short = 'r')]
    recursive: bool,
    /// the directory: the root without :<dir>, the newest release
    /// without <rev>
    #[argh(positional, arg_name = "[<rev>][:<dir>]")]
    directory: Option<String>,
}

/// Print a file, or some of its lines.
#[derive(FromArgs)]
#[argh(
    subcommand,
    name = "cat",
    usage = "<position> [-C <n>]",
    help_triggers("-h", "--help"),
    example = "kex cat v6.12:kernel/sched/core.c:L6775-L6777 -C 1"
)]
struct Cat {
    /// print <n> lines of context around the lines of the position
    #[argh(option, short = 'C', arg_name = "n", from_str_fn(row_count))]
    context: Option<usize>,
    /// the file, or the lines of it, to print: [<rev>]:<path>[:L<first>[-L<last>]]
    /// or a permalink
    #[argh(positional)]
    position: String,
}

/// Describe a file: its kind, lines, bytes and path.
#[derive(FromArgs)]
#[argh(
    subcommand,
    name = "stat",
    usage = "<position>",
    help_triggers("-h", "--help")
)]
struct Stat {
    /// the file to describe: [<rev>]:<path> or a permalink
    #[argh(positional)]
    position: String,
}

/// Read every file and check it against its listing.
#[derive(FromArgs)]
#[argh(
    subcommand,
    name = "verify",
    usage = "[<rev>]",
    help_triggers("-h", "--help")
)]
struct Verify {
    /// the commit to check: every published commit without it
    #[argh(positional)]
    rev: Option<String>,
}

/// List the cross references of a file or of some of its lines.
#[derive(FromArgs)]
#[argh(
    subcommand,
    name = "refs",
    usage = "<position> [--kind <kind>]",
    help_triggers("-h", "--help")
)]
struct Refs {
    /// the kind of cross reference to list: maintained-by
    #[argh(option)]
    kind: Option<String>,
    /// the file, or the lines of it, to list the references of: [<rev>]:<path>[:L<first>[-L<last>]]
    /// or a permalink
    #[argh(positional)]
    position: String,
}

/// List the commits that changed a file, with their mails. With lines,
/// list the commits that last changed them.
#[derive(FromArgs)]
#[argh(
    subcommand,
    name = "log",
    usage = "<position>",
    help_triggers("-h", "--help"),
    example = "kex log v6.12:kernel/sched/core.c\nkex log v6.12:kernel/sched/core.c:L6775"
)]
struct Log {
    /// the file, or the lines of it, to list the commits of: [<rev>]:<path>[:L<first>[-L<last>]]
    /// or a permalink
    #[argh(positional)]
    position: String,
}

/// Describe a commit and what it relates to.
#[derive(FromArgs)]
#[argh(
    subcommand,
    name = "commit",
    usage = "[<rev>] <commit>",
    help_triggers("-h", "--help")
)]
struct Commit {
    /// the release whose history to search: every release that has a
    /// history index without it
    #[argh(positional, arg_name = "rev")]
    first: String,
    /// the commit: its ID, or a unique prefix of it
    #[argh(positional, arg_name = "commit")]
    second: Option<String>,
}

/// Find the commits that link to a mail.
#[derive(FromArgs)]
#[argh(
    subcommand,
    name = "mail",
    usage = "[<rev>] <mail>",
    help_triggers("-h", "--help")
)]
struct Mail {
    /// the release whose history to search: every release that has a
    /// history index without it
    #[argh(positional, arg_name = "rev")]
    first: String,
    /// a Message-ID or a lore.kernel.org URL
    #[argh(positional, arg_name = "mail")]
    second: Option<String>,
}

/// Show the thread of a mail and the versions of its series.
#[derive(FromArgs)]
#[argh(
    subcommand,
    name = "thread",
    usage = "<mail>",
    help_triggers("-h", "--help")
)]
struct Thread {
    /// a Message-ID or a lore.kernel.org URL
    #[argh(positional)]
    mail: String,
}

/// List where a name is defined.
#[derive(FromArgs)]
#[argh(
    subcommand,
    name = "def",
    usage = "[<rev>] <name> [--arch <arch>]",
    help_triggers("-h", "--help"),
    example = "kex def schedule\nkex def v6.12 __switch_to --arch arm64",
    note = "\
Each row is the position, kind, name, #if condition and Kbuild condition
of one candidate. def finds functions, variables, types, enumerators,
macros and assembly labels, including the ones that known kernel macros
generate. It reads every #if branch, so a name can have several
candidates. The Kbuild condition is the CONFIG_ condition under which the
Makefiles compile the file (1: always; empty: Kbuild does not compile it,
as for a header); several rules are separated by a semicolon. With --arch
the candidates of that architecture come first and a last column says
applies or other; other marks a candidate in another architecture's
directory, or one whose #if condition or Kbuild condition is false on
<arch>."
)]
struct Def {
    /// the architecture to judge the candidates for: x86_64, arm64,
    /// riscv64 or ppc64
    #[argh(option)]
    arch: Option<String>,
    /// the release to read: the newest release without it
    #[argh(positional, arg_name = "rev")]
    first: String,
    /// the name to find the definitions of
    #[argh(positional, arg_name = "name")]
    second: Option<String>,
}

/// Print the lines that mention an identifier, as path:line:text.
#[derive(FromArgs)]
#[argh(
    subcommand,
    name = "uses",
    usage = "[<rev>] <name> [--files] [--count] [-n <n>]",
    help_triggers("-h", "--help"),
    example = "kex uses schedule -n 3\nkex uses v6.12 schedule --count"
)]
struct Uses {
    /// print the lines per file, without reading sources
    #[argh(switch)]
    files: bool,
    /// print the totals only, without reading sources
    #[argh(switch)]
    count: bool,
    /// stop after <n> rows
    #[argh(option, short = 'n', arg_name = "n", from_str_fn(row_count))]
    limit: Option<usize>,
    /// the release to read: the newest release without it
    #[argh(positional, arg_name = "rev")]
    first: String,
    /// the identifier to find the mentions of
    #[argh(positional, arg_name = "name")]
    second: Option<String>,
}

/// Print the lines that contain a text, as path:line:text. Letters match
/// in either case.
#[derive(FromArgs)]
#[argh(
    subcommand,
    name = "search",
    usage = "[<rev>] <text> [-n <n>] [--after <position>] [--cost]",
    help_triggers("-h", "--help"),
    example = "kex search 'static void __sched'\nkex search v6.12 -- '->next'"
)]
struct Search {
    /// lines per page: 20 unless given
    #[argh(option, short = 'n', arg_name = "n", from_str_fn(row_count))]
    limit: Option<usize>,
    /// print the page after the one that ended with this position
    #[argh(option, arg_name = "position")]
    after: Option<String>,
    /// also print what the search fetched
    #[argh(switch)]
    cost: bool,
    /// the release to read: the newest release without it
    #[argh(positional, arg_name = "rev")]
    first: String,
    /// the text to find: 1 to 256 bytes on one line
    #[argh(positional, arg_name = "text")]
    second: Option<String>,
}

/// The arguments with `--data <value>` and `--json` moved to the front,
/// where argh reads the options of `kex` itself: both are also accepted
/// after the command. Arguments after `--` stay where they are.
fn hoist(args: &[String]) -> Result<Vec<&str>, Failure> {
    let (mut front, mut rest) = (Vec::new(), Vec::new());
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        match arg {
            "--" => {
                rest.push(arg);
                rest.extend(args.by_ref());
            }
            "--json" => front.push(arg),
            "--data" => match args.next() {
                Some(data) => front.extend([arg, data]),
                None => {
                    return Err(Failure::Usage(
                        "--data needs a directory or a URL".into(),
                        "Try 'kex --help' for the options.".into(),
                    ));
                }
            },
            _ => rest.push(arg),
        }
    }
    front.extend(rest);
    Ok(front)
}

/// The command that `args` name: the first word that is not an option of
/// `kex` itself.
fn command_word<'a>(args: &[&'a str]) -> Option<&'a str> {
    let mut args = args.iter();
    while let Some(&arg) = args.next() {
        match arg {
            "--data" => drop(args.next()),
            "--json" | "-V" | "--version" => {}
            _ => return Some(arg),
        }
    }
    None
}

/// The help of `command`, or of kex itself.
fn help(command: Option<&str>) -> String {
    let args: Vec<&str> = command.into_iter().chain(["--help"]).collect();
    match Kex::from_args(&["kex"], &args) {
        Err(exit) => exit.output,
        Ok(_) => unreachable!("--help ends the parsing"),
    }
}

/// What to tell someone whose command line argh refused.
fn refusal(args: &[&str], said: &str) -> Failure {
    // The synopsis says which arguments a command takes; argh would name the
    // first field, which is the optional <rev> of `[<rev>] <name>`.
    let said = match said.trim_end() {
        said if said.starts_with("Required positional arguments not provided") => {
            "an argument is missing".into()
        }
        said => said.replace("\n    ", " "),
    };
    let known = |word: &&str| Command::COMMANDS.iter().any(|c| c.name == *word);
    match command_word(args) {
        Some(command) if known(&command) => {
            let help = help(Some(command));
            let synopsis = help.lines().next().unwrap_or_default();
            Failure::Usage(
                format!("{command}: {said}\n{synopsis}"),
                format!("Try 'kex {command} --help' for its arguments."),
            )
        }
        Some(word) if !word.starts_with('-') => Failure::Usage(
            format!("unknown command: {word}"),
            "Try 'kex --help' for the commands.".into(),
        ),
        _ => Failure::Usage(said, "Try 'kex --help' for the options.".into()),
    }
}

/// `arg` with the name of the newest release where it names none: nothing
/// at all, or a `:<path>` without a release.
fn named(site: &Site, o: &Options, arg: Option<&str>) -> Result<String, Failure> {
    let arg = arg.unwrap_or_default();
    if !arg.is_empty() && !arg.starts_with(':') {
        return Ok(arg.into());
    }
    match kex_format::site::newest(site.releases()) {
        Some(newest) => Ok(format!("{}{arg}", newest.name)),
        None => Err(Error::NotFound(format!("releases in {}", o.data)).into()),
    }
}

/// The release and the word of a command that takes `[<rev>] <word>`: argh
/// fills `first` before `second`, so that one word alone arrives as `first`.
fn rev_and_word(
    site: &Site,
    o: &Options,
    first: String,
    second: Option<String>,
) -> Result<(String, String), Failure> {
    Ok(match second {
        Some(word) => (first, word),
        None => (named(site, o, None)?, first),
    })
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
        return usage("ls takes [<rev>][:<dir>]");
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
    let args = hoist(args)?;
    let kex = match Kex::from_args(&["kex"], &args) {
        Ok(kex) => kex,
        Err(exit) if exit.status.is_ok() => return Ok(out.write_all(exit.output.as_bytes())?),
        Err(exit) => return Err(refusal(&args, &exit.output)),
    };
    if kex.version {
        return Ok(writeln!(out, "kex {}", env!("CARGO_PKG_VERSION"))?);
    }
    let Some(command) = kex.command else {
        return Err(Failure::Usage(
            "a command is required".into(),
            format!("\n{}", help(None).trim_end()),
        ));
    };
    let mut o = Options {
        data: match kex.data {
            Some(data) => data,
            None => source(env.filter(|e| !e.is_empty()), Path::new(LOCAL_DATA)),
        },
        json: kex.json,
        ..Options::default()
    };
    let store = open(&o.data)?;
    let site = &Site::open(store.as_ref())?;
    let store = store.as_ref();
    match command {
        Command::Revs(Revs {}) => revs(out, &o, site),
        Command::Ls(c) => {
            o.recursive = c.recursive;
            ls(out, &o, site, &named(site, &o, c.directory.as_deref())?)
        }
        Command::Cat(c) => {
            o.context = c.context.unwrap_or(0);
            cat(out, &o, site, &named(site, &o, Some(&c.position))?)
        }
        Command::Stat(c) => stat(out, &o, site, &named(site, &o, Some(&c.position))?),
        Command::Verify(c) => verify(out, &o, site, c.rev.as_deref()),
        Command::Refs(c) => {
            o.kind = c.kind;
            refs::refs(out, &o, site, &named(site, &o, Some(&c.position))?)
        }
        Command::Log(c) => {
            let position = named(site, &o, Some(&c.position))?;
            history::log(out, &o, site, store, &position)
        }
        Command::Commit(c) => {
            let words: Vec<&str> = [Some(&c.first), c.second.as_ref()]
                .into_iter()
                .flatten()
                .map(String::as_str)
                .collect();
            history::commit(out, &o, site, store, &words)
        }
        Command::Mail(c) => {
            let words: Vec<&str> = [Some(&c.first), c.second.as_ref()]
                .into_iter()
                .flatten()
                .map(String::as_str)
                .collect();
            history::mail(out, &o, site, store, &words)
        }
        Command::Thread(c) => mail::thread(out, &o, site, store, &c.mail),
        Command::Def(c) => {
            o.arch = c.arch;
            let (rev, name) = rev_and_word(site, &o, c.first, c.second)?;
            def::def(out, &o, site, &rev, &name)
        }
        Command::Uses(c) => {
            (o.files, o.count, o.limit) = (c.files, c.count, c.limit);
            let (rev, name) = rev_and_word(site, &o, c.first, c.second)?;
            uses::uses(out, &o, site, &rev, &name)
        }
        Command::Search(c) => {
            (o.limit, o.after, o.cost) = (c.limit, c.after, c.cost);
            let (rev, text) = rev_and_word(site, &o, c.first, c.second)?;
            text::search(out, &o, site, &rev, &text)
        }
    }
}

/// Runs one command and returns its exit code. `env` is `$KEX_DATA`.
pub fn run(args: &[String], env: Option<&str>, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    match dispatch(args, env, out) {
        Ok(()) => 0,
        // A mistake gets its message and where to read more. Only a command
        // line without a command gets the whole help, as its hint.
        Err(Failure::Usage(message, hint)) => {
            let _ = writeln!(err, "kex: {message}\n{hint}");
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
