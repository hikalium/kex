//! Turns a list of commits into the shards of the index.
//!
//! Nothing here reads Git or compresses: the caller passes the commits in
//! and gets shard texts back.

use crate::index::{Commit, Kind, PathLog, Ref, Root, Shard, Span, Target, full_id, mail_slot};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Limits that keep any single shard small enough to fetch on demand.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// Commits listed per path; older ones are only counted.
    pub per_path: usize,
    /// A path shard is closed once its text reaches this many bytes.
    pub shard_bytes: usize,
    /// Changed paths listed per commit; the rest are only counted.
    pub commit_paths: usize,
    /// Commit shards are split until they hold about this many commits.
    pub commits_per_shard: usize,
    /// Mail shards are split until they hold about this many Message-IDs.
    pub mails_per_shard: usize,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            per_path: 200,
            shard_bytes: 128 * 1024,
            commit_paths: 256,
            commits_per_shard: 512,
            mails_per_shard: 1024,
        }
    }
}

/// The shard texts of one index, uncompressed.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Built {
    pub commits: usize,
    pub mails: usize,
    pub digits: usize,
    /// (first path, shard text), sorted by path bytes.
    pub path_shards: Vec<(String, String)>,
    /// 16^digits shard texts; empty text for a prefix no commit has.
    pub commit_shards: Vec<String>,
    pub mail_shards: Vec<String>,
}

impl Built {
    /// Every shard text in the order the pack stores them.
    pub fn texts(&self) -> Vec<&str> {
        (self.path_shards.iter().map(|(_, text)| text.as_str()))
            .chain(self.commit_shards.iter().map(String::as_str))
            .chain(self.mail_shards.iter().map(String::as_str))
            .collect()
    }

    /// The root for these shards. `packed` holds the compressed length of
    /// each text of [`Built::texts`], zero for an empty text.
    pub fn root(
        &self,
        commit: &str,
        base: Option<&str>,
        per_path: usize,
        packed: &[usize],
    ) -> Option<Root> {
        let texts = self.texts();
        if packed.len() != texts.len() {
            return None;
        }
        let mut spans = texts.iter().zip(packed).map(|(text, &packed)| Span {
            offset: 0,
            packed,
            size: text.len(),
        });
        Some(Root {
            commit: commit.to_string(),
            base: base.map(String::from),
            commits: self.commits,
            mails: self.mails,
            per_path,
            digits: self.digits,
            path_shards: (self.path_shards.iter())
                .map(|(first, _)| first.clone())
                .zip(spans.by_ref())
                .collect(),
            commit_shards: spans.by_ref().take(self.commit_shards.len()).collect(),
            mail_shards: spans.collect(),
        })
    }
}

/// Why an index could not be built.
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// The same commit ID was given twice.
    Duplicate(String),
    /// A commit or path cannot be written in the shard format.
    Unwritable(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Duplicate(id) => write!(f, "commit {id} listed twice"),
            Error::Unwritable(what) => write!(f, "cannot write {what}"),
        }
    }
}

impl std::error::Error for Error {}

/// The position of the one ID in sorted `ids` that starts with `prefix`.
fn resolve(ids: &[(&str, usize)], prefix: &str) -> Option<usize> {
    let at = ids.partition_point(|(id, _)| *id < prefix);
    let (id, n) = ids.get(at)?;
    let unique = id.starts_with(prefix)
        && ids
            .get(at + 1)
            .is_none_or(|(next, _)| !next.starts_with(prefix));
    unique.then_some(*n)
}

/// Replaces abbreviated commit IDs in `fixes` and `reverts` with full ones
/// where exactly one indexed commit matches, and adds the reverse relations.
pub fn link_commits(commits: &mut [Commit]) -> Result<(), Error> {
    let mut reverse: Vec<(usize, Ref)> = Vec::new();
    {
        let mut ids: Vec<(&str, usize)> = commits
            .iter()
            .enumerate()
            .map(|(n, c)| (c.id.as_str(), n))
            .collect();
        ids.sort_unstable();
        if let Some(w) = ids.windows(2).find(|w| w[0].0 == w[1].0) {
            return Err(Error::Duplicate(w[0].0.into()));
        }
        let mut full: Vec<(usize, usize, String)> = Vec::new();
        for (n, c) in commits.iter().enumerate() {
            for (at, r) in c.refs.iter().enumerate() {
                let back = match r.kind {
                    Kind::Fixes => Kind::FixedBy,
                    Kind::Reverts => Kind::RevertedBy,
                    _ => continue,
                };
                let Some(target) = resolve(&ids, &r.target).filter(|&t| t != n) else {
                    continue;
                };
                full.push((n, at, commits[target].id.clone()));
                reverse.push((
                    target,
                    Ref {
                        kind: back,
                        target: c.id.clone(),
                    },
                ));
            }
        }
        for (n, at, id) in full {
            commits[n].refs[at].target = id;
        }
    }
    // Commits come newest first, so walking backwards lists the oldest fix first.
    for (target, r) in reverse.into_iter().rev() {
        if !commits[target].refs.contains(&r) {
            commits[target].refs.push(r);
        }
    }
    for c in commits.iter_mut().filter(|c| c.refs.len() > 1) {
        let mut seen = HashSet::new();
        c.refs.retain(|r| seen.insert(r.clone()));
    }
    Ok(())
}

fn digits_for(count: usize, per_shard: usize) -> usize {
    (1..5)
        .find(|d| count <= per_shard.max(1).saturating_mul(1 << (4 * d)))
        .unwrap_or(5)
}

/// Builds every shard.
///
/// `commits` are newest first and carry all of their changed paths.
/// `live` says whether a path exists in the release: only those get a log.
pub fn build(
    commits: Vec<Commit>,
    live: &dyn Fn(&str) -> bool,
    options: Options,
) -> Result<Built, Error> {
    build_after(commits, &[], live, options)
}

/// Builds every shard of an index that leaves out the commits of a base.
///
/// `older` are commits of the base, newest first, with the paths they
/// changed among those that the release has and the base does not: a file
/// that was removed before the base and came back after it. They are
/// listed after `commits` in the logs of those paths, so that the log of
/// such a file is whole. The base has no log for it to continue in. They
/// are in no other shard: the index of the base holds them.
pub fn build_after(
    mut commits: Vec<Commit>,
    older: &[Commit],
    live: &dyn Fn(&str) -> bool,
    options: Options,
) -> Result<Built, Error> {
    link_commits(&mut commits)?;
    let unwritable = |what: &str| Error::Unwritable(what.to_string());

    // Path logs: positions in `commits`, newest first.
    let mut logs: HashMap<&str, (usize, Vec<usize>)> = HashMap::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for (n, c) in commits.iter().chain(older).enumerate() {
        seen.clear();
        for t in &c.paths {
            if !live(&t.path) || !seen.insert(&t.path) {
                continue;
            }
            let (total, list) = logs.entry(&t.path).or_default();
            *total += 1;
            if list.len() < options.per_path {
                list.push(n);
            }
        }
    }
    let mut paths: Vec<(&str, (usize, Vec<usize>))> = logs.into_iter().collect();
    paths.sort_unstable_by(|a, b| a.0.cmp(b.0));

    let mut path_shards = Vec::new();
    let mut shard = Shard::default();
    let mut local: HashMap<usize, usize> = HashMap::new();
    let mut bytes = 0usize;
    let mut first = "";
    let mut close = |shard: &mut Shard, first: &str| -> Result<(), Error> {
        let text = shard.write().ok_or_else(|| unwritable(first))?;
        path_shards.push((first.to_string(), text));
        *shard = Shard::default();
        Ok(())
    };
    for (path, (total, list)) in paths {
        if shard.paths.is_empty() {
            first = path;
        }
        let mut positions = Vec::with_capacity(list.len());
        for n in list {
            let c = (commits.get(n)).unwrap_or_else(|| &older[n - commits.len()]);
            let at = *local.entry(n).or_insert_with(|| {
                let refs: Vec<Ref> = c
                    .refs
                    .iter()
                    .filter(|r| matches!(r.kind, Kind::Link | Kind::UpstreamLink))
                    .cloned()
                    .collect();
                bytes += 48 + c.author.len() + c.subject.len();
                bytes += refs.iter().map(|r| r.target.len() + 3).sum::<usize>();
                shard.commits.push(Commit {
                    id: c.id.clone(),
                    time: c.time,
                    author: c.author.clone(),
                    subject: c.subject.clone(),
                    refs,
                    ..Commit::default()
                });
                shard.commits.len() - 1
            });
            positions.push(at);
        }
        bytes += path.len() + 8 + 5 * positions.len();
        shard.paths.push(PathLog {
            path: path.to_string(),
            total,
            commits: positions,
        });
        if bytes >= options.shard_bytes {
            close(&mut shard, first)?;
            local.clear();
            bytes = 0;
        }
    }
    if !shard.paths.is_empty() {
        close(&mut shard, first)?;
    }

    if let Some(c) = commits.iter().chain(older).find(|c| !full_id(&c.id)) {
        return Err(unwritable(&c.id));
    }

    // Mail shards, chosen by a hash of the Message-ID.
    let mut by_mail: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for c in commits.iter().rev() {
        for r in &c.refs {
            if r.kind.target() == Target::Mail {
                let list = by_mail.entry(&r.target).or_default();
                if !list.contains(&c.id.as_str()) {
                    list.push(&c.id);
                }
            }
        }
    }
    let mails = by_mail.len();
    let per_shard = options.mails_per_shard.max(1);
    let count = mails.div_ceil(per_shard).max(1).next_power_of_two();
    let mut rows: Vec<Vec<(&str, Vec<&str>)>> = vec![Vec::new(); count];
    for (id, list) in by_mail {
        rows[mail_slot(id, count)].push((id, list));
    }
    let mut mail_shards = Vec::with_capacity(count);
    for (n, rows) in rows.iter().enumerate() {
        let text = crate::index::write_mails(rows)
            .ok_or_else(|| unwritable(&format!("mail shard {n}")))?;
        mail_shards.push(text);
    }

    // Commit shards, chosen by the leading hex digits of the ID.
    let count = commits.len();
    let digits = digits_for(count, options.commits_per_shard);
    let slot = |id: &str| usize::from_str_radix(&id[..digits], 16).expect("validated ID");
    let mut groups: Vec<Shard> = vec![Shard::default(); 1 << (4 * digits)];
    commits.sort_unstable_by(|a, b| a.id.cmp(&b.id));
    for mut c in commits {
        for r in &c.refs {
            if r.kind == Kind::BackportOf && full_id(&r.target) {
                groups[slot(&r.target)]
                    .aliases
                    .push((r.target.clone(), c.id.clone()));
            }
        }
        let keep = c.paths.len().min(options.commit_paths);
        c.more_paths += c.paths.len() - keep;
        c.paths.truncate(keep);
        groups[slot(&c.id)].commits.push(c);
    }
    let mut commit_shards = Vec::with_capacity(groups.len());
    for (n, mut group) in groups.into_iter().enumerate() {
        group.aliases.sort_unstable();
        group.aliases.dedup();
        let text = group
            .write()
            .ok_or_else(|| unwritable(&format!("commit shard {n:x}")))?;
        commit_shards.push(text);
    }

    Ok(Built {
        commits: count,
        mails,
        digits,
        path_shards,
        commit_shards,
        mail_shards,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::{Touch, find_mail};

    fn id(n: usize) -> String {
        format!("{n:04x}").repeat(10)
    }

    fn commit(n: usize, refs: &[(Kind, &str)], paths: &[&str]) -> Commit {
        Commit {
            id: id(n),
            time: n as i64,
            author: format!("Author {n}"),
            subject: format!("subject {n}"),
            refs: refs
                .iter()
                .map(|(kind, target)| Ref {
                    kind: *kind,
                    target: target.to_string(),
                })
                .collect(),
            paths: paths
                .iter()
                .map(|p| Touch {
                    status: 'M',
                    path: p.to_string(),
                })
                .collect(),
            more_paths: 0,
        }
    }

    fn find(built: &Built, n: usize) -> Commit {
        let slot = usize::from_str_radix(&id(n)[..built.digits], 16).unwrap();
        let shard = Shard::parse(&built.commit_shards[slot]).unwrap();
        shard.commits_with_prefix(&id(n))[0].clone()
    }

    #[test]
    fn resolves_abbreviated_ids_and_adds_reverse_relations() {
        let up = "f".repeat(40);
        let commits = vec![
            commit(5, &[(Kind::Reverts, &id(3))], &["a"]),
            commit(
                4,
                &[(Kind::Fixes, &id(2)[..12]), (Kind::Fixes, "9999999")],
                &["a"],
            ),
            commit(
                3,
                &[(Kind::Fixes, &id(2)[..7]), (Kind::BackportOf, &up)],
                &["a"],
            ),
            commit(2, &[(Kind::Fixes, &id(2))], &["a"]),
        ];
        let built = build(commits, &|_| true, Options::default()).unwrap();
        let r = |kind, target: &str| Ref {
            kind,
            target: target.into(),
        };
        assert_eq!(
            find(&built, 4).refs,
            [r(Kind::Fixes, &id(2)), r(Kind::Fixes, "9999999")]
        );
        assert_eq!(
            find(&built, 2).refs,
            [
                r(Kind::Fixes, &id(2)),
                r(Kind::FixedBy, &id(3)),
                r(Kind::FixedBy, &id(4))
            ]
        );
        assert_eq!(
            find(&built, 3).refs,
            [
                r(Kind::Fixes, &id(2)),
                r(Kind::BackportOf, &up),
                r(Kind::RevertedBy, &id(5))
            ]
        );
        let shard = Shard::parse(&built.commit_shards[0xf]).unwrap();
        assert_eq!(
            shard.backports_of("fffffff"),
            [(up.as_str(), id(3).as_str())]
        );
    }

    #[test]
    fn ambiguous_prefixes_stay_as_written() {
        let a = format!("abcdef0{}", "1".repeat(33));
        let b = format!("abcdef0{}", "2".repeat(33));
        let mut commits = vec![
            commit(1, &[(Kind::Fixes, "abcdef0"), (Kind::Fixes, &a[..8])], &[]),
            Commit {
                id: a.clone(),
                ..Commit::default()
            },
            Commit {
                id: b,
                ..Commit::default()
            },
        ];
        link_commits(&mut commits).unwrap();
        assert_eq!(commits[0].refs[0].target, "abcdef0");
        assert_eq!(commits[0].refs[1].target, a);
        let twice = vec![commit(1, &[], &[]), commit(1, &[], &[])];
        assert_eq!(
            build(twice, &|_| true, Options::default()),
            Err(Error::Duplicate(id(1)))
        );
    }

    #[test]
    fn older_commits_are_listed_in_the_logs_alone() {
        // The file `back` was removed before the base and added again by
        // commit 5. Commits 2 and 1 of the base changed it before.
        let commits = vec![commit(5, &[(Kind::Link, "m5@x")], &["back", "a"])];
        let older = [
            commit(2, &[(Kind::Link, "m2@x")], &["back"]),
            commit(1, &[], &["back"]),
        ];
        let built = build_after(commits, &older, &|_| true, Options::default()).unwrap();
        assert_eq!((built.commits, built.mails), (1, 1));
        let shard = Shard::parse(&built.path_shards[0].1).unwrap();
        let log = shard.path("back").unwrap();
        assert_eq!(log.total, 3);
        let ids: Vec<&str> = log.commits.iter().map(|&n| &*shard.commits[n].id).collect();
        assert_eq!(ids, [id(5), id(2), id(1)]);
        assert_eq!(shard.commits[log.commits[1]].mails(), ["m2@x"]);
        assert_eq!(shard.path("a").unwrap().total, 1);
        // The commits of the base are in its own index.
        assert!(!built.commit_shards.iter().any(|text| text.contains(&id(2))));
        assert!(!built.mail_shards.iter().any(|text| text.contains("m2@x")));
    }

    #[test]
    fn path_logs_are_newest_first_capped_and_limited_to_live_paths() {
        let commits: Vec<Commit> = (0..10)
            .rev()
            .map(|n| commit(n, &[(Kind::Link, &format!("m{n}@x"))], &["a", "gone", "a"]))
            .chain([commit(99, &[], &["b"])])
            .collect();
        let options = Options {
            per_path: 3,
            ..Options::default()
        };
        let built = build(commits, &|p| p != "gone", options).unwrap();
        assert_eq!(built.path_shards.len(), 1);
        assert_eq!(built.path_shards[0].0, "a");
        let shard = Shard::parse(&built.path_shards[0].1).unwrap();
        let log = shard.path("a").unwrap();
        assert_eq!(log.total, 10);
        let ids: Vec<&str> = log.commits.iter().map(|&n| &*shard.commits[n].id).collect();
        assert_eq!(ids, [id(9), id(8), id(7)]);
        assert_eq!(shard.commits[log.commits[0]].mails(), ["m9@x"]);
        assert!(shard.commits[0].paths.is_empty());
        assert!(shard.path("gone").is_none());
        assert_eq!(shard.path("b").unwrap().total, 1);
    }

    #[test]
    fn shards_split_by_size_and_the_root_finds_every_path_commit_and_mail() {
        let paths: Vec<String> = (0..40).map(|n| format!("dir{}/f{n}.c", n % 4)).collect();
        let commits: Vec<Commit> = (0..300)
            .rev()
            .map(|n| {
                let mail = format!("mail{}@x", n / 2);
                let touched = [&*paths[n % 40], &*paths[(n * 7) % 40]];
                commit(n, &[(Kind::Link, &mail)], &touched)
            })
            .collect();
        let options = Options {
            shard_bytes: 2000,
            commits_per_shard: 8,
            mails_per_shard: 16,
            commit_paths: 1,
            ..Options::default()
        };
        let built = build(commits.clone(), &|_| true, options).unwrap();
        assert!(built.path_shards.len() > 3);
        assert_eq!(built.digits, 2);
        assert_eq!(built.commit_shards.len(), 256);
        assert_eq!(built.mails, 150);
        assert_eq!(built.mail_shards.len(), 16);

        // Assemble a root without compression: packed length = text length.
        let lens: Vec<usize> = built.texts().iter().map(|t| t.len()).collect();
        let root = built.root(&id(299), None, options.per_path, &lens).unwrap();
        let root = Root::parse(&root.write().unwrap()).unwrap();
        let pack: String = built.texts().concat();
        let read = |s: Span| &pack[s.offset..s.offset + s.packed];

        for path in &paths {
            let shard = Shard::parse(read(root.path_shard(path).unwrap())).unwrap();
            let log = shard.path(path).unwrap();
            let expected: Vec<&str> = commits
                .iter()
                .filter(|c| c.paths.iter().any(|t| &t.path == path))
                .map(|c| c.id.as_str())
                .collect();
            let got: Vec<&str> = log.commits.iter().map(|&n| &*shard.commits[n].id).collect();
            assert_eq!(got, expected, "{path}");
            assert_eq!(log.total, expected.len());
        }
        for c in &commits {
            let shard = Shard::parse(read(root.commit_shard(&c.id).unwrap())).unwrap();
            let found = shard.commits_with_prefix(&c.id[..12]);
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].subject, c.subject);
            assert_eq!(found[0].paths.len() + found[0].more_paths, c.paths.len());
            let mail = c.mails()[0];
            let linked = find_mail(read(root.mail_shard(mail).unwrap()), mail).unwrap();
            assert!(linked.contains(&c.id.as_str()));
            assert!(linked.len() <= 2);
        }
        assert!(root.path_shard("a").is_none());
        let other = Shard::parse(read(root.path_shard("zzz").unwrap())).unwrap();
        assert!(other.path("zzz").is_none());
    }

    #[test]
    fn an_empty_history_still_builds() {
        let built = build(Vec::new(), &|_| true, Options::default()).unwrap();
        assert_eq!((built.commits, built.mails, built.digits), (0, 0, 1));
        assert!(built.path_shards.is_empty());
        assert_eq!(built.commit_shards, vec![String::new(); 16]);
        assert_eq!(built.mail_shards, vec![String::new()]);
        assert_eq!(digits_for(512 * 16, 512), 1);
        assert_eq!(digits_for(512 * 16 + 1, 512), 2);
        assert_eq!(digits_for(usize::MAX, 512), 5);
    }
}
