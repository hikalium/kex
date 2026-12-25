//! Who maintains a path, read from the kernel's `MAINTAINERS` file.
//!
//! This is the `maintained-by` cross reference: from a file to the mailing
//! lists, maintainers, reviewers and trees of every section whose patterns
//! match the file's path. The evidence for each one is a line of `MAINTAINERS`.
//!
//! The rules are those of the kernel's `scripts/get_maintainer.pl`, followed
//! statement by statement, including the parts that are easy to get wrong:
//!
//! - a section is a run of `X:<value>` lines, named by the line before it;
//! - `F:` and `X:` globs become patterns (`.` literal, `*` any run, `?` any
//!   one character), and a glob that names a directory gains a trailing `/`;
//! - a pattern without a trailing `/` matches only paths with the same number
//!   of `/` as the pattern has;
//! - one matching `X:` line removes its whole section for that path;
//! - `N:` matches the path and `K:` matches file content, both as Perl
//!   extended patterns.
//!
//! Everything here is pure and depends on nothing: text in, values out.

pub mod pattern;

use pattern::Pattern;
use std::collections::HashSet;

/// The name of this cross reference in kex output.
pub const KIND: &str = "maintained-by";

/// The path the evidence lines are in.
pub const FILE: &str = "MAINTAINERS";

/// One `X:<value>` line.
#[derive(Clone, Debug)]
pub struct Entry<'a> {
    /// The letter before the colon, such as `b'F'`.
    pub letter: u8,
    /// The text after the colon and any white space that follows it.
    pub value: &'a str,
    /// The whole line as written.
    pub text: &'a str,
    /// Line number in the file, from 1.
    pub line: usize,
    matcher: Matcher,
}

#[derive(Clone, Debug)]
enum Matcher {
    /// Not a pattern line.
    None,
    /// `F:` or `X:`. `prefix` is the literal start of the glob.
    Glob {
        pattern: Pattern,
        prefix: String,
        directory: bool,
        slashes: usize,
        depth: i32,
    },
    /// `N:` or `K:`.
    Perl(Pattern),
    /// A pattern this crate cannot evaluate. It matches nothing, and
    /// [`Maintainers::unsupported`] reports it.
    Refused(pattern::Error),
}

/// A run of entry lines and the line that names it.
#[derive(Clone, Debug)]
pub struct Section<'a> {
    /// The subsystem name: the line before the first entry.
    pub name: &'a str,
    /// Line number of the name, from 1.
    pub line: usize,
    pub entries: Vec<Entry<'a>>,
    /// True for a file that starts with entry lines. The script then takes
    /// the first entry line as the name, and does not report it as an entry.
    headless: bool,
}

/// A parsed `MAINTAINERS` file.
#[derive(Clone, Debug)]
pub struct Maintainers<'a> {
    pub sections: Vec<Section<'a>>,
}

/// The directories implied by a list of file paths.
#[derive(Clone, Debug, Default)]
pub struct Directories(HashSet<String>);

impl Directories {
    /// Collects every directory above each of `paths`.
    pub fn of<'p>(paths: impl IntoIterator<Item = &'p str>) -> Self {
        let mut set = HashSet::new();
        for path in paths {
            let mut rest = path;
            while let Some((dir, _)) = rest.rsplit_once('/') {
                if !set.insert(dir.to_string()) {
                    break;
                }
                rest = dir;
            }
        }
        Self(set)
    }

    /// Takes a list of directory paths as it is. Trailing slashes are ignored.
    pub fn named<'p>(directories: impl IntoIterator<Item = &'p str>) -> Self {
        Self(
            directories
                .into_iter()
                .map(|d| d.trim_end_matches('/').to_string())
                .collect(),
        )
    }

    /// Whether `path`, with or without trailing slashes, is a directory.
    pub fn contains(&self, path: &str) -> bool {
        let trimmed = path.trim_end_matches('/');
        !trimmed.is_empty() && self.0.contains(trimmed)
    }
}

/// Splits `X:<value>` the way the script's `^([A-Z]):\s*(.*)` does.
fn typed(line: &str) -> Option<(u8, &str)> {
    let bytes = line.as_bytes();
    (bytes.len() >= 2 && bytes[0].is_ascii_uppercase() && bytes[1] == b':')
        .then(|| (bytes[0], line[2..].trim_start()))
}

/// Turns a glob into the pattern text the script builds from it.
fn glob(value: &str, directories: &Directories) -> String {
    let mut text = value
        .replace('.', "\\.")
        .replace('*', ".*")
        .replace('?', ".");
    // The script asks the file system about the converted text, so a name
    // with a dot or a wildcard in it is never taken for a directory.
    if directories.contains(&text) && !text.ends_with('/') {
        text.push('/');
    }
    text
}

fn matcher(letter: u8, value: &str, directories: &Directories) -> Matcher {
    let compiled = |text: &str, extended| match Pattern::new(text, extended) {
        Ok(pattern) => Ok(pattern),
        Err(e) => Err(Matcher::Refused(e)),
    };
    match letter {
        b'F' | b'X' => {
            let text = glob(value, directories);
            let pattern = match compiled(&format!("^{text}"), false) {
                Ok(pattern) => pattern,
                Err(refused) => return refused,
            };
            let directory = text.ends_with('/');
            let slashes = text.matches('/').count();
            let special = |c: char| "\\.[](){}|^$*+?".contains(c);
            // An alternative after `|` need not start the way the text does.
            let literal = match text.contains('|') {
                true => 0,
                false => text.find(special).unwrap_or(text.len()),
            };
            // A quantifier applies to the character before it, so that
            // character is not part of the literal start either.
            let quantified = text[literal..].starts_with(['*', '+', '?', '{']);
            let cut = text[..literal]
                .char_indices()
                .next_back()
                .map_or(0, |(i, _)| i);
            let prefix = if quantified {
                &text[..cut]
            } else {
                &text[..literal]
            };
            Matcher::Glob {
                pattern,
                prefix: prefix.to_string(),
                directory,
                slashes,
                depth: if text.starts_with(".*") {
                    -1
                } else {
                    slashes as i32 + !directory as i32
                },
            }
        }
        b'N' | b'K' => match compiled(value, true) {
            Ok(pattern) => Matcher::Perl(pattern),
            Err(refused) => refused,
        },
        _ => Matcher::None,
    }
}

impl<'a> Maintainers<'a> {
    /// Parses the text of a `MAINTAINERS` file. `directories` says which
    /// names in the same tree are directories.
    pub fn parse(text: &'a str, directories: &Directories) -> Self {
        let mut sections: Vec<Section<'a>> = Vec::new();
        // The last line that is neither an entry, blank, nor a comment.
        let mut name: Option<(usize, &'a str)> = None;
        let mut open = false;
        let text = text.strip_suffix('\n').unwrap_or(text);
        for (i, line) in text.split('\n').enumerate() {
            let number = i + 1;
            let Some((letter, value)) = typed(line) else {
                let trimmed = line.trim_start();
                if !trimmed.is_empty() && !trimmed.starts_with('#') {
                    name = Some((number, line));
                    open = false;
                }
                continue;
            };
            if !open {
                let (line_of_name, name, headless) = match name {
                    Some((n, text)) => (n, text, false),
                    None => (number, line, true),
                };
                sections.push(Section {
                    name,
                    line: line_of_name,
                    entries: Vec::new(),
                    headless,
                });
                open = true;
            }
            sections.last_mut().unwrap().entries.push(Entry {
                letter,
                value,
                text: line,
                line: number,
                matcher: matcher(letter, value, directories),
            });
        }
        Self { sections }
    }

    /// Pattern lines that were refused, with the reason. They match nothing,
    /// so a caller that needs the script's exact answer must treat a
    /// non-empty result as a failure.
    pub fn unsupported(&self) -> Vec<(&Entry<'a>, &pattern::Error)> {
        self.entries()
            .filter_map(|e| match &e.matcher {
                Matcher::Refused(why) => Some((e, why)),
                _ => None,
            })
            .collect()
    }

    fn entries(&self) -> impl Iterator<Item = &Entry<'a>> {
        self.sections.iter().flat_map(|s| s.entries.iter())
    }

    /// The sections responsible for `path`, most specific first.
    ///
    /// `content` is the file's text when `K:` lines should be applied to it,
    /// as `get_maintainer.pl --keywords-in-file` does. Sections found by
    /// content come after those found by path, in file order.
    pub fn lookup<'m>(
        &'m self,
        path: &str,
        content: Option<&str>,
    ) -> Result<Vec<Match<'m, 'a>>, pattern::Error> {
        let slashes = path.matches('/').count();
        let mut found = Vec::new();
        for section in &self.sections {
            let mut excluded = false;
            let mut hits: Vec<(&Entry<'a>, i32)> = Vec::new();
            for entry in &section.entries {
                match &entry.matcher {
                    Matcher::Glob {
                        pattern,
                        prefix,
                        directory,
                        slashes: wanted,
                        depth,
                    } => {
                        if path.starts_with(prefix.as_str())
                            && (*directory || *wanted == slashes)
                            && pattern.is_match(path)?
                        {
                            if entry.letter == b'X' {
                                excluded = true;
                                break;
                            }
                            hits.push((entry, *depth));
                        }
                    }
                    Matcher::Perl(pattern) if entry.letter == b'N' && pattern.is_match(path)? => {
                        hits.push((entry, 0));
                    }
                    _ => {}
                }
            }
            // The script lets the last matching line of a section decide
            // where the section sorts.
            if let (false, Some(&(_, depth))) = (excluded, hits.last()) {
                found.push(Match {
                    section,
                    via: Via::Path { depth },
                    evidence: hits.into_iter().map(|(entry, _)| entry).collect(),
                });
            }
        }
        // Perl leaves the order of equal depths to chance. Here it is the
        // order of the file.
        found.sort_by_key(|m| match m.via {
            Via::Path { depth } => -depth,
            Via::Keyword => 0,
        });
        if let Some(content) = content.filter(|_| path != FILE) {
            for section in &self.sections {
                for entry in &section.entries {
                    if let (b'K', Matcher::Perl(pattern)) = (entry.letter, &entry.matcher)
                        && pattern.is_match(content)?
                    {
                        found.push(Match {
                            section,
                            via: Via::Keyword,
                            evidence: vec![entry],
                        });
                    }
                }
            }
        }
        Ok(found)
    }
}

/// How a section came to be responsible for a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Via {
    /// An `F:` or `N:` line matched the path. `depth` is the script's measure
    /// of how specific the match is: the number of path components the
    /// pattern spells out, 0 for `N:`, -1 for a glob that starts with `*`.
    Path { depth: i32 },
    /// A `K:` line matched the file's content.
    Keyword,
}

/// One section that is responsible for the path that was looked up.
#[derive(Clone, Debug)]
pub struct Match<'m, 'a> {
    pub section: &'m Section<'a>,
    pub via: Via,
    /// The pattern lines that matched, in file order. Never empty.
    pub evidence: Vec<&'m Entry<'a>>,
}

/// What a party is to the section that names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// `M:`
    Maintainer,
    /// `R:`
    Reviewer,
    /// `L:` with no qualifier.
    OpenList,
    /// `L:` marked `moderated`.
    ModeratedList,
    /// `L:` marked `subscribers-only`. The script leaves these out unless
    /// asked for them.
    SubscriberList,
    /// `T:`
    Tree,
}

impl Role {
    /// The name used for the role in kex output.
    pub fn name(self) -> &'static str {
        match self {
            Role::Maintainer => "maintainer",
            Role::Reviewer => "reviewer",
            Role::OpenList | Role::ModeratedList | Role::SubscriberList => "list",
            Role::Tree => "tree",
        }
    }
}

/// A mailing list, person or tree that a section names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Party<'a> {
    pub role: Role,
    /// The address of a list or person, or the whole value of a `T:` line.
    pub value: &'a str,
    /// The name of a person, or of a list written as `Name <address>`, or `""`.
    pub name: &'a str,
    /// The role as `get_maintainer.pl` prints it, such as
    /// `maintainer:SCHEDULER` or `open list:SCHEDULER`. Empty for trees.
    pub label: String,
    /// Line number of the entry in `MAINTAINERS`, from 1.
    pub line: usize,
}

/// Splits `Name <address>` the way the script's `parse_email` does. The
/// address is empty when the text has none.
fn person(value: &str) -> (&str, &str) {
    let addressed = |inner: &str| inner.find('@').is_some_and(|at| at > 0);
    let open = value.find('<');
    let close = value.rfind('>');
    if let (Some(open), Some(close)) = (open, close)
        && close > open
        && addressed(&value[open + 1..close])
    {
        let name = value[..open].trim();
        let name = name.strip_prefix('"').unwrap_or(name);
        let name = name.strip_suffix('"').unwrap_or(name);
        return (name, value[open + 1..close].trim());
    }
    match value.rfind('@') {
        Some(at) if at > 0 => {
            let end = value[at..]
                .find(char::is_whitespace)
                .map_or(value.len(), |i| at + i);
            ("", value[..end].trim())
        }
        _ => ("", ""),
    }
}

impl<'a> Section<'a> {
    /// The value of the last `S:` line, such as `Maintained`.
    pub fn status(&self) -> Option<&'a str> {
        self.reported()
            .iter()
            .rev()
            .find(|e| e.letter == b'S')
            .map(|e| e.value)
    }

    fn reported(&self) -> &[Entry<'a>] {
        &self.entries[self.headless as usize..]
    }

    /// The name as the script prints it in roles: at most 50 characters.
    fn short_name(&self) -> String {
        if self.name.chars().count() <= 50 {
            return self.name.to_string();
        }
        let cut: String = self.name.chars().take(47).collect();
        format!("{}...", cut.trim_end())
    }

    /// The lists, people and trees of the section, in file order.
    pub fn parties(&self) -> Vec<Party<'a>> {
        let short = self.short_name();
        let status = match self.status().unwrap_or("unknown").to_lowercase().as_str() {
            "supported" => "supporter".to_string(),
            "maintained" => "maintainer".to_string(),
            "odd fixes" => "odd fixer".to_string(),
            "orphan" => "orphan minder".to_string(),
            "obsolete" => "obsolete minder".to_string(),
            "buried alive in reporters" => "chief penguin".to_string(),
            other => other.to_string(),
        };
        let mut out = Vec::new();
        for entry in self.reported() {
            let (role, value, name, label) = match entry.letter {
                b'L' => {
                    // A few lists are written as `Name <address>`. The
                    // script takes the first word of the name for the
                    // address and then prints nothing for it. The address
                    // between the brackets is what the line means.
                    let (name, address, rest) = match person(entry.value) {
                        (name, address) if !name.is_empty() => {
                            let rest = entry.value.rsplit_once('>').map_or("", |cut| cut.1);
                            (name, address, rest)
                        }
                        _ => {
                            let (address, rest) = entry
                                .value
                                .split_once(char::is_whitespace)
                                .unwrap_or((entry.value, ""));
                            let bare = address.strip_prefix('<').and_then(|a| a.strip_suffix('>'));
                            ("", bare.unwrap_or(address), rest)
                        }
                    };
                    let (role, word) = if rest.contains("subscribers-only") {
                        (Role::SubscriberList, "subscriber list")
                    } else if rest.contains("moderated") {
                        (Role::ModeratedList, "moderated list")
                    } else {
                        (Role::OpenList, "open list")
                    };
                    let label = if self.name == "THE REST" {
                        word.to_string()
                    } else {
                        format!("{word}:{short}")
                    };
                    (role, address, name, label)
                }
                b'M' | b'R' => {
                    let (name, address) = person(entry.value);
                    if address.is_empty() {
                        continue;
                    }
                    if entry.letter == b'M' {
                        (Role::Maintainer, address, name, format!("{status}:{short}"))
                    } else {
                        (Role::Reviewer, address, name, format!("reviewer:{short}"))
                    }
                }
                b'T' => (Role::Tree, entry.value, "", String::new()),
                _ => continue,
            };
            out.push(Party {
                role,
                value,
                name,
                label,
                line: entry.line,
            });
        }
        out
    }
}

/// One `maintained-by` cross reference: from a path, to a party, with the
/// `MAINTAINERS` line that is the reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reference<'a> {
    /// The subsystem that names the party.
    pub subsystem: &'a str,
    pub to: Party<'a>,
    pub via: Via,
    /// Line number in `MAINTAINERS` of the pattern that matched, from 1.
    pub evidence_line: usize,
    /// That line as written.
    pub evidence_text: &'a str,
}

impl<'a> Maintainers<'a> {
    /// Every party responsible for `path`, as cross references. Sections
    /// come in the order of [`Maintainers::lookup`], parties in file order.
    /// When several lines of a section match, the evidence is the one that
    /// spells out the most of the path, and the first of those.
    pub fn references(
        &self,
        path: &str,
        content: Option<&str>,
    ) -> Result<Vec<Reference<'a>>, pattern::Error> {
        let mut out = Vec::new();
        for found in self.lookup(path, content)? {
            let depth = |e: &Entry<'_>| match e.matcher {
                Matcher::Glob { depth, .. } => depth,
                _ => 0,
            };
            let mut best = found.evidence[0];
            for &entry in &found.evidence[1..] {
                if depth(entry) > depth(best) {
                    best = entry;
                }
            }
            for to in found.section.parties() {
                out.push(Reference {
                    subsystem: found.section.name,
                    to,
                    via: found.via,
                    evidence_line: best.line,
                    evidence_text: best.text,
                });
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
Preamble text that is not a section.
\tF: indented lines are not entries

ALPHA DRIVER
M:\tAda Example <ada@example.org>
R:\t\"Example, Bob\" <bob@example.org>
L:\talpha@lists.example.org
L:\talpha-users@lists.example.org (subscribers-only)
S:\tMaintained
T:\tgit git://example.org/alpha.git
F:\tdrivers/alpha/
F:\tinclude/linux/alpha*.h
X:\tdrivers/alpha/legacy/

# a comment between sections

BETA CORE
M:\tcarol@example.org
L:\tbeta@lists.example.org (moderated for non-subscribers)
S:\tOdd Fixes
F:\tdrivers/alpha/beta.c
F:\tdrivers/beta
N:\tbeta[-_]core
K:\t\\bbeta_(init|exit)\\b

THE REST
M:\tDana Example <dana@example.org>
L:\tkernel@lists.example.org
S:\tBuried alive in reporters
F:\t*
F:\t*/
";

    fn sample() -> (Directories, &'static str) {
        let dirs = Directories::of([
            "drivers/alpha/main.c",
            "drivers/alpha/legacy/old.c",
            "drivers/beta/core.c",
            "include/linux/alpha.h",
        ]);
        (dirs, SAMPLE)
    }

    fn names(m: &Maintainers<'_>, path: &str, content: Option<&str>) -> Vec<String> {
        m.lookup(path, content)
            .unwrap()
            .iter()
            .map(|found| match found.via {
                Via::Path { depth } => format!("{} {depth}", found.section.name),
                Via::Keyword => format!("{} K", found.section.name),
            })
            .collect()
    }

    #[test]
    fn parses_sections_and_skips_everything_else() {
        let (dirs, text) = sample();
        let m = Maintainers::parse(text, &dirs);
        let seen: Vec<_> = m
            .sections
            .iter()
            .map(|s| (s.name, s.line, s.entries.len()))
            .collect();
        assert_eq!(
            seen,
            [
                ("ALPHA DRIVER", 4, 9),
                ("BETA CORE", 17, 7),
                ("THE REST", 26, 5)
            ]
        );
        assert!(m.unsupported().is_empty());
        assert_eq!(m.sections[0].entries[0].line, 5);
        assert_eq!(
            m.sections[0].entries[0].value,
            "Ada Example <ada@example.org>"
        );
    }

    #[test]
    fn matches_paths_the_way_the_script_does() {
        let (dirs, text) = sample();
        let m = Maintainers::parse(text, &dirs);
        for (path, want) in [
            // A directory pattern covers everything below it.
            (
                "drivers/alpha/main.c",
                &["ALPHA DRIVER 2", "THE REST -1"][..],
            ),
            (
                "drivers/alpha/sub/deep.c",
                &["ALPHA DRIVER 2", "THE REST -1"],
            ),
            // One X: line removes the whole section.
            ("drivers/alpha/legacy/old.c", &["THE REST -1"]),
            // A file pattern matches by prefix at the same depth.
            (
                "drivers/alpha/beta.c",
                &["BETA CORE 3", "ALPHA DRIVER 2", "THE REST -1"],
            ),
            (
                "drivers/alpha/beta.c.orig",
                &["BETA CORE 3", "ALPHA DRIVER 2", "THE REST -1"],
            ),
            // `drivers/beta` is a directory in the tree, so it gains a slash.
            ("drivers/beta/core.c", &["BETA CORE 2", "THE REST -1"]),
            ("drivers/beta-extra.c", &["THE REST -1"]),
            // `*` does not cross a slash in a file pattern, because the
            // number of slashes must agree.
            (
                "include/linux/alpha_regs.h",
                &["ALPHA DRIVER 3", "THE REST -1"],
            ),
            ("include/linux/alpha/regs.h", &["THE REST -1"]),
            // N: matches anywhere in the path and sorts at depth 0.
            ("lib/beta_core.c", &["BETA CORE 0", "THE REST -1"]),
            ("Makefile", &["THE REST -1"]),
        ] {
            assert_eq!(names(&m, path, None), want, "{path}");
        }
    }

    #[test]
    fn keywords_apply_only_when_content_is_given() {
        let (dirs, text) = sample();
        let m = Maintainers::parse(text, &dirs);
        let code = "static int x(void)\n{\n\treturn beta_init();\n}\n";
        assert_eq!(
            names(&m, "lib/x.c", Some(code)),
            ["THE REST -1", "BETA CORE K"]
        );
        assert_eq!(names(&m, "lib/x.c", Some("beta_initial")), ["THE REST -1"]);
        assert_eq!(names(&m, "lib/x.c", None), ["THE REST -1"]);
        assert_eq!(names(&m, "MAINTAINERS", Some(code)), ["THE REST -1"]);
    }

    #[test]
    fn reports_parties_with_the_scripts_roles() {
        let (dirs, text) = sample();
        let m = Maintainers::parse(text, &dirs);
        let got: Vec<_> = m.sections[0]
            .parties()
            .into_iter()
            .map(|p| (p.role, p.name, p.value, p.label, p.line))
            .collect();
        assert_eq!(
            got,
            [
                (
                    Role::Maintainer,
                    "Ada Example",
                    "ada@example.org",
                    "maintainer:ALPHA DRIVER".into(),
                    5
                ),
                (
                    Role::Reviewer,
                    "Example, Bob",
                    "bob@example.org",
                    "reviewer:ALPHA DRIVER".into(),
                    6
                ),
                (
                    Role::OpenList,
                    "",
                    "alpha@lists.example.org",
                    "open list:ALPHA DRIVER".into(),
                    7
                ),
                (
                    Role::SubscriberList,
                    "",
                    "alpha-users@lists.example.org",
                    "subscriber list:ALPHA DRIVER".into(),
                    8
                ),
                (
                    Role::Tree,
                    "",
                    "git git://example.org/alpha.git",
                    String::new(),
                    10
                ),
            ]
        );
        let beta = m.sections[1].parties();
        assert_eq!(beta[0].label, "odd fixer:BETA CORE");
        assert_eq!((beta[0].name, beta[0].value), ("", "carol@example.org"));
        assert_eq!(beta[1].role, Role::ModeratedList);
        let rest = m.sections[2].parties();
        assert_eq!(rest[0].label, "chief penguin:THE REST");
        assert_eq!(rest[1].label, "open list");
    }

    #[test]
    fn a_list_written_as_a_name_and_an_address_keeps_both() {
        let dirs = Directories::default();
        let m = Maintainers::parse("S\nL:\tThe Team <team@example.org>\nF:\t*\n", &dirs);
        let parties = m.sections[0].parties();
        assert_eq!(parties[0].role, Role::OpenList);
        assert_eq!(
            (parties[0].name, parties[0].value),
            ("The Team", "team@example.org")
        );
    }

    #[test]
    fn references_carry_the_most_specific_line_as_evidence() {
        let (dirs, text) = sample();
        let m = Maintainers::parse(text, &dirs);
        let refs = m.references("drivers/alpha/beta.c", None).unwrap();
        let lists: Vec<_> = refs
            .iter()
            .filter(|r| r.to.role.name() == "list")
            .map(|r| (r.subsystem, r.to.value, r.evidence_line, r.evidence_text))
            .collect();
        assert_eq!(
            lists,
            [
                (
                    "BETA CORE",
                    "beta@lists.example.org",
                    21,
                    "F:\tdrivers/alpha/beta.c"
                ),
                (
                    "ALPHA DRIVER",
                    "alpha@lists.example.org",
                    11,
                    "F:\tdrivers/alpha/"
                ),
                (
                    "ALPHA DRIVER",
                    "alpha-users@lists.example.org",
                    11,
                    "F:\tdrivers/alpha/"
                ),
                ("THE REST", "kernel@lists.example.org", 31, "F:\t*/"),
            ]
        );
    }

    #[test]
    fn refused_patterns_match_nothing_and_are_reported() {
        let dirs = Directories::default();
        let m = Maintainers::parse("S\nF:\tlib/\nK:\t(?<=a)b\nN:\n", &dirs);
        let refused: Vec<_> = m.unsupported().iter().map(|(e, _)| e.line).collect();
        assert_eq!(refused, [3, 4]);
        assert_eq!(names(&m, "lib/a.c", Some("ab")), ["S 1"]);
    }

    #[test]
    fn an_alternative_in_a_glob_is_not_held_to_the_start_of_the_first_one() {
        // The script matches `^a/b|c/d`, whose second branch is not anchored.
        let dirs = Directories::default();
        let m = Maintainers::parse("S\nF:\ta/b|c/d\n", &dirs);
        assert_eq!(names(&m, "x/c/d", None), ["S 3"]);
        assert_eq!(names(&m, "a/b/e", None), ["S 3"]);
        assert!(names(&m, "x/c", None).is_empty());
    }

    #[test]
    fn a_file_that_starts_with_entries_names_the_section_after_its_first_line() {
        let dirs = Directories::default();
        let m = Maintainers::parse("M:\ta@example.org\nL:\tl@example.org\nF:\tlib/\n", &dirs);
        assert_eq!(m.sections[0].name, "M:\ta@example.org");
        let parties = m.sections[0].parties();
        assert_eq!(parties.len(), 1);
        assert_eq!(parties[0].value, "l@example.org");
        assert_eq!(names(&m, "lib/a.c", None).len(), 1);
    }
}
