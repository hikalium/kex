//! Evaluates a preprocessor condition against one kernel `.config`.
//!
//! This is written separately from the scanner on purpose: the check that
//! "the recorded condition is true for a definition the compiler saw" should
//! not share code with the thing it checks.

use std::collections::HashMap;
use std::io::{self, BufRead};

/// The options of one `.config`.
#[derive(Default)]
pub struct Config {
    values: HashMap<String, String>,
}

pub enum Symbol {
    Undefined,
    /// Defined; the value is known when it is a number.
    Defined(Option<i64>),
    Unknown,
}

impl Config {
    pub fn read(input: impl BufRead) -> io::Result<Self> {
        let mut values = HashMap::new();
        for line in input.lines() {
            let line = line?;
            if let Some((key, value)) = line.split_once('=')
                && key.starts_with("CONFIG_")
            {
                values.insert(key.to_string(), value.to_string());
            }
        }
        Ok(Config { values })
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// What include/generated/autoconf.h says about a name when vmlinux is
    /// built: `=y` defines CONFIG_X as 1, `=m` defines CONFIG_X_MODULE, and
    /// an option that is not set defines nothing. Names outside CONFIG_ are
    /// unknown, apart from the two the build itself fixes.
    pub fn symbol(&self, name: &str) -> Symbol {
        match name {
            "__KERNEL__" => return Symbol::Defined(Some(1)),
            "MODULE" => return Symbol::Undefined,
            _ if !name.starts_with("CONFIG_") => return Symbol::Unknown,
            _ => {}
        }
        match self.values.get(name).map(String::as_str) {
            Some("y") => Symbol::Defined(Some(1)),
            Some("m") => Symbol::Undefined,
            Some("n") => Symbol::Undefined,
            Some(value) => Symbol::Defined(number(value)),
            None => match name.strip_suffix("_MODULE") {
                Some(base) if self.values.get(base).is_some_and(|v| v == "m") => {
                    Symbol::Defined(Some(1))
                }
                _ => Symbol::Undefined,
            },
        }
    }
}

/// A value that signed arithmetic gets right. A larger one is unknown
/// rather than negative.
fn signed(value: u64) -> Option<i64> {
    i64::try_from(value).ok()
}

fn number(text: &str) -> Option<i64> {
    let digits = text.trim_end_matches(['u', 'U', 'l', 'L']);
    if let Some(hex) = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        u64::from_str_radix(hex, 16).ok().and_then(signed)
    } else if digits.len() > 1 && digits.starts_with('0') {
        u64::from_str_radix(&digits[1..], 8).ok().and_then(signed)
    } else {
        digits.parse::<u64>().ok().and_then(signed)
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Ident(String),
    Number(Option<i64>),
    Punct(&'static str),
}

const PUNCT: [&str; 25] = [
    "||", "&&", "==", "!=", "<=", ">=", "<<", ">>", "(", ")", "!", "~", "<", ">", "+", "-", "*",
    "/", "%", "&", "|", "^", "?", ":", ",",
];

fn tokens(text: &str) -> Option<Vec<Token>> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_whitespace() || c == b'\\' {
            i += 1;
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            out.push(Token::Ident(text[start..i].to_string()));
        } else if c.is_ascii_digit() {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'.') {
                i += 1;
            }
            out.push(Token::Number(number(&text[start..i])));
        } else if c == b'\'' || c == b'"' {
            // A character or string constant: its value does not matter here.
            i += 1;
            while i < bytes.len() && bytes[i] != c {
                i += if bytes[i] == b'\\' { 2 } else { 1 };
            }
            i += 1;
            out.push(Token::Number(None));
        } else {
            let p = PUNCT.iter().find(|p| text[i..].starts_with(**p))?;
            out.push(Token::Punct(p));
            i += p.len();
        }
    }
    Some(out)
}

struct Parser<'a> {
    tokens: Vec<Token>,
    at: usize,
    config: &'a Config,
    depth: u32,
}

/// Parentheses, unary operators and `?:` nested deeper than this are not
/// read: the parser recurses, and the text comes from a source file.
const MAX_DEPTH: u32 = 200;

type Value = Option<i64>;

fn truth(v: Value) -> Option<bool> {
    v.map(|v| v != 0)
}

fn and(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), Some(true)) => Some(true),
        _ => None,
    }
}

fn or(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), Some(false)) => Some(false),
        _ => None,
    }
}

fn int(b: Option<bool>) -> Value {
    b.map(i64::from)
}

fn level(op: &str) -> Option<u8> {
    Some(match op {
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
        _ => return None,
    })
}

fn apply(op: &str, a: Value, b: Value) -> Value {
    match op {
        "||" => return int(or(truth(a), truth(b))),
        "&&" => return int(and(truth(a), truth(b))),
        _ => {}
    }
    let (a, b) = (a?, b?);
    Some(match op {
        "|" => a | b,
        "^" => a ^ b,
        "&" => a & b,
        "==" => (a == b).into(),
        "!=" => (a != b).into(),
        "<" => (a < b).into(),
        ">" => (a > b).into(),
        "<=" => (a <= b).into(),
        ">=" => (a >= b).into(),
        "<<" => a.checked_shl(u32::try_from(b).ok()?)?,
        ">>" => a.checked_shr(u32::try_from(b).ok()?)?,
        "+" => a.wrapping_add(b),
        "-" => a.wrapping_sub(b),
        "*" => a.wrapping_mul(b),
        "/" => a.checked_div(b)?,
        "%" => a.checked_rem(b)?,
        _ => return None,
    })
}

/// `Err` means the text is not an expression we can read.
impl Parser<'_> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at)
    }

    fn eat(&mut self, p: &str) -> bool {
        let hit = matches!(self.peek(), Some(Token::Punct(q)) if *q == p);
        self.at += usize::from(hit);
        hit
    }

    fn expect(&mut self, p: &str) -> Result<(), ()> {
        if self.eat(p) { Ok(()) } else { Err(()) }
    }

    fn ident(&mut self) -> Result<String, ()> {
        match self.tokens.get(self.at) {
            Some(Token::Ident(name)) => {
                self.at += 1;
                Ok(name.clone())
            }
            _ => Err(()),
        }
    }

    fn defined(&self, name: &str) -> Option<bool> {
        match self.config.symbol(name) {
            Symbol::Undefined => Some(false),
            Symbol::Defined(_) => Some(true),
            Symbol::Unknown => None,
        }
    }

    fn nested(&mut self, parse: fn(&mut Self) -> Result<Value, ()>) -> Result<Value, ()> {
        if self.depth == MAX_DEPTH {
            return Err(());
        }
        self.depth += 1;
        let value = parse(self);
        self.depth -= 1;
        value
    }

    fn ternary(&mut self) -> Result<Value, ()> {
        let test = self.binary(1)?;
        if !self.eat("?") {
            return Ok(test);
        }
        let yes = self.nested(Self::ternary)?;
        self.expect(":")?;
        let no = self.nested(Self::ternary)?;
        Ok(match truth(test) {
            Some(true) => yes,
            Some(false) => no,
            None if yes.is_some() && yes == no => yes,
            None => None,
        })
    }

    fn binary(&mut self, min: u8) -> Result<Value, ()> {
        let mut left = self.unary()?;
        while let Some(Token::Punct(op)) = self.peek() {
            let op = *op;
            let Some(l) = level(op).filter(|l| *l >= min) else {
                break;
            };
            self.at += 1;
            let right = self.binary(l + 1)?;
            left = apply(op, left, right);
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<Value, ()> {
        if self.eat("!") {
            return Ok(int(truth(self.nested(Self::unary)?).map(|b| !b)));
        }
        if self.eat("~") {
            return Ok(self.nested(Self::unary)?.map(|v| !v));
        }
        if self.eat("-") {
            return Ok(self.nested(Self::unary)?.map(i64::wrapping_neg));
        }
        if self.eat("+") {
            return self.nested(Self::unary);
        }
        if self.eat("(") {
            let v = self.nested(Self::ternary)?;
            self.expect(")")?;
            return Ok(v);
        }
        match self.tokens.get(self.at).cloned() {
            Some(Token::Number(v)) => {
                self.at += 1;
                Ok(v)
            }
            Some(Token::Ident(name)) => {
                self.at += 1;
                self.name(&name)
            }
            _ => Err(()),
        }
    }

    fn name(&mut self, name: &str) -> Result<Value, ()> {
        if name == "defined" {
            let parens = self.eat("(");
            let arg = self.ident()?;
            if parens {
                self.expect(")")?;
            }
            return Ok(int(self.defined(&arg)));
        }
        if !matches!(self.peek(), Some(Token::Punct("("))) {
            // In #if, a name that is not a macro counts as 0.
            return Ok(match self.config.symbol(name) {
                Symbol::Undefined => Some(0),
                Symbol::Defined(v) => v,
                Symbol::Unknown => None,
            });
        }
        let helper = matches!(
            name,
            "IS_ENABLED" | "IS_BUILTIN" | "IS_MODULE" | "IS_REACHABLE"
        );
        if helper
            && let Some(Token::Ident(arg)) = self.tokens.get(self.at + 1).cloned()
            && matches!(self.tokens.get(self.at + 2), Some(Token::Punct(")")))
        {
            self.at += 3;
            let built_in = self.defined(&arg);
            let module = self.defined(&format!("{arg}_MODULE"));
            let v = match name {
                "IS_ENABLED" => or(built_in, module),
                "IS_BUILTIN" => built_in,
                "IS_MODULE" => module,
                _ => or(built_in, and(module, self.defined("MODULE"))),
            };
            return Ok(int(v));
        }
        // Any other macro call: skip its arguments, the value is unknown.
        let mut depth = 0;
        loop {
            match self.peek() {
                Some(Token::Punct("(")) => depth += 1,
                Some(Token::Punct(")")) => depth -= 1,
                Some(_) => {}
                None => return Err(()),
            }
            self.at += 1;
            if depth == 0 {
                return Ok(None);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    True,
    False,
    /// Depends on something the `.config` does not decide.
    Unknown,
    /// Not an expression this evaluator can read.
    Unreadable,
}

/// An empty condition is true.
pub fn eval(cond: &str, config: &Config) -> Verdict {
    if cond.trim().is_empty() {
        return Verdict::True;
    }
    let Some(tokens) = tokens(cond) else {
        return Verdict::Unreadable;
    };
    let mut parser = Parser {
        tokens,
        at: 0,
        config,
        depth: 0,
    };
    match parser.ternary() {
        Ok(v) if parser.at == parser.tokens.len() => match truth(v) {
            Some(true) => Verdict::True,
            Some(false) => Verdict::False,
            None => Verdict::Unknown,
        },
        _ => Verdict::Unreadable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Verdict::*;

    fn config() -> Config {
        Config::read(
            "# CONFIG_NUMA is not set\nCONFIG_SMP=y\nCONFIG_EXT4_FS=m\nCONFIG_NR_CPUS=64\n\
             CONFIG_HZ=0x3e8\nCONFIG_CMDLINE=\"quiet\"\nNOT_CONFIG=y\n"
                .as_bytes(),
        )
        .unwrap()
    }

    #[test]
    fn config_options() {
        let c = config();
        assert_eq!(c.len(), 5);
        let cases = [
            ("", True),
            ("defined(CONFIG_SMP)", True),
            ("defined CONFIG_SMP", True),
            ("!defined(CONFIG_SMP)", False),
            ("defined(CONFIG_NUMA)", False),
            ("defined(CONFIG_NEVER_HEARD_OF)", False),
            ("CONFIG_SMP", True),
            ("CONFIG_NUMA", False),
            ("defined(CONFIG_EXT4_FS)", False),
            ("defined(CONFIG_EXT4_FS_MODULE)", True),
            ("IS_ENABLED(CONFIG_EXT4_FS)", True),
            ("IS_BUILTIN(CONFIG_EXT4_FS)", False),
            ("IS_MODULE(CONFIG_EXT4_FS)", True),
            ("IS_REACHABLE(CONFIG_EXT4_FS)", False),
            ("IS_REACHABLE(CONFIG_SMP)", True),
            ("IS_ENABLED(CONFIG_NUMA)", False),
            ("CONFIG_NR_CPUS > 32 && CONFIG_HZ == 1000", True),
            ("CONFIG_NR_CPUS <= 32", False),
            ("defined(CONFIG_CMDLINE)", True),
            ("(defined(CONFIG_SMP)) && (!(defined(CONFIG_NUMA)))", True),
            ("defined(CONFIG_SMP) ? 0 : 1", False),
            ("1 << 2 == 4 && 7 % 4 == 3 && -1 < 0 && ~0 != 0", True),
            ("0", False),
            ("010 == 8 && 0x10UL == 16", True),
        ];
        for (text, want) in cases {
            assert_eq!(eval(text, &c), want, "{text}");
        }
    }

    #[test]
    fn three_values() {
        let c = config();
        let cases = [
            ("defined(__x86_64__)", Unknown),
            ("BITS_PER_LONG == 64", Unknown),
            ("defined(__x86_64__) && defined(CONFIG_NUMA)", False),
            ("defined(__x86_64__) || defined(CONFIG_SMP)", True),
            ("defined(__x86_64__) || defined(CONFIG_NUMA)", Unknown),
            ("!defined(__ASSEMBLY__) && defined(CONFIG_SMP)", Unknown),
            ("GCC_VERSION >= 80000 && defined(CONFIG_NUMA)", False),
            ("__has_attribute(__fallthrough__)", Unknown),
            ("__has_attribute(a(b), c) || CONFIG_SMP", True),
            ("CONFIG_CMDLINE", Unknown),
            ("'a' == 97", Unknown),
            ("defined(__KERNEL__) && !defined(MODULE)", True),
            ("IS_ENABLED(SOMETHING_ELSE)", Unknown),
            ("1 / 0", Unknown),
        ];
        for (text, want) in cases {
            assert_eq!(eval(text, &c), want, "{text}");
        }
    }

    #[test]
    fn unreadable() {
        let c = config();
        for text in ["defined(", "&& 1", "1 1", "a @ b", "(1", "f(1"] {
            assert_eq!(eval(text, &c), Unreadable, "{text}");
        }
        for open in ["(", "!", "1 ? "] {
            assert_eq!(eval(&open.repeat(200_000), &c), Unreadable, "{open}");
        }
        let nested = format!("{}1{}", "(".repeat(100), ")".repeat(100));
        assert_eq!(eval(&nested, &c), True);
    }
}
