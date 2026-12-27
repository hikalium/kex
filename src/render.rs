use crate::catalog::{Document, Item, PAGE, encode};
use crate::mail::{View, section};
use crate::source::{Location, Text, Tree, tokens};
use std::fmt::Write;

pub(crate) fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
/// Text for a quoted attribute value.
pub(crate) fn attr(s: &str) -> String {
    escape(s).replace('\'', "&#39;").replace('"', "&quot;")
}
pub(crate) fn icon(id: &str) -> String {
    format!("<svg aria-hidden='true'><use href='#{id}'/></svg>")
}
pub(crate) fn file_icon(path: &str) -> String {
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
        for item in index.items(dir).unwrap_or_default() {
            child(match item {
                Item::Dir(path) => path,
                Item::File(entry) => entry.path,
            });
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
/// Whether the words of the file at `path` are names of the code: C, assembly, and the
/// kinds of file that are written with the same names. Elsewhere most words are prose.
fn names(path: &str) -> bool {
    let ext = path.rsplit_once('.').map_or("", |(_, ext)| ext);
    matches!(
        ext,
        "c" | "h" | "S" | "s" | "rs" | "dts" | "dtsi" | "lds" | "y" | "l"
    )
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
    (n, line): (usize, &str),
    part: usize,
    far: bool,
    comment: &mut bool,
    html: &mut String,
) {
    let selected = if (loc.start..=loc.end).contains(&n) {
        "selected"
    } else if far {
        // Added after the first paint: the browser lays it out when it comes near.
        "far"
    } else {
        ""
    };
    let url = Location {
        start: n,
        end: n,
        ..loc
    }
    .url();
    write!(
        html,
        "<div class='line {selected}' data-part='{part}'><a class='num' href='{url}'>{n}</a><code>"
    )
    .unwrap();
    if line.len() > 8192 || !(loc.path.ends_with(".c") || loc.path.ends_with(".h")) {
        html.push_str(&escape(line));
    } else {
        tokens(line, comment, |word, token| highlight(t, word, token, html));
    }
    html.push_str("</code></div>");
}
// A file shows up to PAGE lines around the selection. The lines nearest the selection come
// first so that they can be painted before the rest of the page is added.
const LEAD: usize = 12;
const TAIL: usize = 59;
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
fn rows(
    t: &Tree,
    loc: Location,
    doc: &Document,
    (from, to): (usize, usize),
    far: bool,
    html: &mut String,
) {
    if from > to {
        return;
    }
    let mut comment = doc.in_comment(from);
    for n in from..=to {
        row(t, loc, (n, doc.line(n)), 1, far, &mut comment, html);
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
// The links that end the lines on the page. The page loads the lines beyond one when it
// comes near the view (`more`), and the link itself opens the page around those lines.
fn previous(loc: Location, first: usize, html: &mut String) {
    if first > 1 {
        let n = first - 1;
        let url = page_link(loc, n);
        write!(
            html,
            "<a class='page' data-more='u{n}' href='{url}'>↑ Previous lines · 1–{n}</a>"
        )
        .unwrap();
    }
}
fn next(loc: Location, doc: &Document, last: usize, html: &mut String) {
    if last < doc.len() {
        let (n, len) = (last + 1, doc.len());
        let url = page_link(loc, n);
        write!(
            html,
            "<a class='page' data-more='d{n}' href='{url}'>↓ Next lines · {n}–{len}</a>"
        )
        .unwrap();
    }
}
/// The lines that replace a link of `previous` or `next`, which `edge` names: up to PAGE
/// lines that end (`u`) or start (`d`) at its line, and a link to those beyond them.
pub fn more(t: &Tree, loc: Location, doc: &Document, edge: &str) -> String {
    let mut html = String::new();
    let Some((up, n)) = edge
        .split_at_checked(1)
        .and_then(|(way, n)| Some((way == "u", n.parse::<usize>().ok()?)))
        .filter(|(_, n)| (1..=doc.len()).contains(n))
    else {
        return html;
    };
    if up {
        let first = n.saturating_sub(PAGE - 1).max(1);
        previous(loc, first, &mut html);
        rows(t, loc, doc, (first, n), true, &mut html);
    } else {
        let last = (n + PAGE - 1).min(doc.len());
        rows(t, loc, doc, (n, last), true, &mut html);
        next(loc, doc, last, &mut html);
    }
    html
}
/// The lines of the page that `code` left out: those before its span, a NUL, those after.
pub fn rest(t: &Tree, loc: Location, doc: &Document) -> String {
    let s = span(loc, doc);
    let mut html = String::new();
    if s.from > s.first {
        previous(loc, s.first, &mut html);
        rows(t, loc, doc, (s.first, s.from - 1), true, &mut html);
    }
    html.push('\0');
    if s.to < s.last {
        rows(t, loc, doc, (s.to + 1, s.last), true, &mut html);
        next(loc, doc, s.last, &mut html);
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
            previous(loc, s.first, &mut html);
        }
        rows(t, loc, doc, (s.from, s.to), false, &mut html);
        if s.to == s.last {
            next(loc, doc, s.last, &mut html);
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
                    (part.start + i, line),
                    part.start,
                    false,
                    &mut comment,
                    &mut html,
                );
            }
        }
    }
    html
}

pub fn bookmark(t: &Tree, loc: Location) -> String {
    saved(t, &loc.url(), loc.path)
}

/// A link to `hash`, which selects lines of `path`. Both must be checked.
pub fn saved(t: &Tree, hash: &str, path: &str) -> String {
    let (_, range) = hash.rsplit_once(':').unwrap();
    format!(
        "<a href='{hash}'>{}<span>{path}<small>{} · {range}</small></span></a>",
        file_icon(path),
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
        let exact = lower == q || lower.rsplit('/').next() == Some(q.as_str());
        paths.push(((!exact, usize::from(path != original), path.len()), path));
    };
    if let Some(index) = &t.catalog {
        // Nothing until the browser has fetched the path search index.
        index.matching(&q, &mut add_file);
    } else {
        for path in files(t) {
            let lower = path.to_ascii_lowercase();
            if lower.contains(&q) {
                add_file(path, &lower);
            }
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

fn context(t: &Tree, loc: Location, mail: &View) -> String {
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
    // The page fills this in once it has the line index: see `lines::section`.
    html.push_str("<details id='changes' hidden></details>");
    html.push_str(&section(t, loc, mail));
    html
}

#[cfg(test)]
pub fn workspace(t: &Tree, loc: Location, doc: Option<&Document>) -> String {
    frame(t, loc, &code(t, loc, doc), true, &View::Unindexed)
}
/// The whole page for `loc`, with the Mailing list panel showing `mail`.
pub fn workspace_with(t: &Tree, loc: Location, doc: Option<&Document>, mail: &View) -> String {
    frame(t, loc, &code(t, loc, doc), true, mail)
}
/// The source and context panels for a page that already shows this version's file tree.
pub fn panels(t: &Tree, loc: Location, doc: Option<&Document>, mail: &View) -> String {
    frame(t, loc, &code(t, loc, doc), false, mail)
}
/// The same panels without source lines, for when the page already shows them.
pub fn shell(t: &Tree, loc: Location, mail: &View) -> String {
    frame(t, loc, "", false, mail)
}
fn frame(t: &Tree, loc: Location, lines: &str, tree: bool, mail: &View) -> String {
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
    let jump = if let Some(e) = t.catalog.as_ref().and_then(|index| index.file(loc.path)) {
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
    <div class='bar'><span class='repo'>{}Linux</span><label class='version'><select id='version' aria-label='Linux version'></select>{}</label><button id='collapse' title='Collapse all folders'>{}</button></div>
    <div class='tree'>{}</div></nav>\n",
            icon("branch"),
            icon("down"),
            icon("collapseIcon"),
            directory(t, loc.path, "")
        )
    } else {
        String::new()
    };
    let range = url.rsplit_once(':').unwrap().1;
    // The commit whose tree is shown. It is named with its version, so that
    // it is not read as the commit that last changed the file: those are in
    // the Context, under Last changed by.
    let shown = format!(
        "<a title='The tree shown: {} at commit {}. The commits that changed this file are in the Context.' target='_blank' rel='noreferrer' href='https://github.com/torvalds/linux/commit/{}'>{}{} @ {}</a>",
        escape(t.version),
        t.sha,
        t.sha,
        icon("branch"),
        escape(t.version),
        t.sha.get(..10).unwrap_or(t.sha),
    );
    format!(
        r#"{nav}    <section id='source' data-hash='{url}' data-version='{}' data-path='{}' data-range='{range}' data-words='{}'>
    <div class='bar'><button id='files' title='Toggle files'>{}</button><div class='crumbs'>{crumbs}</div><button id='save' title='Bookmark selection'>{}</button><button id='copy' aria-label='Copy link' title='Copy link'>{}<span>Copy link</span></button><button id='info' title='Toggle context'>{}</button></div>
    <div class='tools'>{outline}{jump}
    {shown}<button id='wrap' aria-pressed='false' title='Wrap lines'>{}</button><a title='Full file on GitHub' target='_blank' rel='noreferrer' href='https://github.com/torvalds/linux/blob/{}/{}#{range}'>{}</a></div>
    <div id='code' tabindex='0' aria-label='Source code'><div class='lines'>{}</div></div></section>
    <aside><div class='bar'>{}Context<button id='close' title='Hide context'>{}</button></div><div class='context'>{}</div></aside>"#,
        t.version,
        loc.path,
        if names(loc.path) { "names" } else { "prose" },
        icon("leftpanel"),
        icon("bookmark"),
        icon("link"),
        icon("panel"),
        icon("wrapIcon"),
        t.sha,
        encode(loc.path),
        icon("external"),
        lines,
        icon("panel"),
        icon("x"),
        context(t, loc, mail)
    )
}
