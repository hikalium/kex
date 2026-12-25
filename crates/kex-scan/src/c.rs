//! Finding definition candidates in C sources without preprocessing.
//!
//! The scanner reads every branch of every `#if`. It keeps one statement of
//! tokens at file scope, skips the bodies of functions and initializers, and
//! decides what a statement defines when it reaches `{` or `;`.
//!
//! Branches of a conditional may each leave the parser in a different place,
//! as when two branches open the same function with different signatures.
//! The state is saved at `#if`, restored at `#else`, and merged at `#endif`:
//! when the branches end with different unfinished statements, each is kept
//! as an alternative and all of them are finished by the code that follows.

use crate::cond::{Conds, Step};
use crate::lex::{Directive, Item, Kind, Lexer, Token};
use crate::rules::{self, Rule};
use crate::{Def, DefKind, FileScan, Health, Include};
use std::collections::HashSet;

/// Tokens kept for one statement before it is given up as not a declaration.
const STATEMENT_LIMIT: usize = 4096;
/// Alternatives kept for one statement across conditional branches.
const ALTERNATIVE_LIMIT: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TK {
    Ident,
    Punct(u8),
    Other,
    /// Stands for a braced body that was skipped.
    Body,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Tok {
    kind: TK,
    start: u32,
    end: u32,
    line: u32,
    cond: u32,
    /// Parentheses and brackets open around the token; a parenthesis or
    /// bracket itself has its outer depth.
    depth: u16,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum After {
    /// The closing brace ends the statement, as after a function body.
    End,
    /// The statement goes on, as after an initializer.
    Continue,
}

#[derive(Clone, PartialEq, Eq, Debug)]
struct Aggregate {
    is_enum: bool,
    /// In an enum: the next identifier names an enumerator.
    expect: bool,
    /// In an enum: an identifier that is an enumerator if `,`, `=` or `}` follows.
    pending: Option<Tok>,
    /// A `struct`, `union` or `enum` keyword seen, with the tag after it.
    keyword: Option<(DefKind, Option<Tok>)>,
    /// The last name was an attribute that takes parentheses.
    attribute: bool,
    paren: u32,
    /// What closing the body does to the statement at file scope; `None`
    /// for a body nested in another.
    after: Option<After>,
}

impl Aggregate {
    fn new(is_enum: bool, after: Option<After>) -> Self {
        Self {
            is_enum,
            expect: is_enum,
            pending: None,
            keyword: None,
            attribute: false,
            paren: 0,
            after,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
enum Ctx {
    Skip {
        depth: u32,
        after: After,
    },
    Aggregate(Aggregate),
    /// Braces that do not nest declarations, as in `extern "C" {`.
    Transparent,
}

#[derive(Clone, PartialEq, Eq, Debug)]
struct State {
    ctx: Vec<Ctx>,
    alts: Vec<Vec<Tok>>,
    paren: u16,
    overflow: bool,
}

impl State {
    fn new() -> Self {
        Self {
            ctx: Vec::new(),
            alts: vec![Vec::new()],
            paren: 0,
            overflow: false,
        }
    }

    fn reset_statement(&mut self) {
        self.alts.truncate(1);
        self.alts[0].clear();
        self.paren = 0;
        self.overflow = false;
    }

    fn push(&mut self, tok: Tok) {
        for alt in &mut self.alts {
            if alt.len() >= STATEMENT_LIMIT {
                self.overflow = true;
            } else {
                alt.push(tok);
            }
        }
    }
}

/// The parser states around one `#if` … `#endif`.
struct Saved {
    at_if: State,
    ends: Vec<(State, bool)>,
    has_else: bool,
}

enum Class {
    Initializer,
    Aggregate { is_enum: bool },
    Function,
    Other,
}

struct Parser<'a> {
    src: &'a [u8],
    conds: Conds,
    state: State,
    saved: Vec<Saved>,
    defs: Vec<Def>,
    /// Indexes in `defs` of variables declared without an initializer.
    tentative: Vec<usize>,
    includes: Vec<Include>,
    health: Health,
    /// Macros of this file without parameters whose text starts with `{`:
    /// `struct tag NAME;` then defines the struct.
    bodies: Vec<&'a [u8]>,
    /// Macros of this file that pass a parameter to a macro with a rule as
    /// its name argument, with the rule they inherit.
    wrappers: Vec<(&'a [u8], Rule)>,
}

pub fn scan(src: &[u8]) -> FileScan {
    let mut parser = Parser {
        src,
        conds: Conds::new(),
        state: State::new(),
        saved: Vec::new(),
        defs: Vec::new(),
        tentative: Vec::new(),
        includes: Vec::new(),
        health: Health::default(),
        bodies: Vec::new(),
        wrappers: Vec::new(),
    };
    for item in Lexer::new(src) {
        match item {
            Item::Directive(directive) => parser.directive(&directive),
            Item::Token(token) => {
                parser.conds.code();
                if !parser.conds.assembly() {
                    parser.token(&token);
                }
            }
        }
    }
    parser.lone_invocations();
    parser.conds.finish();
    parser.health.unclosed = parser.state.ctx.len() as u32;
    parser.health.unbalanced = std::mem::take(&mut parser.conds.unbalanced);
    // `static const struct ops name;` before `… name = {…};` only announces
    // the variable. It is dropped when the same condition holds for both.
    let mut defs = parser.defs;
    let tentative = parser.tentative;
    if !tentative.is_empty() {
        let is_tentative = |i: usize| tentative.binary_search(&i).is_ok();
        let initialized: HashSet<(&str, u32)> = defs
            .iter()
            .enumerate()
            .filter(|(i, def)| def.kind == DefKind::Variable && !is_tentative(*i))
            .map(|(_, def)| (def.name.as_str(), def.cond))
            .collect();
        let keep: Vec<bool> = defs
            .iter()
            .enumerate()
            .map(|(i, def)| !(is_tentative(i) && initialized.contains(&(&*def.name, def.cond))))
            .collect();
        let mut keep = keep.into_iter();
        defs.retain(|_| keep.next().unwrap_or(true));
    }
    defs.sort_by(|a, b| (a.line, a.kind, &a.name).cmp(&(b.line, b.kind, &b.name)));
    defs.dedup_by(|a, b| a.line == b.line && a.kind == b.kind && a.name == b.name);
    FileScan {
        defs,
        conds: parser.conds.table,
        includes: parser.includes,
        health: parser.health,
    }
}

impl<'a> Parser<'a> {
    fn text(&self, tok: &Tok) -> &'a [u8] {
        &self.src[tok.start as usize..tok.end as usize]
    }

    fn is(&self, tok: &Tok, text: &[u8]) -> bool {
        tok.kind == TK::Ident && self.text(tok) == text
    }

    fn emit(&mut self, kind: DefKind, name: &[u8], line: u32, cond: u32) {
        self.defs.push(Def {
            name: String::from_utf8_lossy(name).into_owned(),
            kind,
            line,
            cond,
        });
    }

    fn emit_tok(&mut self, kind: DefKind, tok: &Tok) {
        let name = self.text(tok);
        if !rules::keyword(name) {
            self.emit(kind, name, tok.line, tok.cond);
        }
    }

    fn directive(&mut self, directive: &Directive<'a>) {
        match directive.name {
            b"define" => {
                // The tracker goes first: the `#define` of an include guard
                // takes the guard out of the condition.
                self.conds.directive(directive);
                let mut lexer = Lexer::new(directive.body);
                if let Some(Item::Token(token)) = lexer.next()
                    && token.kind == Kind::Ident
                {
                    let cond = self.conds.current();
                    self.emit(DefKind::Macro, lexer.text(&token), directive.line, cond);
                    self.learn_wrapper(directive.body, &token, lexer);
                }
                return;
            }
            b"include" | b"include_next" => {
                let body = crate::lex::clean(directive.body);
                let (path, system) = if let Some(rest) = body.strip_prefix('"') {
                    (rest.split('"').next(), false)
                } else if let Some(rest) = body.strip_prefix('<') {
                    (rest.split('>').next(), true)
                } else {
                    (None, false)
                };
                if let Some(path) = path {
                    self.includes.push(Include {
                        line: directive.line,
                        path: path.replace(' ', ""),
                        system,
                        cond: self.conds.current(),
                    });
                }
            }
            _ => {}
        }
        let disabled = self.conds.disabled();
        match self.conds.directive(directive) {
            Step::Open => self.saved.push(Saved {
                at_if: self.state.clone(),
                ends: Vec::new(),
                has_else: false,
            }),
            Step::Next => {
                if let Some(saved) = self.saved.last_mut() {
                    let end = std::mem::replace(&mut self.state, saved.at_if.clone());
                    saved.ends.push((end, disabled));
                    saved.has_else |= directive.name == b"else";
                }
            }
            Step::Close => {
                if let Some(mut saved) = self.saved.pop() {
                    let end = std::mem::replace(&mut self.state, State::new());
                    saved.ends.push((end, disabled));
                    if !saved.has_else {
                        saved.ends.push((saved.at_if, false));
                    }
                    self.state = merge(saved.ends);
                }
            }
            Step::None => {}
        }
    }

    /// A file can be a list of invocations without semicolons, as
    /// include/linux/lsm_hook_defs.h is: before a new line of code at file
    /// scope, a pending statement that is nothing but one invocation of a
    /// known macro is complete.
    fn lone_invocations(&mut self) {
        let file_scope = matches!(self.state.ctx.last(), None | Some(Ctx::Transparent));
        if !file_scope || self.state.paren != 0 || self.state.overflow {
            return;
        }
        let lone = |alt: &Vec<Tok>| {
            let mut top = alt.iter().filter(|t| t.depth == 0);
            match (top.next(), top.next(), top.next(), top.next()) {
                (Some(name), Some(open), Some(close), None) => {
                    name.kind == TK::Ident
                        && open.kind == TK::Punct(b'(')
                        && close.kind == TK::Punct(b')')
                        && self.rule(self.text(name)).is_some()
                }
                _ => false,
            }
        };
        let alts = &self.state.alts;
        if alts.iter().all(|alt| alt.is_empty())
            || !alts.iter().all(|alt| alt.is_empty() || lone(alt))
        {
            return;
        }
        let alts = std::mem::take(&mut self.state.alts);
        for alt in alts.iter().filter(|alt| !alt.is_empty()) {
            self.statement(alt);
        }
        self.state.alts = alts;
        self.state.reset_statement();
    }

    fn token(&mut self, token: &Token) {
        let kind = match token.kind {
            Kind::Ident => TK::Ident,
            Kind::Punct(b) => TK::Punct(b),
            _ => TK::Other,
        };
        let mut tok = Tok {
            kind,
            start: token.start,
            end: token.end,
            line: token.line,
            cond: self.conds.current(),
            depth: 0,
        };
        match self.state.ctx.last_mut() {
            Some(Ctx::Skip { depth, after }) => {
                match kind {
                    TK::Punct(b'{') => *depth += 1,
                    TK::Punct(b'}') => *depth -= 1,
                    _ => return,
                }
                if *depth == 0 {
                    let after = *after;
                    self.state.ctx.pop();
                    self.closed(after, &tok);
                }
            }
            Some(Ctx::Aggregate(_)) => self.aggregate_token(tok),
            Some(Ctx::Transparent) | None => {
                if self.state.overflow && token.col0 && kind == TK::Ident {
                    self.health.overflow += 1;
                    self.state.reset_statement();
                }
                if token.col0 && kind == TK::Ident {
                    self.lone_invocations();
                }
                match kind {
                    TK::Punct(b';') if self.state.paren == 0 => {
                        let alts = std::mem::take(&mut self.state.alts);
                        if self.state.overflow {
                            self.health.overflow += 1;
                        } else {
                            for alt in &alts {
                                self.statement(alt);
                            }
                        }
                        self.state.alts = alts;
                        self.state.reset_statement();
                    }
                    TK::Punct(b'{') if self.state.paren == 0 => self.open_brace(),
                    TK::Punct(b'{') => self.state.ctx.push(Ctx::Skip {
                        depth: 1,
                        after: After::Continue,
                    }),
                    TK::Punct(b'}') => {
                        if self.state.ctx.pop().is_none() {
                            self.health.stray_close += 1;
                        }
                        self.state.reset_statement();
                    }
                    TK::Punct(b'(' | b'[') => {
                        tok.depth = self.state.paren;
                        self.state.push(tok);
                        self.state.paren = self.state.paren.saturating_add(1);
                    }
                    TK::Punct(b')' | b']') => {
                        self.state.paren = self.state.paren.saturating_sub(1);
                        tok.depth = self.state.paren;
                        self.state.push(tok);
                    }
                    _ => {
                        tok.depth = self.state.paren;
                        self.state.push(tok);
                    }
                }
            }
        }
    }

    /// A skipped body or an aggregate at file scope has just closed.
    fn closed(&mut self, after: After, close: &Tok) {
        let top = matches!(self.state.ctx.last(), None | Some(Ctx::Transparent));
        if !top {
            return;
        }
        match after {
            After::End => self.state.reset_statement(),
            After::Continue => {
                let mut mark = *close;
                mark.kind = TK::Body;
                mark.depth = self.state.paren;
                self.state.push(mark);
            }
        }
    }

    fn aggregate_token(&mut self, tok: Tok) {
        let text = if tok.kind == TK::Ident {
            self.text(&tok)
        } else {
            b""
        };
        let src = self.src;
        let Some(Ctx::Aggregate(agg)) = self.state.ctx.last_mut() else {
            return;
        };
        match tok.kind {
            TK::Punct(b'(') => {
                agg.paren += 1;
                agg.pending = None;
            }
            TK::Punct(b')') => {
                agg.paren = agg.paren.saturating_sub(1);
                // `(struct tag){…}` is a compound literal, not a definition,
                // but `struct tag __aligned(8) {…}` is one.
                if agg.paren > 0 || !std::mem::take(&mut agg.attribute) {
                    agg.keyword = None;
                }
            }
            _ if agg.paren > 0 => {
                if tok.kind == TK::Punct(b'{') {
                    self.state.ctx.push(Ctx::Skip {
                        depth: 1,
                        after: After::Continue,
                    });
                }
            }
            TK::Ident => {
                let kind = match text {
                    b"struct" => Some(DefKind::Struct),
                    b"union" => Some(DefKind::Union),
                    b"enum" => Some(DefKind::Enum),
                    _ => None,
                };
                agg.attribute = false;
                if let Some(kind) = kind {
                    agg.keyword = Some((kind, None));
                } else if let Some((_, name)) = &mut agg.keyword {
                    // In `struct __packed tag`, the tag is the last name.
                    let attribute_first =
                        name.is_some_and(|t| src[t.start as usize..].starts_with(b"__"));
                    if rules::bare_attribute(text) || rules::paren_attribute(text) {
                        agg.attribute = rules::paren_attribute(text);
                    } else if name.is_none() || attribute_first {
                        *name = Some(tok);
                    } else {
                        agg.keyword = None;
                    }
                }
                if agg.is_enum && agg.expect {
                    agg.pending = Some(tok);
                    agg.expect = false;
                }
            }
            TK::Punct(b'{') => {
                let keyword = agg.keyword.take();
                let is_enum = matches!(keyword, Some((DefKind::Enum, _)));
                self.state
                    .ctx
                    .push(Ctx::Aggregate(Aggregate::new(is_enum, None)));
                if let Some((kind, Some(name))) = keyword {
                    self.emit_tok(kind, &name);
                }
            }
            TK::Punct(b'}') => {
                let pending = agg.pending.take();
                let after = agg.after;
                self.state.ctx.pop();
                if let Some(name) = pending {
                    self.emit_tok(DefKind::Enumerator, &name);
                }
                if let Some(after) = after {
                    self.closed(after, &tok);
                }
            }
            TK::Punct(b',') | TK::Punct(b'=') => {
                agg.keyword = None;
                let pending = agg.pending.take();
                if agg.is_enum && tok.kind == TK::Punct(b',') {
                    agg.expect = true;
                }
                if let Some(name) = pending {
                    self.emit_tok(DefKind::Enumerator, &name);
                }
            }
            _ => {
                agg.keyword = None;
                agg.pending = None;
            }
        }
    }

    /// A `{` at file scope outside parentheses: decides what it opens.
    fn open_brace(&mut self) {
        let alts = std::mem::take(&mut self.state.alts);
        let mut class = None;
        if self.state.overflow {
            self.health.overflow += 1;
            class = Some(Class::Function);
        } else {
            for alt in &alts {
                // A branch without text, or with text that says nothing,
                // leaves the choice to the others.
                let found = self.classify(alt);
                if matches!(class, None | Some(Class::Other)) {
                    class = Some(found);
                }
            }
        }
        self.state.alts = alts;
        match class.unwrap_or(Class::Other) {
            Class::Initializer => self.state.ctx.push(Ctx::Skip {
                depth: 1,
                after: After::Continue,
            }),
            Class::Aggregate { is_enum } => {
                let body = Aggregate::new(is_enum, Some(After::Continue));
                self.state.ctx.push(Ctx::Aggregate(body));
            }
            // A function body is read like a struct body, which finds the
            // structs and enums defined inside it and skips the rest.
            Class::Function => {
                let body = Aggregate::new(false, Some(After::End));
                self.state.ctx.push(Ctx::Aggregate(body));
            }
            Class::Other => {
                self.health.other_blocks += 1;
                self.state.ctx.push(Ctx::Transparent);
                self.state.reset_statement();
            }
        }
    }

    fn classify(&mut self, alt: &[Tok]) -> Class {
        let top: Vec<Tok> = alt.iter().copied().filter(|t| t.depth == 0).collect();
        if top.iter().any(|t| t.kind == TK::Punct(b'=')) {
            return Class::Initializer;
        }
        let keyword = top.iter().rposition(|t| {
            t.kind == TK::Ident && matches!(self.text(t), b"struct" | b"union" | b"enum")
        });
        if let Some(at) = keyword {
            let rest = &top[at + 1..];
            let mut names = Vec::new();
            let mut plain = true;
            for (i, t) in rest.iter().enumerate() {
                match t.kind {
                    TK::Ident => names.push(*t),
                    TK::Punct(b'(') => {
                        let attribute = i > 0
                            && rest[i - 1].kind == TK::Ident
                            && rules::paren_attribute(self.text(&rest[i - 1]));
                        plain &= attribute;
                    }
                    TK::Punct(b')') => {}
                    _ => plain = false,
                }
            }
            if names.len() > 1 {
                names.retain(|t| {
                    let text = self.text(t);
                    !rules::bare_attribute(text) && !rules::paren_attribute(text)
                });
            }
            // In `struct __packed tag`, the tag is the last name.
            while names.len() > 1 && self.text(&names[0]).starts_with(b"__") {
                names.remove(0);
            }
            if plain && names.len() <= 1 {
                let kind = match self.text(&top[at]) {
                    b"struct" => DefKind::Struct,
                    b"union" => DefKind::Union,
                    _ => DefKind::Enum,
                };
                if let Some(name) = names.first() {
                    self.emit_tok(kind, name);
                }
                return Class::Aggregate {
                    is_enum: kind == DefKind::Enum,
                };
            }
        }
        if !top.iter().any(|t| t.kind == TK::Punct(b'(')) {
            return Class::Other;
        }
        let (rest, _) = self.leading_invocations(alt, &top, true);
        if let Some(name) = self.function_name(&top[rest..]) {
            self.emit_tok(DefKind::Function, &name);
        } else if let Some(at) = alt.windows(2).position(|w| {
            w[0].depth == 0 && w[0].kind == TK::Punct(b'(') && w[1].kind == TK::Punct(b'*')
        }) {
            // `int (*name(args))(void) {` returns a function pointer.
            let inner = &alt[at + 1..];
            let name = inner.windows(2).take_while(|w| w[0].depth > 0).find(|w| {
                w[0].depth == 1 && w[0].kind == TK::Ident && w[1].kind == TK::Punct(b'(')
            });
            if let Some(name) = name {
                self.emit_tok(DefKind::Function, &name[0]);
            }
        }
        Class::Function
    }

    /// The rule of macro `name`: one of the table, or one that a `#define`
    /// earlier in the file inherits.
    fn rule(&self, name: &[u8]) -> Option<Rule> {
        rules::find(rules::C_RULES, name).copied().or_else(|| {
            let found = self.wrappers.iter().rev().find(|w| w.0 == name);
            found.map(|w| w.1)
        })
    }

    /// Reads the rest of `#define NAME(a, b) ... KNOWN(x, a, y) ...`: when
    /// the body hands parameter `a` to a macro with a rule as the argument
    /// that carries the name, `NAME` defines the same symbols from its own
    /// argument, as `DEFINE_INODE_EVENT(name)` does with
    /// `DEFINE_EVENT(xfs_inode_class, name, ...)`.
    fn learn_wrapper(&mut self, body: &'a [u8], name: &crate::lex::Token, lexer: Lexer<'a>) {
        let text = |t: &crate::lex::Token| &body[t.start as usize..t.end as usize];
        let mut tokens = lexer.filter_map(|item| match item {
            Item::Token(token) => Some(token),
            Item::Directive(_) => None,
        });
        let Some(first) = tokens.next() else {
            return;
        };
        if first.kind == Kind::Punct(b'{') {
            self.bodies.push(text(name));
            return;
        }
        // A function-like macro has its `(` directly after the name.
        if first.kind != Kind::Punct(b'(') || first.start != name.end {
            return;
        }
        let tokens: Vec<crate::lex::Token> = tokens.collect();
        let Some(close) = tokens.iter().position(|t| t.kind == Kind::Punct(b')')) else {
            return;
        };
        let params: Vec<&[u8]> = tokens[..close]
            .iter()
            .filter(|t| t.kind == Kind::Ident)
            .map(text)
            .collect();
        let rest = &tokens[close + 1..];
        for (i, token) in rest.iter().enumerate() {
            if token.kind != Kind::Ident
                || rest.get(i + 1).is_none_or(|t| t.kind != Kind::Punct(b'('))
            {
                continue;
            }
            let Some(rule) = self.rule(text(token)) else {
                continue;
            };
            // The argument of the known macro that carries the name.
            let (mut depth, mut arg) = (0, 0);
            let mut carried = Vec::new();
            for t in &rest[i + 1..] {
                match t.kind {
                    Kind::Punct(b'(' | b'[' | b'{') => depth += 1,
                    Kind::Punct(b')' | b']' | b'}') => depth -= 1,
                    Kind::Punct(b',') if depth == 1 => arg += 1,
                    _ if depth >= 1 && arg == rule.arg => carried.push(t),
                    _ => {}
                }
                if depth == 0 || arg > rule.arg {
                    break;
                }
            }
            let [carried] = carried.as_slice() else {
                continue;
            };
            if carried.kind != Kind::Ident {
                continue;
            }
            if let Some(arg) = params.iter().position(|p| *p == text(carried)) {
                let inherited = Rule { arg, ..rule };
                self.wrappers.push((text(name), inherited));
                return;
            }
        }
    }

    /// Applies the rule of macro `name`, whose `(` is `alt[open]`.
    fn apply(&mut self, rule: &Rule, alt: &[Tok], open: usize, kind_override: Option<DefKind>) {
        let depth = alt[open].depth + 1;
        let mut arg = 0;
        let mut tokens = Vec::new();
        for t in &alt[open + 1..] {
            if t.depth < depth {
                break;
            }
            if t.depth == depth && t.kind == TK::Punct(b',') {
                if arg == rule.arg {
                    break;
                }
                arg += 1;
            } else if arg == rule.arg {
                tokens.push(*t);
            }
        }
        let [name] = tokens.as_slice() else {
            return;
        };
        if name.kind != TK::Ident || arg != rule.arg {
            return;
        }
        let text = self.text(name);
        for (kind, prefix, suffix) in rule.defs {
            let mut full = prefix.as_bytes().to_vec();
            full.extend_from_slice(text);
            full.extend_from_slice(suffix.as_bytes());
            self.emit(kind_override.unwrap_or(*kind), &full, name.line, name.cond);
        }
    }

    /// Skips macro invocations at the start of a statement, as in
    /// `EXPORT_SYMBOL(a) static int b;` where the macro has no semicolon,
    /// and emits what the known ones define. Returns the index in `top`
    /// where the declaration proper starts, or `top.len()` when the
    /// statement is nothing but invocations.
    fn leading_invocations(&mut self, alt: &[Tok], top: &[Tok], body: bool) -> (usize, bool) {
        let mut start = 0;
        // Whether the last skipped macro may be one that builds a type, as
        // in `DARRAY(u64) name;`.
        let mut type_macro = false;
        loop {
            let mut at = start;
            while at < top.len()
                && top[at].kind == TK::Ident
                && (rules::specifier(self.text(&top[at]))
                    || rules::bare_attribute(self.text(&top[at])))
            {
                at += 1;
            }
            // A macro without parentheses before the invocation of a known
            // one, as in `BTF_ID_UNUSED BTF_ID(func, f)`.
            if top.len() > at + 2
                && top[at].kind == TK::Ident
                && top[at + 1].kind == TK::Ident
                && top[at + 2].kind == TK::Punct(b'(')
                && !rules::keyword(self.text(&top[at]))
                && self.rule(self.text(&top[at + 1])).is_some()
            {
                at += 1;
            }
            // `type (*name)(…)` and `type (name)(…)` are declarators.
            let declarator = top.get(at + 1).is_some_and(|open| {
                let inside = alt.iter().find(|t| t.start > open.start);
                inside.is_some_and(|t| t.kind == TK::Punct(b'*'))
            }) || top.get(at + 3).is_some_and(|t| t.kind == TK::Punct(b'('));
            let invocation = at < top.len()
                && top[at].kind == TK::Ident
                && top.get(at + 1).is_some_and(|t| t.kind == TK::Punct(b'('))
                && !declarator
                && !rules::paren_attribute(self.text(&top[at]))
                && !rules::keyword(self.text(&top[at]));
            if !invocation {
                return (start, type_macro);
            }
            let name = self.text(&top[at]);
            let rule = self.rule(name);
            if let Some(rule) = &rule {
                let open = alt
                    .iter()
                    .position(|t| t.start == top[at + 1].start)
                    .unwrap_or(0);
                self.apply(rule, alt, open, None);
            }
            // top[at + 2] is the matching `)`, as `top` holds depth 0 only.
            let next = at + 3;
            match top.get(next).map(|t| t.kind) {
                None => {
                    if rule.is_none() && body {
                        self.health
                            .unknown_macros
                            .push(String::from_utf8_lossy(name).into_owned());
                    }
                    return (top.len(), false);
                }
                Some(TK::Ident | TK::Punct(b'*')) => {
                    start = next;
                    type_macro = rule.is_none() && at == 0;
                }
                _ => return (top.len(), false),
            }
        }
    }

    /// The name declared by a function header: the first identifier
    /// directly followed by `(` that is neither an attribute nor a keyword.
    fn function_name(&mut self, top: &[Tok]) -> Option<Tok> {
        for (i, t) in top.iter().enumerate() {
            if t.kind != TK::Ident || top.get(i + 1).map(|n| n.kind) != Some(TK::Punct(b'(')) {
                continue;
            }
            let text = self.text(t);
            if rules::paren_attribute(text) {
                continue;
            }
            if rules::keyword(text) {
                return None;
            }
            // `NAME(a)(b) {` builds the function name with a macro.
            if top.get(i + 3).map(|n| n.kind) == Some(TK::Punct(b'(')) {
                self.health
                    .unknown_macros
                    .push(String::from_utf8_lossy(text).into_owned());
                return None;
            }
            return Some(*t);
        }
        None
    }

    /// A statement at file scope that ended with `;`.
    fn statement(&mut self, alt: &[Tok]) {
        let top: Vec<Tok> = alt.iter().copied().filter(|t| t.depth == 0).collect();
        let (start, type_macro) = self.leading_invocations(alt, &top, false);
        let Some(first) = top.get(start) else {
            return;
        };
        let from = alt.iter().position(|t| t.start == first.start).unwrap_or(0);
        let alt = &alt[from..];
        let top = &top[start..];
        let mut at = 0;
        while at < top.len() && top[at].kind == TK::Ident && rules::specifier(self.text(&top[at])) {
            if self.is(&top[at], b"extern") {
                return;
            }
            at += 1;
        }
        let typedef = top.get(at).is_some_and(|t| self.is(t, b"typedef"));
        // `typedef DECLARE_BITMAP(name, bits);`
        if typedef
            && let Some(rule) = top.get(at + 1).and_then(|t| self.rule(self.text(t)))
            && let Some(open) = alt
                .iter()
                .position(|t| t.depth == 0 && t.kind == TK::Punct(b'('))
            && top.get(at + 2).is_some_and(|t| t.start == alt[open].start)
        {
            self.apply(&rule, alt, open, Some(DefKind::Typedef));
            return;
        }
        at += usize::from(typedef);
        // `struct tag MEMBERS;` where `MEMBERS` is a macro for `{ ... }`.
        if !typedef
            && top.len() == at + 3
            && matches!(self.text(&top[at]), b"struct" | b"union")
            && top[at + 1].kind == TK::Ident
            && top[at + 2].kind == TK::Ident
            && self.bodies.contains(&self.text(&top[at + 2]))
        {
            let kind = if self.is(&top[at], b"union") {
                DefKind::Union
            } else {
                DefKind::Struct
            };
            self.emit_tok(kind, &top[at + 1]);
            return;
        }
        if top.len() == at + 2
            && matches!(self.text(&top[at]), b"struct" | b"union" | b"enum")
            && top[at].kind == TK::Ident
        {
            return;
        }
        let mut segments = alt.split(|t| t.depth == 0 && t.kind == TK::Punct(b','));
        let Some(mut head) = segments.next() else {
            return;
        };
        if let Some(end) = head
            .iter()
            .position(|t| t.depth == 0 && t.kind == TK::Punct(b'='))
        {
            head = &head[..end];
        }
        let body = head
            .iter()
            .rposition(|t| t.depth == 0 && t.kind == TK::Body);
        let kind = if typedef {
            DefKind::Typedef
        } else {
            DefKind::Variable
        };
        if let Some(body) = body {
            head = &head[body + 1..];
        } else {
            let tokens = head
                .iter()
                .filter(|t| t.depth == 0 && t.kind != TK::Punct(b')'))
                .count();
            let bare = type_macro && !rules::bare_attribute(self.text(first));
            if tokens < 2 + usize::from(typedef) - usize::from(bare) {
                return;
            }
        }
        let bare = body.is_some() || type_macro;
        let Some((name, function)) = self.declarator(head, bare) else {
            return;
        };
        if function && !typedef {
            return;
        }
        let initialized = alt
            .iter()
            .any(|t| t.depth == 0 && t.kind == TK::Punct(b'='));
        if let Some(name) = name {
            let at = self.defs.len();
            self.emit_tok(kind, &name);
            if !typedef && !initialized && self.defs.len() > at {
                self.tentative.push(at);
            }
        }
        for segment in segments {
            let end = segment
                .iter()
                .position(|t| t.depth == 0 && t.kind == TK::Punct(b'='))
                .unwrap_or(segment.len());
            if let Some((Some(name), function)) = self.declarator(&segment[..end], true)
                && (!function || typedef)
            {
                self.emit_tok(kind, &name);
            }
        }
    }

    /// The name one declarator declares and whether it has a function type.
    /// `bare` allows a declarator with no type before the name, as after a
    /// comma. `None` means the text is not a declaration.
    fn declarator(&self, seg: &[Tok], mut bare: bool) -> Option<(Option<Tok>, bool)> {
        // The first parenthesis that is not an attribute's decides the form.
        for (i, t) in seg.iter().enumerate() {
            if t.depth != 0 || t.kind != TK::Punct(b'(') {
                continue;
            }
            let before = i
                .checked_sub(1)
                .map(|b| seg[b])
                .filter(|b| b.kind == TK::Ident);
            if let Some(before) = before
                && rules::paren_attribute(self.text(&before))
            {
                // `typeof(…) name`: the operator is the whole type.
                // So is `_Atomic(…)`.
                let operator = self.text(&before);
                bare |= operator == b"_Atomic" || operator.windows(6).any(|w| w == b"typeof");
                continue;
            }
            let close = seg[i + 1..]
                .iter()
                .position(|n| n.depth == 0)
                .map_or(seg.len(), |n| i + 1 + n);
            let after = seg.get(close + 1).filter(|n| n.depth == 0).map(|n| n.kind);
            let pointer = matches!(seg.get(i + 1).map(|n| n.kind), Some(TK::Punct(b'*' | b'^')));
            // `(*name)(…)`, `(*name[n])(…)`, `(*name)[n]` and `(name)(…)`.
            if pointer || after == Some(TK::Punct(b'(')) {
                let mut name = None;
                let mut function = !pointer;
                for inner in &seg[i + 1..close] {
                    if inner.depth > 1 {
                        continue;
                    }
                    match inner.kind {
                        TK::Ident => name = Some(*inner),
                        TK::Punct(b'(') => {
                            function = name.is_some();
                            break;
                        }
                        TK::Punct(b'[') => break,
                        _ => {}
                    }
                }
                return Some((name, function));
            }
            // `TYPE_MACRO(…) name`: the macro builds the type. Nothing but
            // specifiers may stand before such a macro.
            let leads = seg[..i.saturating_sub(1)].iter().all(|t| {
                t.kind == TK::Ident
                    && (rules::specifier(self.text(t)) || self.text(t) == b"typedef")
            });
            if after == Some(TK::Ident) && before.is_some() && leads {
                bare = true;
                continue;
            }
            let before = before?;
            let text = self.text(&before);
            // A prototype, a function typedef, or a macro invocation.
            return Some(((!rules::keyword(text)).then_some(before), true));
        }
        // No parentheses: `type name`, `type *name`, `name` after a comma,
        // each with attributes around.
        let mut idents = Vec::new();
        let mut star = None;
        let mut iter = seg.iter().filter(|t| t.depth == 0).peekable();
        while let Some(t) = iter.next() {
            match t.kind {
                TK::Ident => {
                    let text = self.text(t);
                    let skip = iter.peek().is_some_and(|n| n.kind == TK::Punct(b'('))
                        || rules::bare_attribute(text)
                        || rules::qualifier(text)
                        || rules::specifier(text)
                        || text == b"typedef";
                    if !skip {
                        idents.push(*t);
                    }
                }
                TK::Punct(b'*') => star = Some(idents.len()),
                TK::Punct(b'[' | b':') => break,
                _ => {}
            }
        }
        // Unknown attributes are spelled `__like_this` or are macros in
        // capitals.
        let attribute = |t: &Tok| {
            let text = self.text(t);
            text.starts_with(b"__") || !text.iter().any(u8::is_ascii_lowercase)
        };
        // After the last `*` comes the name.
        if let Some(star) = star {
            if star == 0 && !bare {
                return None;
            }
            return Some((idents.get(star).copied(), false));
        }
        let mut at = 0;
        if !bare {
            let is_type = |t: &Tok| {
                let text = self.text(t);
                rules::primitive(text) || matches!(text, b"struct" | b"union" | b"enum")
            };
            // Attributes may stand before a type that is spelled out.
            while at + 1 < idents.len() && attribute(&idents[at]) && is_type(&idents[at + 1]) {
                at += 1;
            }
            match idents.get(at).map(|t| self.text(t)) {
                Some(b"struct" | b"union" | b"enum") => at += 2,
                Some(text) if rules::primitive(text) => {
                    while idents
                        .get(at)
                        .is_some_and(|t| rules::primitive(self.text(t)))
                    {
                        at += 1;
                    }
                }
                Some(_) => at += 1,
                None => return None,
            }
        }
        let name = idents.get(at)?;
        // What follows the name must be attributes; otherwise the guess
        // about the type was wrong and the last word is the name.
        if idents[at + 1..].iter().all(attribute) {
            Some((Some(*name), false))
        } else {
            Some((idents.last().copied(), false))
        }
    }
}

/// Chooses the state after `#endif` from the ends of the branches. The
/// nesting comes from the first branch that is not `#if 0`; unfinished
/// statements of the branches that agree with it are kept as alternatives.
fn merge(ends: Vec<(State, bool)>) -> State {
    let base = ends.iter().position(|(_, disabled)| !disabled).unwrap_or(0);
    let mut merged = ends[base].0.clone();
    for (i, (state, disabled)) in ends.iter().enumerate() {
        if i == base || *disabled || state.ctx != merged.ctx || state.paren != merged.paren {
            continue;
        }
        merged.overflow |= state.overflow;
        for alt in &state.alts {
            if merged.alts.len() < ALTERNATIVE_LIMIT && !merged.alts.contains(alt) {
                merged.alts.push(alt.clone());
            }
        }
    }
    merged
}
