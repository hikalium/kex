//! The `kex` command: published kex data on the command line.
//!
//! Exit codes: 0 results, 1 nothing matches, 2 usage error, 3 data error.

mod history;

use kex_data::{Child, Directory, Error, Release, Store};
use kex_format::address;
use kex_format::index::Entry;
use std::io::{self, Write};

pub const USAGE: &str = "\
kex - read published kex data

Usage: kex [--data <dir>] [--json] <command>

Commands:
  revs                      list published releases
  ls [-r] <rev>[:<dir>]     list a directory (-r: every file below it)
  cat <position> [-C <n>]   print a file, or lines with <n> lines of context
  stat <position>           describe a file
  verify [<rev>]            read every file and check it against the index
  log <rev>:<path>          list the commits that changed a file, with mails
  commit [<rev>] <commit>   describe a commit and what it relates to
  mail [<rev>] <mail>       find the commits that link to a mail

<mail> is a Message-ID or a lore.kernel.org URL. Without <rev>, commit and
mail search every release.

<rev> is a release name (v6.12), a commit ID, or a unique prefix of 7 or
more hex digits. <position> is <rev>:<path>, <rev>:<path>:L<first>[-L<last>],
or a kex permalink (anything containing #/linux/<commit>/<path>:L<first>).

--data defaults to $KEX_DATA, then target/site.
--json prints one JSON object per line.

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
    words: Vec<String>,
}

fn options(args: &[String], env: Option<&str>) -> Result<Options, Failure> {
    let mut o = Options {
        data: env.unwrap_or("target/site").into(),
        json: false,
        recursive: false,
        context: 0,
        words: Vec::new(),
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => o.json = true,
            "-r" | "--recursive" => o.recursive = true,
            "--data" => match args.next() {
                Some(dir) => o.data = dir.clone(),
                None => return usage("--data needs a directory"),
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

fn file_row(out: &mut dyn Write, o: &Options, r: &Release, e: &Entry) -> io::Result<()> {
    if o.json {
        writeln!(
            out,
            "{{\"v\":{SCHEMA},\"commit\":{},\"path\":{},\"type\":\"file\",\"kind\":{},\"size\":{},\"lines\":{},\"pack_offset\":{},\"pack_length\":{}}}",
            json(r.commit()),
            json(e.path),
            json(e.kind),
            e.size,
            e.lines,
            e.offset,
            e.packed
        )
    } else {
        writeln!(out, "{}\t{}\t{}\t{}", e.kind, e.lines, e.size, e.path)
    }
}

fn revs(out: &mut dyn Write, o: &Options, store: &dyn Store) -> Outcome {
    let names = store.releases()?;
    if names.is_empty() {
        return Err(Error::NotFound(format!("releases in {}", o.data)).into());
    }
    for name in names {
        let r = Release::open(store, &name)?;
        let files = r.index().entries.len();
        if o.json {
            writeln!(
                out,
                "{{\"v\":{SCHEMA},\"release\":{},\"commit\":{},\"files\":{files}}}",
                json(&name),
                json(r.commit())
            )?;
        } else {
            writeln!(out, "{name}\t{}\t{files}", r.commit())?;
        }
    }
    Ok(())
}

fn ls(out: &mut dyn Write, o: &Options, store: &dyn Store, arg: &str) -> Outcome {
    let Some(p) = position(arg).filter(|p| p.lines.is_none()) else {
        return usage("ls takes <rev>[:<dir>]");
    };
    let r = Release::resolve(store, &p.rev)?;
    if o.recursive {
        for e in r.walk(&p.path)? {
            file_row(out, o, &r, &e)?;
        }
        return Ok(());
    }
    for child in r.list(&p.path)? {
        match child {
            Child::File(e) => file_row(out, o, &r, &e)?,
            Child::Dir(path) if o.json => writeln!(
                out,
                "{{\"v\":{SCHEMA},\"commit\":{},\"path\":{},\"type\":\"dir\"}}",
                json(r.commit()),
                json(path)
            )?,
            Child::Dir(path) => writeln!(out, "dir\t-\t-\t{path}")?,
        }
    }
    Ok(())
}

fn file<'r>(r: &'r Release, p: &Position) -> Result<Entry<'r>, Failure> {
    if p.path.is_empty() {
        return usage("a file path is required: <rev>:<path>");
    }
    Ok(r.stat(&p.path)?)
}

fn stat(out: &mut dyn Write, o: &Options, store: &dyn Store, arg: &str) -> Outcome {
    let Some(p) = position(arg) else {
        return usage("stat takes <position>");
    };
    let r = Release::resolve(store, &p.rev)?;
    let e = file(&r, &p)?;
    Ok(file_row(out, o, &r, &e)?)
}

fn cat(out: &mut dyn Write, o: &Options, store: &dyn Store, arg: &str) -> Outcome {
    let Some(p) = position(arg) else {
        return usage("cat takes <position>");
    };
    let r = Release::resolve(store, &p.rev)?;
    let e = file(&r, &p)?;
    let whole = p.lines.is_none();
    if whole && o.context != 0 {
        return usage("-C needs a line range: <rev>:<path>:L<first>[-L<last>]");
    }
    if whole && !o.json {
        return Ok(out.write_all(&r.bytes(&e)?)?);
    }
    let (start, end) = p.lines.unwrap_or((1, e.lines));
    if start == 0 || start > end || end > e.lines {
        return Err(Error::NotFound(format!(
            "{}:{}:L{start}-L{end} ({} lines)",
            r.name, e.path, e.lines
        ))
        .into());
    }
    let text = r.text(&e)?;
    let first = start.saturating_sub(o.context).max(1);
    let last = end.saturating_add(o.context).min(text.len());
    for n in first..=last {
        let selected = whole || (start..=end).contains(&n);
        if o.json {
            writeln!(
                out,
                "{{\"v\":{SCHEMA},\"commit\":{},\"path\":{},\"line\":{n},\"selected\":{selected},\"text\":{}}}",
                json(r.commit()),
                json(e.path),
                json(text.line(n))
            )?;
        } else {
            writeln!(
                out,
                "{n}{}{}",
                if selected { ':' } else { '-' },
                text.line(n)
            )?;
        }
    }
    Ok(())
}

fn verify(out: &mut dyn Write, o: &Options, store: &dyn Store, rev: Option<&str>) -> Outcome {
    let names = match rev {
        Some(rev) => vec![Release::resolve(store, rev)?.name],
        None => store.releases()?,
    };
    if names.is_empty() {
        return Err(Error::NotFound(format!("releases in {}", o.data)).into());
    }
    let mut bad = 0usize;
    for name in names {
        let r = Release::open(store, &name)?;
        let entries = r.index().entries;
        let (mut files, mut bytes, mut lines) = (0usize, 0usize, 0usize);
        for e in &entries {
            match r.text(e) {
                Ok(_) => {
                    files += 1;
                    bytes += e.size;
                    lines += e.lines;
                }
                Err(error) => {
                    bad += 1;
                    if o.json {
                        writeln!(
                            out,
                            "{{\"v\":{SCHEMA},\"commit\":{},\"path\":{},\"error\":{}}}",
                            json(r.commit()),
                            json(e.path),
                            json(&error.to_string())
                        )?;
                    } else {
                        writeln!(out, "FAIL\t{}\t{error}", e.path)?;
                    }
                }
            }
        }
        if o.json {
            writeln!(
                out,
                "{{\"v\":{SCHEMA},\"release\":{},\"commit\":{},\"files\":{files},\"bytes\":{bytes},\"lines\":{lines},\"failed\":{}}}",
                json(&name),
                json(r.commit()),
                entries.len() - files
            )?;
        } else {
            writeln!(
                out,
                "{name}\t{}\t{files}/{} files\t{bytes} bytes\t{lines} lines",
                r.commit(),
                entries.len()
            )?;
        }
    }
    if bad > 0 {
        return Err(Error::Data(format!("{bad} files failed verification")).into());
    }
    Ok(())
}

fn dispatch(args: &[String], env: Option<&str>, out: &mut dyn Write) -> Outcome {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        return Ok(out.write_all(USAGE.as_bytes())?);
    }
    let o = options(args, env)?;
    let store = Directory(o.data.clone().into());
    let words: Vec<&str> = o.words.iter().map(String::as_str).collect();
    match words[..] {
        ["revs"] => revs(out, &o, &store),
        ["ls", arg] => ls(out, &o, &store, arg),
        ["cat", arg] => cat(out, &o, &store, arg),
        ["stat", arg] => stat(out, &o, &store, arg),
        ["verify"] => verify(out, &o, &store, None),
        ["verify", rev] => verify(out, &o, &store, Some(rev)),
        ["log", arg] => history::log(out, &o, &store, arg),
        ["commit", ref rest @ ..] => history::commit(out, &o, &store, rest),
        ["mail", ref rest @ ..] => history::mail(out, &o, &store, rest),
        [] => usage("a command is required"),
        _ => usage(format!(
            "unknown command or wrong arguments: {}",
            words.join(" ")
        )),
    }
}

/// Runs one command and returns its exit code. `env` is `$KEX_DATA`.
pub fn run(args: &[String], env: Option<&str>, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    match dispatch(args, env, out) {
        Ok(()) => 0,
        Err(Failure::Usage(message)) => {
            let _ = writeln!(err, "kex: {message}\n\n{USAGE}");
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
