mod catalog;
mod defs;
use catalog::{Catalog, Document, SHA};
mod lines;
mod mail;
mod render;
mod source;
use source::{Location, Tree};
use std::cell::RefCell;

struct Explorer {
    /// The two trees with sample excerpts first, then the further commits
    /// of the release list in its order.
    trees: Vec<Tree>,
    /// The history index of each tree, as far as it has been fetched.
    histories: Vec<mail::History>,
    /// The line index of each tree, as far as it has been fetched.
    line_indexes: Vec<lines::Lines>,
    lookup: Option<mail::Lookup>,
    /// The definition index, as far as it has been fetched.
    defs: defs::Index,
    document: Option<Document>,
    buffer: Vec<u8>,
    input: String,
    output: String,
    current: Option<Location>,
}
impl Explorer {
    fn new() -> Self {
        Self {
            histories: vec![Default::default(), Default::default()],
            line_indexes: vec![Default::default(), Default::default()],
            lookup: None,
            defs: Default::default(),
            document: None,
            buffer: Vec::new(),
            trees: vec![
                Tree::parse("v6.12", SHA, include_str!("../samples/v6.12.txt")),
                Tree::parse(
                    "v6.6",
                    "ffc253263a1375a65fa6c9f62a893e9767fbebfa",
                    include_str!("../samples/v6.6.txt"),
                ),
            ],
            input: String::new(),
            output: String::new(),
            current: None,
        }
    }
    /// A byte range of the history index of tree `at`, as the browser is
    /// to fetch it: unchanged for an index with a pack of its own, and
    /// `pack <pieces>` for an index in the pack of the published data.
    fn place(&self, at: usize, slice: String) -> String {
        let range = slice
            .split_once('-')
            .and_then(|(start, end)| Some((start.parse::<u64>().ok()?, end.parse::<u64>().ok()?)));
        let first = self.histories[at].first();
        match (first, &self.trees[at].catalog, range) {
            (Some(first), Some(catalog), Some((start, end))) if end >= start => {
                let at = kex_format::site::Location {
                    offset: first + start,
                    packed: end - start + 1,
                    size: 0,
                };
                format!("pack {}", catalog.pieces(at))
            }
            _ => slice,
        }
    }

    /// The tree of the commit `sha`.
    fn at(&self, sha: &str) -> Option<usize> {
        self.trees.iter().position(|t| t.sha == sha)
    }
    /// The tree that `key` names: a commit ID, or a series, which stands
    /// for its latest commit.
    fn named(&self, key: &str) -> Option<usize> {
        let series = || self.trees.iter().position(|t| t.version == key);
        self.at(key).or_else(series)
    }
    /// Takes the commits of the release list: the catalog of a sample tree
    /// goes to that tree, and every other commit gets a tree of its own.
    fn publish(&mut self, releases: &str) {
        for catalog in Catalog::all(releases) {
            let at = self.at(catalog.sha).unwrap_or_else(|| {
                self.trees.push(Tree::parse(catalog.name, catalog.sha, ""));
                self.histories.push(Default::default());
                self.line_indexes.push(Default::default());
                self.trees.len() - 1
            });
            self.trees[at].catalog = Some(catalog);
        }
    }
    /// The selection an empty hash stands for, when it is not `schedule` in
    /// the v6.12 samples: the first published commit, while v6.12 is not
    /// published.
    fn landing(&self) -> Option<String> {
        let first = self.trees.iter().find(|t| t.catalog.is_some())?;
        (first.sha != SHA).then(|| kex_format::address::format(first.sha, START, 1, 1))
    }

    fn resolve(&self, hash: &str) -> Option<Location> {
        let landing = if hash.is_empty() {
            self.landing()
        } else {
            None
        };
        let hash = landing.as_deref().unwrap_or(hash);
        if hash.is_empty() {
            return self.trees[0].definition("schedule");
        }
        let address = kex_format::address::parse(hash)?;
        let (path, start, end) = (address.path, address.start, address.end);
        let tree = &self.trees[self.at(address.commit)?];
        let loc = if let Some(index) = &tree.catalog {
            index.resolve(path, start, end)?
        } else {
            let part = tree
                .parts
                .iter()
                .find(|p| p.path == path && p.contains(start) && p.contains(end))?;
            part.at(tree.sha, start, end)
        };
        (start <= end && loc.url() == hash).then_some(loc)
    }
    /// The published tree that `hash` names and the path in it, decoded.
    fn indexed(&self, hash: &str) -> Option<(&Catalog, String)> {
        let landing = if hash.is_empty() {
            self.landing()
        } else {
            None
        };
        let hash = landing.as_deref().unwrap_or(hash);
        if hash.is_empty() {
            let path = self.trees[0].definition("schedule")?.path.into();
            return Some((self.trees[0].catalog.as_ref()?, path));
        }
        let address = kex_format::address::parse(hash)?;
        let index = self.trees[self.at(address.commit)?].catalog.as_ref()?;
        Some((index, kex_format::address::decode(address.path)))
    }
    /// The tree and path of a saved link that may be listed before the
    /// listing of its directory is loaded. Opening the link checks the file
    /// and lines.
    fn plausible(&self, hash: &str) -> Option<(&Tree, String)> {
        let address = kex_format::address::parse(hash)?;
        let (start, end) = (address.start, address.end);
        let path = kex_format::address::decode(address.path);
        let tree = &self.trees[self.at(address.commit)?];
        let index = tree.catalog.as_ref()?;
        (0 < start
            && start <= end
            && kex_format::index::valid_path(&path)
            && kex_format::address::format(tree.sha, &path, start, end) == hash
            && index.plausible(&path))
        .then_some((tree, path))
    }
    /// What the browser must fetch before `hash` can be drawn: `want` and
    /// one index object per row, `source` and the pieces of the file, or
    /// `ready`. Empty when the hash names nothing that is published.
    fn prepare(&self, hash: &str) -> String {
        if let Some((index, path)) = self.indexed(hash) {
            match index.missing(&path) {
                None => return String::new(),
                Some(wants) if !wants.is_empty() => return want(index, &wants),
                Some(_) => {}
            }
        }
        let Some(loc) = self.resolve(hash) else {
            return String::new();
        };
        if let Some(index) = &self.trees[self.at(loc.sha).unwrap()].catalog
            && !self
                .document
                .as_ref()
                .is_some_and(|doc| doc.sha == loc.sha && doc.path == loc.path)
            && let Some(entry) = index.file(loc.path)
        {
            return format!("source {}", index.pieces(entry.at));
        }
        "ready".into()
    }
    /// Where the switch to tree `to` may lead from `loc`, best first, a
    /// hash per line. The browser opens the first one that exists there.
    fn switch(&self, loc: Location, to: usize) -> String {
        let (tree, target) = (&self.trees[self.at(loc.sha).unwrap()], &self.trees[to]);
        // A symbol of the sample excerpts leads to its definition there.
        if let Some(symbol) = tree.nearest(loc).and_then(|s| target.definition(s)) {
            return symbol.url();
        }
        if target.catalog.is_none() {
            return match target.file(loc.path).next() {
                Some(_) => target.open(loc.path),
                None => target.defs["schedule"],
            }
            .url();
        }
        let at = |path, start, end| kex_format::address::format(target.sha, path, start, end);
        let mut hashes = vec![
            at(loc.path, loc.start, loc.end),
            at(loc.path, 1, 1),
            at(START, 1, 1),
        ];
        hashes.dedup();
        hashes.join("\n")
    }
    /// The options of the version menu for a page that shows `loc`: the
    /// latest commit of every series, and the shown commit when it is an
    /// older one.
    fn versions(&self, loc: Location) -> String {
        let mut html = String::new();
        for (i, t) in self.trees.iter().enumerate() {
            let latest = !self.trees[..i].iter().any(|o| o.version == t.version);
            if !latest && t.sha != loc.sha {
                continue;
            }
            html += &format!(
                "<option value='{}'{}{}>{}{}</option>",
                t.sha,
                if t.sha == loc.sha { " selected" } else { "" },
                if t.catalog.is_none() {
                    " data-sample"
                } else {
                    ""
                },
                t.version,
                if latest {
                    String::new()
                } else {
                    format!(" @ {}", &t.sha[..12])
                },
            );
        }
        html
    }
    fn run(&mut self, action: u32) -> String {
        let input = std::mem::take(&mut self.input);
        if action == 4 {
            return self.prepare(&input);
        }
        if action == 11 {
            // The release list. Only the first valid one is kept.
            let published = |app: &Self| app.trees.iter().any(|t| t.catalog.is_some());
            if !published(self)
                && let Ok(list) = String::from_utf8(std::mem::take(&mut self.buffer))
            {
                self.publish(&list);
            }
            return String::from(if published(self) { "ok" } else { "" });
        }
        if action == 12 {
            // An index object that an earlier answer asked for with `want`.
            let bytes = std::mem::take(&mut self.buffer);
            if let Some(object) = input.strip_prefix("defs ") {
                let taken = defs::parse_token(object)
                    .is_some_and(|(role, at)| self.defs.take(role, at, bytes));
                return String::from(if taken { "ok" } else { "" });
            }
            // The token starts with the commit whose index the object is of.
            let taken = input.split_once(' ').is_some_and(|(sha, token)| {
                let index = self.at(sha).and_then(|at| self.trees[at].catalog.as_mut());
                index.is_some_and(|index| index.deliver(token, bytes))
            });
            return String::from(if taken { "ok" } else { "" });
        }
        if action == 5 {
            let Some(loc) = self.resolve(&input) else {
                return String::new();
            };
            let index = self.trees[self.at(loc.sha).unwrap()].catalog.as_ref();
            if let Some(entry) = index.and_then(|i| i.file(loc.path)) {
                self.document = Document::read(loc.sha, entry, std::mem::take(&mut self.buffer));
                if self.document.is_some() {
                    return "ready".into();
                }
            }
            return String::new();
        }
        if action == 20 {
            // Install the history root in the buffer for the version in the input.
            let bytes = std::mem::take(&mut self.buffer);
            let at = self.named(&input);
            let ok = at.is_some_and(|at| self.histories[at].install(self.trees[at].sha, bytes));
            return if ok { "ready".into() } else { String::new() };
        }
        if action == 27 || action == 28 {
            // The history index in the pack of the published data, for the
            // version in the input: 27 says which pieces hold its root, or
            // nothing when the release list names no index; 28 installs
            // the root in the buffer.
            let bytes = std::mem::take(&mut self.buffer);
            let Some(at) = self.named(&input) else {
                return String::new();
            };
            let catalog = self.trees[at].catalog.as_ref();
            let Some((catalog, root)) = catalog.and_then(|c| Some((c, c.object("history")?)))
            else {
                return String::new();
            };
            if action == 27 {
                return catalog.pieces(root);
            }
            let ok = self.histories[at].install_at(self.trees[at].sha, bytes, root.offset);
            return if ok { "ready".into() } else { String::new() };
        }
        if (21..=23).contains(&action) {
            // The Mailing list panel of the selection in the input: 21 says
            // which bytes of the history pack it still needs, 22 takes
            // them, 23 renders the panel.
            let Some(loc) = self.resolve(&input) else {
                return String::new();
            };
            let at = self.at(loc.sha).unwrap();
            if action == 21 {
                return self.place(at, self.histories[at].need(loc.path));
            }
            let history = &mut self.histories[at];
            return match action {
                22 if history.feed(loc.path, std::mem::take(&mut self.buffer)) => "ready".into(),
                23 => mail::section(&self.trees[at], loc, &history.view(loc.path)),
                _ => String::new(),
            };
        }
        if action == 40 {
            // Install the line index root in the buffer for the version in the input.
            let bytes = std::mem::take(&mut self.buffer);
            let at = self.named(&input);
            let ok = at.is_some_and(|at| self.line_indexes[at].install(self.trees[at].sha, bytes));
            return if ok { "ready".into() } else { String::new() };
        }
        if (41..=43).contains(&action) {
            // The panel for the commits that last changed the selection in
            // the input: 41 says which bytes of the line pack it still
            // needs, 42 takes them, 43 renders the panel.
            let Some(loc) = self.resolve(&input) else {
                return String::new();
            };
            let at = self.at(loc.sha).unwrap();
            let index = &mut self.line_indexes[at];
            return match action {
                41 => index.need(loc.path),
                42 if index.feed(loc.path, std::mem::take(&mut self.buffer)) => "ready".into(),
                43 => lines::section(loc, index, &self.histories[at].view(loc.path)),
                _ => String::new(),
            };
        }
        if matches!(action, 0 | 9 | 10) {
            self.current = self.resolve(&input);
        }
        let Some(loc) = self.current else {
            return String::new();
        };
        let at = self.at(loc.sha).unwrap();
        let tree = &self.trees[at];
        if (24..=26).contains(&action) {
            // A commit or mail typed into the search box: 24 starts the
            // lookup, 25 takes the bytes it asked for, 26 renders the result.
            // 24 and 25 answer with a byte range of the history pack, with
            // `html` when the result is ready, or with nothing.
            let history = &self.histories[at];
            if action == 24 {
                self.lookup = history.lookup(&input);
            }
            let Some(lookup) = &mut self.lookup else {
                return String::new();
            };
            if action == 26 {
                return mail::results(tree, lookup);
            }
            if action == 25 && !history.advance(lookup, std::mem::take(&mut self.buffer)) {
                self.lookup = None;
                return String::new();
            }
            let step = mail::step_text(history.step(lookup));
            return self.place(at, step);
        }
        let doc = self
            .document
            .as_ref()
            .filter(|d| tree.catalog.is_some() && d.sha == loc.sha && d.path == loc.path);
        match action {
            0 => render::workspace_with(tree, loc, doc, &self.histories[at].view(loc.path)),
            7 if doc.is_some() => render::code(tree, loc, doc),
            8 => doc
                .map(|doc| render::rest(tree, loc, doc))
                .unwrap_or_default(),
            9 => render::shell(tree, loc, &self.histories[at].view(loc.path)),
            10 => render::panels(tree, loc, doc, &self.histories[at].view(loc.path)),
            6 => match tree
                .catalog
                .as_ref()
                .and_then(|index| Some((index, index.dir_want(&input)?)))
            {
                Some((index, wanted)) => want(index, &[wanted]),
                None => render::directory(tree, loc.path, &input),
            },
            13 => match tree.catalog.as_ref().map(|i| (i, i.paths_missing())) {
                Some((index, wants)) if !wants.is_empty() => want(index, &wants),
                _ => "ready".into(),
            },
            14 => self.versions(loc),
            1 => render::search(tree, input.trim(), doc),
            // The definitions of the name in the input: `want` and the index
            // objects to fetch, the candidates to choose from, nothing when
            // there are none, or `unavailable` without an index.
            50 => match tree.catalog.as_ref().and_then(|i| Some((i, places(i)?))) {
                Some((index, places)) => {
                    match self.defs.step(loc.sha, places, input.trim(), loc.path) {
                        defs::Step::Need(objects) => {
                            objects.iter().fold("want".into(), |want, o| {
                                format!("{want}\n{}\t{}", index.pieces(o.1), defs::token(o.0, o.1))
                            })
                        }
                        defs::Step::Ready => self.defs.found.as_ref().unwrap().choices(),
                    }
                }
                None => "unavailable".into(),
            },
            51 => self
                .defs
                .found
                .as_ref()
                .map(|found| found.section(loc))
                .unwrap_or_default(),
            // The input names the tree to switch to, by its commit or series.
            2 => self
                .named(&input)
                .map(|to| self.switch(loc, to))
                .unwrap_or_default(),
            3 => self
                .resolve(&input)
                .map(|saved| {
                    let t = self.trees.iter().find(|t| t.sha == saved.sha).unwrap();
                    render::bookmark(t, saved)
                })
                .or_else(|| {
                    let (tree, path) = self.plausible(&input)?;
                    Some(render::saved(tree, &input, &path))
                })
                .unwrap_or_default(),
            _ => String::new(),
        }
    }
}
/// The file a published commit opens with when nothing better is known.
const START: &str = "README";

/// The answer that asks the browser for index objects of the commit of
/// `index`. Each token starts with the commit, so that the delivery finds
/// its tree again.
fn want(index: &Catalog, wants: &[String]) -> String {
    wants.iter().fold("want".into(), |out, wanted| {
        let (pieces, token) = wanted.split_once('\t').unwrap();
        format!("{out}\n{pieces}\t{} {token}", index.sha)
    })
}
fn places(index: &Catalog) -> Option<defs::Places> {
    Some(defs::Places {
        base: index.object("defs")?,
        delta: index.object("defs.d"),
        gone: index.object("defs.d.gone"),
    })
}
thread_local! {static APP: RefCell<Explorer> = RefCell::new(Explorer::new());}

#[unsafe(no_mangle)]
pub extern "C" fn buffer(size: usize) -> *mut u8 {
    APP.with_borrow_mut(|app| {
        app.buffer.resize(size, 0);
        app.buffer.as_mut_ptr()
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn push(code: u32) {
    APP.with_borrow_mut(|app| {
        if app.input.len() < 16384 {
            app.input.push(char::from_u32(code).unwrap_or_default());
        }
    });
}
#[unsafe(no_mangle)]
pub extern "C" fn run(action: u32) -> *const u8 {
    APP.with_borrow_mut(|app| {
        app.output = app.run(action);
        app.output.as_ptr()
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn length() -> usize {
    APP.with_borrow(|app| app.output.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_indexed_name_and_line_agrees_with_its_excerpt() {
        let app = Explorer::new();
        for t in &app.trees {
            for p in &t.parts {
                assert!(
                    p.path
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"/_-.".contains(&b))
                );
                for &(name, n) in &p.names {
                    assert!(name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'));
                    assert!(p.lines[n - p.start].contains(name));
                }
                for i in 0..p.lines.len() {
                    let n = p.start + i;
                    let loc = p.at(t.sha, n, n);
                    assert_eq!(app.resolve(&loc.url()), Some(loc));
                    assert_eq!(t.file(p.path).filter(|part| part.contains(n)).count(), 1);
                }
            }
        }
    }

    /// Runs `action` on `text` and delivers the index objects it asks for,
    /// each from `objects` by its token, until the answer is something else.
    fn settle(app: &mut Explorer, action: u32, text: &str, objects: &[(&str, &str)]) -> String {
        loop {
            app.input = text.into();
            let answer = app.run(action);
            let Some(wants) = answer.strip_prefix("want\n") else {
                return answer;
            };
            for want in wants.lines() {
                let token = want.split_once('\t').unwrap().1;
                let object = objects.iter().find(|o| o.0 == token).unwrap().1;
                app.buffer = object.into();
                app.input = token.into();
                assert_eq!(app.run(12), "ok", "{token}");
            }
        }
    }

    #[test]
    fn every_commit_of_the_release_list_opens_and_the_menu_names_its_series() {
        let (new, old) = ("1".repeat(40), "2".repeat(40));
        let dirs = "\t100 10 20\n";
        let root = "README\t0 5 4 2 text\n";
        let mut app = Explorer::new();
        app.buffer = format!(
            "kex 2 256\nmaster\t{new}\t130 10 {0}\nmaster\t{old}\t140 10 {0}\n",
            dirs.len()
        )
        .into();
        assert_eq!(app.run(11), "ok");
        assert_eq!(app.trees.len(), 4);
        // v6.12 is not published here, so the page opens with the first commit.
        let start = format!("#/linux/{new}/README:L1");
        let objects = |sha: &str| {
            [
                (format!("{sha} dirs"), dirs),
                (format!("{sha} list "), root),
            ]
        };
        let of = objects(&new);
        let of: Vec<_> = of.iter().map(|o| (o.0.as_str(), o.1)).collect();
        assert_eq!(settle(&mut app, 4, "", &of), "source 0:0:5");
        assert_eq!(app.resolve("").unwrap().url(), start);
        app.buffer = b"a\nb\n".to_vec();
        app.input = start.clone();
        assert_eq!(app.run(5), "ready");
        app.input = String::new();
        assert!(
            app.run(0)
                .contains(&format!("data-hash='{start}' data-version='master'"))
        );
        let menu = app.run(14);
        assert!(menu.contains(&format!("<option value='{new}' selected>master</option>")));
        assert!(menu.contains(" data-sample>v6.12</option>"));
        assert!(!menu.contains(&old));
        // A tree without sample excerpts links every file at its first line.
        let tree = &app.trees[app.at(&new).unwrap()];
        assert_eq!(tree.open("kernel/sched/core.c").start, 1);
        // The older commit of the series: the same file is fetched again for
        // it, and the menu names the commit.
        app.input = old.clone();
        let ways = app.run(2);
        let older = format!("#/linux/{old}/README:L1");
        assert_eq!(ways, older);
        let of = objects(&old);
        let of: Vec<_> = of.iter().map(|o| (o.0.as_str(), o.1)).collect();
        assert_eq!(settle(&mut app, 4, &older, &of), "source 0:0:5");
        app.input = older.clone();
        assert!(app.run(0).contains("data-version='master'"));
        let label = format!(
            "<option value='{old}' selected>master @ {}</option>",
            &old[..12]
        );
        assert!(app.run(14).contains(&label));
        // A series name stands for its latest commit.
        assert_eq!(app.named("master"), app.at(&new));
        // An object for a commit that is not in the list is refused.
        app.input = format!("{} dirs", "3".repeat(40));
        app.buffer = dirs.into();
        assert_eq!(app.run(12), "");
    }

    #[test]
    fn rejects_unknown_ambiguous_or_disjoint_selections() {
        let app = Explorer::new();
        let url = app.resolve("").unwrap().url();
        assert_eq!(app.resolve(&(url.clone() + "-L6788")).unwrap().end, 6788);
        for suffix in ["-L6775", "-L6774", "-L7572", "-L99999", "-L06776", "#oops"] {
            assert_eq!(app.resolve(&format!("{url}{suffix}")), None);
        }
        for bad in [
            url.replace("adc2", "xxxx"),
            url.replace("core.c", "../core.c"),
            url.replace("6775", "0"),
            url.replace("6775", "10000"),
        ] {
            assert_eq!(app.resolve(&bad), None);
        }
    }
    #[test]
    fn lexical_references_exclude_comments_strings_and_partial_names() {
        let t = Tree::parse(
            "sample",
            "id",
            "@@ file.c 1 foo:1\nvoid foo() {}\n/* foo\nfoo */ foobar();\n\"foo\"; // foo\nfoo(); foo();\n",
        );
        assert_eq!(t.refs["foo"].len(), 1);
        assert_eq!(t.refs["foo"][0].0.start, 5);
        let app = Explorer::new();
        assert_eq!(
            app.trees[0].refs["schedule"]
                .iter()
                .map(|r| r.0.start)
                .collect::<Vec<_>>(),
            [318, 6788, 6829, 6842, 7577]
        );
    }
    #[test]
    fn mixed_case_paths_and_calls_before_any_definition() {
        let tree = Tree::parse(
            "sample",
            "id",
            "@@ arch/Makefile 1 schedule:4\n * schedule(); */\nschedule();\n\nvoid schedule() {}\n",
        );
        assert!(render::search(&tree, "ARCH/makeFILE", None).contains("arch/Makefile:L4"));
        assert_eq!(tree.refs["schedule"].len(), 1);
        assert!(
            render::workspace(&tree, tree.open("arch/Makefile"), None)
                .contains("<code>schedule();</code>")
        );
    }
    #[test]
    fn source_and_search_are_text_not_markup() {
        let tree = Tree::parse("fake", "abc", "@@ test.c 1 foo:1\nfoo(\"<script>&\");\n");
        for html in [
            render::workspace(&tree, tree.open("test.c"), None),
            render::search(&tree, "<script>", None),
        ] {
            assert!(html.contains("&lt;script&gt;&amp;"));
            assert!(!html.contains("<script>"));
        }
    }
}
