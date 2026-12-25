//! A symbolic evaluator for the subset of GNU make that Kbuild files use.
//!
//! Real make evaluates a Makefile for one configuration. This evaluator
//! reads every branch at once: each word of a variable carries the condition
//! under which it is present, and `$(CONFIG_X)` expands to the three values
//! `y`, `m` and "some other value", each guarded by the matching condition.

use crate::cond::{Cond, M, V, Y};
use crate::kconfig::Kind;
use crate::tree::{Tree, normalize};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// Marks the value of a `CONFIG_` symbol that is neither `y` nor `m`:
/// `PH_OPEN`, the symbol name, `PH_CLOSE`.
pub const PH_OPEN: char = '\u{1}';
pub const PH_CLOSE: char = '\u{2}';
/// A value make would compute by running a tool (`$(shell)`, `cc-option`).
pub const UNKNOWN: char = '\u{3}';

const MAX_DEPTH: usize = 40;
const MAX_ALTERNATIVES: usize = 64;
/// How many lines one directory's Makefiles may have and references they
/// may expand, together. Real Kbuild files need a few thousand; a Makefile
/// that walks the whole tree, or one this evaluator misreads into a loop,
/// stops here instead of running on.
const MAX_STEPS: usize = 2_000_000;

/// One word of a variable and the condition under which it is present.
#[derive(Clone, Debug)]
pub struct Word {
    pub text: String,
    pub cond: Cond,
    /// The Makefile and line that wrote the word.
    pub file: Rc<str>,
    pub line: u32,
}

#[derive(Clone)]
struct At {
    file: Rc<str>,
    line: u32,
}

#[derive(Clone)]
enum Piece {
    Words(Vec<Word>),
    /// A recursively expanded (`=`) value, kept as text until it is used.
    Lazy {
        text: String,
        cond: Cond,
        at: At,
    },
}

#[derive(Clone, Default)]
struct Var {
    pieces: Vec<Piece>,
    lazy: bool,
}

struct Branch {
    cond: Cond,
    seen: Cond,
}

/// Evaluates Makefiles of one directory.
pub struct Eval<'a> {
    tree: &'a Tree,
    types: &'a HashMap<String, Kind>,
    globals: &'a HashMap<String, Vec<Word>>,
    dir: String,
    vars: HashMap<String, Var>,
    stack: Vec<Branch>,
    /// What is known to hold where the text being expanded is used. It
    /// rules out alternatives early: inside `ifdef CONFIG_X`, a variable
    /// set under the same condition has one value, not "value or nothing".
    assume: Cond,
    depth: usize,
    steps: usize,
    /// The files being read, innermost last, as `$(MAKEFILE_LIST)`.
    reading: Vec<Rc<str>>,
    /// Names given to `export`.
    pub exports: HashSet<String>,
    /// Directories built through `$(build)=dir` in rules.
    builds: Vec<(String, Cond, At)>,
    /// Pattern rules that compile an object from a differently named
    /// source, such as `%-64.o: %.S`.
    pub patterns: Vec<Pattern>,
}

/// `target: source` with one `%` in each, relative to the directory.
#[derive(Clone, Debug)]
pub struct Pattern {
    pub target: String,
    pub source: String,
    pub cond: Cond,
}

impl<'a> Eval<'a> {
    /// `dir` is what `$(src)` and `$(obj)` expand to. `globals` are the
    /// variables inherited from the top-level and architecture Makefiles.
    pub fn new(
        tree: &'a Tree,
        types: &'a HashMap<String, Kind>,
        globals: &'a HashMap<String, Vec<Word>>,
        dir: &str,
    ) -> Eval<'a> {
        Eval {
            tree,
            types,
            globals,
            dir: dir.to_string(),
            vars: HashMap::new(),
            stack: Vec::new(),
            assume: Cond::True,
            depth: 0,
            steps: 0,
            reading: Vec::new(),
            exports: HashSet::new(),
            builds: Vec::new(),
            patterns: Vec::new(),
        }
    }

    /// Reads a Makefile. Returns false if the tree has no such file.
    pub fn run_file(&mut self, path: &str) -> bool {
        let Some(text) = self.tree.read(path) else {
            return false;
        };
        if self.depth > 8 {
            return true;
        }
        self.depth += 1;
        let base = self.stack.len();
        let file: Rc<str> = Rc::from(path);
        self.reading.push(file.clone());
        let lines: Vec<&str> = text.lines().collect();
        let mut i = 0;
        // A line that starts with a tab is a recipe only after a rule.
        let mut in_rule = false;
        while i < lines.len() && self.steps <= MAX_STEPS {
            self.steps += 1;
            let start = i;
            let recipe = in_rule && lines[i].starts_with('\t');
            let mut logical = String::new();
            loop {
                let line = lines[i];
                i += 1;
                let continued = line.bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 1;
                if !continued {
                    logical.push_str(line);
                    break;
                }
                logical.push_str(&line[..line.len() - 1]);
                logical.push(' ');
                if i == lines.len() {
                    break;
                }
            }
            let at = At {
                file: file.clone(),
                line: start as u32 + 1,
            };
            let mut rest = strip_comment(&logical);
            while let Some(found) = rest.find("$(build)=") {
                rest = &rest[found + 9..];
                let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
                self.builds
                    .push((rest[..end].to_string(), self.cur(), at.clone()));
            }
            if recipe {
                continue;
            }
            let line = strip_comment(&logical);
            let line = line.trim();
            if line == "define" || line.starts_with("define ") {
                while i < lines.len() && lines[i].trim() != "endef" {
                    i += 1;
                }
                i += 1;
                continue;
            }
            if !line.is_empty() {
                in_rule = is_rule(line);
            }
            self.statement(line, &at);
        }
        self.stack.truncate(base);
        self.reading.pop();
        self.depth -= 1;
        true
    }

    /// Expands one piece of Makefile text outside any file.
    pub fn expand_text(&mut self, text: &str, file: &str, line: u32) -> Vec<Word> {
        self.assume = Cond::True;
        let at = At {
            file: Rc::from(file),
            line,
        };
        self.expand(text, &at)
    }

    /// Whether the Makefiles needed more work than the evaluator allows, in
    /// which case the result may be incomplete.
    pub fn gave_up(&self) -> bool {
        self.steps > MAX_STEPS
    }

    /// The words of a variable after the whole file was read.
    pub fn words(&mut self, name: &str) -> Vec<Word> {
        self.assume = Cond::True;
        self.lookup(name)
    }

    /// The directories named by `$(build)=dir` in rules.
    pub fn build_dirs(&mut self) -> Vec<Word> {
        let builds = std::mem::take(&mut self.builds);
        self.assume = Cond::True;
        let mut out = Vec::new();
        for (text, cond, at) in &builds {
            self.assume = cond.clone();
            out.extend(guard(self.expand(text, at), cond));
        }
        out
    }

    fn cur(&self) -> Cond {
        self.stack
            .iter()
            .fold(Cond::True, |acc, b| acc.and(b.cond.clone()))
    }

    fn statement(&mut self, line: &str, at: &At) {
        self.assume = self.cur();
        let (word, rest) = first_word(line);
        match word {
            "ifeq" | "ifneq" | "ifdef" | "ifndef" => {
                let cond = self.condition(word, rest, at);
                self.stack.push(Branch {
                    cond,
                    seen: Cond::False,
                });
            }
            "else" => {
                let (word, rest) = first_word(rest);
                // The test of `else ifeq` is read where no earlier branch holds.
                if let Some(branch) = self.stack.last_mut() {
                    branch.seen = branch.seen.clone().or(branch.cond.clone());
                    branch.cond = branch.seen.clone().negated();
                }
                if !word.is_empty() {
                    self.assume = self.cur();
                    let next = self.condition(word, rest, at);
                    if let Some(branch) = self.stack.last_mut() {
                        branch.cond = branch.cond.clone().and(next);
                    }
                }
            }
            "endif" => {
                self.stack.pop();
            }
            "include" | "-include" | "sinclude" => {
                for word in self.expand(rest, at) {
                    let path = normalize(&word.text);
                    if !path.starts_with("scripts/") {
                        // What the file sets holds where its name does.
                        let (cond, seen) = (word.cond, Cond::False);
                        self.stack.push(Branch { cond, seen });
                        self.run_file(&path);
                        self.stack.pop();
                    }
                }
            }
            "export" | "override" | "private" | "unexport" => {
                // Several may stand before one assignment.
                let mut export = word == "export";
                let mut rest = rest;
                loop {
                    let (next, after) = first_word(rest);
                    if !matches!(next, "export" | "override" | "private" | "unexport") {
                        break;
                    }
                    export |= next == "export";
                    rest = after;
                }
                if let Some((lhs, _, _)) = find_assignment(rest) {
                    if export {
                        self.exports.insert(lhs.trim().to_string());
                    }
                    self.statement(rest, at);
                } else if export {
                    for name in self.expand(rest, at) {
                        self.exports.insert(name.text);
                    }
                }
            }
            _ if is_rule(line) => self.rule(line, at),
            _ => {
                if let Some((lhs, op, rhs)) = find_assignment(line) {
                    let cur = self.cur();
                    if cur == Cond::False {
                        return;
                    }
                    for name in self.expand(lhs, at) {
                        if name.text.contains([PH_OPEN, UNKNOWN]) {
                            continue;
                        }
                        let cond = cur.clone().and(name.cond);
                        if cond != Cond::False {
                            self.assign(&name.text, op, rhs.trim_start(), cond, at);
                        }
                    }
                }
            }
        }
    }

    /// Records `%.x.o: %.c` and `objects: %.x.o: %.c`.
    fn rule(&mut self, line: &str, at: &At) {
        let Some(colon) = top_level(line, b':') else {
            return;
        };
        let rest = &line[colon + 1..];
        let (target, sources) = match top_level(rest, b':') {
            Some(second) => (&rest[..second], &rest[second + 1..]),
            None => (&line[..colon], rest),
        };
        if !target.contains('%') || !sources.contains('%') {
            return;
        }
        let cur = self.cur();
        let local = |text: &str, dir: &str| -> String {
            let text = normalize(text);
            match text.strip_prefix(dir).and_then(|t| t.strip_prefix('/')) {
                Some(rest) => rest.to_string(),
                None => text,
            }
        };
        let sources = self.expand(sources, at);
        let Some(source) = sources.iter().find(|w| w.text.contains('%')) else {
            return;
        };
        for target in self.expand(target, at) {
            if target.text.ends_with(".o") {
                self.patterns.push(Pattern {
                    target: local(&target.text, &self.dir),
                    source: local(&source.text, &self.dir),
                    cond: cur.clone().and(target.cond).and(source.cond.clone()),
                });
            }
        }
    }

    fn condition(&mut self, word: &str, rest: &str, at: &At) -> Cond {
        let cond = match word {
            "ifdef" | "ifndef" => {
                let names = self.expand(rest, at);
                names.into_iter().fold(Cond::False, |acc, name| {
                    let set = nonempty(&self.lookup(&name.text));
                    acc.or(name.cond.and(set))
                })
            }
            _ => {
                let Some((a, b)) = split_condition(rest) else {
                    return Cond::Opaque(format!("{word} {rest}"));
                };
                let a = self.expand(a, at);
                let b = self.expand(b, at);
                equal(&a, &b).unwrap_or_else(|| Cond::Opaque(format!("ifeq {rest}")))
            }
        };
        if word == "ifneq" || word == "ifndef" {
            cond.negated()
        } else {
            cond
        }
    }

    fn assign(&mut self, name: &str, op: Op, rhs: &str, cond: Cond, at: &At) {
        // An inherited variable is changed like one of this directory.
        if !self.vars.contains_key(name)
            && let Some(words) = self.globals.get(name)
        {
            let pieces = vec![Piece::Words(words.clone())];
            let inherited = Var {
                pieces,
                lazy: false,
            };
            self.vars.insert(name.to_string(), inherited);
        }
        let current = self.vars.get(name);
        let existed = current.is_some();
        // `x := a $(x)` reads the old value, so expand before replacing it.
        let eager = match op {
            Op::Immediate => true,
            Op::Append => current.is_some_and(|var| !var.lazy),
            _ => false,
        };
        let words = if eager {
            guard(self.expand(rhs, at), &cond)
        } else {
            Vec::new()
        };
        let mut var = self.vars.remove(name).unwrap_or_default();
        let lazy = match op {
            Op::Immediate => false,
            Op::Recursive => true,
            Op::Append => var.lazy || !existed,
            Op::Default => {
                if existed {
                    self.vars.insert(name.to_string(), var);
                    return;
                }
                true
            }
        };
        if op != Op::Append {
            // A conditional assignment leaves the old value in place where
            // the condition does not hold.
            let keep = cond.clone().negated();
            var.pieces.retain_mut(|piece| match piece {
                Piece::Words(words) => {
                    for word in words.iter_mut() {
                        word.cond = word.cond.clone().and(keep.clone());
                    }
                    words.retain(|word| word.cond != Cond::False);
                    !words.is_empty()
                }
                Piece::Lazy { cond, .. } => {
                    *cond = cond.clone().and(keep.clone());
                    *cond != Cond::False
                }
            });
            var.lazy = lazy;
        } else if !existed {
            var.lazy = true;
        }
        if lazy {
            var.pieces.push(Piece::Lazy {
                text: rhs.to_string(),
                cond,
                at: at.clone(),
            });
        } else {
            var.pieces.push(Piece::Words(words));
        }
        self.vars.insert(name.to_string(), var);
    }

    fn lookup(&mut self, name: &str) -> Vec<Word> {
        if let Some(var) = self.vars.get(name) {
            if self.depth > MAX_DEPTH {
                return Vec::new();
            }
            let var = var.clone();
            self.depth += 1;
            let mut out = Vec::new();
            for piece in var.pieces {
                match piece {
                    Piece::Words(words) => out.extend(words),
                    Piece::Lazy { text, cond, at } => {
                        let outer = self.assume.clone();
                        self.assume = outer.clone().and(cond.clone());
                        if self.assume != Cond::False {
                            out.extend(guard(self.expand(&text, &at), &cond));
                        }
                        self.assume = outer;
                    }
                }
            }
            self.depth -= 1;
            return out;
        }
        let at = At {
            file: Rc::from(""),
            line: 0,
        };
        let word = |text: &str, cond: Cond| Word {
            text: text.to_string(),
            cond,
            file: at.file.clone(),
            line: 0,
        };
        if name.starts_with("CONFIG_") {
            let placeholder = format!("{PH_OPEN}{name}{PH_CLOSE}");
            let tri = |mask| Cond::Tri(name.to_string(), mask);
            return match self.types.get(name) {
                Some(Kind::Bool) => vec![word("y", tri(Y | M))],
                Some(Kind::Tristate) => vec![word("y", tri(Y)), word("m", tri(M))],
                Some(Kind::Valued) => vec![word(&placeholder, tri(V))],
                None => vec![
                    word("y", tri(Y)),
                    word("m", tri(M)),
                    word(&placeholder, tri(V)),
                ],
            };
        }
        if let Some(words) = self.globals.get(name) {
            return words.clone();
        }
        match name {
            "MAKEFILE_LIST" => self
                .reading
                .iter()
                .map(|file| word(file, Cond::True))
                .collect(),
            "src" | "obj" => vec![word(&self.dir, Cond::True)],
            "srctree" | "objtree" | "abs_srctree" | "abs_objtree" => vec![word(".", Cond::True)],
            "comma" => vec![word(",", Cond::True)],
            _ => Vec::new(),
        }
    }

    /// Expands variable and function references and splits the result into
    /// words.
    fn expand(&mut self, text: &str, at: &At) -> Vec<Word> {
        let bytes = text.as_bytes();
        let mut out: Vec<Word> = Vec::new();
        // The alternatives for the word being assembled.
        let mut cur: Vec<(String, Cond)> = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            let c = bytes[i];
            if c.is_ascii_whitespace() {
                flush(&mut cur, &mut out, at);
                i += 1;
            } else if c == b'$' {
                let Some(&next) = bytes.get(i + 1) else {
                    break;
                };
                if next == b'$' {
                    push_literal(&mut cur, "$");
                    i += 2;
                } else if next == b'(' || next == b'{' {
                    let close = matching(bytes, i + 1);
                    let inner = &text[i + 2..close.min(text.len())];
                    let values = self.reference(inner, at);
                    i = close + 1;
                    let glued = bytes.get(i).is_some_and(|b| !b.is_ascii_whitespace());
                    if cur.is_empty() && !glued {
                        out.extend(values);
                    } else {
                        concatenate(&mut cur, values, &self.assume);
                    }
                } else {
                    // `$1` and `$d` name one-letter variables. Automatic
                    // variables such as `$@` have no value here.
                    let name = text[i + 1..].chars().next().unwrap();
                    i += 1 + name.len_utf8();
                    if name.is_ascii_alphanumeric() {
                        let values = self.reference(name.encode_utf8(&mut [0; 4]), at);
                        let glued = bytes.get(i).is_some_and(|b| !b.is_ascii_whitespace());
                        if cur.is_empty() && !glued {
                            out.extend(values);
                        } else {
                            concatenate(&mut cur, values, &self.assume);
                        }
                    }
                }
            } else {
                let start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'$' {
                    i += 1;
                }
                push_literal(&mut cur, &text[start..i]);
            }
        }
        flush(&mut cur, &mut out, at);
        out
    }

    fn plain(&mut self, text: &str, at: &At) -> String {
        let words = self.expand(text, at);
        let texts: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
        texts.join(" ")
    }

    /// Evaluates the inside of `$(...)`.
    fn reference(&mut self, inner: &str, at: &At) -> Vec<Word> {
        self.steps += 1;
        if self.depth > MAX_DEPTH || self.steps > MAX_STEPS {
            return Vec::new();
        }
        self.depth += 1;
        let out = self.reference_inner(inner, at);
        self.depth -= 1;
        out
    }

    fn reference_inner(&mut self, inner: &str, at: &At) -> Vec<Word> {
        if let Some(space) = inner.find([' ', '\t'])
            && is_function(&inner[..space])
        {
            return self.function(&inner[..space], inner[space..].trim_start(), at);
        }
        // `$(var:.o=.c)`.
        if let Some(colon) = top_level(inner, b':')
            && let Some(eq) = inner[colon..].find('=')
        {
            let from = self.plain(&inner[colon + 1..colon + eq], at);
            let to = self.plain(&inner[colon + eq + 1..], at);
            let (from, to) = if from.contains('%') {
                (from, to)
            } else {
                (format!("%{from}"), format!("%{to}"))
            };
            let mut words = self.reference_inner(&inner[..colon], at);
            for word in &mut words {
                if let Some(stem) = pattern_stem(&from, &word.text) {
                    word.text = to.replacen('%', stem, 1);
                }
            }
            words.retain(|word| !word.text.is_empty());
            return words;
        }
        let mut out = Vec::new();
        for name in self.expand(inner, at) {
            if name.text.contains(UNKNOWN) {
                continue;
            }
            out.extend(guard(self.lookup(&name.text), &name.cond));
        }
        out
    }

    fn function(&mut self, name: &str, args: &str, at: &At) -> Vec<Word> {
        let limit = match name {
            "if" | "subst" | "patsubst" | "foreach" | "wordlist" => 3,
            "filter" | "filter-out" | "addprefix" | "addsuffix" | "findstring" | "word" => 2,
            "or" | "and" | "call" => usize::MAX,
            _ => 1,
        };
        let args = split_args(args, limit);
        let arg = |i: usize| args.get(i).copied().unwrap_or("");
        match name {
            "subst" => {
                let from = self.plain(arg(0), at);
                let to = self.plain(arg(1), at);
                let mut words = self.expand(arg(2), at);
                if !from.is_empty() {
                    for word in &mut words {
                        word.text = word.text.replace(&from, &to);
                    }
                }
                words.retain(|word| !word.text.is_empty());
                words
            }
            "patsubst" => {
                let from = self.plain(arg(0), at);
                let to = self.plain(arg(1), at);
                let mut words = self.expand(arg(2), at);
                for word in &mut words {
                    if let Some(stem) = pattern_stem(&from, &word.text) {
                        word.text = to.replacen('%', stem, 1);
                    }
                }
                words.retain(|word| !word.text.is_empty());
                words
            }
            "strip" | "abspath" | "realpath" => self.expand(arg(0), at),
            "wordlist" => {
                let first: usize = self.plain(arg(0), at).parse().unwrap_or(0);
                let last: usize = self.plain(arg(1), at).parse().unwrap_or(0);
                let words = self.expand(arg(2), at);
                if words.iter().all(|w| w.cond == Cond::True) && first > 0 {
                    let count = (last + 1).saturating_sub(first);
                    words.into_iter().skip(first - 1).take(count).collect()
                } else {
                    self.unknown(name, at)
                }
            }
            "filter" | "filter-out" => {
                let patterns = self.expand(arg(0), at);
                let words = self.expand(arg(1), at);
                let keep = name == "filter";
                let mut out = Vec::new();
                for mut word in words {
                    let matched = patterns
                        .iter()
                        .filter(|p| pattern_stem(&p.text, &word.text).is_some())
                        .fold(Cond::False, |acc, p| acc.or(p.cond.clone()));
                    let matched = if keep { matched } else { matched.negated() };
                    word.cond = word.cond.and(matched);
                    if word.cond != Cond::False {
                        out.push(word);
                    }
                }
                out
            }
            "sort" => {
                let mut words = merge(self.expand(arg(0), at));
                words.sort_by(|a, b| a.text.cmp(&b.text));
                words
            }
            "firstword" | "lastword" => {
                let mut words = self.expand(arg(0), at);
                if name == "lastword" {
                    words.reverse();
                }
                let mut earlier = Cond::False;
                let mut out = Vec::new();
                for mut word in words {
                    let cond = word.cond.clone();
                    word.cond = word.cond.and(earlier.clone().negated());
                    earlier = earlier.or(cond);
                    if word.cond != Cond::False {
                        out.push(word);
                    }
                }
                out
            }
            "word" => {
                let index: usize = self.plain(arg(0), at).parse().unwrap_or(0);
                let words = self.expand(arg(1), at);
                if words.iter().all(|w| w.cond == Cond::True) && index > 0 {
                    words.into_iter().nth(index - 1).into_iter().collect()
                } else {
                    self.unknown(name, at)
                }
            }
            "words" => {
                let words = self.expand(arg(0), at);
                if words.iter().all(|w| w.cond == Cond::True) {
                    vec![self.literal(&words.len().to_string(), at)]
                } else {
                    self.unknown(name, at)
                }
            }
            "addprefix" | "addsuffix" => {
                let fix = self.plain(arg(0), at);
                let mut words = self.expand(arg(1), at);
                for word in &mut words {
                    word.text = if name == "addprefix" {
                        format!("{fix}{}", word.text)
                    } else {
                        format!("{}{fix}", word.text)
                    };
                }
                words
            }
            "basename" | "notdir" | "dir" | "suffix" => {
                let mut words = self.expand(arg(0), at);
                for word in &mut words {
                    let text = &word.text;
                    let slash = text.rfind('/').map_or(0, |i| i + 1);
                    let dot = text[slash..].rfind('.').map(|i| i + slash);
                    word.text = match name {
                        "basename" => text[..dot.unwrap_or(text.len())].to_string(),
                        "notdir" => text[slash..].to_string(),
                        "dir" if slash == 0 => "./".to_string(),
                        "dir" => text[..slash].to_string(),
                        _ => dot.map_or(String::new(), |i| text[i..].to_string()),
                    };
                }
                words.retain(|word| !word.text.is_empty());
                words
            }
            "wildcard" => {
                let mut out = Vec::new();
                for pattern in self.expand(arg(0), at) {
                    if pattern.text.contains([PH_OPEN, UNKNOWN]) {
                        continue;
                    }
                    let prefix = if pattern.text.starts_with("./") {
                        "./"
                    } else {
                        ""
                    };
                    for path in self.tree.glob(&normalize(&pattern.text)) {
                        out.push(Word {
                            text: format!("{prefix}{path}"),
                            ..pattern.clone()
                        });
                    }
                }
                out
            }
            "if" => {
                // Only a branch that can be taken is expanded, as in make:
                // a function that calls itself ends this way.
                let cond = nonempty(&self.expand(arg(0), at));
                let mut out = Vec::new();
                if cond != Cond::False {
                    out = guard(self.expand(arg(1), at), &cond);
                }
                if cond != Cond::True {
                    out.extend(guard(self.expand(arg(2), at), &cond.negated()));
                }
                out
            }
            "or" => {
                let mut none = Cond::True;
                let mut out = Vec::new();
                for text in &args {
                    let words = self.expand(text, at);
                    let any = nonempty(&words);
                    out.extend(guard(words, &none));
                    none = none.and(any.negated());
                }
                out
            }
            "and" => {
                let mut all = Cond::True;
                let mut out = Vec::new();
                for (i, text) in args.iter().enumerate() {
                    let words = self.expand(text, at);
                    if i + 1 == args.len() {
                        out = guard(words, &all);
                    } else {
                        all = all.and(nonempty(&words));
                    }
                }
                out
            }
            "foreach" => {
                let var = self.plain(arg(0), at);
                // The list may name the variable as it was before.
                let items = self.expand(arg(1), at);
                let saved = self.vars.remove(&var);
                let mut out = Vec::new();
                for item in items {
                    let cond = item.cond.clone();
                    let value = Word {
                        cond: Cond::True,
                        ..item
                    };
                    self.vars.insert(
                        var.clone(),
                        Var {
                            pieces: vec![Piece::Words(vec![value])],
                            lazy: false,
                        },
                    );
                    out.extend(guard(self.expand(arg(2), at), &cond));
                }
                self.vars.remove(&var);
                if let Some(saved) = saved {
                    self.vars.insert(var, saved);
                }
                out
            }
            "call" => {
                let callee = self.plain(arg(0), at);
                if !self.vars.contains_key(&callee) {
                    // Helpers from scripts/ that run the compiler or linker.
                    let probes = ["option", "instr", "version", "try-run", "test-"];
                    return if probes.iter().any(|p| callee.contains(p)) {
                        self.unknown(&format!("call {callee}"), at)
                    } else {
                        Vec::new()
                    };
                }
                // The arguments are those of the caller: `$(1)` in one of
                // them is not the argument being bound.
                let values: Vec<Vec<Word>> =
                    (args.iter().skip(1).map(|text| self.expand(text, at))).collect();
                let mut saved = Vec::new();
                for (i, words) in values.into_iter().enumerate() {
                    let key = (i + 1).to_string();
                    saved.push((key.clone(), self.vars.remove(&key)));
                    self.vars.insert(
                        key,
                        Var {
                            pieces: vec![Piece::Words(words)],
                            lazy: false,
                        },
                    );
                }
                let out = self.lookup(&callee);
                for (key, old) in saved {
                    self.vars.remove(&key);
                    if let Some(old) = old {
                        self.vars.insert(key, old);
                    }
                }
                out
            }
            "value" => {
                let name = self.plain(arg(0), at);
                self.lookup(&name)
            }
            "findstring" => {
                let needle = self.plain(arg(0), at);
                let mut words = self.expand(arg(1), at);
                words.retain(|word| !needle.is_empty() && word.text.contains(&needle));
                for word in &mut words {
                    word.text = needle.clone();
                }
                merge(words)
            }
            "shell" => self.unknown("shell", at),
            _ => Vec::new(),
        }
    }

    fn literal(&self, text: &str, at: &At) -> Word {
        Word {
            text: text.to_string(),
            cond: Cond::True,
            file: at.file.clone(),
            line: at.line,
        }
    }

    fn unknown(&self, what: &str, at: &At) -> Vec<Word> {
        vec![Word {
            text: UNKNOWN.to_string(),
            cond: Cond::Opaque(format!("$({what}) at {}:{}", at.file, at.line)),
            file: at.file.clone(),
            line: at.line,
        }]
    }
}

/// The first word of a line, which may be a directive, and what follows it.
fn first_word(line: &str) -> (&str, &str) {
    match line.find([' ', '\t', '(']) {
        Some(i) => (&line[..i], line[i..].trim_start()),
        None => (line, ""),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Op {
    Immediate,
    Recursive,
    Append,
    Default,
}

fn is_function(name: &str) -> bool {
    matches!(
        name,
        "subst"
            | "patsubst"
            | "strip"
            | "findstring"
            | "filter"
            | "filter-out"
            | "sort"
            | "word"
            | "words"
            | "wordlist"
            | "firstword"
            | "lastword"
            | "dir"
            | "notdir"
            | "suffix"
            | "basename"
            | "addsuffix"
            | "addprefix"
            | "join"
            | "wildcard"
            | "realpath"
            | "abspath"
            | "if"
            | "or"
            | "and"
            | "foreach"
            | "file"
            | "call"
            | "value"
            | "eval"
            | "origin"
            | "flavor"
            | "shell"
            | "error"
            | "warning"
            | "info"
    )
}

/// Guards every word with one more condition.
pub fn guard(mut words: Vec<Word>, cond: &Cond) -> Vec<Word> {
    if *cond == Cond::True {
        return words;
    }
    for word in &mut words {
        word.cond = word.cond.clone().and(cond.clone());
    }
    words.retain(|word| word.cond != Cond::False);
    words
}

/// The condition under which a list has at least one word.
pub fn nonempty(words: &[Word]) -> Cond {
    words
        .iter()
        .fold(Cond::False, |acc, word| acc.or(word.cond.clone()))
}

/// Joins words that have the same text.
fn merge(words: Vec<Word>) -> Vec<Word> {
    let mut out: Vec<Word> = Vec::new();
    for word in words {
        match out.iter_mut().find(|w| w.text == word.text) {
            Some(same) => same.cond = same.cond.clone().or(word.cond),
            None => out.push(word),
        }
    }
    out
}

fn push_literal(cur: &mut Vec<(String, Cond)>, text: &str) {
    if cur.is_empty() {
        cur.push((text.to_string(), Cond::True));
    } else {
        for (prefix, _) in cur.iter_mut() {
            prefix.push_str(text);
        }
    }
}

/// Appends the value of a reference to the word being assembled. The value
/// is read as alternatives for one piece of text, including "nothing".
fn concatenate(cur: &mut Vec<(String, Cond)>, values: Vec<Word>, assume: &Cond) {
    let mut alternatives: Vec<(String, Cond)> = Vec::new();
    let nothing = nonempty(&values).negated();
    let possible = |cond: &Cond| assume.clone().and(cond.clone()) != Cond::False;
    for word in values {
        if !possible(&word.cond) {
            continue;
        }
        match alternatives.iter_mut().find(|(text, _)| *text == word.text) {
            Some((_, cond)) => *cond = cond.clone().or(word.cond),
            None => alternatives.push((word.text, word.cond)),
        }
    }
    if possible(&nothing) {
        alternatives.push((String::new(), nothing));
    }
    if cur.is_empty() {
        *cur = alternatives;
        return;
    }
    let mut next = Vec::new();
    for (prefix, a) in cur.iter() {
        for (suffix, b) in &alternatives {
            let cond = a.clone().and(b.clone());
            if cond != Cond::False && next.len() < MAX_ALTERNATIVES {
                next.push((format!("{prefix}{suffix}"), cond));
            }
        }
    }
    *cur = next;
}

fn flush(cur: &mut Vec<(String, Cond)>, out: &mut Vec<Word>, at: &At) {
    for (text, cond) in cur.drain(..) {
        if !text.is_empty() && cond != Cond::False {
            out.push(Word {
                text,
                cond,
                file: at.file.clone(),
                line: at.line,
            });
        }
    }
}

/// The alternatives one side of `ifeq` can expand to.
fn alternatives(words: &[Word]) -> Vec<(String, Cond)> {
    if words.iter().all(|w| w.cond == Cond::True) {
        let texts: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
        return vec![(texts.join(" "), Cond::True)];
    }
    let mut out: Vec<(String, Cond)> = merge(words.to_vec())
        .into_iter()
        .map(|w| (w.text, w.cond))
        .collect();
    let nothing = nonempty(words).negated();
    if nothing != Cond::False {
        out.push((String::new(), nothing));
    }
    out
}

/// The condition under which two expansions are the same text. `None` if
/// either side depends on a value make would get from a tool.
fn equal(a: &[Word], b: &[Word]) -> Option<Cond> {
    if a.iter().chain(b).any(|w| w.text.contains(UNKNOWN)) {
        return None;
    }
    let mut cond = Cond::False;
    let others = alternatives(b);
    for (ta, ca) in alternatives(a) {
        for (tb, cb) in &others {
            let both = ca.clone().and(cb.clone());
            if ta == *tb {
                cond = cond.or(both);
            } else if let Some(c) = valued(&ta, tb).or_else(|| valued(tb, &ta)) {
                cond = cond.or(both.and(c));
            }
        }
    }
    Some(cond)
}

/// `$(CONFIG_X)` compared with a literal other than `y` and `m`.
fn valued(placeholder: &str, literal: &str) -> Option<Cond> {
    let sym = placeholder.strip_prefix(PH_OPEN)?.strip_suffix(PH_CLOSE)?;
    let literal = literal.trim_matches('"');
    if sym.contains(PH_OPEN) || literal.contains(PH_OPEN) || matches!(literal, "" | "y" | "m") {
        return None;
    }
    Some(Cond::Str(sym.to_string(), literal.to_string()))
}

/// Matches a make pattern with at most one `%` and returns the stem.
pub fn pattern_stem<'t>(pattern: &str, text: &'t str) -> Option<&'t str> {
    match pattern.split_once('%') {
        None => (pattern == text).then_some(""),
        Some((prefix, suffix)) => text
            .strip_prefix(prefix)
            .and_then(|rest| rest.strip_suffix(suffix)),
    }
}

/// The index of the bracket closing the one at `open`.
fn matching(bytes: &[u8], open: usize) -> usize {
    let (opener, closer) = if bytes[open] == b'(' {
        (b'(', b')')
    } else {
        (b'{', b'}')
    };
    let mut depth = 0;
    for (i, &b) in bytes.iter().enumerate().skip(open) {
        if b == opener {
            depth += 1;
        } else if b == closer {
            depth -= 1;
            if depth == 0 {
                return i;
            }
        }
    }
    bytes.len()
}

/// The first position of `needle` outside any `$(...)`.
fn top_level(text: &str, needle: u8) -> Option<usize> {
    let mut depth = 0usize;
    for (i, b) in text.bytes().enumerate() {
        match b {
            b'(' | b'{' => depth += 1,
            b')' | b'}' => depth = depth.saturating_sub(1),
            b if b == needle && depth == 0 => return Some(i),
            _ => {}
        }
    }
    None
}

fn split_args(text: &str, limit: usize) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text;
    while out.len() + 1 < limit {
        let Some(comma) = top_level(rest, b',') else {
            break;
        };
        out.push(&rest[..comma]);
        rest = &rest[comma + 1..];
    }
    out.push(rest);
    out
}

/// Splits `(a,b)`, `"a" "b"` or `'a' 'b'`.
fn split_condition(rest: &str) -> Option<(&str, &str)> {
    let rest = rest.trim();
    if rest.starts_with('(') {
        let close = matching(rest.as_bytes(), 0);
        let inner = rest.get(1..close)?;
        let comma = top_level(inner, b',')?;
        return Some((&inner[..comma], &inner[comma + 1..]));
    }
    let quote = rest.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let end = rest[1..].find(quote)? + 1;
    let second = rest[end + 1..].trim();
    let quote = second.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let second = second[1..].strip_suffix(quote)?;
    Some((&rest[1..end], second))
}

/// Finds `name = value`, `:=`, `+=` or `?=`. Rules, including
/// target-specific variables, are not assignments.
fn find_assignment(line: &str) -> Option<(&str, Op, &str)> {
    let bytes = line.as_bytes();
    let mut depth = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'(' | b'{' => depth += 1,
            b')' | b'}' => depth = depth.saturating_sub(1),
            b'=' if depth == 0 => {
                let (start, op) = match bytes[..i].last() {
                    Some(b':') if i >= 2 && bytes[i - 2] == b':' => (i - 2, Op::Immediate),
                    Some(b':') => (i - 1, Op::Immediate),
                    Some(b'+') => (i - 1, Op::Append),
                    Some(b'?') => (i - 1, Op::Default),
                    Some(b'!') => return None,
                    _ => (i, Op::Recursive),
                };
                return Some((&line[..start], op, &line[i + 1..]));
            }
            b':' if depth == 0 => {
                let next = bytes.get(i + 1);
                let assign =
                    next == Some(&b'=') || (next == Some(&b':') && bytes.get(i + 2) == Some(&b'='));
                if !assign {
                    return None;
                }
            }
            _ => {}
        }
    }
    None
}

/// Whether a line is `targets: prerequisites`.
fn is_rule(line: &str) -> bool {
    let first = line.split([' ', '\t', '(']).next().unwrap_or("");
    let directive = [
        "ifeq", "ifneq", "ifdef", "ifndef", "else", "endif", "include", "-include", "export",
    ];
    !directive.contains(&first)
        && find_assignment(line).is_none()
        && top_level(line, b':').is_some()
}

fn strip_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'#' && (i == 0 || bytes[i - 1] != b'\\') {
            return &line[..i];
        }
    }
    line
}

/// The symbol inside a word that holds exactly one placeholder, with the
/// text before and after it.
pub fn placeholder(text: &str) -> Option<(&str, &str, &str)> {
    let (before, rest) = text.split_once(PH_OPEN)?;
    let (sym, after) = rest.split_once(PH_CLOSE)?;
    (!after.contains(PH_OPEN)).then_some((before, sym, after))
}
