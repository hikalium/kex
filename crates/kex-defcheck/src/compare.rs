//! Compares a candidate list of definitions (the scanner's) with a list
//! taken as truth (from DWARF or from ctags).
//!
//! Two definitions are the same when name, path and line are equal. A
//! difference in kind alone is counted but does not make them different.

use crate::cond::{self, Config, Verdict};
use crate::defs::Def;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::io::{self, BufRead};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Side {
    /// In the truth, not in the candidate.
    Missing,
    /// In the candidate, not in the truth.
    Extra,
}

impl Side {
    fn text(self) -> &'static str {
        match self {
            Side::Missing => "missing",
            Side::Extra => "extra",
        }
    }
}

/// One line of the known differences file: side, class, kind, path and name
/// (each `*` or a pattern in which `*` stands for any text), then the reason.
#[derive(Debug)]
pub struct Rule {
    side: String,
    class: String,
    kind: String,
    path: String,
    name: String,
    pub reason: String,
}

pub fn glob(pattern: &str, text: &str) -> bool {
    let (p, t) = (pattern.as_bytes(), text.as_bytes());
    let (mut pi, mut ti) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        if pi < p.len() && p[pi] == b'*' {
            star = Some((pi, ti));
            pi += 1;
        } else if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if let Some((sp, st)) = star {
            pi = sp + 1;
            ti = st + 1;
            star = Some((sp, st + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&b| b == b'*')
}

pub fn read_rules(input: impl BufRead) -> io::Result<Vec<Rule>> {
    let mut rules = Vec::new();
    for (i, line) in input.lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        let [side, class, kind, path, name, reason] = cols[..] else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("known differences line {}: want 6 columns", i + 1),
            ));
        };
        if !matches!(side, "missing" | "extra" | "*") || reason.trim().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("known differences line {}: bad side or no reason", i + 1),
            ));
        }
        rules.push(Rule {
            side: side.into(),
            class: class.into(),
            kind: kind.into(),
            path: path.into(),
            name: name.into(),
            reason: reason.trim().into(),
        });
    }
    Ok(rules)
}

impl Rule {
    fn covers(&self, side: Side, class: &str, def: &Def) -> bool {
        glob(&self.side, side.text())
            && glob(&self.class, class)
            && glob(&self.kind, &def.kind)
            && glob(&self.path, &def.path)
            && glob(&self.name, &def.name)
    }
}

pub struct Options<'a> {
    /// Kinds to compare. Other kinds are counted on neither side, but a
    /// definition of another kind at the same place still makes a match.
    pub kinds: BTreeSet<String>,
    /// The truth shows one configuration only (DWARF). Candidates in files
    /// that were not compiled, or whose condition is not known to be true,
    /// are then left out instead of being counted as extra.
    pub partial_truth: bool,
    pub config: Option<&'a Config>,
    pub rules: &'a [Rule],
    /// The kernel tree. With it, a difference is first explained by the
    /// source line: see [`Source::explain`].
    pub source: Option<&'a Path>,
}

/// Reads source lines to tell differences a macro causes from the rest.
struct Source<'a> {
    root: &'a Path,
    path: String,
    text: Vec<u8>,
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn has_word(line: &[u8], word: &[u8]) -> bool {
    if word.is_empty() {
        return false;
    }
    let mut from = 0;
    while let Some(at) = line[from..]
        .windows(word.len())
        .position(|w| w == word)
        .map(|i| i + from)
    {
        let before = at > 0 && is_word(line[at - 1]);
        let after = line.get(at + word.len()).is_some_and(|b| is_word(*b));
        if !before && !after {
            return true;
        }
        from = at + 1;
    }
    false
}

/// The macro a line calls first, as in `static DEFINE_MUTEX(lock);`.
fn leading_call(line: &[u8]) -> Option<&str> {
    let mut rest = line;
    loop {
        rest = rest.trim_ascii_start();
        let len = rest.iter().take_while(|b| is_word(**b)).count();
        let (word, after) = rest.split_at(len);
        if len == 0 || word[0].is_ascii_digit() {
            return None;
        }
        if after.trim_ascii_start().starts_with(b"(") {
            return std::str::from_utf8(word).ok();
        }
        if !matches!(word, b"static" | b"extern" | b"const") {
            return None;
        }
        rest = after;
    }
}

impl Source<'_> {
    /// The line of the definition; empty when the tree has no such line,
    /// as for a file that the build generated.
    fn line(&mut self, def: &Def) -> &[u8] {
        if self.path != def.path {
            self.path.clone_from(&def.path);
            self.text = std::fs::read(self.root.join(&def.path)).unwrap_or_default();
        }
        let mut lines = self.text.split(|b| *b == b'\n');
        let at = (def.line as usize).checked_sub(1);
        at.and_then(|at| lines.nth(at)).unwrap_or(b"")
    }

    /// `pasted` when the name is not written on its line, so a macro must
    /// have put it together; `macro-arg` when it is written there as an
    /// argument of a macro call. The second value is that macro.
    fn explain(&mut self, def: &Def) -> Option<(&'static str, Option<String>)> {
        let line = self.line(def);
        let call = leading_call(line).filter(|c| *c != def.name);
        if !has_word(line, def.name.as_bytes()) {
            Some(("pasted", call.map(str::to_string)))
        } else {
            call.map(|c| ("macro-arg", Some(c.to_string())))
        }
    }
}

pub struct Diff<'a> {
    pub side: Side,
    pub class: &'static str,
    pub reason: Option<&'a str>,
    pub def: &'a Def,
    /// The macro called on the line, for the classes that come from one.
    pub by_macro: Option<String>,
}

#[derive(Default, Clone, Copy)]
pub struct Count {
    pub truth: u64,
    pub found: u64,
    pub candidate: u64,
    pub confirmed: u64,
}

impl Count {
    pub fn recall(&self) -> f64 {
        ratio(self.found, self.truth)
    }

    pub fn precision(&self) -> f64 {
        ratio(self.confirmed, self.candidate)
    }
}

fn ratio(part: u64, whole: u64) -> f64 {
    if whole == 0 {
        1.0
    } else {
        part as f64 / whole as f64
    }
}

pub struct Outcome<'a> {
    pub kinds: BTreeMap<&'a str, Count>,
    pub total: Count,
    pub kind_differs: u64,
    pub diffs: Vec<Diff<'a>>,
    /// Candidates left out of the precision, by reason.
    pub left_out: BTreeMap<&'static str, u64>,
    /// For candidates that match the truth: how their condition evaluates.
    pub conditions: BTreeMap<&'static str, u64>,
    /// Definitions the compiler saw whose recorded condition is false.
    pub violations: Vec<&'a Def>,
}

impl Outcome<'_> {
    pub fn unclassified(&self) -> usize {
        self.diffs.iter().filter(|d| d.reason.is_none()).count()
    }
}

struct Index<'a> {
    at: HashMap<(&'a str, &'a str), Vec<&'a Def>>,
    names: HashSet<&'a str>,
    paths: HashSet<&'a str>,
}

impl<'a> Index<'a> {
    fn new(defs: &'a [Def]) -> Self {
        let mut index = Index {
            at: HashMap::new(),
            names: HashSet::new(),
            paths: HashSet::new(),
        };
        for d in defs {
            index.at.entry((&d.path, &d.name)).or_default().push(d);
            index.names.insert(&d.name);
            index.paths.insert(&d.path);
        }
        index
    }

    fn same_place(&self, d: &Def) -> Vec<&'a Def> {
        let all = self.at.get(&(d.path.as_str(), d.name.as_str()));
        all.into_iter()
            .flatten()
            .filter(|o| o.line == d.line)
            .copied()
            .collect()
    }

    /// Why `d` has no partner here.
    fn class(&self, d: &Def) -> &'static str {
        match self.at.get(&(d.path.as_str(), d.name.as_str())) {
            Some(others) => {
                let near = others.iter().any(|o| o.line.abs_diff(d.line) <= 3);
                if near { "line-near" } else { "line-far" }
            }
            None if self.names.contains(d.name.as_str()) => "other-file",
            None if !self.paths.contains(d.path.as_str()) => "file-absent",
            None => "absent",
        }
    }
}

fn verdict_text(v: Verdict) -> &'static str {
    match v {
        Verdict::True => "true",
        Verdict::False => "false",
        Verdict::Unknown => "unknown",
        Verdict::Unreadable => "unreadable",
    }
}

/// The most favourable verdict among definitions recorded at one place.
fn best(defs: &[&Def], config: &Config) -> Verdict {
    let rank = |v: &Verdict| match v {
        Verdict::True => 3,
        Verdict::Unknown => 2,
        Verdict::Unreadable => 1,
        Verdict::False => 0,
    };
    defs.iter()
        .map(|d| cond::eval(&d.cond, config))
        .max_by_key(rank)
        .unwrap_or(Verdict::True)
}

pub fn compare<'a>(truth: &'a [Def], candidate: &'a [Def], options: &Options<'a>) -> Outcome<'a> {
    let truth_index = Index::new(truth);
    let candidate_index = Index::new(candidate);
    let mut out = Outcome {
        kinds: BTreeMap::new(),
        total: Count::default(),
        kind_differs: 0,
        diffs: Vec::new(),
        left_out: BTreeMap::new(),
        conditions: BTreeMap::new(),
        violations: Vec::new(),
    };
    let mut source = options.source.map(|root| Source {
        root,
        path: String::new(),
        text: Vec::new(),
    });
    let mut diff = |side, positional: &'static str, def: &'a Def| {
        let explained = source.as_mut().and_then(|s| s.explain(def));
        let (class, by_macro) = explained.unwrap_or((positional, None));
        let rule = options.rules.iter().find(|r| r.covers(side, class, def));
        Diff {
            side,
            class,
            reason: rule.map(|r| r.reason.as_str()),
            def,
            by_macro,
        }
    };

    for t in truth.iter().filter(|t| options.kinds.contains(&t.kind)) {
        let count = out.kinds.entry(&t.kind).or_default();
        count.truth += 1;
        let partners = candidate_index.same_place(t);
        if partners.is_empty() {
            out.diffs
                .push(diff(Side::Missing, candidate_index.class(t), t));
            continue;
        }
        count.found += 1;
        if partners.iter().all(|p| p.kind != t.kind) {
            out.kind_differs += 1;
        }
        if let Some(config) = options.config {
            let verdict = best(&partners, config);
            *out.conditions.entry(verdict_text(verdict)).or_default() += 1;
            if verdict == Verdict::False {
                out.violations.push(partners[0]);
            }
        }
    }

    for c in candidate.iter().filter(|c| options.kinds.contains(&c.kind)) {
        let matched = !truth_index.same_place(c).is_empty();
        if !matched && options.partial_truth {
            let verdict = options.config.map(|config| cond::eval(&c.cond, config));
            let why = if !truth_index.paths.contains(c.path.as_str()) {
                Some("file not compiled")
            } else {
                match verdict {
                    Some(Verdict::False) => Some("condition false"),
                    Some(Verdict::Unknown | Verdict::Unreadable) => Some("condition unknown"),
                    _ => None,
                }
            };
            if let Some(why) = why {
                *out.left_out.entry(why).or_default() += 1;
                continue;
            }
        }
        let count = out.kinds.entry(&c.kind).or_default();
        count.candidate += 1;
        if matched {
            count.confirmed += 1;
        } else if !options.partial_truth {
            out.diffs.push(diff(Side::Extra, truth_index.class(c), c));
        }
    }

    for count in out.kinds.values() {
        out.total.truth += count.truth;
        out.total.found += count.found;
        out.total.candidate += count.candidate;
        out.total.confirmed += count.confirmed;
    }
    out
}

/// Limits for one comparison, from lines of `label`, `metric`, `value`.
#[derive(Default, Debug, PartialEq)]
pub struct Baseline {
    pub min_recall: Option<f64>,
    pub min_precision: Option<f64>,
    pub max_unclassified: Option<u64>,
    pub max_violations: Option<u64>,
}

pub fn read_baseline(input: impl BufRead, label: &str) -> io::Result<Baseline> {
    let mut baseline = Baseline::default();
    for (i, line) in input.lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let bad = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("baseline line {}", i + 1),
            )
        };
        let cols: Vec<&str> = line.split('\t').collect();
        let [l, metric, value] = cols[..] else {
            return Err(bad());
        };
        if l != label {
            continue;
        }
        match metric {
            "min_recall" => baseline.min_recall = Some(value.parse().map_err(|_| bad())?),
            "min_precision" => baseline.min_precision = Some(value.parse().map_err(|_| bad())?),
            "max_unclassified" => {
                baseline.max_unclassified = Some(value.parse().map_err(|_| bad())?)
            }
            "max_violations" => baseline.max_violations = Some(value.parse().map_err(|_| bad())?),
            _ => return Err(bad()),
        }
    }
    Ok(baseline)
}

impl Baseline {
    /// One sentence for each limit the outcome breaks.
    pub fn failures(&self, outcome: &Outcome) -> Vec<String> {
        let mut failures = Vec::new();
        let total = &outcome.total;
        if let Some(min) = self.min_recall
            && total.recall() < min
        {
            failures.push(format!("recall {:.4} is below {min}", total.recall()));
        }
        if let Some(min) = self.min_precision
            && total.precision() < min
        {
            failures.push(format!("precision {:.4} is below {min}", total.precision()));
        }
        let unclassified = outcome.unclassified() as u64;
        if let Some(max) = self.max_unclassified
            && unclassified > max
        {
            failures.push(format!(
                "{unclassified} unclassified differences, limit {max}"
            ));
        }
        let violations = outcome.violations.len() as u64;
        if let Some(max) = self.max_violations
            && violations > max
        {
            failures.push(format!(
                "{violations} compiled definitions have a false condition, limit {max}"
            ));
        }
        failures
    }
}

fn percent(v: f64) -> String {
    format!("{:.2}%", v * 100.0)
}

/// A Markdown report with up to `examples` unclassified definitions for each
/// side and class.
pub fn report(label: &str, outcome: &Outcome, examples: usize) -> String {
    let mut s = String::new();
    let total = &outcome.total;
    let _ = writeln!(s, "## {label}\n");
    let _ = writeln!(
        s,
        "Recall {} ({} of {}), precision {} ({} of {}).\n",
        percent(total.recall()),
        total.found,
        total.truth,
        percent(total.precision()),
        total.confirmed,
        total.candidate
    );
    let _ = writeln!(
        s,
        "| kind | in truth | found | recall | in candidate | confirmed | precision |"
    );
    let _ = writeln!(s, "|---|---:|---:|---:|---:|---:|---:|");
    for (kind, c) in &outcome.kinds {
        let _ = writeln!(
            s,
            "| {kind} | {} | {} | {} | {} | {} | {} |",
            c.truth,
            c.found,
            percent(c.recall()),
            c.candidate,
            c.confirmed,
            percent(c.precision())
        );
    }
    let _ = writeln!(
        s,
        "\nSame place but another kind: {}.",
        outcome.kind_differs
    );
    if !outcome.conditions.is_empty() {
        let parts: Vec<String> = outcome
            .conditions
            .iter()
            .map(|(k, v)| format!("{k} {v}"))
            .collect();
        let _ = writeln!(
            s,
            "Recorded condition of the definitions the compiler saw: {}.",
            parts.join(", ")
        );
    }
    if !outcome.left_out.is_empty() {
        let parts: Vec<String> = outcome
            .left_out
            .iter()
            .map(|(k, v)| format!("{k} {v}"))
            .collect();
        let _ = writeln!(
            s,
            "Candidates left out of the precision: {}.",
            parts.join(", ")
        );
    }

    let mut groups: BTreeMap<(Side, &str, &str), u64> = BTreeMap::new();
    for d in &outcome.diffs {
        *groups
            .entry((d.side, d.class, d.reason.unwrap_or("")))
            .or_default() += 1;
    }
    if !groups.is_empty() {
        let _ = writeln!(s, "\n| side | class | known reason | count |");
        let _ = writeln!(s, "|---|---|---|---:|");
        for ((side, class, reason), n) in &groups {
            let reason = if reason.is_empty() {
                "**unclassified**"
            } else {
                reason
            };
            let _ = writeln!(s, "| {} | {class} | {reason} | {n} |", side.text());
        }
    }
    let _ = writeln!(s, "\nUnclassified differences: {}.", outcome.unclassified());

    let mut macros: BTreeMap<(Side, &str, &str), u64> = BTreeMap::new();
    for d in &outcome.diffs {
        if let Some(m) = &d.by_macro {
            *macros.entry((d.side, d.class, m)).or_default() += 1;
        }
    }
    let mut macros: Vec<_> = macros.into_iter().collect();
    macros.sort_by_key(|(key, n)| (std::cmp::Reverse(*n), *key));
    if !macros.is_empty() {
        let _ = writeln!(s, "\nMacros behind the most differences:\n");
        let _ = writeln!(s, "| side | class | macro | count |");
        let _ = writeln!(s, "|---|---|---|---:|");
        for ((side, class, name), n) in macros.iter().take(2 * examples) {
            let _ = writeln!(s, "| {} | {class} | `{name}` | {n} |", side.text());
        }
    }

    if !outcome.violations.is_empty() {
        let _ = writeln!(
            s,
            "\nCompiled, but the recorded condition is false ({}):\n",
            outcome.violations.len()
        );
        for d in outcome.violations.iter().take(examples) {
            let _ = writeln!(
                s,
                "- `{}` {} {}:{} `{}`",
                d.name, d.kind, d.path, d.line, d.cond
            );
        }
    }
    let mut shown: BTreeMap<(Side, &str), Vec<&Def>> = BTreeMap::new();
    for d in outcome.diffs.iter().filter(|d| d.reason.is_none()) {
        let list = shown.entry((d.side, d.class)).or_default();
        if list.len() < examples {
            list.push(d.def);
        }
    }
    for ((side, class), defs) in shown {
        let _ = writeln!(
            s,
            "\nUnclassified, {} / {class}, first {}:\n",
            side.text(),
            defs.len()
        );
        for d in defs {
            let _ = writeln!(s, "- `{}` {} {}:{}", d.name, d.kind, d.path, d.line);
        }
    }
    s
}

/// All differences as tab separated text: side, class, macro, reason, then the
/// definition.
pub fn diff_list(outcome: &Outcome) -> String {
    let mut s = String::new();
    for d in &outcome.diffs {
        let _ = writeln!(
            s,
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            d.side.text(),
            d.class,
            d.by_macro.as_deref().unwrap_or(""),
            d.reason.unwrap_or(""),
            d.def.name,
            d.def.kind,
            d.def.path,
            d.def.line
        );
    }
    s
}

/// One JSON object with the numbers, for publishing next to the index.
pub fn summary(label: &str, outcome: &Outcome) -> String {
    let t = &outcome.total;
    let label: String = label
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "-_.".contains(*c))
        .collect();
    format!(
        "{{\"label\":\"{label}\",\"truth\":{},\"found\":{},\"recall\":{:.6},\"candidate\":{},\"confirmed\":{},\"precision\":{:.6},\"kind_differs\":{},\"differences\":{},\"unclassified\":{},\"violations\":{}}}\n",
        t.truth,
        t.found,
        t.recall(),
        t.candidate,
        t.confirmed,
        t.precision(),
        outcome.kind_differs,
        outcome.diffs.len(),
        outcome.unclassified(),
        outcome.violations.len()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(list: &[&str]) -> BTreeSet<String> {
        list.iter().map(|k| k.to_string()).collect()
    }

    fn def(name: &str, kind: &str, path: &str, line: u32, cond: &str) -> Def {
        Def {
            cond: cond.into(),
            ..Def::new(name, kind, path, line)
        }
    }

    #[test]
    fn globs() {
        assert!(glob("*", ""));
        assert!(glob("arch/*/include/*.h", "arch/x86/include/asm/page.h"));
        assert!(glob("__se_sys_*", "__se_sys_open"));
        assert!(!glob("__se_sys_*", "__do_sys_open"));
        assert!(glob("a*b*c", "aXbXbc"));
        assert!(!glob("a*b", "ab_"));
        assert!(!glob("", "a"));
    }

    #[test]
    fn full_truth_counts_both_sides_and_classifies() {
        let truth = [
            def("a", "function", "f.c", 10, ""),
            def("b", "function", "f.c", 20, ""),
            def("c", "function", "f.c", 30, ""),
            def("d", "function", "g.c", 5, ""),
            def("e", "struct", "f.c", 40, ""),
            def("m", "member", "f.c", 41, ""),
            def("w", "variable", "h.c", 1, ""),
            def("z", "function", "f.c", 90, ""),
        ];
        let candidate = [
            def("a", "function", "f.c", 10, ""),
            def("b", "function", "f.c", 21, ""),
            def("c", "function", "f.c", 300, ""),
            def("d", "function", "other.c", 5, ""),
            def("e", "typedef", "f.c", 40, ""),
            def("x", "function", "f.c", 50, ""),
            def("__se_sys_x", "function", "f.c", 50, ""),
        ];
        let rules = read_rules(
            "# comment\nextra\t*\tfunction\t*\t__se_sys_*\tsyscall wrapper\n".as_bytes(),
        )
        .unwrap();
        let options = Options {
            kinds: kinds(&["function", "struct", "typedef", "variable"]),
            partial_truth: false,
            config: None,
            rules: &rules,
            source: None,
        };
        let out = compare(&truth, &candidate, &options);
        assert_eq!((out.total.truth, out.total.found), (7, 2));
        assert_eq!((out.total.candidate, out.total.confirmed), (7, 2));
        assert_eq!(out.kind_differs, 1);
        let mut got: Vec<String> = out
            .diffs
            .iter()
            .map(|d| {
                format!(
                    "{} {} {} {}",
                    d.side.text(),
                    d.class,
                    d.def.name,
                    d.reason.unwrap_or("-")
                )
            })
            .collect();
        got.sort();
        assert_eq!(
            got,
            [
                "extra absent __se_sys_x syscall wrapper",
                "extra absent x -",
                "extra line-far c -",
                "extra line-near b -",
                "extra other-file d -",
                "missing absent z -",
                "missing file-absent w -",
                "missing line-far c -",
                "missing line-near b -",
                "missing other-file d -",
            ]
        );
        assert_eq!(out.unclassified(), 9);
        let text = report("test", &out, 5);
        assert!(
            text.contains("| function | 5 | 1 | 20.00% | 6 | 1 | 16.67% |"),
            "{text}"
        );
        assert!(
            text.contains("| extra | absent | syscall wrapper | 1 |"),
            "{text}"
        );
        assert!(text.contains("- `z` function f.c:90"), "{text}");
        assert_eq!(diff_list(&out).lines().count(), 10);
        assert!(
            summary("te\"st", &out).starts_with("{\"label\":\"test\",\"truth\":7,\"found\":2,")
        );

        let baseline = read_baseline(
            "test\tmin_recall\t0.5\ntest\tmax_unclassified\t9\nother\tmin_precision\t1\n"
                .as_bytes(),
            "test",
        )
        .unwrap();
        assert_eq!(baseline.failures(&out), ["recall 0.2857 is below 0.5"]);
    }

    #[test]
    fn partial_truth_uses_the_config() {
        let config = Config::read("CONFIG_SMP=y\n".as_bytes()).unwrap();
        let truth = [
            def("smp", "function", "f.c", 1, ""),
            def("wrong", "function", "f.c", 2, ""),
            def("either", "function", "f.c", 3, ""),
            def("lost", "function", "f.c", 4, ""),
        ];
        let candidate = [
            def("smp", "function", "f.c", 1, "defined(CONFIG_SMP)"),
            def("wrong", "function", "f.c", 2, "!defined(CONFIG_SMP)"),
            // Two candidates at one place: one true condition is enough.
            def("either", "function", "f.c", 3, "!defined(CONFIG_SMP)"),
            def("either", "function", "f.c", 3, "defined(CONFIG_SMP)"),
            def("up", "function", "f.c", 9, "!defined(CONFIG_SMP)"),
            def("maybe", "function", "f.c", 10, "defined(__x86_64__)"),
            def("unused", "function", "f.c", 11, ""),
            def("elsewhere", "function", "not_built.c", 1, ""),
        ];
        let options = Options {
            kinds: kinds(&["function"]),
            partial_truth: true,
            config: Some(&config),
            rules: &[],
            source: None,
        };
        let out = compare(&truth, &candidate, &options);
        assert_eq!((out.total.truth, out.total.found), (4, 3));
        assert_eq!((out.total.candidate, out.total.confirmed), (5, 4));
        assert_eq!(out.violations.len(), 1);
        assert_eq!(out.violations[0].name, "wrong");
        assert_eq!(out.conditions["true"], 2);
        assert_eq!(out.left_out["file not compiled"], 1);
        assert_eq!(out.left_out["condition false"], 1);
        assert_eq!(out.left_out["condition unknown"], 1);
        // Only what the compiler saw and the candidate lacks is a difference.
        assert_eq!(out.diffs.len(), 1);
        assert_eq!(out.diffs[0].def.name, "lost");
        let baseline = Baseline {
            max_violations: Some(0),
            ..Baseline::default()
        };
        assert_eq!(
            baseline.failures(&out),
            ["1 compiled definitions have a false condition, limit 0"]
        );
        assert!(report("p", &out, 3).contains("- `wrong` function f.c:2 `!defined(CONFIG_SMP)`"));
    }

    #[test]
    fn source_lines_explain_macro_differences() {
        let dir = std::env::temp_dir().join(format!("kex-defcheck-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("f.c"),
            "SYSCALL_DEFINE1(open, int, x)\nstatic DEFINE_MUTEX(lock);\nint plain;\nint a_plain;\n",
        )
        .unwrap();
        let truth = [
            def("__se_sys_open", "function", "f.c", 1, ""),
            def("lock", "variable", "f.c", 2, ""),
            def("plain", "variable", "f.c", 3, ""),
            def("plain", "variable", "f.c", 4, ""),
            def("gone", "variable", "missing.c", 9, ""),
        ];
        let rules = read_rules("missing\tpasted\t*\t*\t*\tmade by a macro\n".as_bytes()).unwrap();
        let options = Options {
            kinds: kinds(&["function", "variable"]),
            partial_truth: true,
            config: None,
            rules: &rules,
            source: Some(&dir),
        };
        let out = compare(&truth, &[], &options);
        let got: Vec<String> = out
            .diffs
            .iter()
            .map(|d| format!("{} {} {:?} {:?}", d.def.name, d.class, d.by_macro, d.reason))
            .collect();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            got,
            [
                "__se_sys_open pasted Some(\"SYSCALL_DEFINE1\") Some(\"made by a macro\")",
                "lock macro-arg Some(\"DEFINE_MUTEX\") None",
                "plain file-absent None None",
                "plain pasted None Some(\"made by a macro\")",
                "gone pasted None Some(\"made by a macro\")",
            ]
        );
        assert!(report("s", &out, 5).contains("| missing | macro-arg | `DEFINE_MUTEX` | 1 |"));
        assert!(
            diff_list(&out)
                .contains("missing\tpasted\tSYSCALL_DEFINE1\tmade by a macro\t__se_sys_open")
        );
    }

    #[test]
    fn rejects_bad_rule_and_baseline_lines() {
        assert!(read_rules("missing\t*\t*\n".as_bytes()).is_err());
        assert!(read_rules("both\t*\t*\t*\t*\tr\n".as_bytes()).is_err());
        assert!(read_baseline("a\tmin_recall\tx\n".as_bytes(), "a").is_err());
        assert!(read_baseline("a\tnope\t1\n".as_bytes(), "a").is_err());
    }
}
