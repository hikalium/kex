//! Conditions under which a line is compiled: the `#if` stack while
//! scanning, and a three-valued evaluator for the recorded expressions.

use crate::lex::{self, Directive, Item, Kind, Lexer};
use std::collections::HashMap;

/// One open `#if` … `#endif`.
#[derive(Clone, PartialEq, Eq, Debug)]
struct Frame {
    /// Expressions of the branches already closed in this group.
    prior: Vec<String>,
    /// Expression of the open branch, `None` inside `#else`.
    current: Option<String>,
    line: u32,
    /// The include guard of the whole file, left out of recorded conditions.
    guard: bool,
}

/// A directive the tracker could not pair up.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Unbalanced {
    pub line: u32,
    pub directive: &'static str,
}

/// What a conditional directive did to the stack.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Step {
    Open,
    Next,
    Close,
    /// Not a conditional directive, or one without a matching `#if`.
    None,
}

/// Follows `#if`, `#ifdef`, `#ifndef`, `#elif`, `#else` and `#endif`, and
/// names the condition of the current line by an index into [`Conds::table`].
#[derive(Default)]
pub struct Conds {
    frames: Vec<Frame>,
    /// Condition texts; index 0 is the empty, always-true condition.
    pub table: Vec<String>,
    ids: HashMap<String, u32>,
    current: u32,
    /// Whether the open branches can only be compiled as assembly.
    assembly: bool,
    pub unbalanced: Vec<Unbalanced>,
    /// Name of a leading `#ifndef` that may still turn out to be the guard.
    guard_candidate: Option<String>,
    seen_code: bool,
}

fn negate(expr: &str) -> String {
    if let Some(inner) = expr.strip_prefix('!')
        && is_call(inner)
    {
        return inner.to_string();
    }
    if is_call(expr) || expr.bytes().all(lex::is_ident) {
        format!("!{expr}")
    } else {
        format!("!({expr})")
    }
}

/// True for `name(…)` where the closing parenthesis ends the text.
fn is_call(expr: &str) -> bool {
    let Some(open) = expr.find('(') else {
        return false;
    };
    if open == 0 || !expr.as_bytes()[..open].iter().all(|&b| lex::is_ident(b)) {
        return false;
    }
    let mut depth = 0;
    for (i, b) in expr.bytes().enumerate().skip(open) {
        match b {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return i + 1 == expr.len();
                }
            }
            _ => {}
        }
    }
    false
}

/// Wraps `expr` in parentheses when joining it with `&&` would change its
/// meaning.
fn conjunct(expr: &str) -> String {
    let mut depth = 0;
    let bytes = expr.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => depth -= 1,
            b'|' if depth == 0 && bytes.get(i + 1) == Some(&b'|') => return format!("({expr})"),
            b'?' if depth == 0 => return format!("({expr})"),
            _ => {}
        }
    }
    expr.to_string()
}

/// Rewrites `defined X` as `defined(X)` and removes other spacing
/// differences, so the same test always has the same text.
fn normalize(body: &[u8]) -> String {
    let text = lex::clean(body);
    let mut out = String::new();
    let mut rest = text.as_str();
    while let Some(at) = rest.find("defined") {
        let before_ok = at == 0 || !lex::is_ident(rest.as_bytes()[at - 1]);
        let after = &rest[at + 7..];
        out.push_str(&rest[..at + 7]);
        rest = after;
        // `undefined` and `defined_x` are other names.
        let after_ok = !after.bytes().next().is_some_and(lex::is_ident);
        if !before_ok || !after_ok {
            continue;
        }
        let trimmed = after.trim_start();
        if trimmed.starts_with('(') {
            // `defined (X)` and `defined( X )` become `defined(X)`.
            if let Some(close) = trimmed.find(')') {
                let name = trimmed[1..close].trim();
                if !name.is_empty() && name.bytes().all(lex::is_ident) {
                    out.push('(');
                    out.push_str(name);
                    out.push(')');
                    rest = &trimmed[close + 1..];
                }
            }
        } else {
            let len = trimmed.bytes().take_while(|&b| lex::is_ident(b)).count();
            if len > 0 {
                out.push('(');
                out.push_str(&trimmed[..len]);
                out.push(')');
                rest = &trimmed[len..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn first_ident(body: &[u8]) -> String {
    let mut lexer = Lexer::new(body);
    match lexer.next() {
        Some(Item::Token(token)) if token.kind == Kind::Ident => {
            String::from_utf8_lossy(lexer.text(&token)).into_owned()
        }
        _ => String::new(),
    }
}

impl Conds {
    pub fn new() -> Self {
        let mut conds = Self::default();
        conds.table.push(String::new());
        conds.ids.insert(String::new(), 0);
        conds
    }

    /// Index of the condition of the code that follows.
    pub fn current(&self) -> u32 {
        self.current
    }

    pub fn depth(&self) -> usize {
        self.frames.len()
    }

    /// Tells the tracker that code was seen, which ends the search for an
    /// include guard.
    pub fn code(&mut self) {
        self.seen_code = true;
        self.guard_candidate = None;
    }

    /// True when the open branches can only be compiled as assembly, so the
    /// text is not C.
    pub fn assembly(&self) -> bool {
        self.assembly
    }

    /// True when the innermost open branch is `#if 0`.
    pub fn disabled(&self) -> bool {
        self.frames
            .last()
            .is_some_and(|frame| frame.current.as_deref() == Some("0"))
    }

    /// Recomputes what depends on the open branches, after they changed.
    fn refresh(&mut self) {
        const NAMES: [&str; 2] = ["defined(__ASSEMBLY__)", "defined(__ASSEMBLER__)"];
        self.assembly = self.frames.iter().any(|frame| match &frame.current {
            Some(current) => NAMES.contains(&current.as_str()),
            None => frame.prior.iter().any(|prior| {
                prior
                    .strip_prefix('!')
                    .is_some_and(|rest| NAMES.contains(&rest))
            }),
        });
        let mut parts = Vec::new();
        for frame in &self.frames {
            if frame.guard {
                continue;
            }
            for prior in &frame.prior {
                parts.push(conjunct(&negate(prior)));
            }
            if let Some(current) = &frame.current {
                parts.push(conjunct(current));
            }
        }
        let text = parts.join(" && ");
        self.current = match self.ids.get(&text) {
            Some(&id) => id,
            None => {
                let id = self.table.len() as u32;
                self.table.push(text.clone());
                self.ids.insert(text, id);
                id
            }
        };
    }

    /// Applies one directive. `#define` is passed too, so the include guard
    /// can be recognized.
    pub fn directive(&mut self, directive: &Directive) -> Step {
        let name = directive.name;
        let step = match name {
            b"if" | b"ifdef" | b"ifndef" => {
                let expr = match name {
                    b"if" => normalize(directive.body),
                    b"ifdef" => format!("defined({})", first_ident(directive.body)),
                    _ => format!("!defined({})", first_ident(directive.body)),
                };
                if self.frames.is_empty()
                    && !self.seen_code
                    && let Some(guard) = expr.strip_prefix("!defined(")
                    && let Some(guard) = guard.strip_suffix(')')
                    && guard.bytes().all(lex::is_ident)
                {
                    self.guard_candidate = Some(guard.to_string());
                }
                self.frames.push(Frame {
                    prior: Vec::new(),
                    current: Some(expr),
                    line: directive.line,
                    guard: false,
                });
                Step::Open
            }
            b"elif" | b"elifdef" | b"elifndef" | b"else" => {
                let Some(frame) = self.frames.last_mut() else {
                    self.unbalanced.push(Unbalanced {
                        line: directive.line,
                        directive: if name == b"else" { "else" } else { "elif" },
                    });
                    return Step::None;
                };
                frame.guard = false;
                if let Some(current) = frame.current.take() {
                    frame.prior.push(current);
                }
                frame.current = match name {
                    b"elif" => Some(normalize(directive.body)),
                    b"elifdef" => Some(format!("defined({})", first_ident(directive.body))),
                    b"elifndef" => Some(format!("!defined({})", first_ident(directive.body))),
                    _ => None,
                };
                Step::Next
            }
            b"endif" => {
                if self.frames.pop().is_none() {
                    self.unbalanced.push(Unbalanced {
                        line: directive.line,
                        directive: "endif",
                    });
                    return Step::None;
                }
                Step::Close
            }
            b"define" => {
                if let Some(guard) = self.guard_candidate.take()
                    && guard == first_ident(directive.body)
                    && let [frame] = self.frames.as_mut_slice()
                {
                    frame.guard = true;
                    self.refresh();
                }
                self.seen_code = true;
                return Step::None;
            }
            _ => {
                if name != b"pragma" {
                    self.seen_code = true;
                }
                return Step::None;
            }
        };
        if !(step == Step::Open && self.guard_candidate.is_some()) {
            self.guard_candidate = None;
        }
        self.seen_code = true;
        self.refresh();
        step
    }

    /// Records every `#if` still open at the end of the file.
    pub fn finish(&mut self) {
        for frame in &self.frames {
            self.unbalanced.push(Unbalanced {
                line: frame.line,
                directive: "if",
            });
        }
    }
}

/// How a name is defined when a condition is evaluated.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Macro {
    Undefined,
    /// Defined; the value is known when it is an integer.
    Defined(Option<i64>),
    /// The scanner cannot tell, as for a macro defined in another header.
    Unknown,
}

/// Evaluates a recorded condition. `Some(true)` and `Some(false)` are
/// certain; `None` means it depends on a name `lookup` does not know.
pub fn eval(cond: &str, lookup: &dyn Fn(&str) -> Macro) -> Option<bool> {
    if cond.is_empty() {
        return Some(true);
    }
    let mut tokens = Vec::new();
    let mut lexer = Lexer::new(cond.as_bytes());
    for item in &mut lexer {
        if let Item::Token(token) = item {
            // The lexer reads bytes, so it cuts a character outside ASCII
            // into pieces; no expression holds one outside a literal.
            let text = cond.get(token.start as usize..token.end as usize)?;
            tokens.push((token.kind, text));
        }
    }
    let mut parser = Parser {
        tokens: &tokens,
        at: 0,
        lookup,
        bad: false,
        depth: 0,
    };
    let value = parser.ternary();
    if parser.bad || parser.at != tokens.len() {
        return None;
    }
    value.map(|v| v != 0)
}

struct Parser<'a> {
    tokens: &'a [(Kind, &'a str)],
    at: usize,
    lookup: &'a dyn Fn(&str) -> Macro,
    bad: bool,
    depth: u32,
}

/// Parentheses, unary operators and `?:` nested deeper than this are not
/// read: the parser recurses, and the text comes from a source file.
const MAX_DEPTH: u32 = 200;

fn number(text: &str) -> Option<i64> {
    let digits = text.trim_end_matches(['u', 'U', 'l', 'L']);
    let (digits, radix) = if let Some(hex) = digits.strip_prefix("0x").or(digits.strip_prefix("0X"))
    {
        (hex, 16)
    } else if let Some(bin) = digits.strip_prefix("0b").or(digits.strip_prefix("0B")) {
        (bin, 2)
    } else if digits.len() > 1 && digits.starts_with('0') {
        (&digits[1..], 8)
    } else {
        (digits, 10)
    };
    // A number above the signed range would compare as a negative one.
    let value = u64::from_str_radix(digits, radix).ok()?;
    i64::try_from(value).ok()
}

impl Parser<'_> {
    fn peek(&self) -> &str {
        self.tokens.get(self.at).map_or("", |t| t.1)
    }

    fn eat(&mut self, text: &str) -> bool {
        if self.peek() == text {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn nested(&mut self, parse: fn(&mut Self) -> Option<i64>) -> Option<i64> {
        if self.depth == MAX_DEPTH {
            self.bad = true;
            return None;
        }
        self.depth += 1;
        let value = parse(self);
        self.depth -= 1;
        value
    }

    fn ternary(&mut self) -> Option<i64> {
        let cond = self.binary(0);
        if !self.eat("?") {
            return cond;
        }
        let yes = self.nested(Self::ternary);
        if !self.eat(":") {
            self.bad = true;
        }
        let no = self.nested(Self::ternary);
        match cond {
            Some(0) => no,
            Some(_) => yes,
            None if yes == no => yes,
            None => None,
        }
    }

    fn binary(&mut self, min: u8) -> Option<i64> {
        let mut left = self.unary();
        loop {
            let op = self.peek();
            let level = match op {
                "||" => 1,
                "&&" => 2,
                "|" => 3,
                "^" => 4,
                "&" => 5,
                "==" | "!=" => 6,
                "<" | ">" | "<=" | ">=" => 7,
                "<<" | ">>" => 8,
                "+" | "-" => 9,
                "*" | "/" | "%" => 10,
                _ => return left,
            };
            if level < min {
                return left;
            }
            let op = op.to_string();
            self.at += 1;
            let right = self.binary(level + 1);
            left = match (op.as_str(), left, right) {
                ("||", Some(l), _) if l != 0 => Some(1),
                ("||", _, Some(r)) if r != 0 => Some(1),
                ("||", Some(_), Some(_)) => Some(0),
                ("&&", Some(0), _) | ("&&", _, Some(0)) => Some(0),
                ("&&", Some(_), Some(_)) => Some(1),
                ("||" | "&&", _, _) => None,
                (_, Some(l), Some(r)) => match op.as_str() {
                    "|" => Some(l | r),
                    "^" => Some(l ^ r),
                    "&" => Some(l & r),
                    "==" => Some((l == r) as i64),
                    "!=" => Some((l != r) as i64),
                    "<" => Some((l < r) as i64),
                    ">" => Some((l > r) as i64),
                    "<=" => Some((l <= r) as i64),
                    ">=" => Some((l >= r) as i64),
                    "<<" => u32::try_from(r).ok().and_then(|r| l.checked_shl(r)),
                    ">>" => u32::try_from(r).ok().and_then(|r| l.checked_shr(r)),
                    "+" => l.checked_add(r),
                    "-" => l.checked_sub(r),
                    "*" => l.checked_mul(r),
                    "/" => l.checked_div(r),
                    _ => l.checked_rem(r),
                },
                _ => None,
            };
        }
    }

    fn unary(&mut self) -> Option<i64> {
        if self.eat("!") {
            return self.nested(Self::unary).map(|v| (v == 0) as i64);
        }
        if self.eat("-") {
            return self.nested(Self::unary).and_then(i64::checked_neg);
        }
        if self.eat("+") {
            return self.nested(Self::unary);
        }
        if self.eat("~") {
            return self.nested(Self::unary).map(|v| !v);
        }
        if self.eat("(") {
            let value = self.nested(Self::ternary);
            if !self.eat(")") {
                self.bad = true;
            }
            return value;
        }
        let Some(&(kind, text)) = self.tokens.get(self.at) else {
            self.bad = true;
            return None;
        };
        self.at += 1;
        match kind {
            Kind::Number => number(text),
            Kind::Ident if self.peek() == "(" => {
                self.at += 1;
                let start = self.at;
                let mut depth = 1;
                while depth > 0 {
                    match self.peek() {
                        "(" => depth += 1,
                        ")" => depth -= 1,
                        "" => {
                            self.bad = true;
                            return None;
                        }
                        _ => {}
                    }
                    self.at += 1;
                }
                let args = &self.tokens[start..self.at - 1];
                let [(Kind::Ident, arg)] = args else {
                    return None;
                };
                let module = format!("{arg}_MODULE");
                let defined = |name: &str| match (self.lookup)(name) {
                    Macro::Undefined => Some(false),
                    Macro::Defined(_) => Some(true),
                    Macro::Unknown => None,
                };
                let either = |a: Option<bool>, b: Option<bool>| match (a, b) {
                    (Some(true), _) | (_, Some(true)) => Some(true),
                    (Some(false), Some(false)) => Some(false),
                    _ => None,
                };
                let value = match text {
                    "defined" => defined(arg),
                    "IS_ENABLED" => either(defined(arg), defined(&module)),
                    "IS_BUILTIN" => defined(arg),
                    "IS_MODULE" => defined(&module),
                    "IS_REACHABLE" => either(
                        defined(arg),
                        match (defined(&module), defined("MODULE")) {
                            (Some(a), Some(b)) => Some(a && b),
                            (Some(false), _) | (_, Some(false)) => Some(false),
                            _ => None,
                        },
                    ),
                    _ => None,
                };
                value.map(i64::from)
            }
            Kind::Ident => match (self.lookup)(text) {
                // An identifier that is not a macro is 0 in `#if`.
                Macro::Undefined => Some(0),
                Macro::Defined(value) => value,
                Macro::Unknown => None,
            },
            _ => {
                if kind != Kind::Char {
                    self.bad = true;
                }
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(name: &str) -> Macro {
        match name {
            "CONFIG_SMP" | "CONFIG_64BIT" => Macro::Defined(Some(1)),
            "CONFIG_NR_CPUS" => Macro::Defined(Some(64)),
            "CONFIG_FOO_MODULE" => Macro::Defined(Some(1)),
            _ if name.starts_with("CONFIG_") => Macro::Undefined,
            "MODULE" => Macro::Undefined,
            _ => Macro::Unknown,
        }
    }

    #[test]
    fn evaluates_with_three_values() {
        assert_eq!(eval("", &config), Some(true));
        // A number above the signed range is not taken for a negative one.
        assert_eq!(eval("0x8000000000000000UL > 0", &config), None);
        assert_eq!(eval("0x7fffffffffffffffUL > 0", &config), Some(true));
        assert_eq!(eval("defined(CONFIG_SMP)", &config), Some(true));
        assert_eq!(eval("!defined(CONFIG_SMP)", &config), Some(false));
        assert_eq!(
            eval("defined(CONFIG_UP) || defined(__FOO__)", &config),
            None
        );
        assert_eq!(
            eval("defined(CONFIG_UP) && defined(__FOO__)", &config),
            Some(false)
        );
        assert_eq!(
            eval("defined(CONFIG_SMP) || defined(__FOO__)", &config),
            Some(true)
        );
        assert_eq!(
            eval("CONFIG_NR_CPUS > 32 && CONFIG_NR_CPUS <= 0x40", &config),
            Some(true)
        );
        assert_eq!(eval("IS_ENABLED(CONFIG_FOO)", &config), Some(true));
        assert_eq!(eval("IS_BUILTIN(CONFIG_FOO)", &config), Some(false));
        assert_eq!(eval("IS_REACHABLE(CONFIG_FOO)", &config), Some(false));
        assert_eq!(eval("BITS_PER_LONG == 64", &config), None);
        assert_eq!(eval("CONFIG_UNSET", &config), Some(false));
        assert_eq!(eval("0", &config), Some(false));
        assert_eq!(eval("(1 ? 2 : 0) == 2", &config), Some(true));
        assert_eq!(eval("1 +", &config), None);
        assert_eq!(eval("1 / 0", &config), None);
    }

    #[test]
    fn text_that_is_not_ascii_is_unknown() {
        assert_eq!(eval("\u{e9}", &config), None);
        assert_eq!(eval("defined(CONFIG_SMP) || \u{fffd}", &config), None);
        assert_eq!(eval("'\u{e9}' || defined(CONFIG_SMP)", &config), Some(true));
    }

    #[test]
    fn deep_nesting_is_unknown() {
        for open in ["(", "!", "1 ? ", "f(1) + ("] {
            assert_eq!(eval(&open.repeat(200_000), &config), None, "{open}");
        }
        let nested = format!("{}1{}", "(".repeat(100), ")".repeat(100));
        assert_eq!(eval(&nested, &config), Some(true));
    }

    #[test]
    fn normalizes_defined() {
        assert_eq!(
            normalize(b" defined  FOO && !defined ( BAR ) /* x */"),
            "defined(FOO) && !defined(BAR)"
        );
        assert_eq!(normalize(b" A \\\n || B"), "A || B");
        assert_eq!(normalize(b"defined_x FOO"), "defined_x FOO");
        assert_eq!(negate("defined(A)"), "!defined(A)");
        assert_eq!(negate("!defined(A)"), "defined(A)");
        assert_eq!(negate("A || B"), "!(A || B)");
        assert_eq!(conjunct("A || B"), "(A || B)");
        assert_eq!(conjunct("f(A || B)"), "f(A || B)");
    }
}
