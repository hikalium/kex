//! Commit history, mail links and commit relations of one release, read
//! through a [`Store`] from `history.z` and `history.pack`.

use crate::{Error, Memory, Result, Store};
use kex_history::build::{self, Options};
use kex_history::index::{Commit, MAX_SHARD, MIN_PREFIX, Root, Shard, Span, find_mail, hex};

/// Largest decompressed root the reader accepts, in bytes.
const MAX_ROOT: usize = 16 * 1024 * 1024;

fn unzip(bytes: &[u8], limit: usize, what: &str) -> Result<Vec<u8>> {
    miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(bytes, limit)
        .map_err(|e| Error::Data(format!("{what}: {e}")))
}

/// The history index of one release.
pub struct History<'s> {
    store: &'s dyn Store,
    /// The name the store publishes the release under, such as `v6.12`.
    pub name: String,
    pub root: Root,
}

/// The commits that changed one file.
#[derive(Debug, PartialEq, Eq)]
pub struct FileLog {
    /// How many indexed commits changed the file.
    pub total: usize,
    /// The newest of them, newest first.
    pub commits: Vec<Commit>,
}

impl<'s> History<'s> {
    /// Opens the history index of the release called `name`.
    pub fn open(store: &'s dyn Store, name: &str) -> Result<Self> {
        let packed = store.get(&format!("{name}/history.z"))?;
        let text = String::from_utf8(unzip(&packed, MAX_ROOT, "history index")?)
            .map_err(|_| Error::Data(format!("{name}: history index is not UTF-8")))?;
        let root = Root::parse(&text)
            .ok_or_else(|| Error::Data(format!("{name}: malformed history index")))?;
        Ok(Self {
            store,
            name: name.into(),
            root,
        })
    }

    fn shard_text(&self, span: Span) -> Result<String> {
        let key = format!("{}/history.pack", self.name);
        let packed = self
            .store
            .range(&key, span.offset as u64, span.packed as u64)?;
        let what = format!("{key} at {}", span.offset);
        let bytes = unzip(&packed, span.size.min(MAX_SHARD), &what)?;
        if bytes.len() != span.size {
            return Err(Error::Data(format!(
                "{what}: {} bytes, index says {}",
                bytes.len(),
                span.size
            )));
        }
        String::from_utf8(bytes).map_err(|_| Error::Data(format!("{what}: not UTF-8")))
    }

    fn shard(&self, span: Span) -> Result<Shard> {
        let text = self.shard_text(span)?;
        Shard::parse(&text).ok_or_else(|| {
            Error::Data(format!(
                "{}/history.pack at {}: malformed",
                self.name, span.offset
            ))
        })
    }

    /// The commits that changed exactly `path`, newest first.
    pub fn log(&self, path: &str) -> Result<FileLog> {
        let missing = || Error::NotFound(format!("history of {}:{path}", self.name));
        let shard = self.shard(self.root.path_shard(path).ok_or_else(missing)?)?;
        let log = shard.path(path).ok_or_else(missing)?;
        Ok(FileLog {
            total: log.total,
            commits: log
                .commits
                .iter()
                .map(|&n| shard.commits[n].clone())
                .collect(),
        })
    }

    fn prefix(&self, prefix: &str) -> Result<()> {
        if (MIN_PREFIX..=40).contains(&prefix.len()) && hex(prefix) {
            Ok(())
        } else {
            Err(Error::NotFound(format!(
                "commit {prefix}: an ID is {MIN_PREFIX} to 40 lowercase hex digits"
            )))
        }
    }

    /// Every commit whose ID starts with `prefix`, with its relations and
    /// changed paths. Empty when there is none.
    pub fn commits(&self, prefix: &str) -> Result<Vec<Commit>> {
        self.prefix(prefix)?;
        let Some(span) = self.root.commit_shard(prefix) else {
            return Ok(Vec::new());
        };
        let shard = self.shard(span)?;
        Ok(shard
            .commits_with_prefix(prefix)
            .into_iter()
            .cloned()
            .collect())
    }

    /// The one commit whose ID starts with `prefix`.
    pub fn commit(&self, prefix: &str) -> Result<Commit> {
        let mut found = self.commits(prefix)?;
        match found.len() {
            1 => Ok(found.pop().expect("one")),
            0 => Err(Error::NotFound(format!("commit {prefix} in {}", self.name))),
            n => Err(Error::NotFound(format!(
                "commit {prefix} is ambiguous in {}: {n} commits",
                self.name
            ))),
        }
    }

    /// The commits of this release that backport a mainline commit whose ID
    /// starts with `prefix`, as (mainline commit, backport).
    pub fn backports(&self, prefix: &str) -> Result<Vec<(String, String)>> {
        self.prefix(prefix)?;
        let Some(span) = self.root.commit_shard(prefix) else {
            return Ok(Vec::new());
        };
        let shard = self.shard(span)?;
        Ok(shard
            .backports_of(prefix)
            .into_iter()
            .map(|(from, to)| (from.to_string(), to.to_string()))
            .collect())
    }

    /// The commits that link to the mail with this Message-ID, oldest first.
    pub fn mail(&self, id: &str) -> Result<Vec<Commit>> {
        let missing = || Error::NotFound(format!("mail {id} in {}", self.name));
        let span = self.root.mail_shard(id).ok_or_else(missing)?;
        let text = self.shard_text(span)?;
        let ids = find_mail(&text, id).ok_or_else(|| {
            Error::Data(format!(
                "{}/history.pack at {}: malformed",
                self.name, span.offset
            ))
        })?;
        if ids.is_empty() {
            return Err(missing());
        }
        ids.into_iter()
            .map(|commit| match self.commit(commit) {
                Err(Error::NotFound(what)) => Err(Error::Data(format!(
                    "mail {id} names a commit the index lacks: {what}"
                ))),
                other => other,
            })
            .collect()
    }
}

impl Memory {
    /// Publishes a history index for release `name` at `commit`, built from
    /// `commits` (newest first). Every path the commits changed gets a log.
    pub fn publish_history(&mut self, name: &str, commit: &str, commits: Vec<Commit>) {
        let options = Options::default();
        let built = build::build(commits, &|_| true, options).expect("valid commits");
        let mut pack = Vec::new();
        let mut lens = Vec::new();
        for text in built.texts() {
            let packed = if text.is_empty() {
                Vec::new()
            } else {
                miniz_oxide::deflate::compress_to_vec_zlib(text.as_bytes(), 6)
            };
            lens.push(packed.len());
            pack.extend(packed);
        }
        let root = built
            .root(commit, None, options.per_path, &lens)
            .and_then(|root| root.write())
            .expect("valid root");
        let root = miniz_oxide::deflate::compress_to_vec_zlib(root.as_bytes(), 6);
        self.objects.insert(format!("{name}/history.z"), root);
        self.objects.insert(format!("{name}/history.pack"), pack);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kex_history::index::{Kind, Ref, Touch};

    const HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn id(n: u8) -> String {
        format!("{n:02x}").repeat(20)
    }

    fn commit(n: u8, refs: &[(Kind, &str)], paths: &[&str]) -> Commit {
        Commit {
            id: id(n),
            time: i64::from(n) * 86400,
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

    fn store() -> Memory {
        let mut m = Memory::publish(64, &[("v1", HEAD, &[("a.c", false, b"x\n")])]);
        let upstream = "f".repeat(40);
        m.publish_history(
            "v1",
            HEAD,
            vec![
                commit(
                    4,
                    &[(Kind::Fixes, &id(2)[..12]), (Kind::Link, "m4@x")],
                    &["a.c"],
                ),
                commit(
                    3,
                    &[(Kind::BackportOf, &upstream), (Kind::Link, "m2@x")],
                    &["b.c"],
                ),
                commit(2, &[(Kind::Link, "m2@x")], &["a.c", "b.c"]),
            ],
        );
        m
    }

    #[test]
    fn answers_logs_commits_mails_and_backports() {
        let m = store();
        let h = History::open(&m, "v1").unwrap();
        assert_eq!(h.root.commit, HEAD);
        let log = h.log("a.c").unwrap();
        assert_eq!(log.total, 2);
        assert_eq!(log.commits[0].id, id(4));
        assert_eq!(log.commits[0].mails(), ["m4@x"]);
        assert_eq!(log.commits[1].id, id(2));
        assert!(matches!(h.log("a"), Err(Error::NotFound(_))));
        assert!(matches!(h.log("zzz"), Err(Error::NotFound(_))));

        let fixed = h.commit(&id(2)[..7]).unwrap();
        assert_eq!(fixed.refs[1].kind, Kind::FixedBy);
        assert_eq!(fixed.refs[1].target, id(4));
        assert_eq!(fixed.paths.len(), 2);
        assert_eq!(h.commit(&id(4)).unwrap().refs[0].target, id(2));
        assert!(matches!(h.commit("0505050"), Err(Error::NotFound(_))));
        assert!(matches!(h.commit("040404"), Err(Error::NotFound(_))));
        assert!(matches!(h.commit("ABCDEF0"), Err(Error::NotFound(_))));

        let linked: Vec<String> = h.mail("m2@x").unwrap().into_iter().map(|c| c.id).collect();
        assert_eq!(linked, [id(2), id(3)]);
        assert!(matches!(h.mail("none@x"), Err(Error::NotFound(_))));

        assert_eq!(h.backports("fffffff").unwrap(), [("f".repeat(40), id(3))]);
        assert_eq!(h.backports(&id(4)).unwrap(), []);
    }

    #[test]
    fn reports_damaged_or_missing_indexes_as_data_errors() {
        let mut m = store();
        let pack = m.objects.get_mut("v1/history.pack").unwrap();
        for byte in pack.iter_mut() {
            *byte ^= 0x55;
        }
        let h = History::open(&m, "v1").unwrap();
        assert!(matches!(h.log("a.c"), Err(Error::Data(_))));
        assert!(matches!(h.commit(&id(2)), Err(Error::Data(_))));
        assert!(matches!(h.mail("m2@x"), Err(Error::Data(_))));
        m.objects.insert("v1/history.z".into(), vec![1, 2, 3]);
        assert!(matches!(History::open(&m, "v1"), Err(Error::Data(_))));
        m.objects.remove("v1/history.z");
        assert!(matches!(History::open(&m, "v1"), Err(Error::Data(_))));
    }
}
