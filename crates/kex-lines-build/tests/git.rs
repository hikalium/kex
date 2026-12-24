//! Builds line indexes from a real Git repository and checks them against
//! what `git blame` says.

use kex_data::lines::{Change, Lines};
use kex_data::{Directory, Sink, Site, Store, Writer};
use kex_lines::index::{By, Root, Shard};
use std::path::{Path, PathBuf};
use std::process::Command;

struct Repo {
    dir: PathBuf,
    clock: u32,
}

impl Repo {
    fn new(name: &str) -> Repo {
        let dir = std::env::temp_dir().join(format!("kex-lines-{name}-{}", std::process::id()));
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
            .env("GIT_AUTHOR_NAME", "Ada Lovelace")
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
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// Writes `files` (`None` deletes), commits and returns the commit ID.
    fn commit(&mut self, files: &[(&str, Option<&[u8]>)], message: &str) -> String {
        self.clock += 1;
        for (path, bytes) in files {
            let path = self.dir.join(path);
            match bytes {
                Some(bytes) => {
                    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                    std::fs::write(path, bytes).unwrap();
                }
                None => std::fs::remove_file(path).unwrap(),
            }
        }
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "--allow-empty", "-m", message]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn git_dir(&self) -> PathBuf {
        self.dir.join(".git")
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn build(repo: &Repo, out: &str, more: &[&str]) -> (bool, String) {
    let out_dir = repo.dir.join(out);
    let run = Command::new(env!("CARGO_BIN_EXE_kex-lines-build"))
        .arg("--repo")
        .arg(repo.git_dir())
        .arg("--out")
        .arg(&out_dir)
        .args(more)
        .output()
        .unwrap();
    let text =
        String::from_utf8_lossy(&run.stdout).to_string() + &String::from_utf8_lossy(&run.stderr);
    (run.status.success(), text)
}

fn unzip(bytes: &[u8]) -> String {
    let raw = miniz_oxide::inflate::decompress_to_vec_zlib(bytes).unwrap();
    String::from_utf8(raw).unwrap()
}

/// A path and, for each of its lines, the commit that changed it last. An
/// older line is `-` followed by its line in the base commit, if known.
type FileLines = (String, Vec<String>);

/// Every file of the index at `dir`.
fn read(dir: &Path) -> (Root, Vec<FileLines>) {
    let root = Root::parse(&unzip(&std::fs::read(dir.join("lines.z")).unwrap())).unwrap();
    let pack = std::fs::read(dir.join("lines.pack")).unwrap();
    let mut files = Vec::new();
    for (_, span) in &root.shards {
        let text = unzip(&pack[span.offset..span.offset + span.packed]);
        let shard = Shard::parse(&text).unwrap();
        for f in &shard.files {
            let mut lines = Vec::new();
            for r in &f.runs {
                for n in 0..r.len {
                    lines.push(match r.by {
                        By::Commit(c) => shard.commits[c].clone(),
                        By::Older(None) => "-".to_string(),
                        By::Older(Some(line)) => format!("-{}", line + n),
                    });
                }
            }
            files.push((f.path.clone(), lines));
        }
    }
    (root, files)
}

/// The commit of each line as `git blame` prints it.
fn blame(repo: &Repo, rev: &str, path: &str) -> Vec<String> {
    repo.git(&["blame", "-l", "-s", "--root", rev, "--", path])
        .lines()
        .map(|line| line[..40].to_string())
        .collect()
}

#[test]
fn every_line_names_the_commit_git_blame_names() {
    let mut repo = Repo::new("whole");
    let first = repo.commit(
        &[
            ("kernel/a b.c", Some(b"one\ntwo\nthree\nfour\n")),
            ("empty", Some(b"")),
            ("bin", Some(b"\x00\x01\n\xff\n")),
            ("latin", Some(b"caf\xe9\nth\xe9")),
            ("gone", Some(b"x\n")),
        ],
        "first",
    );
    let second = repo.commit(
        &[
            ("kernel/a b.c", Some(b"one\nTWO\nthree\nfour\nfive")),
            ("gone", None),
        ],
        "second",
    );
    repo.git(&["mv", "kernel/a b.c", "kernel/moved.c"]);
    std::os::unix::fs::symlink("kernel/moved.c", repo.dir.join("link")).unwrap();
    let third = repo.commit(&[("new", Some(b"n\n"))], "third");

    let (ok, text) = build(&repo, "out", &["--rev", "main", "--jobs", "2"]);
    assert!(ok, "{text}");
    // The symbolic link is not a file with lines.
    assert!(text.contains("3 of 5 files to index"), "{text}");
    assert!(
        text.contains("left out 1 with a NUL byte, 1 empty"),
        "{text}"
    );
    let (root, files) = read(&repo.dir.join("out"));
    assert_eq!(root.commit, third);
    assert_eq!(root.base, None);
    assert_eq!((root.files, root.lines), (3, 8));
    let paths: Vec<&str> = files.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(paths, ["kernel/moved.c", "latin", "new"]);
    for (path, lines) in &files {
        assert_eq!(*lines, blame(&repo, "main", path), "{path}");
    }
    // The rename is followed: the lines keep the commits that wrote them.
    let ids = |list: &[&String]| -> Vec<String> { list.iter().map(|id| id.to_string()).collect() };
    assert_eq!(files[0].1, ids(&[&first, &second, &first, &first, &second]));
    assert_eq!(files[1].1, ids(&[&first, &first]));
    assert_eq!(files[2].1, ids(&[&third]));
}

#[test]
fn a_base_limits_the_files_and_marks_older_lines() {
    let mut repo = Repo::new("base");
    repo.commit(
        &[
            ("a.c", Some(b"1\n2\n3\n")),
            ("same.c", Some(b"s\n")),
            ("back.c", Some(b"b\n")),
        ],
        "first",
    );
    let base = repo.commit(&[("a.c", Some(b"1\n2\n3\n4\n"))], "base");
    let changed = repo.commit(
        &[("a.c", Some(b"1\ntwo\n3\n4\n")), ("back.c", Some(b"B\n"))],
        "changed",
    );
    let reverted = repo.commit(&[("back.c", Some(b"b\n"))], "reverted");
    // A second history without a common ancestor, merged in.
    repo.git(&["checkout", "-q", "--orphan", "side"]);
    repo.git(&["rm", "-rfq", "."]);
    let root_commit = repo.commit(&[("side.c", Some(b"r\n"))], "another root");
    repo.git(&["checkout", "-q", "main"]);
    repo.clock += 1;
    repo.git(&[
        "merge",
        "-q",
        "--allow-unrelated-histories",
        "-m",
        "merge",
        "side",
    ]);

    let journal = repo.dir.join("journal");
    let args = [
        "--rev",
        "main",
        "--base",
        base.as_str(),
        "--journal",
        journal.to_str().unwrap(),
    ];
    let (ok, text) = build(&repo, "out", &args);
    assert!(ok, "{text}");
    assert!(text.contains("3 of 4 files to index"), "{text}");
    let (root, files) = read(&repo.dir.join("out"));
    assert_eq!(root.base.as_deref(), Some(base.as_str()));
    assert_eq!(
        files,
        [
            // The lines the base has say where they are in the base.
            (
                "a.c".to_string(),
                vec!["-1".to_string(), changed.clone(), "-3".into(), "-4".into()]
            ),
            // Changed and changed back since the base: the blob is the
            // same, the commit is not.
            ("back.c".to_string(), vec![reverted.clone()]),
            // Git stops at a commit without parents, but this one is not
            // older than the base.
            ("side.c".to_string(), vec![root_commit.clone()]),
        ]
    );

    // A second run takes everything from the journal.
    let pack = std::fs::read(repo.dir.join("out/lines.pack")).unwrap();
    let (ok, text) = build(&repo, "again", &args);
    assert!(ok, "{text}");
    assert!(
        text.contains("3 files are in the journal already"),
        "{text}"
    );
    assert!(text.contains("Blamed 0 files"), "{text}");
    assert_eq!(
        std::fs::read(repo.dir.join("again/lines.pack")).unwrap(),
        pack
    );

    // A journal of another build is refused rather than mixed in.
    let (ok, text) = build(
        &repo,
        "other",
        &["--rev", "main", "--journal", journal.to_str().unwrap()],
    );
    assert!(!ok);
    assert!(text.contains("another commit or base"), "{text}");
}

#[test]
fn bad_input_is_refused() {
    let mut repo = Repo::new("bad");
    repo.commit(&[("a", Some(b"1\n"))], "first");
    repo.commit(&[("a", Some(b"2\n"))], "second");
    let (ok, text) = build(&repo, "out", &["--rev", "nothing"]);
    assert!(!ok);
    assert!(text.contains("nothing does not name a commit"), "{text}");
    let (ok, text) = build(&repo, "out", &["--rev", "main", "--previous", "main~1"]);
    assert!(!ok);
    assert!(text.contains("--previous needs --data"), "{text}");

    let shallow = repo.dir.join("shallow.git");
    let url = format!("file://{}", repo.dir.display());
    repo.git(&[
        "clone",
        "-q",
        "--bare",
        "--depth",
        "1",
        &url,
        shallow.to_str().unwrap(),
    ]);
    let run = Command::new(env!("CARGO_BIN_EXE_kex-lines-build"))
        .arg("--repo")
        .arg(&shallow)
        .args(["--rev", "main", "--out"])
        .arg(repo.dir.join("out"))
        .output()
        .unwrap();
    assert!(!run.status.success());
    assert!(String::from_utf8_lossy(&run.stderr).contains("shallow repository"));
    assert!(!repo.dir.join("out").exists());
}

#[test]
fn an_index_can_be_built_from_a_text_file() {
    let dir = std::env::temp_dir().join(format!("kex-lines-from-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (a, b) = ("a".repeat(40), "b".repeat(40));
    let text = format!("C {a}\nC {b}\nF 5 1*2,0,1*2 x/y.c\nF 1 0 z\n");
    std::fs::write(dir.join("lines.txt"), &text).unwrap();
    let run = |rev: &str| {
        Command::new(env!("CARGO_BIN_EXE_kex-lines-build"))
            .arg("--from")
            .arg(dir.join("lines.txt"))
            .args(["--rev", rev, "--out"])
            .arg(dir.join("out"))
            .output()
            .unwrap()
    };
    assert!(!run("v1").status.success());
    assert!(run(&b).status.success());
    let (root, files) = read(&dir.join("out"));
    assert_eq!(
        (root.commit.as_str(), root.files, root.lines),
        (b.as_str(), 2, 6)
    );
    assert_eq!(files[0].1[2], a);
    assert_eq!(files[1], ("z".to_string(), vec![a]));
    std::fs::write(dir.join("lines.txt"), "C short\n").unwrap();
    assert!(!run(&b).status.success());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_stable_index_in_a_data_directory_continues_into_its_base() {
    let mut repo = Repo::new("data");
    let first = repo.commit(
        &[("a.c", Some(b"1\n2\n3\n")), ("b.c", Some(b"b\n"))],
        "first",
    );
    let base = repo.commit(&[("a.c", Some(b"1\n2\n3\n4\n"))], "base");
    let stable = repo.commit(&[("a.c", Some(b"0\n1\n3\n4\n"))], "stable");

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
        let result = Command::new(env!("CARGO_BIN_EXE_kex-lines-build"))
            .arg("--repo")
            .arg(repo.git_dir())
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
    let lines = Lines::of(&site, &store, row).unwrap();
    assert_eq!((lines.root.files, lines.root.lines), (1, 4));
    assert_eq!(lines.base().unwrap().root.files, 2);
    let change = |commit: &String, ranges: &[(usize, usize)]| Change {
        commit: Some(commit.clone()),
        ranges: ranges.to_vec(),
    };
    // Stable lines 2 to 4 are the base's lines 1, 3 and 4.
    assert_eq!(
        lines.changed_by("a.c", 1, 4).unwrap(),
        [
            change(&stable, &[(1, 1)]),
            change(&first, &[(2, 3)]),
            change(&base, &[(4, 4)]),
        ]
    );
    // The stable release did not change b.c, so only the base holds it.
    assert_eq!(
        lines.changed_by("b.c", 1, 1).unwrap(),
        [change(&first, &[(1, 1)])]
    );
    assert!(!data.join("v1").exists());

    // kex-build finds its record with the new end, at a chunk boundary.
    let state = String::from_utf8(store.get("build/blobs").unwrap()).unwrap();
    let (end, rest) = state.split_once('\n').unwrap();
    let end: u64 = end.strip_prefix("end ").unwrap().parse().unwrap();
    assert_eq!(rest, blobs);
    assert_eq!(end % 256, 0);
    assert!(data.join(format!("pack/{}", end / 256 - 1)).exists());
}

#[test]
fn files_unchanged_since_a_previous_index_are_copied_from_it() {
    let mut repo = Repo::new("previous");
    let root = repo.commit(
        &[
            ("a.c", Some(b"1\n2\n3\n")),
            ("b.c", Some(b"1\n2\n")),
            ("same.c", Some(b"s\n")),
            ("back.c", Some(b"x\ny\n")),
            ("gone.c", Some(b"g\n")),
        ],
        "root",
    );
    repo.git(&["checkout", "-q", "-b", "side"]);
    let side = repo.commit(&[("b.c", Some(b"1\n2\nside\n"))], "side");
    repo.git(&["checkout", "-q", "main"]);
    let previous = repo.commit(&[("a.c", Some(b"1\n2\n3\n4\n"))], "previous");
    // back.c changes and returns to the same bytes: its blob is the one of
    // the previous commit, its blame is not.
    repo.commit(&[("back.c", Some(b"x\nz\n")), ("gone.c", None)], "there");
    let back = repo.commit(
        &[("back.c", Some(b"x\ny\n")), ("new.c", Some(b"n\n"))],
        "back",
    );
    repo.clock += 1;
    repo.git(&["merge", "-q", "--no-ff", "-m", "merge", "side"]);
    let head = repo.git(&["rev-parse", "HEAD"]);

    let data = repo.dir.join("data");
    let mut writer = Writer::create(Directory(data.clone()), 256).unwrap();
    let at = writer.append(b"1\n").unwrap();
    let files = [kex_data::Entry {
        path: "a.c".into(),
        at,
        lines: 1,
        kind: "text",
    }];
    for (name, commit) in [("old", &previous), ("side", &side), ("new", &head)] {
        writer.release(name, commit, &files, &[]).unwrap();
    }
    writer.flush().unwrap();
    let state = format!("end {}\n", writer.end());
    writer.sink().put("build/blobs", state.as_bytes()).unwrap();
    writer.finish().unwrap();

    let run = |args: &[&str]| {
        let result = Command::new(env!("CARGO_BIN_EXE_kex-lines-build"))
            .arg("--repo")
            .arg(repo.git_dir())
            .arg("--data")
            .arg(&data)
            .args(args)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&result.stdout).to_string()
            + &String::from_utf8_lossy(&result.stderr);
        assert!(result.status.success(), "{text}");
        text
    };
    let check = || {
        let store = Directory(data.clone());
        let site = Site::open(&store).unwrap();
        let row = site.releases().iter().find(|r| r.name == "new").unwrap();
        let lines = Lines::alone(&site, &store, row).unwrap();
        assert_eq!(lines.root.base, None);
        let files = lines.files().unwrap();
        let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["a.c", "b.c", "back.c", "new.c", "same.c"]);
        for file in &files {
            let mut commits = Vec::new();
            for (len, by) in &file.runs {
                let By::Commit(id) = by else {
                    panic!("{}: a line without a commit", file.path)
                };
                commits.extend(std::iter::repeat_n(id.clone(), *len));
            }
            assert_eq!(commits, blame(&repo, &head, &file.path), "{}", file.path);
        }
        let back_c = files.iter().find(|f| f.path == "back.c").unwrap();
        assert_eq!(back_c.runs[1], (1, By::Commit(back.clone())));
    };

    // No index to copy from yet: every file is blamed.
    let text = run(&["--rev", &head, "--previous", &previous]);
    assert!(text.contains("it has no line index"), "{text}");
    assert!(text.contains("Blamed 5 files"), "{text}");
    check();

    run(&["--rev", &previous]);
    run(&["--rev", &side]);
    // a.c and same.c are copied; b.c came with the merge, back.c changed
    // on the way and new.c is new.
    let text = run(&["--rev", &head, "--previous", &previous]);
    assert!(text.contains("2 files are unchanged since"), "{text}");
    assert!(text.contains("Blamed 3 files"), "{text}");
    check();

    // The second parent of the merge is not on the first-parent chain.
    let text = run(&["--rev", &head, "--previous", &side]);
    assert!(text.contains("not a first-parent ancestor"), "{text}");
    assert!(text.contains("Blamed 5 files"), "{text}");
    check();
    let text = run(&["--rev", &head, "--previous", &root]);
    assert!(text.contains("does not publish it"), "{text}");
}
