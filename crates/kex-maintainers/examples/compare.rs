//! Compares this crate with answers recorded from `scripts/get_maintainer.pl`.
//!
//! usage: compare <kernel tree> <work directory>
//!
//! `reference/compare.sh` records the answers and then runs this program.
//! Exit status 0 means every answer agrees.

use kex_maintainers::{Directories, Maintainers, Role, Via};
use std::collections::BTreeSet;
use std::fs;
use std::process::ExitCode;

/// The script drops this address from every answer unless asked not to.
const CHIEF: &str = "torvalds@linux-foundation.org";

/// One path's answer: the lines the script printed for it.
struct Answer<'a> {
    path: &'a str,
    lines: Vec<&'a str>,
    failed: bool,
}

fn answers(text: &str) -> Vec<Answer<'_>> {
    let mut out: Vec<Answer> = Vec::new();
    for line in text.lines() {
        if let Some(path) = line.strip_prefix('\x01') {
            out.push(Answer {
                path,
                lines: Vec::new(),
                failed: false,
            });
        } else if let Some(last) = out.last_mut() {
            if line.starts_with('\x02') {
                last.failed = true;
            } else {
                last.lines.push(line);
            }
        }
    }
    out
}

/// A section as both programs can print it: the name, the entry lines other
/// than patterns, and how many pattern lines there are. The script prints
/// patterns after converting them to its own form and back, so their text is
/// not compared.
type Block = (String, Vec<String>, usize);

fn block_of(lines: &[&str]) -> Block {
    let pattern = |l: &str| l.starts_with("F:") || l.starts_with("X:");
    (
        lines[0].to_string(),
        lines[1..]
            .iter()
            .filter(|l| !pattern(l))
            .map(|l| l.to_string())
            .collect(),
        lines[1..].iter().filter(|l| pattern(l)).count(),
    )
}

/// Splits `Name <address> (role)` or `address (role)`.
fn role_line(line: &str) -> Option<(String, &str)> {
    let (who, role) = match line.find("> (") {
        Some(at) => (&line[..at + 1], &line[at + 3..]),
        None => line.split_once(" (")?,
    };
    let role = role.strip_suffix(')')?;
    let address = match (who.rfind('<'), who.rfind('>')) {
        (Some(open), Some(close)) if open < close => &who[open + 1..close],
        _ => who,
    };
    Some((address.to_lowercase(), role))
}

struct Report {
    checked: usize,
    wrong: usize,
}

impl Report {
    fn differ(
        &mut self,
        what: &str,
        path: &str,
        ours: &dyn std::fmt::Debug,
        theirs: &dyn std::fmt::Debug,
    ) {
        self.wrong += 1;
        if self.wrong <= 20 {
            eprintln!("{what}: {path}\n  kex:    {ours:?}\n  script: {theirs:?}");
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let [_, tree, work] = &args[..] else {
        eprintln!("usage: compare <kernel tree> <work directory>");
        return ExitCode::from(2);
    };
    let read = |name: &str| {
        fs::read_to_string(format!("{work}/{name}")).unwrap_or_else(|e| panic!("{name}: {e}"))
    };
    let paths = read("paths");
    let text = fs::read_to_string(format!("{tree}/MAINTAINERS")).expect("MAINTAINERS");
    let directories = Directories::of(paths.lines());
    let m = Maintainers::parse(&text, &directories);
    let mut ok = true;
    for (entry, why) in m.unsupported() {
        eprintln!("MAINTAINERS:{}: {why}", entry.line);
        ok = false;
    }

    // Which sections match, and in which order.
    let recorded = read("sections");
    let mut report = Report {
        checked: 0,
        wrong: 0,
    };
    let mut matches = 0;
    for answer in answers(&recorded) {
        report.checked += 1;
        let found = m.lookup(answer.path, None).expect("lookup");
        matches += found.len();
        let ours: Vec<(Block, i32)> = found
            .iter()
            .map(|f| {
                let lines: Vec<String> = std::iter::once(f.section.name.to_string())
                    .chain(
                        f.section
                            .entries
                            .iter()
                            .map(|e| format!("{}:\t{}", e.letter as char, e.value)),
                    )
                    .collect();
                let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
                let Via::Path { depth } = f.via else {
                    unreachable!()
                };
                (block_of(&lines), depth)
            })
            .collect();
        let theirs: Vec<Block> = answer
            .lines
            .split(|l| l.is_empty())
            .filter(|b| !b.is_empty())
            .map(block_of)
            .collect();
        let sorted = |blocks: &mut Vec<Block>| blocks.sort();
        let (mut a, mut b) = (
            ours.iter().map(|(b, _)| b.clone()).collect(),
            theirs.clone(),
        );
        sorted(&mut a);
        sorted(&mut b);
        if answer.failed || a != b {
            let names = |v: &Vec<Block>| v.iter().map(|b| b.0.clone()).collect::<Vec<_>>();
            report.differ("sections", answer.path, &names(&a), &names(&b));
            continue;
        }
        // The script prints deeper matches first and leaves ties to chance.
        let depths: Vec<i32> = theirs
            .iter()
            .filter_map(|block| {
                let mut same = ours.iter().filter(|(b, _)| b == block);
                let first = same.next()?;
                same.next().is_none().then_some(first.1)
            })
            .collect();
        if depths.len() == theirs.len() && depths.windows(2).any(|w| w[0] < w[1]) {
            report.differ(
                "order",
                answer.path,
                &ours.iter().map(|o| o.1).collect::<Vec<_>>(),
                &depths,
            );
        }
    }
    println!(
        "sections: {} paths, {} matching sections, {} differ",
        report.checked, matches, report.wrong
    );
    ok &= report.wrong == 0 && report.checked == paths.lines().count();

    // Who the script would write to, and in which role. `content` adds K:.
    for (name, content) in [("roles", false), ("keywords", true)] {
        let recorded = read(name);
        let mut report = Report {
            checked: 0,
            wrong: 0,
        };
        let mut by_keyword = 0;
        for answer in answers(&recorded) {
            report.checked += 1;
            let body = content.then(|| {
                let bytes = fs::read(format!("{tree}/{}", answer.path)).unwrap_or_default();
                String::from_utf8_lossy(&bytes).into_owned()
            });
            let found = m.lookup(answer.path, body.as_deref()).expect("lookup");
            let mut ours = BTreeSet::new();
            for f in &found {
                let suffix = match f.via {
                    Via::Path { .. } => String::new(),
                    Via::Keyword => {
                        by_keyword += 1;
                        format!(":Keyword:{}", f.evidence[0].value)
                    }
                };
                for party in f.section.parties() {
                    // The script prints an empty address for a list written
                    // as `Name <address>`. Those are left out on both sides.
                    let named_list = party.role.name() == "list" && !party.name.is_empty();
                    if party.role != Role::Tree && party.value != CHIEF && !named_list {
                        ours.insert((
                            party.value.to_lowercase(),
                            format!("{}{suffix}", party.label),
                        ));
                    }
                }
            }
            let mut theirs = BTreeSet::new();
            // Addresses the script found written in a .yaml file. It prints
            // such an address once, as "in file", even when a section also
            // names it, so these may be missing from its roles.
            let mut in_file = BTreeSet::new();
            let mut readable = !answer.failed;
            for line in &answer.lines {
                match role_line(line) {
                    Some((address, "in file")) => {
                        in_file.insert(address);
                    }
                    Some((address, _)) if address.is_empty() => {}
                    Some((address, role)) => {
                        let role = role.strip_suffix(",in file").unwrap_or(role);
                        theirs.insert((address, role.to_string()));
                    }
                    None => readable = false,
                }
            }
            // The script prints each address once, with the role it met
            // first. Every such pair must be one of ours, and the addresses
            // must be the same set.
            let addresses = |set: &BTreeSet<(String, String)>| {
                set.iter().map(|(a, _)| a.clone()).collect::<BTreeSet<_>>()
            };
            let missing: BTreeSet<String> = addresses(&ours)
                .difference(&addresses(&theirs))
                .cloned()
                .collect();
            if !readable || !theirs.is_subset(&ours) || !missing.is_subset(&in_file) {
                report.differ(name, answer.path, &ours, &theirs);
            }
        }
        println!(
            "{name}: {} paths, {} sections matched by K:, {} differ",
            report.checked, by_keyword, report.wrong
        );
        ok &= report.wrong == 0 && report.checked > 0;
    }

    // The T: lines.
    let recorded = read("trees");
    let mut report = Report {
        checked: 0,
        wrong: 0,
    };
    for answer in answers(&recorded) {
        report.checked += 1;
        let ours: BTreeSet<String> = m
            .references(answer.path, None)
            .expect("lookup")
            .into_iter()
            .filter(|r| r.to.role == Role::Tree)
            .map(|r| r.to.value.to_string())
            .collect();
        let theirs: BTreeSet<String> = answer.lines.iter().map(|l| l.to_string()).collect();
        if answer.failed || ours != theirs {
            report.differ("trees", answer.path, &ours, &theirs);
        }
    }
    println!("trees: {} paths, {} differ", report.checked, report.wrong);
    ok &= report.wrong == 0 && report.checked > 0;

    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
