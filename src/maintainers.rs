//! Who maintains the shown file: the `maintained-by` cross reference, read
//! from the `MAINTAINERS` file of the shown commit.
//!
//! No index is involved. The page fetches the file once per commit, when the
//! reader opens the Maintainers section, and `kex-maintainers` applies the
//! rules of `scripts/get_maintainer.pl` to the path.

use crate::render::{attr, escape, icon};
use crate::source::Location;
use kex_maintainers::{Directories, FILE, Maintainers, Role};
use std::fmt::Write;

/// Commits whose file is kept.
const KEPT: usize = 4;

/// The `MAINTAINERS` files that were fetched, by commit, oldest first.
#[derive(Default)]
pub struct Index {
    held: Vec<(String, Maintainers<'static>)>,
}

impl Index {
    pub fn has(&self, commit: &str) -> bool {
        self.held.iter().any(|h| h.0 == commit)
    }

    /// Takes the text of the file of `commit`, whose directories are
    /// `directories`.
    pub fn install<'p>(
        &mut self,
        commit: &str,
        text: String,
        directories: impl IntoIterator<Item = &'p str>,
    ) {
        if self.has(commit) {
            return;
        }
        if self.held.len() == KEPT {
            self.held.remove(0);
        }
        // The parsed file borrows its text. A few files per session stay.
        let text: &'static str = text.leak();
        let parsed = Maintainers::parse(text, &Directories::named(directories));
        self.held.push((commit.into(), parsed));
    }

    /// The Context section for the file at `loc`: who maintains it, or a
    /// closed section that waits for the file when it was not fetched.
    pub fn section(&self, loc: Location) -> String {
        let head = |open: &str, count: &str| {
            format!(
                "<details {open}id='maintainers'><summary title='The sections of MAINTAINERS whose patterns match this file'>{}Maintainers {count}{}</summary>",
                icon("mail"),
                icon("right")
            )
        };
        let Some((_, maintainers)) = self.held.iter().find(|h| h.0 == loc.sha) else {
            let wait = "<p class='status' aria-busy='true'>Reading MAINTAINERS…</p></details>";
            return head("", "") + wait;
        };
        let Ok(found) = maintainers.references(loc.path, None) else {
            let failed = "<p class='status' role='alert'>A pattern of MAINTAINERS could not be evaluated for this file.</p></details>";
            return head("open ", "") + failed;
        };
        let mut sections = 0;
        let mut body = String::new();
        let mut last = None;
        for x in &found {
            if last != Some((x.subsystem, x.evidence_line)) {
                if last.is_some() {
                    body.push_str("</article>");
                }
                last = Some((x.subsystem, x.evidence_line));
                sections += 1;
                write!(
                    body,
                    "<article><a href='{}' title='{}'>{}</a>",
                    kex_format::address::format(loc.sha, FILE, x.evidence_line, x.evidence_line),
                    attr(x.evidence_text),
                    escape(x.subsystem)
                )
                .unwrap();
            }
            let who = match x.to.name {
                "" => escape(x.to.value),
                name => format!("{} &lt;{}&gt;", escape(name), escape(x.to.value)),
            };
            let role = match x.to.role {
                Role::ModeratedList => "moderated list",
                Role::SubscriberList => "subscribers-only list",
                role => role.name(),
            };
            // A list on vger has its archive on lore under the same name.
            let list = x.to.value.strip_suffix("@vger.kernel.org");
            let list = list.filter(|name| {
                x.to.role.name() == "list"
                    && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            });
            match (x.to.role, list) {
                (Role::Tree, _) => write!(body, "<span class='meta'>{role}: {who}</span>"),
                (_, Some(name)) => write!(
                    body,
                    "<a class='meta' target='_blank' rel='noreferrer' href='https://lore.kernel.org/{name}/'>{role}: {who}</a>"
                ),
                _ => write!(
                    body,
                    "<a class='meta' href='mailto:{}'>{role}: {who}</a>",
                    attr(x.to.value)
                ),
            }
            .unwrap();
        }
        if last.is_some() {
            body.push_str("</article>");
        } else {
            body.push_str("<p class='status'>No section of MAINTAINERS matches this file.</p>");
        }
        let refused = maintainers.unsupported().len();
        if refused > 0 {
            write!(
                body,
                "<p class='status'>{refused} patterns of MAINTAINERS could not be read, so sections may be missing.</p>"
            )
            .unwrap();
        }
        let count = format!("<span class='count'>{sections}</span>");
        head("open ", &count) + &body + "</details>"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "\
Intro.

SCHEDULER
M:\tIngo Example <mingo@example.org>
R:\tA <B&C> <r@example.org>
L:\tlinux-kernel@vger.kernel.org
S:\tMaintained
T:\tgit git://example.org/tip.git sched/core
F:\tkernel/sched/

THE REST
M:\tLinus Example <torvalds@example.org>
L:\tlists@example.org (moderated for non-subscribers)
S:\tBuried alive in reporters
F:\t*
F:\t*/
";

    fn loc(path: &'static str) -> Location {
        Location {
            sha: "c0ffee",
            path,
            start: 1,
            end: 1,
        }
    }

    #[test]
    fn lists_the_sections_of_a_path_with_the_line_that_matched() {
        let mut index = Index::default();
        let waiting = index.section(loc("kernel/sched/core.c"));
        assert!(waiting.starts_with("<details id='maintainers'>") && waiting.contains("aria-busy"));
        index.install("c0ffee", TEXT.into(), ["kernel", "kernel/sched"]);
        assert!(index.has("c0ffee") && !index.has("beef"));
        let html = index.section(loc("kernel/sched/core.c"));
        assert!(html.starts_with("<details open id='maintainers'>"));
        assert!(html.contains("<span class='count'>2</span>"));
        // The more specific section comes first, with the pattern as evidence.
        let first = html.find(
            "<a href='#/linux/c0ffee/MAINTAINERS:L9' title='F:\tkernel/sched/'>SCHEDULER</a>",
        );
        let rest = html.find(">THE REST</a>");
        assert!(first.unwrap() < rest.unwrap());
        assert!(html.contains(
            "href='mailto:mingo@example.org'>maintainer: Ingo Example &lt;mingo@example.org&gt;</a>"
        ));
        assert!(html.contains("reviewer: A &lt;B&amp;C&gt; &lt;r@example.org&gt;"));
        assert!(html.contains(
            "href='https://lore.kernel.org/linux-kernel/'>list: linux-kernel@vger.kernel.org</a>"
        ));
        assert!(
            html.contains(
                "<span class='meta'>tree: git git://example.org/tip.git sched/core</span>"
            )
        );
        assert!(
            html.contains("href='mailto:lists@example.org'>moderated list: lists@example.org</a>")
        );
        let other = index.section(loc("README"));
        assert!(other.contains("<span class='count'>1</span>") && !other.contains("SCHEDULER"));
        // Another commit waits for its own file.
        let beef = Location {
            sha: "beef",
            ..loc("README")
        };
        assert!(index.section(beef).contains("aria-busy"));
    }
}
