use crate::catalog::{Document, PAGE, encode};
use crate::source::{Location, Text, Tree, tokens};
use std::fmt::Write;

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
fn icon(id: &str) -> String {
    format!("<svg aria-hidden='true'><use href='#{id}'/></svg>")
}
fn file_icon(path: &str) -> String {
    let ext = match path.rsplit('.').next() {
        Some("c") => "C",
        Some("h") => "H",
        Some("rs") => "R",
        Some("S" | "s") => "S",
        _ => return icon("codeIcon"),
    };
    format!("<b class='ext {ext}'>{ext}</b>")
}
fn files(t: &Tree) -> impl Iterator<Item = Text> + '_ {
    let mut last = "";
    t.parts.iter().map(|p| p.path).filter(move |&p| {
        let changed = last != p;
        last = p;
        changed
    })
}
pub fn directory(t: &Tree, current: Text, dir: &str) -> String {
    let mut html = String::new();
    let depth = dir.matches('/').count();
    let mut child = |path: Text| {
        let name = &path[dir.len()..];
        if let Some(folder) = name.strip_suffix('/') {
            let open = if current.starts_with(path) {
                "open"
            } else {
                ""
            };
            write!(html,"<details data-dir='{path}' {open}><summary style='--depth:{depth}'>{}{}{folder}</summary><div>",icon("right"),icon("folder")).unwrap();
            if !open.is_empty() || t.catalog.is_none() {
                html.push_str(&directory(t, current, path));
            }
            html.push_str("</div></details>");
        } else {
            write!(html,"<a href='{}' style='--depth:{depth}' aria-current='{}' title='{path}'>{}{name}</a>", t.open(path).url(),path==current,file_icon(path)).unwrap();
        }
    };
    if let Some(index) = &t.catalog {
        if let Some(children) = index.dirs.get(dir) {
            for path in children {
                child(path);
            }
        }
    } else {
        let mut last = "";
        for path in files(t) {
            if let Some(suffix) = path.strip_prefix(dir) {
                let item = suffix
                    .find('/')
                    .map_or(path, |pos| &path[..=dir.len() + pos]);
                if item != last {
                    child(item);
                    last = item;
                }
            }
        }
    }
    html
}
fn kind(name: &str) -> Text {
    match name {
        "task_struct" | "rq" => "struct",
        "task_is_running" => "macro",
        _ if name.starts_with("SM_") => "macro",
        _ => "function",
    }
}
fn badge(name: &str) -> String {
    let mark = match kind(name) {
        "struct" => "S",
        "macro" => "#",
        _ => "ƒ",
    };
    format!("<b class='badge'>{mark}</b>")
}
fn highlight(t: &Tree, word: &str, token: Text, output: &mut String) {
    let class = if token != "id" {
        token
    } else if let Some(loc) = t.definition(word) {
        write!(
            output,
            "<a class='{}' href='{}' title='{}:{}'>{word}</a>",
            kind(word),
            loc.url(),
            loc.path,
            loc.start
        )
        .unwrap();
        return;
    } else if word.starts_with('#')
        || matches!(
            word,
            "asmlinkage"
                | "static"
                | "__always_inline"
                | "__visible"
                | "__sched"
                | "inline"
                | "if"
                | "else"
                | "do"
                | "while"
                | "for"
                | "return"
                | "goto"
                | "extern"
                | "const"
                | "break"
                | "switch"
                | "case"
        )
    {
        "kw"
    } else if matches!(
        word,
        "struct" | "void" | "int" | "long" | "char" | "bool" | "unsigned" | "enum"
    ) {
        "type"
    } else if !word.contains(|c: char| c.is_ascii_lowercase()) {
        "macro"
    } else {
        ""
    };
    if class.is_empty() {
        match word {
            "<" => output.push_str("&lt;"),
            ">" => output.push_str("&gt;"),
            "&" => output.push_str("&amp;"),
            _ => output.push_str(word),
        }
    } else {
        write!(output, "<span class='{class}'>{}</span>", escape(word)).unwrap();
    }
}
fn row(
    t: &Tree,
    loc: Location,
    n: usize,
    line: &str,
    part: usize,
    comment: &mut bool,
    html: &mut String,
) {
    let selected = if (loc.start..=loc.end).contains(&n) {
        "selected"
    } else {
        ""
    };
    let url = Location {
        start: n,
        end: n,
        ..loc
    }
    .url();
    write!(html,"<div class='line {selected}' data-part='{part}'><a class='num' href='{url}' title='Shift + click to select a range'>{n}</a><code>").unwrap();
    if line.len() > 8192 || !(loc.path.ends_with(".c") || loc.path.ends_with(".h")) {
        html.push_str(&escape(line));
    } else {
        tokens(line, comment, |word, token| highlight(t, word, token, html));
    }
    html.push_str("</code></div>");
}
// A file shows up to PAGE lines around the selection. The lines nearest the selection come
// first so that they can be painted before the rest of the page is added.
const LEAD: usize = 64;
const TAIL: usize = 191;
struct Span {
    first: usize,
    last: usize,
    from: usize,
    to: usize,
}
fn span(loc: Location, doc: &Document) -> Span {
    let first = loc
        .start
        .saturating_sub(PAGE / 4)
        .max(1)
        .min(doc.len().saturating_sub(PAGE - 1).max(1));
    let last = (first + PAGE - 1).min(doc.len());
    Span {
        first,
        last,
        from: loc.start.saturating_sub(LEAD).max(first),
        to: (loc.start + TAIL).min(last),
    }
}
fn rows(t: &Tree, loc: Location, doc: &Document, from: usize, to: usize, html: &mut String) {
    if from > to {
        return;
    }
    let mut comment = doc.in_comment(from);
    for n in from..=to {
        row(t, loc, n, doc.line(n), 1, &mut comment, html);
    }
}
fn page_link(loc: Location, n: usize) -> String {
    Location {
        start: n,
        end: n,
        ..loc
    }
    .url()
}
fn previous(loc: Location, s: &Span, html: &mut String) {
    if s.first > 1 {
        let n = s.first - 1;
        let url = page_link(loc, n);
        write!(
            html,
            "<a class='page' href='{url}'>↑ Previous lines · 1–{n}</a>"
        )
        .unwrap();
    }
}
fn next(loc: Location, doc: &Document, s: &Span, html: &mut String) {
    if s.last < doc.len() {
        let (n, len) = (s.last + 1, doc.len());
        let url = page_link(loc, n);
        write!(
            html,
            "<a class='page' href='{url}'>↓ Next lines · {n}–{len}</a>"
        )
        .unwrap();
    }
}
/// The lines of the page that `code` left out: those before its span, a NUL, those after.
pub fn rest(t: &Tree, loc: Location, doc: &Document) -> String {
    let s = span(loc, doc);
    let mut html = String::new();
    if s.from > s.first {
        previous(loc, &s, &mut html);
        rows(t, loc, doc, s.first, s.from - 1, &mut html);
    }
    html.push('\0');
    if s.to < s.last {
        rows(t, loc, doc, s.to + 1, s.last, &mut html);
        next(loc, doc, &s, &mut html);
    }
    html
}
pub fn code(t: &Tree, loc: Location, doc: Option<&Document>) -> String {
    if t.catalog.is_some() && doc.is_none() {
        return "<div class='source-status' role='status'>Loading source…</div>".into();
    }
    let mut html = String::new();
    if let Some(doc) = doc {
        let s = span(loc, doc);
        if s.from == s.first {
            previous(loc, &s, &mut html);
        }
        rows(t, loc, doc, s.from, s.to, &mut html);
        if s.to == s.last {
            next(loc, doc, &s, &mut html);
        }
    } else {
        for part in t.file(loc.path) {
            if !html.is_empty() {
                html.push_str("<div class='gap'>···</div>");
            }
            let mut comment = part.in_comment;
            for (i, line) in part.lines.iter().enumerate() {
                row(
                    t,
                    loc,
                    part.start + i,
                    line,
                    part.start,
                    &mut comment,
                    &mut html,
                );
            }
        }
    }
    html
}

pub fn bookmark(t: &Tree, loc: Location) -> String {
    let lines = loc.url();
    let (_, range) = lines.rsplit_once(':').unwrap();
    format!(
        "<a href='{lines}'>{}<span>{}<small>{} · {range}</small></span></a>",
        file_icon(loc.path),
        loc.path,
        t.version
    )
}

// Whether `line` contains `q` ignoring ASCII case. `q` is already lowercase.
fn contains_lower(line: &str, q: &str) -> bool {
    let (line, q) = (line.as_bytes(), q.as_bytes());
    let Some(&head) = q.first() else {
        return true;
    };
    line.len() >= q.len()
        && (0..=line.len() - q.len()).any(|i| {
            line[i].to_ascii_lowercase() == head && line[i..i + q.len()].eq_ignore_ascii_case(q)
        })
}

pub fn search(t: &Tree, q: &str, doc: Option<&Document>) -> String {
    let original = q;
    let q = q.to_ascii_lowercase();
    let mut results = Vec::new();
    for (&name, &loc) in &t.defs {
        let lower = name.to_ascii_lowercase();
        if let Some(pos) = lower.find(&q) {
            results.push((
                (lower != q, pos, name.len()),
                format!(
                    "<a href='{}'>{}<span>{name}<small>{}:{}</small></span></a>",
                    loc.url(),
                    badge(name),
                    loc.path,
                    loc.start
                ),
            ));
        }
    }
    let mut paths = Vec::new();
    let mut add_file = |path: Text, lower: &str| {
        if lower.contains(&q) {
            let exact = lower == q || lower.rsplit('/').next() == Some(q.as_str());
            paths.push(((!exact, usize::from(path != original), path.len()), path));
        }
    };
    if let Some(index) = &t.catalog {
        for entry in index.files.values() {
            add_file(entry.path, &entry.lower);
        }
    } else {
        for path in files(t) {
            add_file(path, &path.to_ascii_lowercase());
        }
    }
    let mut count = results.len() + paths.len();
    if paths.len() > 100 {
        paths.select_nth_unstable(100);
        paths.truncate(100);
    }
    paths.sort_unstable();
    results.extend(
        paths
            .into_iter()
            .map(|(rank, path)| (rank, bookmark(t, t.open(path)))),
    );
    results.sort_by_key(|x| x.0);
    if !q.is_empty() {
        let mut hit = |path: Text, n: usize, line: &str| {
            if contains_lower(line, &q) {
                count += 1;
                if results.len() < 100 {
                    let loc = Location {
                        sha: t.sha,
                        path,
                        start: n,
                        end: n,
                    };
                    let preview: String = line.trim().chars().take(180).collect();
                    results.push((
                        (true, 0, 0),
                        format!(
                            "<a href='{}'>{}<span>{}<small>{path}:{n}</small></span></a>",
                            loc.url(),
                            icon("codeIcon"),
                            escape(&preview)
                        ),
                    ));
                }
            }
        };
        if let Some(doc) = doc {
            for n in 1..=doc.len() {
                hit(doc.path, n, doc.line(n));
            }
        }
        for p in &t.parts {
            if doc.is_some_and(|d| d.path == p.path) {
                continue;
            }
            for (i, line) in p.lines.iter().enumerate() {
                hit(p.path, p.start + i, line);
            }
        }
    }
    let scope = if doc.is_some() {
        "paths, current file &amp; samples"
    } else {
        "excerpts"
    };
    let more = if count > 100 { " · first 100" } else { "" };
    let mut html = format!("<h3>{count} matches{more} · {} {scope}</h3>", t.version);
    for (_, row) in results.into_iter().take(100) {
        html.push_str(&row);
    }
    html
}

// Subjects, authors and dates refer to commits. Message-IDs come from their Link trailers.
const MAIL: &[(&str, &str, &str, &str, &str)] = &[
    (
        "sched: Extract __schedule_loop()",
        "Thomas Gleixner",
        "Sep 8, 2023",
        "20230908162254.999499-4-bigeasy@linutronix.de",
        "de1474b46d889ee0367f6e71d9adfeb0711e4a8d",
    ),
    (
        "sched/core: Introduce SM_IDLE and an idle re-entry fast-path in __schedule()",
        "Peter Zijlstra",
        "Aug 9, 2024",
        "20240809092240.6921-1-kprateek.nayak@amd.com",
        "3dcac251b066b60dba6d44c97d76faeb00bf19c5",
    ),
    (
        "sched: Rework pick_next_task()",
        "Peter Zijlstra",
        "Aug 13, 2024",
        "20240813224016.051225657@infradead.org",
        "fd03c5b8585562d60f8b597b4332d28f48abfe7d",
    ),
    (
        "sched: Simplify try_steal_cookie()",
        "Peter Zijlstra",
        "Aug 1, 2023",
        "20230801211812.304154828@infradead.org",
        "b4e1fa1e14286f7a825b10d8ebb2e9c0f77c241b",
    ),
];
fn context(t: &Tree, loc: Location) -> String {
    let mut html = String::new();
    if let Some(name) = t.nearest(loc) {
        let refs = t.refs.get(name).map_or(&[][..], Vec::as_slice);
        let suffix = if kind(name) == "function" { "()" } else { "" };
        write!(html,"<a class='symbol' href='{}'>{}{name}{suffix}</a><details open><summary>{}References <span class='count'>{}</span>{}</summary>",t.defs[name].url(),badge(name),icon("refs"),refs.len(),icon("right")).unwrap();
        for &(r, line) in refs {
            let label = if line == "schedule();" {
                t.nearest(r)
                    .map_or_else(|| escape(line), |name| format!("{name}()"))
            } else {
                escape(line)
            };
            write!(
                html,
                "<a class='ref' href='{}'><code>{label}</code><small>{}:{}</small></a>",
                r.url(),
                r.path,
                r.start
            )
            .unwrap();
        }
        html.push_str("</details>");
    }
    let links = match (loc.path, t.version) {
        ("kernel/sched/core.c", "v6.12") => &MAIL[..3],
        ("kernel/sched/core.c", _) => &MAIL[3..],
        (
            "kernel/sched/fair.c"
            | "kernel/sched/sched.h"
            | "kernel/sched/rt.c"
            | "kernel/sched/idle.c"
            | "kernel/sched/deadline.c",
            "v6.12",
        ) => &MAIL[2..3],
        _ => &MAIL[..0],
    };
    write!(
        html,
        "<details open><summary title='Discussions linked from changes to this file'>{}Mailing list <span class='count'>{}</span>{}</summary>",
        icon("mail"),
        links.len(),
        icon("right")
    )
    .unwrap();
    for (title, author, date, id, sha) in links {
        write!(html,"<article><a target='_blank' rel='noreferrer' href='https://lore.kernel.org/all/{id}/'>{title}{}</a><a class='meta' target='_blank' rel='noreferrer' href='https://github.com/torvalds/linux/commit/{sha}' title='Commit author and date · {sha}'>Commit: {author} · {date}</a></article>",icon("external")).unwrap();
    }
    let query = encode(t.nearest(loc).unwrap_or(loc.path)).replace('/', "%2F");
    write!(html,"<a class='lore' href='https://lore.kernel.org/all/?q={query}' target='_blank' rel='noreferrer'>Search lore.kernel.org {}</a></details>",icon("external")).unwrap();
    html
}

pub fn workspace(t: &Tree, loc: Location, doc: Option<&Document>) -> String {
    frame(t, loc, &code(t, loc, doc), true)
}
/// The source and context panels for a page that already shows this version's file tree.
pub fn panels(t: &Tree, loc: Location, doc: Option<&Document>) -> String {
    frame(t, loc, &code(t, loc, doc), false)
}
/// The same panels without source lines, for when the page already shows them.
pub fn shell(t: &Tree, loc: Location) -> String {
    frame(t, loc, "", false)
}
fn frame(t: &Tree, loc: Location, lines: &str, tree: bool) -> String {
    let mut options = String::new();
    let nearest = t.nearest(loc);
    for &(name, n) in t.file(loc.path).flat_map(|p| &p.names) {
        let selected = if Some(name) == nearest {
            "selected"
        } else {
            ""
        };
        write!(
            options,
            "<option value='{}' {selected}>{name} :{n}</option>",
            t.defs[name].url()
        )
        .unwrap();
    }
    let jump = if let Some(index) = &t.catalog {
        let e = &index.files[loc.path];
        let label = match e.kind {
            "hex" => "Hex · ",
            "empty" => "Empty · ",
            "link" => "Symlink · ",
            "bytes" => "Latin-1 · ",
            _ => "",
        };
        format!(
            "<form id='jump'><span>{label}</span><input aria-label='Go to line' type='number' min='1' max='{}' value='{}' required><span>/ {}</span></form>",
            e.lines, loc.start, e.lines
        )
    } else {
        String::new()
    };
    let outline = if options.is_empty() {
        String::new()
    } else {
        format!(
            "<label>{}<select id='outline' aria-label='Jump to symbol'><option value=''>Jump to symbol</option>{options}</select>{}</label>",
            badge(nearest.unwrap_or("")),
            icon("down")
        )
    };
    let mut crumbs = String::new();
    for p in loc.path.split('/') {
        if !crumbs.is_empty() {
            crumbs.push_str(&icon("right"));
        }
        write!(crumbs, "<span>{p}</span>").unwrap();
    }
    let url = loc.url();
    let nav = if tree {
        format!(
            "<nav aria-label='Files'>
    <div class='bar'><span class='repo'>{}Linux</span><label class='version'><select id='version' aria-label='Linux version'><option>v6.12</option><option>v6.6</option></select>{}</label><button id='collapse' title='Collapse all folders'>{}</button></div>
    <div class='tree'>{}</div><div class='scene' aria-hidden='true'></div></nav>\n",
            icon("branch"),
            icon("down"),
            icon("collapseIcon"),
            directory(t, loc.path, "")
        )
    } else {
        String::new()
    };
    let range = url.rsplit_once(':').unwrap().1;
    format!(
        r#"{nav}    <section id='source' data-hash='{url}' data-version='{}' data-path='{}' data-range='{range}'>
    <div class='bar'><button id='files' title='Toggle files'>{}</button><div class='crumbs'>{crumbs}</div><button id='save' title='Bookmark selection'>{}</button><button id='copy' aria-label='Copy link' title='Copy link'>{}<span>Copy link</span></button><button id='info' title='Toggle context'>{}</button></div>
    <div class='tools'>{outline}{jump}
    <a title='View commit {}' target='_blank' rel='noreferrer' href='https://github.com/torvalds/linux/commit/{}'>{}{}</a><button id='wrap' aria-pressed='false' title='Wrap lines'>{}</button><a title='Full file on GitHub' target='_blank' rel='noreferrer' href='https://github.com/torvalds/linux/blob/{}/{}#{range}'>{}</a></div>
    <div id='code' tabindex='0' aria-label='Source code'><div class='lines'>{}</div></div></section>
    <aside><div class='bar'>{}Context<button id='close' title='Hide context'>{}</button></div><div class='context'>{}</div></aside>"#,
        t.version,
        loc.path,
        icon("leftpanel"),
        icon("bookmark"),
        icon("link"),
        icon("panel"),
        t.sha,
        t.sha,
        icon("commit"),
        t.sha.get(..10).unwrap_or(t.sha),
        icon("wrapIcon"),
        t.sha,
        encode(loc.path),
        icon("external"),
        lines,
        icon("panel"),
        icon("x"),
        context(t, loc)
    )
}
