//! The Kbuild index of a commit: under which `CONFIG_` condition the
//! Makefiles compile each source file. `docs/format.md` describes the
//! layout.
//!
//! ```text
//! Kbuild table   <first path>\t<offset> <packed> <size>
//! bucket         <path>\t<arch>\t<condition>\t<makefile>\t<line>
//! ```
//!
//! The table has one row per bucket, sorted by path; the first row has the
//! empty path. All rules of a path are in the bucket of the last row whose
//! path is not greater.

use crate::defs::{fnv1a, parse_table_of};
use crate::index::valid_path;
use crate::site::{Location, number};

pub use crate::defs::{bucket_of, format_table_row};

/// Tag of the Kbuild table in a row of the release list.
pub const TAG: &str = "kbuild";

/// The architectures a rule can be for, as written in a bucket.
pub const ARCHES: [&str; 4] = ["x86_64", "arm64", "riscv64", "ppc64"];

/// In place of an architecture: the rule holds for each of [`ARCHES`].
pub const EVERY_ARCH: &str = "*";

/// One way a file gets compiled. A file is compiled when any of its rules
/// holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Rule<'a> {
    /// Path of the source file from the root of the tree.
    pub path: &'a str,
    /// One of [`ARCHES`], or [`EVERY_ARCH`].
    pub arch: &'static str,
    /// The condition on the file and on every directory above it; see
    /// [`eval`] for the syntax.
    pub condition: &'a str,
    /// The Makefile that names the object, and the line that does.
    pub makefile: &'a str,
    pub line: u64,
}

/// The spelling of `arch` that a [`Rule`] holds.
pub fn arch(arch: &str) -> Option<&'static str> {
    ARCHES
        .iter()
        .chain([&EVERY_ARCH])
        .find(|known| **known == arch)
        .copied()
}

/// True for text a condition can be: not empty, printable, without tabs or
/// line ends.
pub fn valid_condition(condition: &str) -> bool {
    !condition.is_empty() && condition.chars().all(|c| !c.is_control())
}

/// True when the builder starts a new bucket at `path`. About one path in
/// 128 starts a bucket; see [`crate::defs::starts_bucket`].
pub fn starts_bucket(path: &str) -> bool {
    fnv1a(path) >> 25 == 0
}

/// Reads a Kbuild table. `None` unless every row is well formed, the first
/// path is empty and the paths are sorted and distinct.
pub fn parse_table(text: &str) -> Option<Vec<(&str, Location)>> {
    parse_table_of(text, valid_path)
}

/// Reads a bucket. `None` unless every row is well formed and the rows are
/// sorted by path, architecture, condition, Makefile and line, without
/// repeats.
pub fn parse_bucket(text: &str) -> Option<Vec<Rule<'_>>> {
    let mut rows: Vec<Rule> = Vec::new();
    for line in text.lines() {
        let mut cols = line.split('\t');
        let (path, arch_name, condition) = (cols.next()?, cols.next()?, cols.next()?);
        let makefile = cols.next()?;
        let line = number(cols.next()?).filter(|&n| n != 0)?;
        let rule = Rule {
            path,
            arch: arch(arch_name)?,
            condition,
            makefile,
            line,
        };
        if cols.next().is_some()
            || !valid_path(path)
            || !valid_path(makefile)
            || !valid_condition(condition)
            || rows.last().is_some_and(|before| *before >= rule)
        {
            return None;
        }
        rows.push(rule);
    }
    (!rows.is_empty()).then_some(rows)
}

/// One row of a bucket.
pub fn format_rule(rule: &Rule) -> String {
    format!(
        "{}\t{}\t{}\t{}\t{}\n",
        rule.path, rule.arch, rule.condition, rule.makefile, rule.line
    )
}

/// Evaluates a condition when only some symbols are known. `value` gives a
/// symbol's value in a `.config` (`y`, `m`, `n` for a symbol that is not
/// set, or the text of a string or number), or `None` when it is not known.
/// The result is `None` when the known symbols do not decide it.
///
/// ```text
/// condition = and { " || " and }
/// and       = term { " && " term }
/// term      = "1" | "0"            always, never
///           | SYMBOL               y or m (for a string or number: not n)
///           | "!" SYMBOL           neither
///           | SYMBOL "=y" | SYMBOL "=m" | SYMBOL "!=y" | SYMBOL "!=m"
///           | SYMBOL "=" STRING | SYMBOL "!=" STRING
///           | "?(" text ")"        something that is not a CONFIG_ symbol
///           | "!" term | "(" condition ")"
/// ```
///
/// ```
/// use kex_format::kbuild::eval;
/// let value = |symbol: &str| match symbol {
///     "CONFIG_SMP" => Some("y"),
///     "CONFIG_X86_32" => Some("n"),
///     _ => None,
/// };
/// assert_eq!(eval("CONFIG_SMP && !CONFIG_X86_32", &value), Some(true));
/// assert_eq!(eval("CONFIG_NET && CONFIG_X86_32", &value), Some(false));
/// assert_eq!(eval("CONFIG_NET || CONFIG_X86_32", &value), None);
/// ```
pub fn eval<'v>(condition: &str, value: &dyn Fn(&str) -> Option<&'v str>) -> Option<bool> {
    let mut parser = Parser {
        rest: condition,
        value,
        depth: 0,
    };
    let result = parser.or()?;
    parser.rest.is_empty().then_some(result).flatten()
}

/// Nesting of parentheses and negations that [`eval`] follows.
const MAX_DEPTH: u32 = 64;

struct Parser<'a, 'v> {
    rest: &'a str,
    value: &'a dyn Fn(&str) -> Option<&'v str>,
    depth: u32,
}

/// The outer `Option` of every result is `None` for text that is not a
/// condition; the inner one is the three-valued answer.
impl Parser<'_, '_> {
    fn eat(&mut self, text: &str) -> bool {
        match self.rest.strip_prefix(text) {
            Some(rest) => {
                self.rest = rest;
                true
            }
            None => false,
        }
    }

    fn or(&mut self) -> Option<Option<bool>> {
        let mut all = self.and()?;
        while self.eat(" || ") {
            all = match (all, self.and()?) {
                (Some(true), _) | (_, Some(true)) => Some(true),
                (Some(false), Some(false)) => Some(false),
                _ => None,
            };
        }
        Some(all)
    }

    fn and(&mut self) -> Option<Option<bool>> {
        let mut all = self.term()?;
        while self.eat(" && ") {
            all = match (all, self.term()?) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (Some(true), Some(true)) => Some(true),
                _ => None,
            };
        }
        Some(all)
    }

    fn term(&mut self) -> Option<Option<bool>> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return None;
        }
        let result = if self.eat("?(") {
            // The text is free; it ends where its parentheses balance.
            let mut open = 1;
            let end = self.rest.bytes().position(|b| {
                open += i32::from(b == b'(') - i32::from(b == b')');
                open == 0
            })?;
            self.rest = &self.rest[end + 1..];
            None
        } else if self.eat("!") {
            self.term()?.map(|b| !b)
        } else if self.eat("(") {
            let inner = self.or()?;
            if !self.eat(")") {
                return None;
            }
            inner
        } else {
            self.symbol()?
        };
        self.depth -= 1;
        Some(result)
    }

    fn symbol(&mut self) -> Option<Option<bool>> {
        let end = self
            .rest
            .bytes()
            .position(|b| !(b.is_ascii_alphanumeric() || b == b'_'))
            .unwrap_or(self.rest.len());
        let (name, rest) = self.rest.split_at(end);
        self.rest = rest;
        if name.is_empty() {
            return None;
        }
        let negated = self.eat("!=");
        if !negated && !self.eat("=") {
            return Some(match name {
                "1" => Some(true),
                "0" => Some(false),
                _ => (self.value)(name).map(|v| v != "n"),
            });
        }
        let wanted = if self.eat("\"") {
            let (text, rest) = self.rest.split_once('"')?;
            self.rest = rest;
            text
        } else if self.eat("y") {
            "y"
        } else if self.eat("m") {
            "m"
        } else {
            return None;
        };
        Some((self.value)(name).map(|v| (v == wanted) != negated))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets_round_trip_and_reject_damage() {
        let rules = [
            Rule {
                path: "arch/x86/kernel/process_64.c",
                arch: "x86_64",
                condition: "!CONFIG_X86_32",
                makefile: "arch/x86/kernel/Makefile",
                line: 53,
            },
            Rule {
                path: "kernel/fork.c",
                arch: "*",
                condition: "1",
                makefile: "kernel/Makefile",
                line: 6,
            },
        ];
        let text: String = rules.iter().map(format_rule).collect();
        assert_eq!(parse_bucket(&text).unwrap(), rules);
        for bad in [
            "",
            "a.c\t*\t1\tMakefile\n",
            "a.c\t*\t1\tMakefile\t0\n",
            "a.c\t*\t1\tMakefile\t1\t\n",
            "a.c\tmips\t1\tMakefile\t1\n",
            "a.c\t*\t\tMakefile\t1\n",
            "/a.c\t*\t1\tMakefile\t1\n",
            "a.c\t*\t1\tMakefile\t1\na.c\t*\t1\tMakefile\t1\n",
            "b.c\t*\t1\tMakefile\t1\na.c\t*\t1\tMakefile\t1\n",
        ] {
            assert_eq!(parse_bucket(bad), None, "{bad:?}");
        }
        let table = "\t0 2 9\nkernel/fork.c\t2 2 9\n";
        let table = parse_table(table).unwrap();
        assert_eq!(bucket_of(&table, "kernel/exit.c").unwrap().offset, 0);
        assert_eq!(bucket_of(&table, "mm/slub.c").unwrap().offset, 2);
        assert_eq!(parse_table("\t0 2 9\n/a\t2 2 9\n"), None);
    }

    #[test]
    fn conditions_evaluate_with_unknown_symbols() {
        let value = |symbol: &str| match symbol {
            "Y" => Some("y"),
            "M" => Some("m"),
            "N" => Some("n"),
            "S" => Some("elf64"),
            _ => None,
        };
        for (condition, expected) in [
            ("1", Some(true)),
            ("0", Some(false)),
            ("Y", Some(true)),
            ("M", Some(true)),
            ("N", Some(false)),
            ("S", Some(true)),
            ("U", None),
            ("!Y", Some(false)),
            ("!N", Some(true)),
            ("!U", None),
            ("Y=y", Some(true)),
            ("M=y", Some(false)),
            ("M=m", Some(true)),
            ("M!=m", Some(false)),
            ("N!=y", Some(true)),
            ("U=m", None),
            ("S=\"elf64\"", Some(true)),
            ("S!=\"elf64\"", Some(false)),
            ("S=\"a b\"", Some(false)),
            ("Y && M && !N", Some(true)),
            ("Y && U", None),
            ("N && U", Some(false)),
            ("N || U", None),
            ("Y || U", Some(true)),
            ("N || Y && M", Some(true)),
            ("(N || Y) && N", Some(false)),
            ("?(ifdef (X) y) && N", Some(false)),
            ("?(ifdef (X) y) || Y", Some(true)),
            ("!?(x)", None),
            ("!(Y && M)", Some(false)),
            // Not conditions.
            ("", None),
            ("Y &&", None),
            ("Y && ", None),
            ("Y&&M", None),
            ("(Y", None),
            ("Y)", None),
            ("Y=n", None),
            ("S=\"elf64", None),
            ("?(x", None),
        ] {
            assert_eq!(eval(condition, &value), expected, "{condition:?}");
        }
        let deep = format!("{}Y", "!".repeat(1000));
        assert_eq!(eval(&deep, &value), None);
    }
}
