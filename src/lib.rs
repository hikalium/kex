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
    trees: [Tree; 2],
    /// The history index of each tree, as far as it has been fetched.
    histories: [mail::History; 2],
    /// The line index of each tree, as far as it has been fetched.
    line_indexes: [lines::Lines; 2],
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
            histories: Default::default(),
            line_indexes: Default::default(),
            lookup: None,
            defs: Default::default(),
            document: None,
            buffer: Vec::new(),
            trees: [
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

    fn resolve(&self, hash: &str) -> Option<Location> {
        if hash.is_empty() {
            return self.trees[0].definition("schedule");
        }
        let address = kex_format::address::parse(hash)?;
        let (path, start, end) = (address.path, address.start, address.end);
        let tree = self.trees.iter().find(|t| t.sha == address.commit)?;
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
    /// The path that `hash` names in the full v6.12 tree, decoded.
    fn indexed_path(&self, hash: &str) -> Option<String> {
        if hash.is_empty() {
            return Some(self.trees[0].definition("schedule")?.path.into());
        }
        let address = kex_format::address::parse(hash)?;
        (address.commit == SHA).then(|| kex_format::address::decode(address.path))
    }
    /// The path of a saved link that may be listed before the listing of
    /// its directory is loaded. Opening the link checks the file and lines.
    fn plausible(&self, hash: &str) -> Option<String> {
        let address = kex_format::address::parse(hash)?;
        let (start, end) = (address.start, address.end);
        let path = kex_format::address::decode(address.path);
        let index = self.trees[0].catalog.as_ref()?;
        (address.commit == SHA
            && 0 < start
            && start <= end
            && kex_format::index::valid_path(&path)
            && kex_format::address::format(SHA, &path, start, end) == hash
            && index.plausible(&path))
        .then_some(path)
    }
    /// What the browser must fetch before `hash` can be drawn: `want` and
    /// one index object per row, `source` and the pieces of the file, or
    /// `ready`. Empty when the hash names nothing in this release.
    fn prepare(&self, hash: &str) -> String {
        if let Some(index) = &self.trees[0].catalog
            && let Some(path) = self.indexed_path(hash)
        {
            match index.missing(&path) {
                None => return String::new(),
                Some(wants) if !wants.is_empty() => return format!("want\n{}", wants.join("\n")),
                Some(_) => {}
            }
        }
        let Some(loc) = self.resolve(hash) else {
            return String::new();
        };
        if loc.sha == SHA
            && let Some(index) = &self.trees[0].catalog
            && !self
                .document
                .as_ref()
                .is_some_and(|doc| doc.path == loc.path)
            && let Some(entry) = index.file(loc.path)
        {
            return format!("source {}", index.pieces(entry.at));
        }
        "ready".into()
    }
    fn run(&mut self, action: u32) -> String {
        let input = std::mem::take(&mut self.input);
        if action == 4 {
            return self.prepare(&input);
        }
        if action == 11 {
            // The release list. Only the first valid one is kept.
            if self.trees[0].catalog.is_none() {
                self.trees[0].catalog = String::from_utf8(std::mem::take(&mut self.buffer))
                    .ok()
                    .and_then(|list| Catalog::open(&list));
            }
            return String::from(if self.trees[0].catalog.is_some() {
                "ok"
            } else {
                ""
            });
        }
        if action == 12 {
            // An index object that an earlier answer asked for with `want`.
            let bytes = std::mem::take(&mut self.buffer);
            if let Some(object) = input.strip_prefix("defs ") {
                let taken = defs::parse_token(object)
                    .is_some_and(|(role, at)| self.defs.take(role, at, bytes));
                return String::from(if taken { "ok" } else { "" });
            }
            let index = self.trees[0].catalog.as_mut();
            let taken = index.is_some_and(|index| index.deliver(&input, bytes));
            return String::from(if taken { "ok" } else { "" });
        }
        if action == 5 {
            let Some(loc) = self.resolve(&input).filter(|l| l.sha == SHA) else {
                return String::new();
            };
            if let Some(entry) = self.trees[0]
                .catalog
                .as_ref()
                .and_then(|i| i.file(loc.path))
            {
                self.document = Document::read(entry, std::mem::take(&mut self.buffer));
                if self.document.is_some() {
                    return "ready".into();
                }
            }
            return String::new();
        }
        if action == 20 {
            // Install the history root in the buffer for the version in the input.
            let bytes = std::mem::take(&mut self.buffer);
            let at = self.trees.iter().position(|t| t.version == input);
            let ok = at.is_some_and(|at| self.histories[at].install(self.trees[at].sha, bytes));
            return if ok { "ready".into() } else { String::new() };
        }
        if action == 27 || action == 28 {
            // The history index in the pack of the published data, for the
            // version in the input: 27 says which pieces hold its root, or
            // nothing when the release list names no index; 28 installs
            // the root in the buffer.
            let bytes = std::mem::take(&mut self.buffer);
            let Some(at) = self.trees.iter().position(|t| t.version == input) else {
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
            let at = self.trees.iter().position(|t| t.sha == loc.sha).unwrap();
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
            let at = self.trees.iter().position(|t| t.version == input);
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
            let at = self.trees.iter().position(|t| t.sha == loc.sha).unwrap();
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
        let at = self.trees.iter().position(|t| t.sha == loc.sha).unwrap();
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
            .filter(|d| tree.catalog.is_some() && d.path == loc.path);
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
                .and_then(|index| index.dir_want(&input))
            {
                Some(want) => format!("want\n{want}"),
                None => render::directory(tree, loc.path, &input),
            },
            13 => match tree.catalog.as_ref().map(|index| index.paths_missing()) {
                Some(wants) if !wants.is_empty() => format!("want\n{}", wants.join("\n")),
                _ => "ready".into(),
            },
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
            2 => self
                .trees
                .iter()
                .find(|t| t.version == input)
                .map(|target| {
                    tree.nearest(loc)
                        .and_then(|s| target.definition(s))
                        .unwrap_or_else(|| {
                            if target.catalog.is_some() || target.file(loc.path).next().is_some() {
                                target.open(loc.path)
                            } else {
                                target.defs["schedule"]
                            }
                        })
                        .url()
                })
                .unwrap_or_default(),
            3 => self
                .resolve(&input)
                .map(|saved| {
                    let t = self.trees.iter().find(|t| t.sha == saved.sha).unwrap();
                    render::bookmark(t, saved)
                })
                .or_else(|| {
                    let path = self.plausible(&input)?;
                    Some(render::saved(&self.trees[0], &input, &path))
                })
                .unwrap_or_default(),
            _ => String::new(),
        }
    }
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
