mod catalog;
mod defs;
mod links;
use catalog::{Catalog, Document, SHA};
mod lines;
mod mail;
mod maintainers;
mod render;
mod source;
mod text;
mod threads;
mod uses;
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
    lookup: Option<Search>,
    /// The definition index, as far as it has been fetched.
    defs: defs::Index,
    /// The text index, as far as it has been fetched.
    text: text::Index,
    /// The index of uses, as far as it has been fetched.
    uses: uses::Index,
    /// The MAINTAINERS files that were fetched.
    maintainers: maintainers::Index,
    /// The mail index, as far as it has been fetched.
    threads: threads::Index,
    /// The tree whose row of the release list names the mail index, and
    /// where its root is. Mails belong to no commit: the first row that
    /// names an index serves every commit.
    mails: Option<(usize, kex_format::site::Location)>,
    document: Option<Document>,
    buffer: Vec<u8>,
    input: String,
    output: String,
    current: Option<Location>,
}
/// A commit or mail lookup from the search box, through the history index
/// of the shown commit and the indexes that continue it.
struct Search {
    query: String,
    /// The trees whose indexes are searched, in order.
    chain: Vec<usize>,
    /// The tree of `chain` that is searched now.
    stage: usize,
    lookup: mail::Lookup,
    /// The finished lookups of the earlier stages.
    newer: Vec<mail::Lookup>,
}
impl Explorer {
    fn new() -> Self {
        Self {
            histories: vec![Default::default(), Default::default()],
            line_indexes: vec![Default::default(), Default::default()],
            lookup: None,
            defs: Default::default(),
            text: Default::default(),
            uses: Default::default(),
            maintainers: Default::default(),
            threads: Default::default(),
            mails: None,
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
    /// The tree whose history index continues the one of tree `at`: the
    /// release a stable series was branched from, when it is published with
    /// an index of its own.
    fn base(&self, at: usize) -> Option<usize> {
        let base = self.at(self.histories[at].base()?)?;
        let catalog = self.trees[base].catalog.as_ref()?;
        catalog.object("history").map(|_| base)
    }
    /// Tree `at` and the trees whose history indexes continue its index,
    /// newest first.
    fn chain(&self, at: usize) -> Vec<usize> {
        let mut chain = vec![at];
        while let Some(base) = self.base(chain[chain.len() - 1])
            && chain.len() < CHAIN
            && !chain.contains(&base)
        {
            chain.push(base);
        }
        chain
    }
    /// Tree `at` and the trees whose line indexes continue its index, as
    /// far as their roots are installed, newest first.
    fn line_chain(&self, at: usize) -> Vec<usize> {
        let mut chain = vec![at];
        let base = |at: usize| {
            let base = self.at(self.line_indexes[at].base()?)?;
            self.line_indexes[base].installed().then_some(base)
        };
        while let Some(base) = base(chain[chain.len() - 1])
            && chain.len() < CHAIN
            && !chain.contains(&base)
        {
            chain.push(base);
        }
        chain
    }
    /// What the history indexes hold for `path` in tree `at`.
    fn view(&self, at: usize, path: &str) -> mail::View<'_> {
        let views = self
            .chain(at)
            .into_iter()
            .map(|i| self.histories[i].view(path));
        mail::View::join(views.collect(), self.histories[at].per_path())
    }
    /// The commits that last changed the selection `loc` of tree `at` and
    /// that the history of its file does not list, in the order of their
    /// lines, each with the tree whose line index named it. `trees` is the
    /// chain of line indexes of `at`. No more than [`NAMED`] are looked up
    /// for one selection: each can take a request of its own.
    fn unnamed(&self, at: usize, loc: Location, trees: &[usize]) -> Vec<(usize, String)> {
        let chain: Vec<&lines::Lines> = trees.iter().map(|&i| &self.line_indexes[i]).collect();
        let view = self.view(at, loc.path);
        // The history of the file names most commits without a request.
        if matches!(view, mail::View::Loading) {
            return Vec::new();
        }
        (lines::commits(&chain, loc).into_iter())
            .filter(|(_, id)| view.commit(id).is_none())
            .take(NAMED)
            .map(|(depth, id)| (trees[depth], id.to_string()))
            .collect()
    }
    /// The trees whose history indexes can hold a commit that the line
    /// index of `tree` names, in the order they are asked.
    ///
    /// A line index with a base names only commits that came after the
    /// base, which are the commits of the history index of the same tree.
    /// A complete line index names commits of any age. Those that the
    /// history of a file does not list are mostly old ones, from before
    /// the file was renamed or beyond the newest that are listed, so the
    /// oldest history index is asked first: each index that is asked in
    /// vain costs a request.
    fn holders(&self, tree: usize) -> Vec<usize> {
        if self.line_indexes[tree].base().is_some() {
            return vec![tree];
        }
        let mut chain = self.chain(tree);
        chain.reverse();
        chain
    }
    /// Moves the lookup from the search box forward: the bytes to fetch
    /// next, `html` when every index has been searched, or nothing.
    fn pump(&mut self) -> String {
        let Some(mut search) = self.lookup.take() else {
            return String::new();
        };
        let answer = loop {
            let at = search.chain[search.stage];
            if let mail::Step::Fetch(span) = self.histories[at].step(&mut search.lookup) {
                let first = self.histories[at].first();
                break self.place(at, first, mail::step_text(mail::Step::Fetch(span)));
            }
            // This index is done: go on in the one that continues it.
            let next = search.chain.get(search.stage + 1);
            let Some(lookup) = next.and_then(|&at| self.histories[at].lookup(&search.query)) else {
                // The oldest index comes first in the result.
                while let Some(newer) = search.newer.pop() {
                    search.lookup.then(newer);
                }
                break "html".into();
            };
            search
                .newer
                .push(std::mem::replace(&mut search.lookup, lookup));
            search.stage += 1;
        };
        self.lookup = Some(search);
        answer
    }
    /// A byte range of a history or line index of tree `at`, as the
    /// browser is to fetch it: unchanged for an index with a pack of its
    /// own, and `pack <pieces>` for an index in the pack of the published
    /// data, whose first shard is at `first`.
    fn place(&self, at: usize, first: Option<u64>, slice: String) -> String {
        let range = slice
            .split_once('-')
            .and_then(|(start, end)| Some((start.parse::<u64>().ok()?, end.parse::<u64>().ok()?)));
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
            if self.mails.is_none() {
                self.mails = catalog.object("mail").map(|root| (at, root));
            }
            self.trees[at].catalog = Some(catalog);
        }
    }
    /// The published trees as the version menu lists them: see [`kex_format::site::rank`].
    /// Commits of one series keep the order of the release list.
    fn published(&self) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.trees.len())
            .filter(|&at| self.trees[at].catalog.is_some())
            .collect();
        order.sort_by_key(|&at| kex_format::site::rank(self.trees[at].version));
        order
    }
    /// The selection an empty hash stands for: the first line of the README
    /// of the newest published series. Nothing while only the sample
    /// excerpts are there, which open with `schedule`.
    fn landing(&self) -> Option<String> {
        let tree = &self.trees[*self.published().first()?];
        let start = tree.catalog.as_ref()?.start();
        Some(kex_format::address::format(tree.sha, start, 1, 1))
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
        let address = kex_format::address::parse(landing.as_deref().unwrap_or(hash))?;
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
    /// Where a path that a file writes leads. The input is the hash of the
    /// shown file, a tab, `<` or `"` for the path of an include directive or
    /// a space for a path in other text, the path, and after a colon the
    /// line when the text names one. The answer is `want` and the listings
    /// to fetch, a list of links like the one of the definitions, `dir` and
    /// the path of a directory of the tree, or nothing when the commit has
    /// no such file.
    fn follow(&self, input: &str) -> String {
        let found = input.split_once('\t').and_then(|(hash, written)| {
            let loc = self.resolve(hash)?;
            let tree = &self.trees[self.at(loc.sha)?];
            let kind = written.chars().next()?;
            let (text, line) = match written[1..].rsplit_once(':') {
                Some((text, line)) => (text, line.parse().ok()?),
                None => (&written[1..], 1),
            };
            Some((tree, tree.catalog.as_ref()?, loc, kind, text, line))
        });
        let Some((tree, index, loc, kind, text, line)) = found else {
            return String::new();
        };
        match links::find(index, loc.path, kind, text) {
            links::Found::Need(wants) => want(index, &wants),
            links::Found::Dir(dir) => format!("dir {dir}/"),
            links::Found::Nothing => String::new(),
            links::Found::Files(files) => {
                let direct = if files.len() == 1 { " data-direct" } else { "" };
                let title = format!("{} files for {}", files.len(), render::escape(text));
                let mut html = format!("<div{direct}><h3>{title}</h3>");
                for entry in &files {
                    // A line that the file no longer has is left out.
                    let n = if files.len() == 1 && line <= entry.lines.max(1) {
                        line.max(1)
                    } else {
                        1
                    };
                    let to = Location {
                        sha: loc.sha,
                        path: entry.path,
                        start: n,
                        end: n,
                    };
                    html.push_str(&render::bookmark(tree, to));
                }
                html + "</div>"
            }
        }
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
        let start = target
            .catalog
            .as_ref()
            .map_or(catalog::START, Catalog::start);
        let mut hashes = vec![
            at(loc.path, loc.start, loc.end),
            at(loc.path, 1, 1),
            at(start, 1, 1),
        ];
        hashes.dedup();
        hashes.join("\n")
    }
    /// A note for a page that shows a commit of tree `at` whose indexes
    /// are not published, as older commits are kept for their source
    /// alone: what cannot be used there, and the way to the latest commit of
    /// the series. Empty when nothing is missing.
    fn lacking(&self, at: usize) -> String {
        let tree = &self.trees[at];
        let Some(index) = &tree.catalog else {
            return String::new();
        };
        let features = [
            ("defs", "definitions"),
            ("paths.0", "file name search"),
            ("history", "commit history"),
        ];
        let missing: Vec<&str> = features
            .iter()
            .filter(|(tag, _)| index.object(tag).is_none())
            .map(|f| f.1)
            .collect();
        if missing.is_empty() {
            return String::new();
        }
        let latest = self.trees.iter().find(|t| t.version == tree.version);
        let latest = latest.filter(|t| t.sha != tree.sha).map(|t| {
            format!(
                " <button data-switch='{}'>Open the latest {}</button>",
                t.sha, t.version
            )
        });
        format!(
            "<p id='limited' class='status'>This commit is published without some of its indexes. Not available here: {}.{}</p>",
            missing.join(", "),
            latest.unwrap_or_default()
        )
    }
    /// The options of the version menu for a page that shows `loc`: the
    /// latest commit of every series, the newest series first, and the
    /// shown commit when it is an older one. The sample excerpts come last.
    fn versions(&self, loc: Location) -> String {
        let mut html = String::new();
        let samples = (0..self.trees.len()).filter(|&at| self.trees[at].catalog.is_none());
        for i in self.published().into_iter().chain(samples) {
            let t = &self.trees[i];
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
            if let Some(token) = input.strip_prefix("mail ") {
                return String::from(if self.threads.deliver(token, bytes) {
                    "ok"
                } else {
                    ""
                });
            }
            if let Some(sha) = input.strip_prefix("maintainers ") {
                // The MAINTAINERS file of the commit, as the listing of
                // its root directory describes it.
                let index = self.at(sha).and_then(|at| self.trees[at].catalog.as_ref());
                let entry = index.and_then(|i| Some((i, i.file(kex_maintainers::FILE)?)));
                let text = String::from_utf8(bytes).ok();
                let taken = entry
                    .zip(text)
                    .filter(|((_, e), text)| e.kind == "text" && e.at.size == text.len() as u64);
                return String::from(match taken {
                    Some(((index, _), text)) => {
                        self.maintainers
                            .install(index.sha, text, index.directories());
                        "ok"
                    }
                    None => "",
                });
            }
            if let Some(token) = input.strip_prefix("uses ") {
                return String::from(if self.uses.deliver(token, bytes) {
                    "ok"
                } else {
                    ""
                });
            }
            if let Some(token) = input.strip_prefix("text ") {
                return String::from(if self.text.deliver(token, bytes) {
                    "ok"
                } else {
                    ""
                });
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
            let ok = bytes.len() as u64 == root.size
                && self.histories[at].install_at(self.trees[at].sha, bytes, root.offset);
            return if ok { "ready".into() } else { String::new() };
        }
        if action == 70 || action == 71 {
            // The headers of the one mail whose Message-ID is in the input,
            // from the mail index: 70 answers like 59, and 71 gives what
            // the link to the mail says, or nothing for a mail the index
            // does not have.
            if action == 71 {
                return self.threads.line(&input);
            }
            let index = self
                .mails
                .and_then(|(at, root)| Some((self.trees[at].catalog.as_ref()?, root)));
            let Some((index, root)) = index else {
                return "unavailable".into();
            };
            if !kex_history::lore::valid(&input) {
                return String::new();
            }
            return match self.threads.mail(root, &input) {
                threads::Step::Need(objects) => objects.iter().fold("want".into(), |want, o| {
                    format!("{want}\n{}\tmail {}", index.pieces(o.0), o.1)
                }),
                threads::Step::Ready => "ready".into(),
                threads::Step::Invalid => "invalid".into(),
            };
        }
        if action == 59 || action == 60 {
            // The thread of the mail whose Message-ID is in the input, from
            // the mail index, which is the same for every commit. 59
            // answers `want` and what to fetch, `ready`, or `unavailable`
            // without an index; with no input it only says whether there
            // is an index. 60 renders the thread that was looked up.
            let index = self
                .mails
                .and_then(|(at, root)| Some((self.trees[at].catalog.as_ref()?, root)));
            let Some((index, root)) = index else {
                return String::from(if action == 59 { "unavailable" } else { "" });
            };
            if action == 60 {
                return self.threads.thread();
            }
            if input.is_empty() {
                return "ready".into();
            }
            // What a person typed or pasted may be an archive link, or no
            // Message-ID at all: then there is nothing to look up.
            let Some(id) = kex_history::lore::from_input(&input) else {
                return String::new();
            };
            return match self.threads.step(root, &id) {
                threads::Step::Need(objects) => objects.iter().fold("want".into(), |want, o| {
                    format!("{want}\n{}\tmail {}", index.pieces(o.0), o.1)
                }),
                threads::Step::Ready => "ready".into(),
                threads::Step::Invalid => "invalid".into(),
            };
        }
        if action == 29 {
            // The commit whose history index continues the index of the
            // version in the input, for the browser to install as well.
            let base = self.named(&input).and_then(|at| self.base(at));
            return base.map(|at| self.trees[at].sha.into()).unwrap_or_default();
        }
        if (21..=23).contains(&action) {
            // The Mailing list panel of the selection in the input: 21 says
            // which bytes of the history pack it still needs, 22 takes
            // them, 23 renders the panel.
            let Some(loc) = self.resolve(&input) else {
                return String::new();
            };
            let at = self.at(loc.sha).unwrap();
            // The index of the commit comes first, then the indexes that
            // continue it, one shard each.
            let chain = self.chain(at);
            let missing = chain.iter().find_map(|&i| {
                let need = self.histories[i].need(loc.path);
                (!need.is_empty()).then_some((i, need))
            });
            return match (action, missing) {
                (21, Some((i, need))) => self.place(i, self.histories[i].first(), need),
                (22, Some((i, _)))
                    if self.histories[i].feed(loc.path, std::mem::take(&mut self.buffer)) =>
                {
                    "ready".into()
                }
                (23, _) => mail::section(&self.trees[at], loc, &self.view(at, loc.path)),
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
        if action == 44 || action == 45 {
            // The line index in the pack of the published data, for the
            // version in the input: 44 says which pieces hold its root, or
            // nothing when the release list names no index; 45 installs
            // the root in the buffer.
            let bytes = std::mem::take(&mut self.buffer);
            let Some(at) = self.named(&input) else {
                return String::new();
            };
            let catalog = self.trees[at].catalog.as_ref();
            let Some((catalog, root)) = catalog.and_then(|c| Some((c, c.object("lines")?))) else {
                return String::new();
            };
            if action == 44 {
                return catalog.pieces(root);
            }
            let ok = bytes.len() as u64 == root.size
                && self.line_indexes[at].install_at(self.trees[at].sha, bytes, root.offset);
            return if ok { "ready".into() } else { String::new() };
        }
        if action == 46 {
            // The commit whose line index continues the index of the
            // version in the input, for the browser to install as well.
            let base = self.named(&input).and_then(|at| {
                let base = self.at(self.line_indexes[at].base()?)?;
                (base != at).then_some(self.trees[base].sha)
            });
            return base.unwrap_or_default().into();
        }
        if (41..=43).contains(&action) || action == 47 || action == 48 {
            // The panel for the commits that last changed the selection in
            // the input: 41 names the commit whose line index still needs
            // bytes and, after a space, which bytes; 42 takes them; 43
            // renders the panel. 47 lists what is to be fetched before the
            // commits that the history of the file does not list can be
            // named: a row for each shard, with the commit whose history
            // index holds it, a commit to look up, and which bytes. 48
            // takes the bytes of one row: its input is the first two
            // fields of the row, a space and the selection.
            let (asked, hash) = match action {
                48 => {
                    let mut fields = input.splitn(3, ' ');
                    let asked = fields.next().zip(fields.next());
                    (asked, fields.next().unwrap_or_default())
                }
                _ => (None, input.as_str()),
            };
            let Some(loc) = self.resolve(hash) else {
                return String::new();
            };
            let at = self.at(loc.sha).unwrap();
            // The index of the commit comes first, then the indexes that
            // continue it, one shard each.
            let trees = self.line_chain(at);
            fn chain<'a>(all: &'a [lines::Lines], trees: &[usize]) -> Vec<&'a lines::Lines> {
                trees.iter().map(|&i| &all[i]).collect()
            }
            if action == 47 || action == 48 {
                let wanted = self.unnamed(at, loc, &trees);
                let ids: Vec<String> = wanted.iter().map(|(_, id)| id.clone()).collect();
                if let Some((sha, id)) = asked {
                    let bytes = std::mem::take(&mut self.buffer);
                    let ok =
                        (self.at(sha)).is_some_and(|i| self.histories[i].name(id, &ids, bytes));
                    return if ok { "ready".into() } else { String::new() };
                }
                // One index after the other, until one holds the commit.
                let mut rows: Vec<(usize, String, String)> = Vec::new();
                for (tree, id) in &wanted {
                    for i in self.holders(*tree) {
                        if let Some(Some(_)) = self.histories[i].named(id) {
                            break;
                        }
                        if let Some(need) = self.histories[i].need_commit(id) {
                            if !rows.iter().any(|row| row.0 == i && row.2 == need) {
                                rows.push((i, id.clone(), need));
                            }
                            break;
                        }
                    }
                }
                let rows = rows.into_iter().map(|(i, id, need)| {
                    let first = self.histories[i].first();
                    format!(
                        "{} {id} {}\n",
                        self.trees[i].sha,
                        self.place(i, first, need)
                    )
                });
                return rows.collect();
            }
            let missing = lines::need(&chain(&self.line_indexes, &trees), loc)
                .map(|(i, range)| (trees[i], range));
            return match (action, missing) {
                (41, Some((i, range))) => {
                    let first = self.line_indexes[i].first();
                    format!("{} {}", self.trees[i].sha, self.place(i, first, range))
                }
                (42, Some((i, _)))
                    if self.line_indexes[i].feed(loc.path, std::mem::take(&mut self.buffer)) =>
                {
                    "ready".into()
                }
                (43, _) => lines::section(
                    loc,
                    &chain(&self.line_indexes, &trees),
                    &self.view(at, loc.path),
                    &|id| (self.histories.iter()).find_map(|h| h.named(id).flatten()),
                ),
                _ => String::new(),
            };
        }
        if action == 65 {
            return self.follow(&input);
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
            if action == 24 {
                let chain = self.chain(at);
                self.lookup = self.histories[at].lookup(&input).map(|lookup| Search {
                    query: input.clone(),
                    chain,
                    stage: 0,
                    lookup,
                    newer: Vec::new(),
                });
            }
            let Some(search) = &mut self.lookup else {
                return String::new();
            };
            // The lookup belongs to the commit that was shown when it began.
            if search.chain.first() != Some(&at) {
                self.lookup = None;
                return String::new();
            }
            if action == 26 {
                return mail::results(tree, &search.lookup);
            }
            let history = &self.histories[search.chain[search.stage]];
            if action == 25
                && !history.advance(&mut search.lookup, std::mem::take(&mut self.buffer))
            {
                self.lookup = None;
                return String::new();
            }
            return self.pump();
        }
        let doc = self
            .document
            .as_ref()
            .filter(|d| tree.catalog.is_some() && d.sha == loc.sha && d.path == loc.path);
        match action {
            0 => render::workspace_with(tree, loc, doc, &self.view(at, loc.path)),
            7 if doc.is_some() => render::code(tree, loc, doc),
            8 => doc
                .map(|doc| render::rest(tree, loc, doc))
                .unwrap_or_default(),
            16 => doc
                .map(|doc| render::more(tree, loc, doc, &input))
                .unwrap_or_default(),
            9 => render::shell(tree, loc, &self.view(at, loc.path)),
            10 => render::panels(tree, loc, doc, &self.view(at, loc.path)),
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
            // The lines of the commit that mention the name in the input:
            // `want` and the objects to fetch, `ready` when the Context
            // section (56) can be drawn, or `unavailable` without an index
            // of uses. 55 asks for another page of the same name.
            54 | 55 => match tree
                .catalog
                .as_ref()
                .and_then(|i| Some((i, uses_places(i)?)))
            {
                Some((index, places)) => {
                    if action == 55 {
                        self.uses.more();
                        return "ready".into();
                    }
                    let locate = |path: &str| match index.missing(path) {
                        None => uses::Located::Missing,
                        Some(wants) if !wants.is_empty() => uses::Located::Listing,
                        Some(_) => match index.file(path) {
                            Some(entry) => uses::Located::File(entry.at),
                            None => uses::Located::Missing,
                        },
                    };
                    match self.uses.step(loc.sha, places, input.trim(), locate) {
                        uses::Step::Need { objects, listings } => {
                            let mut rows: Vec<String> = Vec::new();
                            for path in listings {
                                for wanted in index.missing(&path).unwrap_or_default() {
                                    let (pieces, token) = wanted.split_once('\t').unwrap();
                                    let row = format!("{pieces}\t{} {token}", index.sha);
                                    if !rows.contains(&row) {
                                        rows.push(row);
                                    }
                                }
                            }
                            for (at, token) in objects {
                                rows.push(format!("{}\tuses {token}", index.pieces(at)));
                            }
                            format!("want\n{}", rows.join("\n"))
                        }
                        uses::Step::Ready => "ready".into(),
                        uses::Step::Invalid => "invalid".into(),
                    }
                }
                None => "unavailable".into(),
            },
            56 => self.uses.section(loc),
            // 64 answers `known` when a file of the commit mentions the name
            // in the input, without changing what 56 shows, and nothing when
            // none does or the commit has no index of uses.
            64 => match tree
                .catalog
                .as_ref()
                .and_then(|i| Some((i, uses_places(i)?)))
            {
                Some((index, places)) => {
                    let name = input.trim();
                    match self.uses.counts(loc.sha, places, name) {
                        uses::Counts::Need(objects) => {
                            objects.iter().fold("want".into(), |want, (at, token)| {
                                format!("{want}\n{}\tuses {token}", index.pieces(*at))
                            })
                        }
                        uses::Counts::Found(counts) if counts.contains_key(name) => "known".into(),
                        _ => String::new(),
                    }
                }
                None => String::new(),
            },
            // Who maintains the shown file. 57 asks for the MAINTAINERS
            // file of the commit: `want` and what to fetch, `ready`, or
            // `unavailable` when the commit has none. 58 renders the section.
            57 => match &tree.catalog {
                Some(_) if self.maintainers.has(loc.sha) => "ready".into(),
                Some(index) => match index.missing(kex_maintainers::FILE) {
                    Some(wants) if !wants.is_empty() => want(index, &wants),
                    _ => match index.file(kex_maintainers::FILE) {
                        Some(entry) if entry.kind == "text" => format!(
                            "want\n{}\tmaintainers {}",
                            index.pieces(entry.at),
                            index.sha
                        ),
                        _ => "unavailable".into(),
                    },
                },
                None => "unavailable".into(),
            },
            58 if tree.catalog.is_some() => self.maintainers.section(loc),
            15 => self.lacking(at),
            1 => render::search(tree, input.trim(), doc),
            // The definitions of the name in the input: `want` and the index
            // objects to fetch, the candidates to choose from, nothing when
            // there are none, or `unavailable` without an index.
            // 61 asks for what every lookup reads, ahead of the first one, and
            // answers `ready` once it is there.
            // 62 lists other names that start with the input, the most used
            // first, each with the definition a reader here would be taken to.
            // 63 answers `known` when the index defines the name, without
            // changing what 51 shows, and nothing when it does not.
            50 | 61 | 62 | 63 => match tree.catalog.as_ref().and_then(|i| Some((i, places(i)?))) {
                Some((index, places)) => {
                    let step = match action {
                        50 => self.defs.step(loc.sha, places, input.trim(), loc.path),
                        63 => match self.defs.known(places, input.trim()) {
                            Ok(known) => return String::from(if known { "known" } else { "" }),
                            Err(need) => defs::Step::Need(need),
                        },
                        61 => match self.defs.prepare(places) {
                            need if need.is_empty() => defs::Step::Ready,
                            need => defs::Step::Need(need),
                        },
                        _ => {
                            // The files that mention each name put the
                            // names in order, where the commit has an index
                            // of uses and the input is long enough.
                            let prefix = input.trim();
                            let counts = uses_places(index)
                                .map(|places| self.uses.counts(loc.sha, places, prefix));
                            let mut rows = Vec::new();
                            let counts = match counts {
                                Some(uses::Counts::Found(counts)) => Some(counts),
                                Some(uses::Counts::Need(objects)) => {
                                    for (at, token) in objects {
                                        rows.push(format!("{}\tuses {token}", index.pieces(at)));
                                    }
                                    // What the definitions need is asked for with it.
                                    Some(Default::default())
                                }
                                Some(uses::Counts::Wide) | None => None,
                            };
                            let found =
                                self.defs
                                    .names(loc.sha, places, prefix, loc.path, counts.as_ref());
                            match found {
                                Ok(html) if rows.is_empty() => return html,
                                Ok(_) => {}
                                Err(need) => rows.extend(need.iter().map(|o| {
                                    format!("{}\t{}", index.pieces(o.1), defs::token(o.0, o.1))
                                })),
                            }
                            return format!("want\n{}", rows.join("\n"));
                        }
                    };
                    match step {
                        defs::Step::Need(objects) => {
                            objects.iter().fold("want".into(), |want, o| {
                                format!("{want}\n{}\t{}", index.pieces(o.1), defs::token(o.0, o.1))
                            })
                        }
                        defs::Step::Ready if action == 61 => "ready".into(),
                        defs::Step::Ready => self.defs.found.as_ref().unwrap().choices(),
                    }
                }
                // A published commit without the index, or the samples.
                None if action == 63 => String::new(),
                None if tree.catalog.is_some() => "unavailable".into(),
                None => "sample".into(),
            },
            // The lines of the commit that contain the text in the input:
            // `want` and the bytes to fetch, the lines, or `unavailable`
            // without a text index. A row that starts with `=` asks for
            // bytes that are stored as they are.
            // 53 asks for the contents of the text index ahead of a search,
            // and answers `ready` once they are there.
            52 | 53 => match tree
                .catalog
                .as_ref()
                .and_then(|i| Some((i, text_places(i)?)))
            {
                Some((index, places)) => {
                    let step = match action {
                        52 => self.text.step(loc.sha, places, &input),
                        _ => self.text.prepare(loc.sha, places),
                    };
                    match step {
                        text::Step::Need(pieces) => pieces.iter().fold("want".into(), |want, p| {
                            let (mark, at) = match p.0 {
                                text::Piece::Object(at) => ("", at),
                                text::Piece::Raw(span) => {
                                    let (offset, packed) = (span.offset, span.len);
                                    let size = 0;
                                    (
                                        "=",
                                        kex_format::site::Location {
                                            offset,
                                            packed,
                                            size,
                                        },
                                    )
                                }
                            };
                            format!("{want}\n{mark}{}\ttext {}", index.pieces(at), p.1)
                        }),
                        text::Step::Ready if action == 52 => self.text.results(tree),
                        text::Step::Ready => "ready".into(),
                        text::Step::Invalid => "invalid".into(),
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
/// The most history indexes that are read as one: a stable series and the
/// releases that it continues.
const CHAIN: usize = 8;

/// The most commits of one selection that are looked up one by one, when
/// the history of the file does not list them.
const NAMED: usize = 12;

/// The answer that asks the browser for index objects of the commit of
/// `index`. Each token starts with the commit, so that the delivery finds
/// its tree again.
fn want(index: &Catalog, wants: &[String]) -> String {
    wants.iter().fold("want".into(), |out, wanted| {
        let (pieces, token) = wanted.split_once('\t').unwrap();
        format!("{out}\n{pieces}\t{} {token}", index.sha)
    })
}
fn uses_places(index: &Catalog) -> Option<uses::Places> {
    Some(uses::Places {
        base: (index.object("uses")?, index.object("uses.paths")?),
        files: index.object("uses.d.files"),
        delta: index
            .object("uses.d")
            .and_then(|table| Some((table, index.object("uses.d.paths")?))),
    })
}
fn text_places(index: &Catalog) -> Option<text::Places> {
    Some(text::Places {
        base: index.object("text")?,
        files: index.object("text.d.files"),
        delta: index.object("text.d"),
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
    fn the_newest_series_comes_first_and_opens_without_a_selection() {
        // The release list of a site that publishes stable series, the
        // branch and the releases, in the order they were added.
        let names = [
            "6.6", "6.12", "master", "v7.4", "v6.12", "v6.6", "v7.5-rc1", "next",
        ];
        let mut sorted = names;
        sorted.sort_by_key(|name| kex_format::site::rank(name));
        assert_eq!(
            sorted,
            [
                "master", "next", "v7.5-rc1", "v7.4", "6.12", "v6.12", "6.6", "v6.6"
            ]
        );
        let sha = |n: usize| n.to_string().repeat(40);
        // The root has no file named README: the one that stands for it opens.
        let root = "COPYING\t0 5 4 2 text\nREADME.rst\t5 5 4 2 text\n";
        let dirs = format!("\t100 10 {}\n", root.len());
        let mut list = String::from("kex 2 256\n");
        for (n, name) in ["6.6", "master", "v7.4"].iter().enumerate() {
            list += &format!("{name}\t{}\t130 10 {}\n", sha(n + 1), dirs.len());
        }
        // v6.12 is published too, and holds sample excerpts.
        list += &format!("v6.12\t{SHA}\t130 10 {}\n", dirs.len());
        let mut app = Explorer::new();
        app.buffer = list.into();
        assert_eq!(app.run(11), "ok");
        let master = sha(2);
        let objects = [
            (format!("{master} dirs"), dirs.as_str()),
            (format!("{master} list "), root),
        ];
        let of: Vec<_> = objects.iter().map(|o| (o.0.as_str(), o.1)).collect();
        assert_eq!(settle(&mut app, 4, "", &of), "source 0:5:5");
        let start = format!("#/linux/{master}/README.rst:L1");
        assert_eq!(app.resolve("").unwrap().url(), start);
        app.input = String::new();
        app.run(0);
        let menu = app.run(14);
        let at = |label: &str| menu.find(&format!(">{label}</option>")).unwrap();
        assert!(at("master") < at("v7.4") && at("v7.4") < at("v6.12"));
        assert!(at("v6.12") < at("6.6") && at("6.6") < at("v6.6"));
        assert!(menu.contains(" data-sample>v6.6</option>"));
        // A file of a published commit opens at its first line, also where
        // the samples hold an excerpt of it.
        assert_eq!(app.trees[0].open("kernel/sched/core.c").start, 1);
        assert_eq!(app.trees[1].open("kernel/sched/core.c").start, 6764);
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
        // Without a selection the page opens the README of the latest commit.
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
        // Neither commit has indexes: the page says so, and the older
        // one leads to the latest of its series.
        let note = app.run(15);
        assert!(
            note.contains("Not available here: definitions, file name search, commit history.")
        );
        assert!(note.contains(&format!(
            "<button data-switch='{new}'>Open the latest master</button>"
        )));
        app.input = start.clone();
        app.run(0);
        let note = app.run(15);
        assert!(note.contains("Not available here") && !note.contains("data-switch"));
        app.input = older.clone();
        app.run(0);
        // A series name stands for its latest commit.
        assert_eq!(app.named("master"), app.at(&new));
        // An object for a commit that is not in the list is refused.
        app.input = format!("{} dirs", "3".repeat(40));
        app.buffer = dirs.into();
        assert_eq!(app.run(12), "");
    }

    #[test]
    fn the_lines_of_a_stable_commit_are_read_from_the_pack_and_continue_in_its_base() {
        use kex_lines::index::{Blamed, By, build};
        let (release, stable) = ("a".repeat(40), "b".repeat(40));
        let id = |n: usize| format!("{n:040x}");
        let by = |n: usize| By::Commit(id(n));
        let root = "README\t0 5 16 8 text\nb.c\t5 5 4 2 text\n";
        let dirs = &format!("\t100 10 {}\n", root.len());
        // An index as it lies in the pack: the shard texts, then the root.
        let index_of = |commit: &str, base: Option<&str>, files: Vec<Blamed>| {
            let built = build(files, 1 << 20).unwrap();
            let texts: Vec<&str> = built.shards.iter().map(|s| s.1.as_str()).collect();
            let lens: Vec<usize> = texts.iter().map(|t| t.len()).collect();
            let root = built.root(commit, base, &lens).unwrap().write().unwrap();
            (root, texts.concat())
        };
        let file = |path: &str, runs: Vec<(usize, By<String>)>| Blamed {
            path: path.into(),
            runs,
        };
        // The release has two files. The stable commit changed README: it
        // added two lines on top and one before the last line, and dropped
        // the old line 2.
        let old = vec![
            file("README", vec![(3, by(1)), (3, by(2))]),
            file("b.c", vec![(2, by(1))]),
        ];
        let new = vec![file(
            "README",
            vec![
                (2, by(9)),
                (1, By::Older(Some(1))),
                (3, By::Older(Some(3))),
                (1, by(9)),
                (1, By::Older(Some(6))),
            ],
        )];
        let (old_root, old_pack) = index_of(&release, None, old);
        let (new_root, new_pack) = index_of(&stable, Some(&release), new);
        let mut pack = vec![0; 1000];
        let mut put = |shards: &str, root: &str| {
            pack.extend(shards.bytes());
            pack.extend(root.bytes());
            format!("{} {} {}", pack.len() - root.len(), root.len(), root.len())
        };
        let (old_at, new_at) = (put(&old_pack, &old_root), put(&new_pack, &new_root));
        let fetch = |pieces: &str| -> Vec<u8> {
            let numbers: Vec<usize> = pieces.split(':').map(|n| n.parse().unwrap()).collect();
            assert_eq!(numbers[0], 0, "{pieces}");
            pack[numbers[1]..numbers[1] + numbers[2]].to_vec()
        };
        let mut app = Explorer::new();
        app.buffer = format!(
            "kex 2 1048576\nlinux-9.9.y\t{stable}\t130 10 {0}\tlines:{new_at}\nv9.9\t{release}\t130 10 {0}\tlines:{old_at}\n",
            dirs.len()
        )
        .into();
        assert_eq!(app.run(11), "ok");
        let run = |app: &mut Explorer, action: u32, text: &str, bytes: Vec<u8>| {
            app.input = text.into();
            app.buffer = bytes;
            app.run(action)
        };
        let open = |app: &mut Explorer, hash: &str| {
            let sha = &hash[8..48];
            let objects = [
                (format!("{sha} dirs"), dirs.as_str()),
                (format!("{sha} list "), root),
            ];
            let objects: Vec<_> = objects.iter().map(|o| (o.0.as_str(), o.1)).collect();
            let answer = settle(app, 4, hash, &objects);
            assert!(answer.starts_with("source 0:"), "{answer}");
        };
        // Reads the shards the panel of `hash` asks for, and says which
        // commits they were asked of.
        let fill = |app: &mut Explorer, hash: &str| {
            let mut asked = Vec::new();
            loop {
                let need = run(app, 41, hash, Vec::new());
                let Some((commit, pieces)) = need.split_once(" pack ") else {
                    assert_eq!(need, "");
                    break asked;
                };
                assert!(run(app, 43, hash, Vec::new()).contains("Loading commits"));
                assert_eq!(run(app, 42, hash, fetch(pieces)), "ready");
                asked.push(commit.to_string());
            }
        };
        let hash = format!("#/linux/{stable}/README:L1-L8");
        open(&mut app, &hash);
        // Without a root there is no panel and nothing to fetch.
        assert_eq!(run(&mut app, 41, &hash, Vec::new()), "");
        assert!(run(&mut app, 43, &hash, Vec::new()).contains("hidden"));
        // The root of the stable commit alone: the lines its base already
        // had are named without a commit.
        let pieces = run(&mut app, 44, &stable, Vec::new());
        assert_eq!(run(&mut app, 45, &stable, fetch(&pieces)), "ready");
        assert_eq!(run(&mut app, 46, &stable, Vec::new()), release);
        assert_eq!(fill(&mut app, &hash), std::slice::from_ref(&stable));
        let panel = run(&mut app, 43, &hash, Vec::new());
        assert!(panel.contains("<span class='count'>1</span>"));
        assert!(panel.contains("Older than this index"));
        // A file the stable index leaves out has no panel without the base.
        let unchanged = format!("#/linux/{stable}/b.c:L1-L2");
        assert_eq!(run(&mut app, 41, &unchanged, Vec::new()), "");
        assert!(run(&mut app, 43, &unchanged, Vec::new()).contains("hidden"));
        // With the root of the base, its shard is read as well, and every
        // line has its commit.
        let pieces = run(&mut app, 44, &release, Vec::new());
        assert_eq!(run(&mut app, 45, &release, fetch(&pieces)), "ready");
        assert_eq!(run(&mut app, 46, &release, Vec::new()), "");
        assert_eq!(fill(&mut app, &hash), std::slice::from_ref(&release));
        let panel = run(&mut app, 43, &hash, Vec::new());
        assert!(panel.contains("<span class='count'>3</span>"), "{panel}");
        assert!(!panel.contains("Older than this index"));
        let lines_of = |panel: &str, n: usize| {
            let article = panel
                .split("<article>")
                .find(|a| a.contains(&id(n)))
                .unwrap();
            let lines = article.split("<span class='meta'>Lines ").nth(1).unwrap();
            let lines = lines.split("</span>").next().unwrap();
            let labels = lines.split("</a>").filter_map(|a| a.rsplit_once('>'));
            labels.map(|l| l.1).collect::<Vec<_>>().join(",")
        };
        assert_eq!(lines_of(&panel, 9), "1–2,7");
        assert_eq!(lines_of(&panel, 1), "3–4");
        assert_eq!(lines_of(&panel, 2), "5–6,8");
        // The unchanged file is the base's file.
        assert_eq!(fill(&mut app, &unchanged), Vec::<String>::new());
        let panel = run(&mut app, 43, &unchanged, Vec::new());
        assert_eq!(lines_of(&panel, 1), "1–2");
        // The release itself reads its own index alone.
        let hash = format!("#/linux/{release}/README:L4-L5");
        open(&mut app, &hash);
        assert_eq!(fill(&mut app, &hash), Vec::<String>::new());
        let panel = run(&mut app, 43, &hash, Vec::new());
        assert!(panel.contains("<span class='count'>1</span>"));
        assert_eq!(lines_of(&panel, 2), "4–5");
        // A root of the wrong length is refused.
        assert_eq!(run(&mut app, 45, &release, b"kex-lines 1\n".to_vec()), "");
    }

    #[test]
    fn commits_that_the_history_of_the_file_does_not_list_are_looked_up_by_their_ids() {
        use kex_lines::index::{Blamed, By, build};
        use mail::tests::{commit, id, index_of};
        let (release, stable) = ("a".repeat(40), "b".repeat(40));
        let dirs = "\t100 10 20\n";
        let root = "README\t0 5 8 4 text\n";
        // Commit 1 is in the release and changed README under its name.
        // Commit 2 is in the release too, and commit 4 in the stable
        // series, but neither is in the log of README: they changed the
        // file under another name. Commit 3 is in no index, as a merge.
        let at = |n: u8, time: i64, paths: &[&str]| {
            let mut c = commit(n, &[], paths);
            c.time = time;
            c
        };
        let old = vec![at(2, 200, &[]), at(1, 100, &["README"])];
        let new = vec![at(4, 400, &[])];
        let (old_root, old_pack) = index_of(&release, None, old);
        let (new_root, new_pack) = index_of(&stable, Some(&release), new);
        // The line index of the stable commit is a complete one.
        let by = |n: u8| By::Commit(id(n));
        let runs = vec![(1, by(1)), (1, by(2)), (1, by(3)), (1, by(4))];
        let built = build(
            vec![Blamed {
                path: "README".into(),
                runs,
            }],
            1 << 20,
        )
        .unwrap();
        let line_shards: Vec<&str> = built.shards.iter().map(|s| s.1.as_str()).collect();
        let lens: Vec<usize> = line_shards.iter().map(|t| t.len()).collect();
        let line_root = built.root(&stable, None, &lens).unwrap().write().unwrap();
        let mut pack = vec![0; 1000];
        let mut put = |shards: &str, root: &[u8]| {
            pack.extend(shards.bytes());
            pack.extend(root);
            format!("{} {} {}", pack.len() - root.len(), root.len(), root.len())
        };
        let old_at = put(&old_pack, &old_root);
        let new_at = put(&new_pack, &new_root);
        let lines_at = put(&line_shards.concat(), line_root.as_bytes());
        let fetch = |pieces: &str| -> Vec<u8> {
            let numbers: Vec<usize> = pieces.split(':').map(|n| n.parse().unwrap()).collect();
            assert_eq!(numbers[0], 0, "{pieces}");
            pack[numbers[1]..numbers[1] + numbers[2]].to_vec()
        };
        let mut app = Explorer::new();
        app.buffer = format!(
            "kex 2 1048576\nlinux-9.9.y\t{stable}\t130 10 {0}\thistory:{new_at}\tlines:{lines_at}\nv9.9\t{release}\t130 10 {0}\thistory:{old_at}\n",
            dirs.len()
        )
        .into();
        assert_eq!(app.run(11), "ok");
        let hash = format!("#/linux/{stable}/README:L1-L4");
        let objects = [
            (format!("{stable} dirs"), dirs),
            (format!("{stable} list "), root),
        ];
        let objects: Vec<_> = objects.iter().map(|o| (o.0.as_str(), o.1)).collect();
        assert!(settle(&mut app, 4, &hash, &objects).starts_with("source 0:"));
        let run = |app: &mut Explorer, action: u32, text: &str, bytes: Vec<u8>| {
            app.input = text.into();
            app.buffer = bytes;
            app.run(action)
        };
        for commit in [&stable, &release] {
            let pieces = run(&mut app, 27, commit, Vec::new());
            assert_eq!(run(&mut app, 28, commit, fetch(&pieces)), "ready");
        }
        let pieces = run(&mut app, 44, &stable, Vec::new());
        assert_eq!(run(&mut app, 45, &stable, fetch(&pieces)), "ready");
        let need = run(&mut app, 41, &hash, Vec::new());
        let pieces = need.split_once(" pack ").unwrap().1;
        assert_eq!(run(&mut app, 42, &hash, fetch(pieces)), "ready");
        // Nothing is looked up before the history of the file is there: it
        // names most commits without a request.
        assert_eq!(run(&mut app, 47, &hash, Vec::new()), "");
        while let Some(pieces) = (run(&mut app, 21, &hash, Vec::new())).strip_prefix("pack ") {
            assert_eq!(run(&mut app, 22, &hash, fetch(pieces)), "ready");
        }
        // The history of the file names commit 1 alone. The others follow
        // it by their IDs, in the order of their lines.
        let place = |panel: &str, what: &str| panel.find(what).unwrap_or_else(|| panic!("{what}"));
        let panel = run(&mut app, 43, &hash, Vec::new());
        assert!(panel.contains("<span class='count'>4</span>"));
        assert!(!panel.contains("subject 2 ") && !panel.contains("subject 4 "));
        let ids = [2, 3, 4].map(|n| place(&panel, &format!("View commit {}", id(n))));
        assert!(place(&panel, "subject 1 ") < ids[0] && ids.is_sorted());
        // The oldest index is asked first: one shard holds all three IDs.
        let mut asked = Vec::new();
        loop {
            let rows = run(&mut app, 47, &hash, Vec::new());
            if rows.is_empty() {
                break;
            }
            assert_eq!(rows.lines().count(), 1, "{rows}");
            let fields: Vec<&str> = rows.trim_end().splitn(4, ' ').collect();
            assert_eq!(fields[2], "pack");
            let input = format!("{} {} {hash}", fields[0], fields[1]);
            assert_eq!(run(&mut app, 48, &input, b"bad".to_vec()), "");
            assert_eq!(run(&mut app, 48, &input, fetch(fields[3])), "ready");
            asked.push(fields[0].to_string());
        }
        assert_eq!(asked, [release.clone(), stable.clone()]);
        // Now the commits are in the order of their dates, the newest
        // first, and the one that no index holds comes last.
        let panel = run(&mut app, 43, &hash, Vec::new());
        let order = [
            place(&panel, "subject 4 "),
            place(&panel, "subject 2 "),
            place(&panel, "subject 1 "),
            place(&panel, &format!("View commit {}", id(3))),
        ];
        assert!(order.is_sorted(), "{panel}");
        assert!(!panel.contains(&format!("View commit {}", id(2))));
    }

    #[test]
    fn the_history_of_a_stable_commit_continues_in_the_release_it_was_branched_from() {
        use mail::tests::{commit, id, index_of};
        let (release, stable) = ("a".repeat(40), "b".repeat(40));
        let dirs = "\t100 10 20\n";
        let root = "README\t0 5 4 2 text\n";
        // Commits 1 to 3 are in the release, 4 and 5 only in the stable
        // series. Mail m@x is linked from one commit on each side.
        let old = (1..4)
            .rev()
            .map(|n| commit(n, &["m@x"][..(n == 2) as usize], &["README"]));
        let new = (4..6)
            .rev()
            .map(|n| commit(n, &["m@x"][..(n == 5) as usize], &["README"]));
        let (old_root, old_pack) = index_of(&release, None, old.collect());
        let (new_root, new_pack) = index_of(&stable, Some(&release), new.collect());
        // The pack: the shards of each index and then its root.
        let mut pack = vec![0; 1000];
        let mut put = |shards: &str, root: &[u8]| {
            pack.extend(shards.bytes());
            pack.extend(root);
            format!("{} {} {}", pack.len() - root.len(), root.len(), root.len())
        };
        let (old_at, new_at) = (put(&old_pack, &old_root), put(&new_pack, &new_root));
        let fetch = |pieces: &str| -> Vec<u8> {
            let numbers: Vec<usize> = pieces.split(':').map(|n| n.parse().unwrap()).collect();
            assert_eq!(numbers[0], 0, "{pieces}");
            pack[numbers[1]..numbers[1] + numbers[2]].to_vec()
        };
        let mut app = Explorer::new();
        app.buffer = format!(
            "kex 2 1048576\nlinux-9.9.y\t{stable}\t130 10 {0}\thistory:{new_at}\nv9.9\t{release}\t130 10 {0}\thistory:{old_at}\n",
            dirs.len()
        )
        .into();
        assert_eq!(app.run(11), "ok");
        let hash = format!("#/linux/{stable}/README:L1");
        let objects = [
            (format!("{stable} dirs"), dirs),
            (format!("{stable} list "), root),
        ];
        let objects: Vec<_> = objects.iter().map(|o| (o.0.as_str(), o.1)).collect();
        assert_eq!(settle(&mut app, 4, &hash, &objects), "source 0:0:5");
        let run = |app: &mut Explorer, action: u32, text: &str, bytes: Vec<u8>| {
            app.input = text.into();
            app.buffer = bytes;
            app.run(action)
        };
        // The browser installs the root of the commit and then the root
        // that continues it.
        for (commit, base) in [(&stable, release.as_str()), (&release, "")] {
            let pieces = run(&mut app, 27, commit, Vec::new());
            assert_eq!(run(&mut app, 28, commit, fetch(&pieces)), "ready");
            assert_eq!(run(&mut app, 29, commit, Vec::new()), base);
        }
        // The panel reads one shard of each index, the stable one first.
        let mut fetched = 0;
        loop {
            let need = run(&mut app, 21, &hash, Vec::new());
            let Some(pieces) = need.strip_prefix("pack ") else {
                assert_eq!(need, "");
                break;
            };
            if fetched == 1 {
                let partial = run(&mut app, 23, &hash, Vec::new());
                assert!(partial.contains("subject 5") && !partial.contains("subject 3"));
            }
            assert_eq!(run(&mut app, 22, &hash, fetch(pieces)), "ready");
            fetched += 1;
        }
        assert_eq!(fetched, 2);
        let panel = run(&mut app, 23, &hash, Vec::new());
        assert!(panel.contains("<span class='count'>5</span>"));
        let order: Vec<usize> = (1..6)
            .rev()
            .map(|n| panel.find(&format!("subject {n} ")).unwrap())
            .collect();
        assert!(order.is_sorted());
        // A lookup searches both indexes; the older index comes first.
        app.input = hash.clone();
        app.run(0);
        let lookup = |app: &mut Explorer, query: &str| {
            let mut step = run(app, 24, query, Vec::new());
            while let Some(pieces) = step.strip_prefix("pack ") {
                step = run(app, 25, "", fetch(pieces));
            }
            assert_eq!(step, "html");
            run(app, 26, "", Vec::new())
        };
        let by_mail = lookup(&mut app, "m@x");
        assert!(by_mail.starts_with("<h3>2 commits for mail m@x"));
        assert!(by_mail.find("subject 2 ").unwrap() < by_mail.find("subject 5 ").unwrap());
        let in_base = lookup(&mut app, &id(1));
        assert!(in_base.starts_with("<h3>1 commits") && in_base.contains("subject 1 "));
        let in_stable = lookup(&mut app, &id(4)[..12]);
        assert!(in_stable.starts_with("<h3>1 commits") && in_stable.contains("subject 4 "));
        // The release itself shows only its own commits.
        let hash = format!("#/linux/{release}/README:L1");
        let objects = [
            (format!("{release} dirs"), dirs),
            (format!("{release} list "), root),
        ];
        let objects: Vec<_> = objects.iter().map(|o| (o.0.as_str(), o.1)).collect();
        assert_eq!(settle(&mut app, 4, &hash, &objects), "source 0:0:5");
        assert_eq!(run(&mut app, 21, &hash, Vec::new()), "");
        assert!(run(&mut app, 23, &hash, Vec::new()).contains("<span class='count'>3</span>"));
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
    fn a_written_path_leads_to_the_file_or_directory_it_names() {
        // The listing of every directory of a small tree: files with two lines each.
        let tree = [
            ("", "Kconfig arch/ include/ kernel/ tools/"),
            ("arch", "arm64/ x86/"),
            ("arch/arm64", "include/"),
            ("arch/arm64/include", "asm/"),
            ("arch/arm64/include/asm", "page.h"),
            ("arch/x86", "include/ kernel/"),
            ("arch/x86/include", "asm/ uapi/"),
            ("arch/x86/include/asm", "page.h"),
            ("arch/x86/include/uapi", "asm/"),
            ("arch/x86/include/uapi/asm", "byteorder.h"),
            ("arch/x86/kernel", "setup.c"),
            ("include", "asm-generic/ linux/ uapi/"),
            ("include/asm-generic", "bug.h page.h"),
            ("include/linux", "sched.h"),
            ("include/uapi", "linux/"),
            ("include/uapi/linux", "sched.h types.h"),
            ("kernel", "fork.c sched/"),
            ("kernel/sched", "core.c sched.h"),
            ("tools", "include/ perf/"),
            ("tools/include", "linux/"),
            ("tools/include/linux", "types.h"),
            ("tools/perf", "perf.c"),
        ];
        let listings: Vec<(String, String)> = tree
            .iter()
            .map(|(dir, names)| {
                let rows = names.split(' ').map(|name| match name.strip_suffix('/') {
                    Some(_) => format!("{name}\n"),
                    None => format!("{name}\t0 5 4 2 text\n"),
                });
                (format!("{SHA} list {dir}"), rows.collect())
            })
            .collect();
        let dirs: String = (tree.iter().zip(&listings))
            .map(|((dir, _), (_, listing))| format!("{dir}\t100 10 {}\n", listing.len()))
            .collect();
        let mut app = Explorer::new();
        app.buffer = format!("kex 2 256\nv6.12\t{SHA}\t130 10 {}\n", dirs.len()).into();
        assert_eq!(app.run(11), "ok");
        let table = (format!("{SHA} dirs"), dirs);
        let objects: Vec<(&str, &str)> = std::iter::once(&table)
            .chain(&listings)
            .map(|(token, object)| (token.as_str(), object.as_str()))
            .collect();
        // What the path `written` in the file `from` leads to: the paths and
        // lines of the links, `dir` and a directory, or nothing.
        let mut follow = |from: &str, written: &str| {
            let hash = format!("#/linux/{SHA}/{from}:L1");
            assert!(settle(&mut app, 4, &hash, &objects).starts_with("source "));
            let html = settle(&mut app, 65, &format!("{hash}\t{written}"), &objects);
            if html.is_empty() || html.starts_with("dir ") {
                return html;
            }
            assert_eq!(
                html.matches("<a ").count() == 1,
                html.contains(" data-direct>")
            );
            let links = html.split("href='").skip(1).map(|link| {
                let hash = link.split('\'').next().unwrap();
                hash.strip_prefix(&format!("#/linux/{SHA}/")).unwrap()
            });
            links.collect::<Vec<_>>().join(" ")
        };
        // An include between quotes is looked up beside the file first.
        let core = "kernel/sched/core.c";
        assert_eq!(follow(core, "\"sched.h"), "kernel/sched/sched.h:L1");
        assert_eq!(follow(core, "\"../fork.c"), "kernel/fork.c:L1");
        assert_eq!(follow(core, "\"linux/sched.h"), "include/linux/sched.h:L1");
        // The kernel's own header comes before the one for user space.
        assert_eq!(follow(core, "<linux/sched.h"), "include/linux/sched.h:L1");
        assert_eq!(
            follow(core, "<linux/types.h"),
            "include/uapi/linux/types.h:L1"
        );
        assert_eq!(follow(core, "<sched.h"), "");
        assert_eq!(follow(core, "<linux/missing.h"), "");
        assert_eq!(follow(core, "<../../../kernel/fork.c"), "");
        // tools/ keeps its own copies of the headers.
        let perf = "tools/perf/perf.c";
        assert_eq!(
            follow(perf, "<linux/types.h"),
            "tools/include/linux/types.h:L1"
        );
        assert_eq!(follow(perf, "<linux/sched.h"), "include/linux/sched.h:L1");
        // The architecture of the file decides what <asm/…> names, down to
        // the generic header. Elsewhere it is any of them.
        let setup = "arch/x86/kernel/setup.c";
        assert_eq!(
            follow(setup, "<asm/page.h"),
            "arch/x86/include/asm/page.h:L1"
        );
        assert_eq!(
            follow(setup, "<asm/byteorder.h"),
            "arch/x86/include/uapi/asm/byteorder.h:L1"
        );
        assert_eq!(follow(setup, "<asm/bug.h"), "include/asm-generic/bug.h:L1");
        assert_eq!(
            follow(core, "<asm/page.h"),
            "arch/arm64/include/asm/page.h:L1 arch/x86/include/asm/page.h:L1 \
             include/asm-generic/page.h:L1"
        );
        assert_eq!(follow(core, "<asm/bug.h"), "include/asm-generic/bug.h:L1");
        assert_eq!(follow(core, "<asm/missing.h"), "");
        // Other text names a path from the root or from its own directory,
        // with a line when the file has it.
        assert_eq!(follow(core, " kernel/fork.c"), "kernel/fork.c:L1");
        assert_eq!(follow(core, " kernel/fork.c:2"), "kernel/fork.c:L2");
        assert_eq!(follow(core, " kernel/fork.c:3"), "kernel/fork.c:L1");
        assert_eq!(follow(core, " sched.h"), "kernel/sched/sched.h:L1");
        assert_eq!(follow(core, " ./sched.h"), "kernel/sched/sched.h:L1");
        assert_eq!(follow(core, " linux/sched.h"), "");
        assert_eq!(follow(core, " <b>/x"), "");
        assert_eq!(follow("Kconfig", " kernel/sched/"), "dir kernel/sched/");
        assert_eq!(follow(core, " arch/x86"), "dir arch/x86/");
        assert_eq!(follow(core, "<linux"), "");
        // The samples and an unknown file have nothing to follow.
        app.input = "#/linux/nothing\t kernel/fork.c".into();
        assert_eq!(app.run(65), "");
        app.input = " kernel/fork.c".into();
        assert_eq!(app.run(65), "");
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
        let html = render::workspace(&tree, tree.open("arch/Makefile"), None);
        assert!(html.contains("<code>schedule();</code>"));
        // Only a file of code is marked as one whose every word may be a name.
        assert!(html.contains("data-words='prose'"));
        let tree = Tree::parse("sample", "id", "@@ a.c 1 f:1\nvoid f() {}\n");
        assert!(render::workspace(&tree, tree.open("a.c"), None).contains("data-words='names'"));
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
