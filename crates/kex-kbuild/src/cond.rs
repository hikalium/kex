//! Conditions over `CONFIG_` symbols, with three-valued evaluation.

use std::collections::HashMap;
use std::fmt;

/// The symbol is `y`.
pub const Y: u8 = 1;
/// The symbol is `m`.
pub const M: u8 = 2;
/// The symbol has some other non-empty value (a string or a number).
pub const V: u8 = 4;
/// The symbol is unset or empty.
pub const N: u8 = 8;
const ALL: u8 = Y | M | V | N;

/// A condition under which Kbuild compiles a file.
///
/// Build conditions with [`Cond::and`], [`Cond::or`] and [`Cond::negated`]; they keep
/// the expression in a small normal form so equal conditions compare equal.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Cond {
    True,
    False,
    /// The value of a symbol falls in the given set of [`Y`], [`M`], [`V`], [`N`].
    Tri(String, u8),
    /// A symbol equals a string or a number.
    Str(String, String),
    /// Something the Makefile tests that is not a `CONFIG_` symbol.
    Opaque(String),
    Not(Box<Cond>),
    And(Vec<Cond>),
    Or(Vec<Cond>),
}

/// Expressions larger than this collapse to an opaque atom.
const MAX_NODES: usize = 400;

impl Cond {
    /// `CONFIG_X` is `y` or `m`.
    pub fn enabled(sym: &str) -> Cond {
        Cond::Tri(sym.to_string(), Y | M)
    }

    pub fn negated(self) -> Cond {
        match self {
            Cond::True => Cond::False,
            Cond::False => Cond::True,
            Cond::Tri(s, m) => tri(s, ALL ^ m),
            Cond::Not(c) => *c,
            Cond::And(v) => v.into_iter().fold(Cond::False, |a, c| a.or(c.negated())),
            Cond::Or(v) => v.into_iter().fold(Cond::True, |a, c| a.and(c.negated())),
            c => Cond::Not(Box::new(c)),
        }
    }

    pub fn and(self, other: Cond) -> Cond {
        combine(self, other, true)
    }

    pub fn or(self, other: Cond) -> Cond {
        combine(self, other, false)
    }

    /// Evaluates against a `.config`. `None` means the condition depends on
    /// something other than `CONFIG_` symbols.
    pub fn eval(&self, config: &Config) -> Option<bool> {
        match self {
            Cond::True => Some(true),
            Cond::False => Some(false),
            Cond::Tri(s, m) => Some(config.class(s) & m != 0),
            Cond::Str(s, v) => Some(config.get(s) == v),
            Cond::Opaque(_) => None,
            Cond::Not(c) => c.eval(config).map(|b| !b),
            Cond::And(v) => {
                let mut unknown = false;
                for c in v {
                    match c.eval(config) {
                        Some(false) => return Some(false),
                        None => unknown = true,
                        Some(true) => {}
                    }
                }
                (!unknown).then_some(true)
            }
            Cond::Or(v) => {
                let mut unknown = false;
                for c in v {
                    match c.eval(config) {
                        Some(true) => return Some(true),
                        None => unknown = true,
                        Some(false) => {}
                    }
                }
                (!unknown).then_some(false)
            }
        }
    }

    /// Every `CONFIG_` symbol the condition mentions.
    pub fn symbols<'a>(&'a self, out: &mut Vec<&'a str>) {
        match self {
            Cond::Tri(s, _) | Cond::Str(s, _) => out.push(s),
            Cond::Not(c) => c.symbols(out),
            Cond::And(v) | Cond::Or(v) => v.iter().for_each(|c| c.symbols(out)),
            _ => {}
        }
    }

    fn nodes(&self) -> usize {
        match self {
            Cond::Not(c) => 1 + c.nodes(),
            Cond::And(v) | Cond::Or(v) => 1 + v.iter().map(Cond::nodes).sum::<usize>(),
            _ => 1,
        }
    }
}

/// Which of the four kinds of value `value` is.
fn class(value: &str) -> u8 {
    match value {
        "" => N,
        "y" => Y,
        "m" => M,
        _ => V,
    }
}

fn tri(sym: String, mask: u8) -> Cond {
    match mask & ALL {
        0 => Cond::False,
        ALL => Cond::True,
        m => Cond::Tri(sym, m),
    }
}

/// Builds `a && b` (`conj`) or `a || b`. The two are dual, so one routine
/// serves both: `unit` is the neutral element and `zero` the absorbing one.
fn combine(a: Cond, b: Cond, conj: bool) -> Cond {
    let (unit, zero) = if conj {
        (Cond::True, Cond::False)
    } else {
        (Cond::False, Cond::True)
    };
    let mut items: Vec<Cond> = Vec::new();
    for c in [a, b] {
        match c {
            Cond::And(v) if conj => items.extend(v),
            Cond::Or(v) if !conj => items.extend(v),
            c => items.push(c),
        }
    }
    // Merge atoms on the same symbol, drop neutral elements.
    let mut out: Vec<Cond> = Vec::new();
    for c in items {
        if c == zero {
            return zero;
        }
        if c == unit || out.contains(&c) {
            continue;
        }
        if let Cond::Tri(s, m) = &c
            && let Some(i) = out
                .iter()
                .position(|o| matches!(o, Cond::Tri(t, _) if t == s))
        {
            let Cond::Tri(_, old) = out[i] else {
                unreachable!()
            };
            let merged = tri(s.clone(), if conj { old & m } else { old | m });
            if merged == zero {
                return zero;
            }
            if merged == unit {
                out.remove(i);
            } else {
                out[i] = merged;
            }
            continue;
        }
        out.push(c);
    }
    // x && !x, x || !x.
    for c in &out {
        if let Cond::Not(inner) = c
            && out.contains(inner)
        {
            return zero;
        }
    }
    // `CONFIG_X="64"` already says the symbol has a value, and rules out
    // that it is unset.
    if conj {
        let strs: Vec<(String, u8)> = out
            .iter()
            .filter_map(|c| match c {
                Cond::Str(s, v) => Some((s.clone(), class(v))),
                _ => None,
            })
            .collect();
        let of = |s: &String| strs.iter().find(|(t, _)| t == s).map(|(_, class)| *class);
        if (out.iter()).any(|c| matches!(c, Cond::Tri(s, m) if of(s).is_some_and(|c| m & c == 0))) {
            return zero;
        }
        out.retain(|c| !matches!(c, Cond::Tri(s, _) if of(s).is_some()));
    }
    // Absorption: in `a && (a || b)` the nested term adds nothing, and in
    // `a && (!a || b)` its first member can never hold.
    let atoms: Vec<Cond> = out
        .iter()
        .filter(|c| !matches!(c, Cond::And(_) | Cond::Or(_)))
        .cloned()
        .collect();
    let mut result: Vec<Cond> = Vec::new();
    let mut changed = false;
    for c in out {
        let inner = match &c {
            Cond::Or(v) if conj => v,
            Cond::And(v) if !conj => v,
            _ => {
                result.push(c);
                continue;
            }
        };
        let mut kept = Vec::new();
        let mut absorbed = false;
        for member in inner {
            match relation(member, &atoms, conj) {
                Some(true) => {
                    absorbed = true;
                    break;
                }
                Some(false) => changed = true,
                None => kept.push(member.clone()),
            }
        }
        if absorbed {
            continue;
        }
        if kept.len() == inner.len() {
            result.push(c);
            continue;
        }
        let rebuilt = kept
            .into_iter()
            .fold(zero.clone(), |acc, m| combine(acc, m, !conj));
        result.push(rebuilt);
    }
    if changed {
        return result
            .into_iter()
            .fold(unit, |acc, c| combine(acc, c, conj));
    }
    // `A=y && x || A=m && x` is `A && x`.
    for i in 0..result.len() {
        for j in i + 1..result.len() {
            if let Some(joined) = join_terms(&result[i], &result[j], conj) {
                result.remove(j);
                result.remove(i);
                return result
                    .into_iter()
                    .fold(joined, |acc, c| combine(acc, c, conj));
            }
        }
    }
    result.sort();
    let cond = match result.len() {
        0 => unit,
        1 => result.pop().unwrap(),
        _ if conj => Cond::And(result),
        _ => Cond::Or(result),
    };
    if cond.nodes() > MAX_NODES {
        return Cond::Opaque("condition too large".to_string());
    }
    cond
}

/// Joins two nested terms that differ only in one atom on the same symbol.
fn join_terms(a: &Cond, b: &Cond, conj: bool) -> Option<Cond> {
    let (a, b) = match (a, b, conj) {
        (Cond::Or(a), Cond::Or(b), true) | (Cond::And(a), Cond::And(b), false) => (a, b),
        _ => return None,
    };
    let only_a: Vec<&Cond> = a.iter().filter(|c| !b.contains(c)).collect();
    let only_b: Vec<&Cond> = b.iter().filter(|c| !a.contains(c)).collect();
    let (&[Cond::Tri(s, m)], &[Cond::Tri(t, n)]) = (&only_a[..], &only_b[..]) else {
        return None;
    };
    if s != t || a.len() != b.len() {
        return None;
    }
    let atom = tri(s.clone(), if conj { m & n } else { m | n });
    Some(
        a.iter()
            .filter(|c| b.contains(c))
            .cloned()
            .fold(atom, |acc, c| combine(acc, c, !conj)),
    )
}

/// Given that every atom holds (`conj`) or that none does, says whether
/// `member` is then certainly implied (`Some(true)`) or certainly
/// contradicted (`Some(false)`). In the dual case the roles swap.
fn relation(member: &Cond, atoms: &[Cond], conj: bool) -> Option<bool> {
    for atom in atoms {
        if atom == member {
            return Some(true);
        }
        match (member, atom) {
            (Cond::Tri(s, m), Cond::Tri(t, a)) if s == t => {
                let (m, a) = if conj { (*m, *a) } else { (ALL ^ m, ALL ^ a) };
                if a & !m == 0 {
                    return Some(true);
                }
                if a & m == 0 {
                    return Some(false);
                }
            }
            (Cond::Not(inner), _) if **inner == *atom => return Some(false),
            (_, Cond::Not(inner)) if **inner == *member => return Some(false),
            _ => {}
        }
    }
    None
}

impl fmt::Display for Cond {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Cond::True => f.write_str("1"),
            Cond::False => f.write_str("0"),
            // Tristate symbols are never V and valued symbols are never Y or
            // M, so the V bit only decides how the same text is evaluated.
            Cond::Tri(s, m) => match (m & (Y | M), m & N != 0) {
                (0, true) => write!(f, "!{s}"),
                (0, false) => write!(f, "{s}"),
                (Y, false) => write!(f, "{s}=y"),
                (M, false) => write!(f, "{s}=m"),
                (Y, true) => write!(f, "{s}!=m"),
                (M, true) => write!(f, "{s}!=y"),
                // Neither `y` nor `m` is ruled out: what is left to say is
                // whether the symbol may have another value.
                (_, true) => write!(f, "!{s}"),
                (_, false) => write!(f, "{s}"),
            },
            Cond::Str(s, v) => write!(f, "{s}=\"{v}\""),
            Cond::Opaque(text) => write!(f, "?({text})"),
            Cond::Not(c) => match **c {
                Cond::Str(ref s, ref v) => write!(f, "{s}!=\"{v}\""),
                ref c => write!(f, "!{c}"),
            },
            Cond::And(v) => {
                for (i, c) in v.iter().enumerate() {
                    if i > 0 {
                        f.write_str(" && ")?;
                    }
                    if matches!(c, Cond::Or(_)) {
                        write!(f, "({c})")?;
                    } else {
                        write!(f, "{c}")?;
                    }
                }
                Ok(())
            }
            Cond::Or(v) => {
                for (i, c) in v.iter().enumerate() {
                    if i > 0 {
                        f.write_str(" || ")?;
                    }
                    write!(f, "{c}")?;
                }
                Ok(())
            }
        }
    }
}

/// The symbol values of one `.config`.
#[derive(Default, Debug)]
pub struct Config {
    values: HashMap<String, String>,
}

impl Config {
    /// Reads the `CONFIG_X=value` lines of a `.config`; quotes are removed.
    pub fn parse(text: &str) -> Config {
        let mut values = HashMap::new();
        for line in text.lines() {
            let Some((name, value)) = line.split_once('=') else {
                continue;
            };
            if !name.starts_with("CONFIG_") {
                continue;
            }
            let value = value.trim();
            let value = value
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .unwrap_or(value);
            values.insert(name.to_string(), value.to_string());
        }
        Config { values }
    }

    pub fn get(&self, sym: &str) -> &str {
        self.values.get(sym).map_or("", String::as_str)
    }

    fn class(&self, sym: &str) -> u8 {
        class(self.get(sym))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(sym: &str, mask: u8) -> Cond {
        Cond::Tri(sym.to_string(), mask)
    }

    #[test]
    fn merges_atoms_on_one_symbol() {
        assert_eq!(
            t("CONFIG_A", Y).or(t("CONFIG_A", M)),
            Cond::enabled("CONFIG_A")
        );
        assert_eq!(t("CONFIG_A", Y).and(t("CONFIG_A", M)), Cond::False);
        assert_eq!(t("CONFIG_A", Y | M).and(t("CONFIG_A", Y)), t("CONFIG_A", Y));
        assert_eq!(t("CONFIG_A", Y).or(t("CONFIG_A", Y).negated()), Cond::True);
    }

    #[test]
    fn absorbs_implied_terms() {
        let a = Cond::enabled("CONFIG_A");
        let b = Cond::enabled("CONFIG_B");
        assert_eq!(a.clone().and(a.clone().or(b.clone())), a);
        assert_eq!(a.clone().or(a.clone().and(b.clone())), a);
        assert_eq!(
            a.clone().and(a.clone().negated().or(b.clone())),
            a.clone().and(b.clone())
        );
        assert_eq!(a.clone().and(b.clone()), b.clone().and(a.clone()));
        let y = t("CONFIG_A", Y).and(b.clone());
        let m = t("CONFIG_A", M).and(b.clone());
        assert_eq!(y.or(m), a.and(b));
    }

    #[test]
    fn prints_the_documented_grammar() {
        let c = Cond::enabled("CONFIG_A")
            .and(t("CONFIG_B", Y).or(Cond::enabled("CONFIG_C").negated()))
            .and(Cond::Str("CONFIG_W".into(), "64".into()));
        assert_eq!(
            c.to_string(),
            "CONFIG_A && CONFIG_W=\"64\" && (CONFIG_B=y || !CONFIG_C)"
        );
        assert_eq!(Cond::True.to_string(), "1");
        assert_eq!(Cond::Opaque("x".into()).negated().to_string(), "!?(x)");
    }

    #[test]
    fn evaluates_with_three_values() {
        let config = Config::parse(
            "CONFIG_A=y\nCONFIG_B=m\n# CONFIG_C is not set\nCONFIG_W=\"64\"\nCONFIG_E=\"\"\n",
        );
        assert_eq!(Cond::enabled("CONFIG_A").eval(&config), Some(true));
        assert_eq!(t("CONFIG_B", Y).eval(&config), Some(false));
        assert_eq!(Cond::enabled("CONFIG_C").eval(&config), Some(false));
        assert_eq!(t("CONFIG_E", N).eval(&config), Some(true));
        assert_eq!(t("CONFIG_W", Y | M | V).eval(&config), Some(true));
        assert_eq!(
            Cond::Str("CONFIG_W".into(), "64".into()).eval(&config),
            Some(true)
        );
        let unknown = Cond::Opaque("cc-option".into());
        assert_eq!(
            unknown.clone().and(Cond::enabled("CONFIG_C")).eval(&config),
            Some(false)
        );
        assert_eq!(
            unknown.clone().and(Cond::enabled("CONFIG_A")).eval(&config),
            None
        );
        assert_eq!(
            unknown.or(Cond::enabled("CONFIG_A")).eval(&config),
            Some(true)
        );
    }

    /// A formula built without any simplification, to compare against.
    enum Raw {
        Tri(usize, u8),
        Str(usize),
        Not(Box<Raw>),
        And(Box<Raw>, Box<Raw>),
        Or(Box<Raw>, Box<Raw>),
    }

    const SYMS: [&str; 3] = ["CONFIG_A", "CONFIG_B", "CONFIG_C"];
    const VALUES: [&str; 4] = ["y", "m", "64", ""];

    fn random(seed: &mut u64, depth: u32) -> Raw {
        *seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let roll = (*seed >> 33) as usize;
        if depth == 0 || roll % 7 < 2 {
            return if roll.is_multiple_of(11) {
                Raw::Str(roll / 11 % 3)
            } else {
                Raw::Tri(roll / 11 % 3, (roll / 33 % 16) as u8)
            };
        }
        let a = Box::new(random(seed, depth - 1));
        match roll % 7 {
            2 => Raw::Not(a),
            3 | 4 => Raw::And(a, Box::new(random(seed, depth - 1))),
            _ => Raw::Or(a, Box::new(random(seed, depth - 1))),
        }
    }

    fn truth(raw: &Raw, values: [usize; 3]) -> bool {
        match raw {
            Raw::Tri(sym, mask) => mask & (1 << values[*sym]) != 0,
            Raw::Str(sym) => values[*sym] == 2,
            Raw::Not(a) => !truth(a, values),
            Raw::And(a, b) => truth(a, values) && truth(b, values),
            Raw::Or(a, b) => truth(a, values) || truth(b, values),
        }
    }

    fn build(raw: &Raw) -> Cond {
        match raw {
            Raw::Tri(sym, mask) => tri(SYMS[*sym].to_string(), *mask),
            Raw::Str(sym) => Cond::Str(SYMS[*sym].to_string(), "64".to_string()),
            Raw::Not(a) => build(a).negated(),
            Raw::And(a, b) => build(a).and(build(b)),
            Raw::Or(a, b) => build(a).or(build(b)),
        }
    }

    /// The simplifications must not change what a condition means: compare
    /// 5,000 random formulas with their unsimplified truth tables.
    #[test]
    fn simplification_preserves_meaning() {
        let mut seed = 12;
        for _ in 0..5_000 {
            let raw = random(&mut seed, 5);
            let cond = build(&raw);
            for code in 0..64 {
                let values = [code % 4, code / 4 % 4, code / 16];
                let text: String = (0..3)
                    .map(|i| format!("{}={}\n", SYMS[i], VALUES[values[i]]))
                    .collect();
                let config = Config::parse(&text);
                assert_eq!(
                    cond.eval(&config),
                    Some(truth(&raw, values)),
                    "{cond} with {text}"
                );
            }
        }
    }
}
