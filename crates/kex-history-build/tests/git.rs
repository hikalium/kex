//! Builds indexes from a real Git repository and reads them back through
//! the data layer.

use kex_data::history::History;
use kex_data::{Directory, Error, Sink, Site, Store, Writer};
use kex_history::index::Kind;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Repo {
    dir: PathBuf,
    clock: u32,
}

impl Repo {
    fn new(name: &str) -> Repo {
        let dir = std::env::temp_dir().join(format!("kex-build-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let repo = Repo { dir, clock: 0 };
        repo.git(&["init", "-q", "-b", "main"]);
        repo
    }

    fn git(&self, args: &[&str]) -> String {
        let date = format!("{} +0000", 1_700_000_000 + self.clock * 86400);
        let out = Command::new("git")
            .current_dir(&self.dir)
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Ada  Lovelace")
            .env("GIT_AUTHOR_EMAIL", "ada@example.org")
            .env("GIT_AUTHOR_DATE", &date)
            .env("GIT_COMMITTER_NAME", "C")
            .env("GIT_COMMITTER_EMAIL", "c@example.org")
            .env("GIT_COMMITTER_DATE", &date)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    /// Writes `files` (`None` deletes), commits and returns the commit ID.
    fn commit(&mut self, files: &[(&str, Option<&str>)], message: &str) -> String {
        self.clock += 1;
        for (path, text) in files {
            match text {
                Some(text) => std::fs::write(self.dir.join(path), text).unwrap(),
                None => std::fs::remove_file(self.dir.join(path)).unwrap(),
            }
        }
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
        self.git(&["rev-parse", "HEAD"])
    }
}

fn build(repo: &Repo, out: &Path, args: &[&str]) -> (bool, String) {
    let result = Command::new(env!("CARGO_BIN_EXE_kex-history-build"))
        .arg("--repo")
        .arg(repo.dir.join(".git"))
        .arg("--out")
        .arg(out)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&result.stdout).into_owned()
        + &String::from_utf8_lossy(&result.stderr);
    (result.status.success(), text)
}

#[test]
fn indexes_a_release_and_a_stable_branch_from_git() {
    let mut repo = Repo::new("flow");
    let c1 = repo.commit(
        &[
            ("a.c", Some("1\n")),
            ("b.c", Some("1\n")),
            ("dir name.c", Some("1\n")),
        ],
        "init: add files",
    );
    let c2 = repo.commit(
        &[("a.c", Some("2\n"))],
        "a: change\n\nBody.\n\nLink: https://lore.kernel.org/r/one@example.org\nSigned-off-by: A <a@example.org>",
    );
    repo.git(&["checkout", "-q", "-b", "side"]);
    let c3 = repo.commit(
        &[("b.c", Some("3\n"))],
        &format!(
            "b: fix\n\nFixes: {} (\"a: change\")\nLink: https://patch.msgid.link/two@example.org",
            &c2[..12]
        ),
    );
    repo.git(&["checkout", "-q", "main"]);
    repo.clock += 1;
    repo.git(&[
        "merge",
        "-q",
        "--no-ff",
        "-m",
        "Merge side\n\nLink: https://lore.kernel.org/r/merge@example.org",
        "side",
    ]);
    let c4 = repo.commit(
        &[("b.c", None)],
        &format!("Revert \"b: fix\"\n\nThis reverts commit {c3}."),
    );
    let release = c4.clone();
    let c5 = repo.commit(
        &[("a.c", Some("5\n"))],
        "a: later fix\n\nLink: https://lore.kernel.org/all/five@example.org/",
    );
    repo.git(&["checkout", "-q", "-b", "stable", &release]);
    let c6 = repo.commit(
        &[("a.c", Some("5\n"))],
        &format!("a: later fix\n\ncommit {c5} upstream.\n\nSigned-off-by: S <s@example.org>"),
    );

    let site = repo.dir.join("site");
    let (ok, text) = build(&repo, &site.join("rel"), &["--rev", &release]);
    assert!(ok, "{text}");
    assert!(text.contains("4 commits, 2 files"), "{text}");
    let store = Directory(site.clone());
    let h = History::open(&store, "rel").unwrap();
    assert_eq!(
        (h.root.commit.as_str(), h.root.commits, h.root.mails),
        (&*release, 4, 2)
    );
    assert_eq!(h.root.base, None);

    let log = h.log("a.c").unwrap();
    let ids: Vec<&str> = log.commits.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, [c2.as_str(), c1.as_str()]);
    assert_eq!(log.commits[0].author, "Ada Lovelace");
    assert_eq!(log.commits[0].time, 1_700_000_000 + 2 * 86400);
    assert_eq!(log.commits[0].subject, "a: change");
    assert_eq!(log.commits[0].mails(), ["one@example.org"]);
    assert_eq!(h.log("dir name.c").unwrap().total, 1);
    // b.c was deleted before the release, so it has no log; the commits remain.
    assert!(matches!(h.log("b.c"), Err(Error::NotFound(_))));

    let fix = h.commit(&c3[..10]).unwrap();
    let refs: Vec<(Kind, &str)> = fix
        .refs
        .iter()
        .map(|r| (r.kind, r.target.as_str()))
        .collect();
    assert_eq!(
        refs,
        [
            (Kind::Fixes, c2.as_str()),
            (Kind::Link, "two@example.org"),
            (Kind::RevertedBy, c4.as_str())
        ]
    );
    assert_eq!(
        (fix.paths[0].status, fix.paths[0].path.as_str()),
        ('M', "b.c")
    );
    let fixed = h.commit(&c2).unwrap();
    assert!(
        fixed
            .refs
            .iter()
            .any(|r| r.kind == Kind::FixedBy && r.target == c3)
    );
    let revert = h.commit(&c4).unwrap();
    assert_eq!(revert.paths[0].status, 'D');
    assert_eq!(h.commit(&c1).unwrap().paths.len(), 3);
    assert_eq!(h.mail("two@example.org").unwrap()[0].id, c3);
    // Merges are not indexed, so neither are links only a merge carries.
    assert!(matches!(
        h.mail("merge@example.org"),
        Err(Error::NotFound(_))
    ));
    assert!(matches!(h.commit(&c5), Err(Error::NotFound(_))));

    // The stable branch on top of the release: one backport, which borrows
    // the mail link of the mainline commit it names.
    let args = [
        "--rev",
        "stable",
        "--base",
        &release,
        "--upstream",
        "main",
        "--per-path",
        "1",
    ];
    let (ok, text) = build(&repo, &site.join("stable"), &args);
    assert!(ok, "{text}");
    assert!(text.contains("Copied 1 mail links"), "{text}");
    let s = History::open(&store, "stable").unwrap();
    assert_eq!((s.root.commit.as_str(), s.root.commits), (&*c6, 1));
    assert_eq!(s.root.base.as_deref(), Some(&*release));
    assert_eq!(s.root.per_path, 1);
    let backport = s.commit(&c6).unwrap();
    let refs: Vec<(Kind, &str)> = backport
        .refs
        .iter()
        .map(|r| (r.kind, r.target.as_str()))
        .collect();
    assert_eq!(
        refs,
        [
            (Kind::BackportOf, c5.as_str()),
            (Kind::UpstreamLink, "five@example.org")
        ]
    );
    assert_eq!(s.mail("five@example.org").unwrap()[0].id, c6);
    assert_eq!(s.backports(&c5[..12]).unwrap(), [(c5.clone(), c6.clone())]);
    assert_eq!(
        s.log("a.c").unwrap().commits[0].mails(),
        ["five@example.org"]
    );

    // Without --upstream the backport keeps the relation but gains no link.
    let (ok, _) = build(
        &repo,
        &site.join("plain"),
        &["--rev", "stable", "--base", &release],
    );
    assert!(ok);
    let plain = History::open(&store, "plain").unwrap();
    assert_eq!(plain.commit(&c6).unwrap().refs.len(), 1);
    assert_eq!(plain.root.mails, 0);

    // A shallow clone would make its oldest commit look like it adds every file.
    let shallow = repo.dir.join("shallow");
    let source = format!("file://{}", repo.dir.display());
    repo.git(&["clone", "-q", "--depth", "1", "--bare", &source, "shallow"]);
    let result = Command::new(env!("CARGO_BIN_EXE_kex-history-build"))
        .args(["--rev", "HEAD", "--repo"])
        .arg(&shallow)
        .arg("--out")
        .arg(site.join("shallow"))
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("shallow repository"));
    assert!(!site.join("shallow").exists());

    let _ = std::fs::remove_dir_all(&repo.dir);
}

#[test]
fn rejects_bad_arguments_and_unknown_commits() {
    let mut repo = Repo::new("args");
    repo.commit(&[("a", Some("1\n"))], "one");
    let out = repo.dir.join("out");
    for args in [
        &["--rev", "nope"][..],
        &["--rev", "main", "--base", "nope"],
        &["--rev", "main", "--upstream", "nope"],
    ] {
        let (ok, text) = build(&repo, &out, args);
        assert!(
            !ok && text.contains("nope does not name a commit"),
            "{args:?}: {text}"
        );
    }
    // Commits can also come from a text file, as the bundled samples do.
    let list = repo.dir.join("commits.txt");
    let id = "ab".repeat(20);
    std::fs::write(
        &list,
        format!("C {id} 7 A\tsubject\nL m@example.org\nT M a/b.c\n"),
    )
    .unwrap();
    let from_file = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_kex-history-build"))
            .arg("--commits")
            .arg(&list)
            .arg("--out")
            .arg(out.join("fixture"))
            .args(args)
            .output()
            .unwrap()
    };
    assert!(from_file(&["--rev", &id]).status.success());
    let store = Directory(out.clone());
    let h = History::open(&store, "fixture").unwrap();
    assert_eq!(
        h.log("a/b.c").unwrap().commits[0].mails(),
        ["m@example.org"]
    );
    assert_eq!(h.mail("m@example.org").unwrap()[0].subject, "subject");
    assert!(!from_file(&["--rev", "main"]).status.success());
    assert!(!from_file(&["--rev", &id, "--base", &id]).status.success());
    std::fs::write(&list, "P 1 0 a\n").unwrap();
    assert!(!from_file(&["--rev", &id]).status.success());

    for args in [
        &[][..],
        &["--rev"],
        &["--rev", "main", "--per-path", "0"],
        &["--rev", "main", "--frobnicate", "x"],
    ] {
        let (ok, text) = build(&repo, &out, args);
        assert!(!ok && text.contains("Usage:"), "{args:?}: {text}");
    }
    let _ = std::fs::remove_dir_all(&repo.dir);
}

#[test]
fn stores_indexes_in_the_pack_of_a_data_directory() {
    let mut repo = Repo::new("data");
    let first = repo.commit(
        &[("a.c", Some("1\n"))],
        "a: start\n\nLink: https://lore.kernel.org/r/first@example.org\n",
    );
    let base = repo.commit(&[("a.c", Some("2\n")), ("b.c", Some("b\n"))], "a: second\n");
    let stable = repo.commit(
        &[("a.c", Some("3\n"))],
        &format!("a: third\n\nFixes: {} (\"a: start\")\n", &first[..12]),
    );

    // A data directory as kex-build leaves it: two releases, a sealed pack
    // and the builder's record.
    let data = repo.dir.join("data");
    let mut writer = Writer::create(Directory(data.clone()), 256).unwrap();
    let at = writer.append(b"1\n").unwrap();
    let files = [kex_data::Entry {
        path: "a.c".into(),
        at,
        lines: 1,
        kind: "text",
    }];
    writer.release("v1", &base, &files, &[]).unwrap();
    writer.release("v1.y", &stable, &files, &[]).unwrap();
    writer.flush().unwrap();
    let blobs = "0123 0 0 9 1 1 text\n";
    let state = format!("end {}\n{blobs}", writer.end());
    writer.sink().put("build/blobs", state.as_bytes()).unwrap();
    writer.finish().unwrap();

    let run = |args: &[&str]| {
        let result = Command::new(env!("CARGO_BIN_EXE_kex-history-build"))
            .arg("--repo")
            .arg(repo.dir.join(".git"))
            .arg("--data")
            .arg(&data)
            .args(args)
            .output()
            .unwrap();
        (
            result.status.success(),
            String::from_utf8_lossy(&result.stderr).to_string(),
        )
    };
    let (ok, text) = run(&["--rev", &first]);
    assert!(!ok && text.contains("does not publish"), "{text}");
    let (ok, text) = run(&["--rev", &base]);
    assert!(ok, "{text}");
    let (ok, text) = run(&["--rev", &stable, "--base", &base]);
    assert!(ok, "{text}");

    let store = Directory(data.clone());
    let site = Site::open(&store).unwrap();
    let row = site.releases().iter().find(|r| r.name == "v1.y").unwrap();
    let h = History::of(&site, &store, row).unwrap();
    assert_eq!(h.root.commits, 1);
    assert_eq!(h.base().unwrap().root.commits, 2);
    let log = h.log("a.c").unwrap();
    let ids: Vec<&str> = log.commits.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, [&stable, &base, &first]);
    assert_eq!(h.mail("first@example.org").unwrap()[0].id, first);
    // A relation into the base keeps the ID as the message wrote it; the
    // chained index resolves it.
    let fixes = h.commit(&stable).unwrap().refs[0].target.clone();
    assert_eq!(fixes, first[..12]);
    assert_eq!(h.commit(&fixes).unwrap().id, first);
    assert!(!data.join("v1").exists());

    // kex-build finds its record with the new end, at a chunk boundary.
    let state = String::from_utf8(store.get("build/blobs").unwrap()).unwrap();
    let (end, rest) = state.split_once('\n').unwrap();
    let end: u64 = end.strip_prefix("end ").unwrap().parse().unwrap();
    assert_eq!(rest, blobs);
    assert_eq!(end % 256, 0);
    assert!(!data.join(format!("pack/{}", end / 256)).exists());
    assert!(data.join(format!("pack/{}", end / 256 - 1)).exists());

    // Building again replaces the tag and keeps the release readable.
    let (ok, text) = run(&["--rev", &base]);
    assert!(ok, "{text}");
    let site = Site::open(&store).unwrap();
    let row = site.releases().iter().find(|r| r.name == "v1").unwrap();
    assert_eq!(row.extra.len(), 1);
    assert_eq!(History::of(&site, &store, row).unwrap().root.commits, 2);
    let _ = std::fs::remove_dir_all(&repo.dir);
}
