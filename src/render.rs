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
    let ext = if path.ends_with(".c") { "C" } else { "H" };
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
fn tree_html(t: &Tree, current: Text) -> String {
    let mut html = String::new();
    let mut stack = Vec::new();
    for path in files(t) {
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
        let mut prefix = String::new();
        let mut dirs = Vec::new();
        for folder in dir.split('/').filter(|s| !s.is_empty()) {
            prefix.push_str(folder);
            prefix.push('/');
            dirs.push((prefix.clone(), folder));
        }
        let common = stack.iter().zip(&dirs).take_while(|(a, b)| a == b).count();
        html.push_str(&"</details>".repeat(stack.len() - common));
        for (depth, (prefix, folder)) in dirs.iter().enumerate().skip(common) {
            let open = if current.starts_with(prefix) {
                "open"
            } else {
                ""
            };
            write!(html,"<details data-dir='{prefix}' {open}><summary style='--depth:{depth}'>{}{}{folder}</summary>",icon("right"),icon("folder")).unwrap();
        }
        stack = dirs;
        write!(
            html,
            "<a href='{}' style='--depth:{}' aria-current='{}'>{}{name}</a>",
            t.open(path).url(),
            stack.len(),
            path == current,
            file_icon(path)
        )
        .unwrap();
    }
    html.push_str(&"</details>".repeat(stack.len()));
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
fn highlight(t: &Tree, word: Text, token: Text, output: &mut String) {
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
fn code(t: &Tree, loc: Location) -> String {
    let mut html = String::new();
    for part in t.file(loc.path) {
        if !html.is_empty() {
            html.push_str("<div class='gap'>···</div>");
        }
        let mut comment = part.in_comment;
        for (i, line) in part.lines.iter().enumerate() {
            let n = part.start + i;
            let selected = if (loc.start..=loc.end).contains(&n) {
                "selected"
            } else {
                ""
            };
            write!(html,"<div class='line {selected}' data-part='{}'><a class='num' href='{}' title='Shift + click to select a range'>{n}</a><code>",part.start,part.at(t.sha,n,n).url()).unwrap();
            tokens(line, &mut comment, |word, token| {
                highlight(t, word, token, &mut html)
            });
            html.push_str("</code></div>");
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

pub fn search(t: &Tree, q: &str) -> String {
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
    for path in files(t) {
        let lower = path.to_ascii_lowercase();
        if lower.contains(&q) {
            results.push(((lower != q, 0, path.len()), bookmark(t, t.open(path))));
        }
    }
    results.sort_by_key(|x| x.0);
    if !q.is_empty() {
        for p in &t.parts {
            for (i, line) in p.lines.iter().enumerate() {
                if line.to_ascii_lowercase().contains(&q) {
                    let n = p.start + i;
                    results.push((
                        (true, 0, 0),
                        format!(
                            "<a href='{}'>{}<span>{}<small>{}:{n}</small></span></a>",
                            p.at(t.sha, n, n).url(),
                            icon("codeIcon"),
                            escape(line.trim()),
                            p.path
                        ),
                    ));
                }
            }
        }
    }
    let mut html = format!(
        "<h3>{} matches · {} excerpts</h3>",
        results.len(),
        t.version
    );
    for (_, row) in results {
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
    let query = t.nearest(loc).unwrap_or(loc.path);
    write!(html,"<a class='lore' href='https://lore.kernel.org/all/?q={query}' target='_blank' rel='noreferrer'>Search lore.kernel.org {}</a></details>",icon("external")).unwrap();
    html
}

pub fn workspace(t: &Tree, loc: Location) -> String {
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
    let mut crumbs = String::new();
    for p in loc.path.split('/') {
        if !crumbs.is_empty() {
            crumbs.push_str(&icon("right"));
        }
        write!(crumbs, "<span>{p}</span>").unwrap();
    }
    let url = loc.url();
    let range = url.rsplit_once(':').unwrap().1;
    format!(
        r#"<nav aria-label='Files'>
    <div class='bar'><span class='repo'>{}Linux</span><label class='version'><select id='version' aria-label='Linux version'><option>v6.12</option><option>v6.6</option></select>{}</label><button id='collapse' title='Collapse all folders'>{}</button></div>
    <div class='tree'>{}</div><div class='scene' aria-hidden='true'></div></nav>
    <section id='source' data-hash='{url}' data-version='{}' data-path='{}' data-range='{range}'>
    <div class='bar'><button id='files' title='Toggle files'>{}</button><div class='crumbs'>{crumbs}</div><button id='save' title='Bookmark selection'>{}</button><button id='copy' aria-label='Copy link' title='Copy link'>{}<span>Copy link</span></button><button id='info' title='Toggle context'>{}</button></div>
    <div class='tools'><label>{}<select id='outline' aria-label='Jump to symbol'><option value=''>Jump to symbol</option>{options}</select>{}</label>
    <a title='View commit {}' target='_blank' rel='noreferrer' href='https://github.com/torvalds/linux/commit/{}'>{}{}</a><button id='wrap' aria-pressed='false' title='Wrap lines'>{}</button><a title='Full file on GitHub' target='_blank' rel='noreferrer' href='https://github.com/torvalds/linux/blob/{}/{}#{range}'>{}</a></div>
    <div id='code' tabindex='0' aria-label='Source excerpt'><div class='lines'>{}</div></div></section>
    <aside><div class='bar'>{}Context<button id='close' title='Hide context'>{}</button></div><div class='context'>{}</div></aside>"#,
        icon("branch"),
        icon("down"),
        icon("collapseIcon"),
        tree_html(t, loc.path),
        t.version,
        loc.path,
        icon("leftpanel"),
        icon("bookmark"),
        icon("link"),
        icon("panel"),
        badge(nearest.unwrap_or("")),
        icon("down"),
        t.sha,
        t.sha,
        icon("commit"),
        t.sha.get(..10).unwrap_or(t.sha),
        icon("wrapIcon"),
        t.sha,
        loc.path,
        icon("external"),
        code(t, loc),
        icon("panel"),
        icon("x"),
        context(t, loc)
    )
}
