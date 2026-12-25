//! The part of Perl's regular expression syntax that MAINTAINERS uses.
//!
//! `get_maintainer.pl` hands `N:` and `K:` values to Perl as extended (`/x`)
//! patterns, and turns `F:` and `X:` globs into patterns too. To give the same
//! answers this module matches the same way: leftmost, backtracking, greedy
//! unless a quantifier is followed by `?`.
//!
//! Anything outside the supported syntax is refused by [`Pattern::new`] rather
//! than guessed at. Supported: literals, `.`, `[...]` classes with ranges and
//! `\d \w \s`, `^ $ \A \z \Z \b \B`, groups `(...)` and `(?:...)`, alternation,
//! `* + ? {n} {n,} {n,m}` and their lazy forms, the flags `(?i)`, `(?x)` and
//! `(?i:...)`, and the lookaheads `(?=...)` and `(?!...)`.
//!
//! Known difference from Perl: `\w` and `\b` treat a character as a word
//! character when it is alphanumeric or `_`. Perl also counts combining marks
//! and connector punctuation other than `_`.

use std::cell::Cell;
use std::fmt;

/// Why a pattern or a match was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The pattern uses syntax this module does not implement, or is not a
    /// valid pattern. The text says what was found, and where.
    Unsupported(String),
    /// Matching took more steps than [`Pattern::BUDGET`] allows, or nested
    /// too deeply.
    Exhausted,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Unsupported(what) => write!(f, "unsupported pattern: {what}"),
            Error::Exhausted => write!(f, "pattern took too many steps"),
        }
    }
}

impl std::error::Error for Error {}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Item {
    Range(char, char),
    Digit(bool),
    Word(bool),
    Space(bool),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Node {
    Char(char, bool),
    Any,
    Class {
        negated: bool,
        items: Vec<Item>,
        fold: bool,
    },
    Start,
    /// `$` and `\Z`: the end, or just before a final newline.
    End,
    /// `\z`: the very end.
    VeryEnd,
    Boundary(bool),
    Look(Box<Node>, bool),
    Concat(Vec<Node>),
    Alt(Vec<Node>),
    Repeat {
        node: Box<Node>,
        min: u32,
        max: Option<u32>,
        greedy: bool,
    },
}

fn word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn same(a: char, b: char, fold: bool) -> bool {
    a == b
        || (fold
            && (a.to_lowercase().eq(b.to_lowercase()) || a.to_uppercase().eq(b.to_uppercase())))
}

fn in_items(items: &[Item], c: char) -> bool {
    items.iter().any(|item| match *item {
        Item::Range(lo, hi) => lo <= c && c <= hi,
        Item::Digit(yes) => c.is_ascii_digit() == yes,
        Item::Word(yes) => word(c) == yes,
        Item::Space(yes) => c.is_whitespace() == yes,
    })
}

impl Node {
    /// True when the node consumes exactly one character it accepts.
    fn single(&self) -> bool {
        matches!(self, Node::Char(..) | Node::Any | Node::Class { .. })
    }

    fn accepts(&self, c: char) -> bool {
        match self {
            Node::Char(want, fold) => same(*want, c, *fold),
            Node::Any => c != '\n',
            Node::Class {
                negated,
                items,
                fold,
            } => {
                let hit = in_items(items, c)
                    || (*fold
                        && (c.to_lowercase().any(|l| in_items(items, l))
                            || c.to_uppercase().any(|u| in_items(items, u))));
                hit != *negated
            }
            _ => false,
        }
    }

    /// The ASCII characters a match that consumes something can start with,
    /// as a bit set, and whether it can start with any other character.
    fn first(&self) -> (u128, bool) {
        match self {
            Node::Char(..) | Node::Any | Node::Class { .. } => {
                let mut set = 0;
                for b in 0..128u8 {
                    if self.accepts(b as char) {
                        set |= 1 << b;
                    }
                }
                let ascii_only = matches!(self, Node::Char(c, false) if c.is_ascii());
                (set, !ascii_only)
            }
            Node::Concat(nodes) => {
                let (mut set, mut other) = (0, false);
                for node in nodes {
                    let (s, o) = node.first();
                    set |= s;
                    other |= o;
                    if !node.nullable() {
                        break;
                    }
                }
                (set, other)
            }
            Node::Alt(nodes) => nodes.iter().fold((0, false), |(set, other), node| {
                let (s, o) = node.first();
                (set | s, other || o)
            }),
            Node::Repeat { node, .. } => node.first(),
            _ => (0, false),
        }
    }

    fn nullable(&self) -> bool {
        match self {
            Node::Char(..) | Node::Any | Node::Class { .. } => false,
            Node::Concat(nodes) => nodes.iter().all(Node::nullable),
            Node::Alt(nodes) => nodes.iter().any(Node::nullable),
            Node::Repeat { node, min, .. } => *min == 0 || node.nullable(),
            _ => true,
        }
    }
}

struct Parser<'p> {
    chars: Vec<char>,
    at: usize,
    extended: bool,
    /// How many groups enclose the cursor, the whole pattern included.
    depth: u32,
    source: &'p str,
}

/// How deeply groups may nest. Reading and matching a pattern recurse once
/// per level, so the limit keeps both within a small stack.
const NESTING: u32 = 100;

impl Parser<'_> {
    fn fail<T>(&self, what: &str) -> Result<T, Error> {
        Err(Error::Unsupported(format!(
            "{what} at character {} of `{}`",
            self.at, self.source
        )))
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn eat(&mut self, c: char) -> bool {
        let hit = self.peek() == Some(c);
        self.at += hit as usize;
        hit
    }

    /// Skips what `/x` ignores: white space, and `#` to the end of the line.
    fn skip(&mut self) {
        while self.extended {
            match self.peek() {
                Some(c) if c.is_whitespace() => self.at += 1,
                Some('#') => {
                    while self.peek().is_some_and(|c| c != '\n') {
                        self.at += 1;
                    }
                }
                _ => break,
            }
        }
    }

    fn alternation(&mut self, fold: &mut bool) -> Result<Node, Error> {
        if self.depth == NESTING {
            return self.fail("groups nested too deeply");
        }
        self.depth += 1;
        let mut branches = vec![self.sequence(fold)?];
        while self.eat('|') {
            branches.push(self.sequence(fold)?);
        }
        self.depth -= 1;
        Ok(if branches.len() == 1 {
            branches.pop().unwrap()
        } else {
            Node::Alt(branches)
        })
    }

    fn sequence(&mut self, fold: &mut bool) -> Result<Node, Error> {
        let mut nodes = Vec::new();
        loop {
            self.skip();
            match self.peek() {
                None | Some('|') | Some(')') => break,
                _ => {}
            }
            let Some(atom) = self.atom(fold)? else {
                continue;
            };
            self.skip();
            nodes.push(self.quantified(atom)?);
        }
        Ok(Node::Concat(nodes))
    }

    fn number(&mut self) -> Option<u32> {
        let start = self.at;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.at += 1;
        }
        let digits: String = self.chars[start..self.at].iter().collect();
        digits.parse().ok()
    }

    /// `{n}`, `{n,}` or `{n,m}` at the cursor. Anything else that starts with
    /// `{` is a literal brace, as in Perl, and the cursor does not move.
    fn braces(&mut self) -> Option<(u32, Option<u32>)> {
        let start = self.at;
        let parsed = (|| {
            if !self.eat('{') {
                return None;
            }
            let min = self.number()?;
            let max = if self.eat(',') {
                if self.peek() == Some('}') {
                    None
                } else {
                    Some(self.number()?)
                }
            } else {
                Some(min)
            };
            self.eat('}').then_some((min, max))
        })();
        if parsed.is_none() {
            self.at = start;
        }
        parsed
    }

    fn quantified(&mut self, atom: Node) -> Result<Node, Error> {
        let (min, max) = match self.peek() {
            Some('*') => (0, None),
            Some('+') => (1, None),
            Some('?') => (0, Some(1)),
            Some('{') => match self.braces() {
                Some(range) => {
                    self.at -= 1;
                    range
                }
                None => return Ok(atom),
            },
            _ => return Ok(atom),
        };
        self.at += 1;
        if max.is_some_and(|max| max < min) {
            return self.fail("quantifier with its limits reversed");
        }
        if matches!(
            atom,
            Node::Start | Node::End | Node::VeryEnd | Node::Boundary(_)
        ) {
            return self.fail("quantifier on an assertion");
        }
        let greedy = !self.eat('?');
        if self.peek() == Some('+') {
            return self.fail("possessive quantifier");
        }
        if matches!(self.peek(), Some('*') | Some('?')) || self.braces().is_some() {
            return self.fail("nested quantifier");
        }
        Ok(Node::Repeat {
            node: Box::new(atom),
            min,
            max,
            greedy,
        })
    }

    /// Reads the flags of `(?i)` or `(?i:`. Returns the new value of `fold`.
    fn flags(&mut self, fold: bool) -> Result<bool, Error> {
        let (mut fold, mut on) = (fold, true);
        loop {
            match self.peek() {
                Some('i') => fold = on,
                Some('x') if on => self.extended = true,
                Some('-') if on => on = false,
                Some(')') | Some(':') => return Ok(fold),
                _ => return self.fail("group flag"),
            }
            self.at += 1;
        }
    }

    fn atom(&mut self, fold: &mut bool) -> Result<Option<Node>, Error> {
        let Some(c) = self.peek() else {
            return self.fail("end of pattern");
        };
        self.at += 1;
        Ok(Some(match c {
            '.' => Node::Any,
            '^' => Node::Start,
            '$' => Node::End,
            '[' => self.class(*fold)?,
            '(' => {
                let mut inner = *fold;
                // A flag set inside a group ends with the group.
                let extended = self.extended;
                if self.eat('?') {
                    if self.eat('=') || self.eat('!') {
                        let ahead = self.chars[self.at - 1] == '=';
                        let node = self.alternation(&mut inner)?;
                        if !self.eat(')') {
                            return self.fail("unclosed group");
                        }
                        self.extended = extended;
                        return Ok(Some(Node::Look(Box::new(node), ahead)));
                    }
                    if self.eat('#') {
                        while self.peek().is_some_and(|c| c != ')') {
                            self.at += 1;
                        }
                        if !self.eat(')') {
                            return self.fail("unclosed comment");
                        }
                        return Ok(None);
                    }
                    if !self.eat(':') {
                        inner = self.flags(inner)?;
                        if self.eat(')') {
                            *fold = inner;
                            return Ok(None);
                        }
                        self.at += 1;
                    }
                }
                let node = self.alternation(&mut inner)?;
                if !self.eat(')') {
                    return self.fail("unclosed group");
                }
                self.extended = extended;
                node
            }
            '*' | '+' | '?' => {
                self.at -= 1;
                return self.fail("quantifier with nothing to repeat");
            }
            '\\' => self.escape(*fold)?,
            c => Node::Char(c, *fold),
        }))
    }

    fn shorthand(c: char) -> Option<Item> {
        Some(match c {
            'd' => Item::Digit(true),
            'D' => Item::Digit(false),
            'w' => Item::Word(true),
            'W' => Item::Word(false),
            's' => Item::Space(true),
            'S' => Item::Space(false),
            _ => return None,
        })
    }

    fn control(c: char) -> Option<char> {
        Some(match c {
            'n' => '\n',
            't' => '\t',
            'r' => '\r',
            'f' => '\x0c',
            'e' => '\x1b',
            'a' => '\x07',
            _ => return None,
        })
    }

    fn escape(&mut self, fold: bool) -> Result<Node, Error> {
        let Some(c) = self.peek() else {
            return self.fail("trailing backslash");
        };
        self.at += 1;
        Ok(match c {
            'b' => Node::Boundary(true),
            'B' => Node::Boundary(false),
            'A' => Node::Start,
            'Z' => Node::End,
            'z' => Node::VeryEnd,
            c if Self::shorthand(c).is_some() => Node::Class {
                negated: false,
                items: vec![Self::shorthand(c).unwrap()],
                fold: false,
            },
            c if Self::control(c).is_some() => Node::Char(Self::control(c).unwrap(), false),
            c if c.is_alphanumeric() => {
                self.at -= 1;
                return self.fail("escape");
            }
            c => Node::Char(c, fold),
        })
    }

    fn class(&mut self, fold: bool) -> Result<Node, Error> {
        let negated = self.eat('^');
        let mut items = Vec::new();
        let mut first = true;
        loop {
            let Some(c) = self.peek() else {
                return self.fail("unclosed class");
            };
            self.at += 1;
            let lo = match c {
                ']' if !first => break,
                '[' if self.peek() == Some(':') => return self.fail("POSIX class"),
                '\\' => {
                    let Some(e) = self.peek() else {
                        return self.fail("trailing backslash");
                    };
                    self.at += 1;
                    if let Some(item) = Self::shorthand(e) {
                        items.push(item);
                        first = false;
                        continue;
                    }
                    match Self::control(e) {
                        Some(control) => control,
                        None if e == 'b' => '\x08',
                        None if e.is_alphanumeric() => {
                            self.at -= 1;
                            return self.fail("escape in class");
                        }
                        None => e,
                    }
                }
                c => c,
            };
            first = false;
            let ranged =
                self.peek() == Some('-') && self.chars.get(self.at + 1).is_some_and(|&c| c != ']');
            if !ranged {
                items.push(Item::Range(lo, lo));
                continue;
            }
            self.at += 1;
            let mut hi = self.chars[self.at];
            self.at += 1;
            if hi == '\\' {
                let Some(e) = self.peek() else {
                    return self.fail("trailing backslash");
                };
                self.at += 1;
                if e.is_alphanumeric() {
                    self.at -= 1;
                    return self.fail("escape at the end of a range");
                }
                hi = e;
            }
            if hi < lo {
                return self.fail("range with its ends reversed");
            }
            items.push(Item::Range(lo, hi));
        }
        Ok(Node::Class {
            negated,
            items,
            fold,
        })
    }
}

/// A compiled pattern.
#[derive(Clone, Debug)]
pub struct Pattern {
    root: Node,
    /// Set when every match starts at the beginning of the text.
    anchored: bool,
    /// ASCII characters a match can start with; `None` when that says nothing.
    first: Option<u128>,
}

struct Run<'t> {
    text: &'t str,
    steps: Cell<u64>,
    depth: Cell<u32>,
    failed: Cell<bool>,
}

impl Run<'_> {
    fn char_at(&self, at: usize) -> Option<char> {
        self.text[at..].chars().next()
    }

    fn before(&self, at: usize) -> Option<char> {
        self.text[..at].chars().next_back()
    }

    fn step(&self) -> bool {
        let steps = self.steps.get() + 1;
        self.steps.set(steps);
        if steps > Pattern::BUDGET {
            self.failed.set(true);
        }
        !self.failed.get()
    }

    /// Calls `then` with every position `node` can end at when it starts at
    /// `at`, in Perl's order of preference, until `then` returns true.
    fn walk(&self, node: &Node, at: usize, then: &mut dyn FnMut(usize) -> bool) -> bool {
        if !self.step() {
            return false;
        }
        if self.depth.get() >= Pattern::DEPTH {
            self.failed.set(true);
            return false;
        }
        self.depth.set(self.depth.get() + 1);
        let hit = self.enter(node, at, then);
        self.depth.set(self.depth.get() - 1);
        hit
    }

    fn enter(&self, node: &Node, at: usize, then: &mut dyn FnMut(usize) -> bool) -> bool {
        match node {
            Node::Char(..) | Node::Any | Node::Class { .. } => match self.char_at(at) {
                Some(c) if node.accepts(c) => then(at + c.len_utf8()),
                _ => false,
            },
            Node::Start => at == 0 && then(at),
            Node::End => (at == self.text.len() || &self.text[at..] == "\n") && then(at),
            Node::VeryEnd => at == self.text.len() && then(at),
            Node::Boundary(want) => {
                let left = self.before(at).is_some_and(word);
                let right = self.char_at(at).is_some_and(word);
                ((left != right) == *want) && then(at)
            }
            Node::Look(inner, want) => {
                // A walk that ran out of budget says nothing about the text.
                let hit = self.walk(inner, at, &mut |_| true);
                !self.failed.get() && hit == *want && then(at)
            }
            Node::Concat(nodes) => self.chain(nodes, at, then),
            Node::Alt(nodes) => nodes.iter().any(|branch| self.walk(branch, at, then)),
            Node::Repeat {
                node,
                min,
                max,
                greedy,
            } if node.single() => {
                let mut ends = vec![at];
                let mut pos = at;
                while max.is_none_or(|max| (ends.len() as u32 - 1) < max) {
                    match self.char_at(pos) {
                        Some(c) if node.accepts(c) => pos += c.len_utf8(),
                        _ => break,
                    }
                    ends.push(pos);
                    if !self.step() {
                        return false;
                    }
                }
                let usable = ends.get(*min as usize..).unwrap_or(&[]);
                if *greedy {
                    usable.iter().rev().any(|&end| then(end))
                } else {
                    usable.iter().any(|&end| then(end))
                }
            }
            Node::Repeat {
                node,
                min,
                max,
                greedy,
            } => self.repeat(node, (*min, *max, *greedy), 0, at, then),
        }
    }

    fn chain(&self, nodes: &[Node], at: usize, then: &mut dyn FnMut(usize) -> bool) -> bool {
        match nodes {
            [] => then(at),
            [first, rest @ ..] => self.walk(first, at, &mut |next| self.chain(rest, next, then)),
        }
    }

    fn repeat(
        &self,
        node: &Node,
        (min, max, greedy): (u32, Option<u32>, bool),
        done: u32,
        at: usize,
        then: &mut dyn FnMut(usize) -> bool,
    ) -> bool {
        let more = |then: &mut dyn FnMut(usize) -> bool| {
            if max.is_some_and(|max| done >= max) {
                return false;
            }
            self.walk(node, at, &mut |next| {
                // An iteration that consumed nothing cannot lead anywhere new.
                (next != at || done < min)
                    && self.repeat(node, (min, max, greedy), done + 1, next, then)
            })
        };
        // The order of the two attempts is the whole difference between a
        // greedy and a lazy quantifier.
        #[allow(clippy::if_same_then_else)]
        if done < min {
            more(then)
        } else if greedy {
            more(then) || then(at)
        } else {
            then(at) || more(then)
        }
    }
}

impl Pattern {
    /// Steps one search may take before it is abandoned.
    pub const BUDGET: u64 = 50_000_000;
    /// How deeply one search may nest. Each level is a part of the pattern
    /// waiting for the rest to match, so a group repeated this many times
    /// over is abandoned. The limit keeps the search within a small stack.
    const DEPTH: u32 = 600;

    /// Compiles `source`. With `extended`, white space and `#` comments in
    /// the pattern are ignored, as with Perl's `/x`.
    pub fn new(source: &str, extended: bool) -> Result<Self, Error> {
        let mut parser = Parser {
            chars: source.chars().collect(),
            at: 0,
            extended,
            depth: 0,
            source,
        };
        let mut fold = false;
        let root = parser.alternation(&mut fold)?;
        if parser.at != parser.chars.len() {
            return parser.fail("unmatched `)`");
        }
        if root == Node::Concat(Vec::new()) {
            // Perl gives the empty pattern a special meaning: "the last
            // pattern that matched". No MAINTAINERS entry can mean that.
            return parser.fail("empty pattern");
        }
        let anchored = match &root {
            Node::Concat(nodes) => nodes.first() == Some(&Node::Start),
            _ => false,
        };
        let (set, other) = root.first();
        Ok(Self {
            anchored,
            first: (!other && !root.nullable()).then_some(set),
            root,
        })
    }

    /// Whether the pattern matches anywhere in `text`.
    pub fn is_match(&self, text: &str) -> Result<bool, Error> {
        let run = Run {
            text,
            steps: Cell::new(0),
            depth: Cell::new(0),
            failed: Cell::new(false),
        };
        let bytes = text.as_bytes();
        let mut at = 0;
        loop {
            let viable = match (self.first, bytes.get(at)) {
                (Some(set), Some(&b)) => b < 128 && set >> b & 1 == 1,
                (Some(_), None) => false,
                (None, _) => true,
            };
            if viable && run.walk(&self.root, at, &mut |_| true) {
                return Ok(true);
            }
            if run.failed.get() {
                return Err(Error::Exhausted);
            }
            if self.anchored || at >= bytes.len() {
                return Ok(false);
            }
            at += 1;
            while !text.is_char_boundary(at) {
                at += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(pattern: &str, text: &str) -> bool {
        Pattern::new(pattern, true).unwrap().is_match(text).unwrap()
    }

    #[test]
    fn matches_the_constructs_maintainers_uses() {
        for (pattern, text, want) in [
            ("csky", "arch/csky/Makefile", true),
            ("csky", "arch/sky/Makefile", false),
            ("[^a-z]tegra", "arch/arm/mach-tegra/io.c", true),
            ("[^a-z]tegra", "integrator", false),
            ("[^a-z]tegra", "tegra", false),
            ("bcm[9]?47622", "dts/bcm947622.dts", true),
            ("bcm[9]?47622", "dts/bcm47622.dtsi", true),
            ("bcm113*", "bcm11", true),
            ("sun[x456789]i", "sun8i-a23.dtsi", true),
            ("sun[x456789]i", "sun3i", false),
            (
                "^.*/vdso/[^/]*getrandom[^/]+$",
                "lib/vdso/getrandom.c",
                true,
            ),
            ("^.*/vdso/[^/]*getrandom[^/]+$", "lib/vdso/getrandom", false),
            (
                "^.*/vdso/[^/]*getrandom[^/]+$",
                "lib/vdso/getrandom/x.c",
                false,
            ),
            ("(?:\\b|_)bpf(?:\\b|_)", "int x_bpf_y;", true),
            ("(?:\\b|_)bpf(?:\\b|_)", "ebpfs", false),
            ("(?i)clone3", "sys_CLONE3", true),
            ("\\b(?i:clang|llvm)\\b", "uses LLVM here", true),
            ("\\b(?i:clang|llvm)\\b", "uses LLVMX here", false),
            ("\\b(?i:rust)\\b", "trust", false),
            ("\\baudit_[a-z_0-9]\\+\\b", "audit_x+y", true),
            ("\\baudit_[a-z_0-9]\\+\\b", "audit_log_start", false),
            (
                "(devm_)?hwmon_device_(un)?register(|_with_groups|_with_info)",
                "hwmon_device_register_with_info(",
                true,
            ),
            (
                "phylink\\.h|struct\\s+phylink|\\.phylink",
                "struct \t phylink_config",
                true,
            ),
            (
                "phylink\\.h|struct\\s+phylink|\\.phylink",
                "phylinkxh",
                false,
            ),
            ("[gG]oogle.?[tT]ensor", "Google Tensor", true),
            ("[gG]oogle.?[tT]ensor", "google\ntensor", false),
            ("\"nxp,tda998x\"", "compatible = \"nxp,tda998x\";", true),
            ("a b # comment", "ab", true),
            ("a\\ b", "a b", true),
            ("[ ]x", " x", true),
            ("a{2,3}$", "caaa\n", true),
            ("a{2,3}$", "ca\n", false),
            ("a{,3}", "a{,3}", true),
            ("x(?=y)", "xy", true),
            ("x(?!y)", "xy", false),
            ("(a|b)*c", "ababc", true),
            ("(a*)*b", "aaaa", false),
            ("a.+?c", "abcc", true),
            ("é\\b", "café au", true),
            ("\\bé?x", "éx", true),
            ("(?:é|^)x", "éx", true),
        ] {
            assert_eq!(hit(pattern, text), want, "{pattern} on {text:?}");
        }
    }

    #[test]
    fn white_space_counts_without_the_extended_flag() {
        let plain = Pattern::new("a b", false).unwrap();
        assert!(plain.is_match("a b").unwrap());
        assert!(!plain.is_match("ab").unwrap());
        // The flag of a group ends with the group.
        for source in ["(?x:a b) c", "((?x)a b) c"] {
            let scoped = Pattern::new(source, false).unwrap();
            assert!(scoped.is_match("ab c").unwrap(), "{source}");
            assert!(!scoped.is_match("abc").unwrap(), "{source}");
        }
    }

    #[test]
    fn refuses_what_it_does_not_implement() {
        for pattern in [
            "",
            "  ",
            "(?<=a)b",
            "(?<!a)b",
            "(?<name>a)",
            "(a)\\1",
            "\\p{L}",
            "\\x41",
            "[[:alpha:]]",
            "a++",
            "a**",
            "*a",
            "(a",
            "a)",
            "[a",
            "a\\",
            "(?s)a",
            "[z-a]",
            "a{3,2}",
            "\\Qa\\E",
        ] {
            assert!(
                matches!(Pattern::new(pattern, true), Err(Error::Unsupported(_))),
                "{pattern}"
            );
        }
    }

    #[test]
    fn refuses_groups_nested_too_deeply_to_read() {
        let nested = |depth: usize| format!("{}a{}", "(".repeat(depth), ")".repeat(depth));
        assert!(hit(&nested(50), "a"));
        for pattern in [nested(200_000), "(?=".repeat(200_000)] {
            assert!(matches!(
                Pattern::new(&pattern, true),
                Err(Error::Unsupported(_))
            ));
        }
    }

    #[test]
    fn gives_up_instead_of_running_forever() {
        let slow = Pattern::new("(x+x+)+y", true).unwrap();
        assert_eq!(slow.is_match(&"x".repeat(60)), Err(Error::Exhausted));
        let deep = Pattern::new("(?:ab)*c", true).unwrap();
        assert_eq!(deep.is_match(&"ab".repeat(100_000)), Err(Error::Exhausted));
        // A lookahead that gave up does not count as one that did not match.
        let ahead = Pattern::new("(?!(?:ab)*c)", true).unwrap();
        assert_eq!(ahead.is_match(&"ab".repeat(100_000)), Err(Error::Exhausted));
    }

    #[test]
    fn long_runs_of_one_character_do_not_recurse() {
        let pattern = Pattern::new("struct\\s+phylink", true).unwrap();
        let text = format!("struct{}phylink", " ".repeat(1_000_000));
        assert!(pattern.is_match(&text).unwrap());
    }
}
