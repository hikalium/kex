//! Builds an index from Git repositories laid out like public-inbox epochs
//! and reads it back through the data layer.

use kex_data::mail::Mail;
use kex_data::{Directory, Error};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

const DAY: i64 = 86_400;
/// 2024-03-01 00:00:00 UTC.
const T0: i64 = 1_709_251_200;

/// What one commit of an epoch does.
enum Step<'a> {
    /// Adds a mail as `m`: sent, received, raw text.
    Mail(i64, i64, &'a str),
    /// Removes a mail and names it in `d`.
    Remove(&'a str),
    /// A commit with neither file.
    Empty,
}

fn mail(id: &str, parent: Option<&str>, from: &str, subject: &str) -> String {
    let reply = parent.map_or(String::new(), |p| format!("In-Reply-To: <{p}>\r\n"));
    format!(
        "From: {from}\r\nSubject: {subject}\r\nMessage-ID: <{id}>\r\n{reply}\r\nThe body is not stored.\r\n"
    )
}

struct Work(PathBuf);

impl Work {
    fn new(name: &str) -> Work {
        let dir = std::env::temp_dir().join(format!("kex-mail-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Work(dir)
    }

    fn git(&self, repo: &str) -> Command {
        let mut cmd = Command::new("git");
        cmd.arg("--git-dir")
            .arg(self.0.join(repo))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1");
        cmd
    }

    /// Appends commits to the bare repository `repo`, creating it first.
    fn commits(&self, repo: &str, steps: &[Step]) {
        if !self.0.join(repo).exists() {
            std::fs::create_dir_all(self.0.join(repo)).unwrap();
            let made = self
                .git(repo)
                .args(["init", "-q", "--bare", "-b", "master"])
                .status();
            assert!(made.unwrap().success());
        }
        let mut stream = Vec::new();
        let grows = self
            .git(repo)
            .args(["rev-parse", "--verify", "--quiet", "master"])
            .output()
            .unwrap()
            .status
            .success();
        for (n, step) in steps.iter().enumerate() {
            let (sent, received) = match step {
                Step::Mail(sent, received, _) => (*sent, *received),
                _ => (T0, T0),
            };
            write!(
                stream,
                "commit refs/heads/master\n\
                 author A <a@example.org> {sent} +0000\n\
                 committer C <c@example.org> {received} +0000\n\
                 data 0\n"
            )
            .unwrap();
            if n == 0 && grows {
                stream.extend(b"from refs/heads/master^0\n");
            }
            stream.extend(b"deleteall\n");
            let file = match step {
                Step::Mail(_, _, raw) => Some(("m", raw)),
                Step::Remove(raw) => Some(("d", raw)),
                Step::Empty => None,
            };
            if let Some((name, raw)) = file {
                write!(
                    stream,
                    "M 100644 inline {name}\ndata {}\n{raw}\n",
                    raw.len()
                )
                .unwrap();
            }
        }
        let mut child = self
            .git(repo)
            .args(["fast-import", "--quiet"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(&stream).unwrap();
        assert!(child.wait().unwrap().success());
    }

    fn build(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_kex-mail-build"))
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.build(args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    fn extract(&self, repo: &str, list: &str, epoch: &str) -> String {
        self.ok(&[
            "extract", "--repo", repo, "--list", list, "--epoch", epoch, "--state", "state",
        ])
    }

    fn data(&self) -> Directory {
        Directory(self.0.join("out"))
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn shape(mail: &Mail, id: &str) -> Vec<(String, usize)> {
    let thread = mail.thread(id).expect("found");
    thread.into_iter().map(|m| (m.id, m.depth)).collect()
}

fn pairs(rows: &[(&str, usize)]) -> Vec<(String, usize)> {
    rows.iter()
        .map(|(id, depth)| (id.to_string(), *depth))
        .collect()
}

#[test]
fn indexes_epochs_and_follows_them_as_they_grow() {
    let work = Work::new("grow");
    let ada = "=?UTF-8?Q?Ada_L=C3=B6velace?= <ada@example.org>";
    let cover = mail("v1-0@x", None, ada, "[PATCH 0/1] sched: Add a thing");
    let patch = mail(
        "v1-1@x",
        Some("v1-0@x"),
        ada,
        "[PATCH 1/1] sched: Add\r\n it",
    );
    // The clock of this sender is a year off, so the time of receipt counts.
    let review = mail(
        "review@x",
        Some("v1-1@x"),
        "Bob <bob@example.org>",
        "Re: [PATCH 1/1] sched: Add it",
    );
    let no_id = "From: nobody\r\nSubject: no Message-ID\r\n\r\n";
    work.commits(
        "lkml-0.git",
        &[
            Step::Mail(T0, T0 + 5, &cover),
            Step::Mail(T0 + 1, T0 + 6, &patch),
            Step::Mail(T0 - 365 * DAY, T0 + 3600, &review),
            Step::Mail(T0, T0, no_id),
            Step::Empty,
        ],
    );
    let said = work.extract("lkml-0.git", "lkml", "0");
    assert!(
        said.contains("5 commits, 3 mails, 0 removals, 2 skipped"),
        "{said}"
    );
    let said = work.ok(&["index", "--state", "state", "--out", "out"]);
    assert!(
        said.contains("mails: 3 (3 read, 0 before --since, 0 removed or repeated)"),
        "{said}"
    );
    assert!(said.contains("threads: 1\n"), "{said}");

    let data = work.data();
    let index = Mail::open(&data).expect("opens");
    assert_eq!(index.root.sources.len(), 1);
    assert_eq!(
        (
            index.root.sources[0].list.as_str(),
            index.root.sources[0].mails
        ),
        ("lkml", 3)
    );
    let thread = index.thread("review@x").expect("found");
    assert_eq!(thread.len(), 3);
    assert_eq!(thread[0].from, "Ada Lövelace <ada@example.org>");
    assert_eq!(thread[1].subject, "[PATCH 1/1] sched: Add it");
    assert_eq!((thread[2].time, thread[2].depth), (T0 + 3600, 2));
    assert_eq!(thread[0].time, T0);

    // Nothing new: the state stays, and the index comes out the same.
    let pack = std::fs::read(work.0.join("out/mail.pack")).unwrap();
    assert!(
        work.extract("lkml-0.git", "lkml", "0")
            .contains("0 commits, 0 mails")
    );
    work.ok(&["index", "--state", "state", "--out", "out"]);
    assert_eq!(std::fs::read(work.0.join("out/mail.pack")).unwrap(), pack);

    // The epoch grows, a second epoch and a second list start. The other
    // list repeats a mail, and the archive removes one.
    let v2 = mail("v2-0@x", None, ada, "[PATCH v2 0/1] sched: add a thing");
    let late = mail(
        "late@x",
        Some("v1-0@x"),
        ada,
        "Re: [PATCH 0/1] sched: Add a thing",
    );
    let spam = mail("spam@x", None, "S <s@example.org>", "Buy now");
    work.commits(
        "lkml-0.git",
        &[Step::Mail(T0 + 2 * DAY, T0 + 2 * DAY, &spam)],
    );
    work.commits(
        "lkml-1.git",
        &[
            Step::Mail(T0 + 3 * DAY, T0 + 3 * DAY, &v2),
            Step::Remove(&spam),
            Step::Mail(T0 + 4 * DAY, T0 + 4 * DAY, &late),
        ],
    );
    work.commits(
        "mm-0.git",
        &[
            Step::Mail(T0 + 9 * DAY, T0 + 9 * DAY, &cover),
            Step::Mail(
                T0 - 400 * DAY,
                T0 - 400 * DAY,
                &mail("old@x", Some("gone@x"), ada, "Re: old"),
            ),
        ],
    );
    assert!(
        work.extract("lkml-0.git", "lkml", "0")
            .contains("1 commits, 1 mails")
    );
    let said = work.extract("lkml-1.git", "lkml", "1");
    assert!(
        said.contains("3 commits, 2 mails, 1 removals, 0 skipped"),
        "{said}"
    );
    work.extract("mm-0.git", "linux-mm", "0");
    let said = work.ok(&["index", "--state", "state", "--out", "out"]);
    assert!(
        said.contains("mails: 6 (8 read, 0 before --since, 2 removed or repeated)"),
        "{said}"
    );

    let index = Mail::open(&data).expect("opens");
    assert_eq!(index.root.sources.len(), 3);
    assert_eq!(
        shape(&index, "late@x"),
        pairs(&[("v1-0@x", 0), ("v1-1@x", 1), ("review@x", 2), ("late@x", 1)])
    );
    // The earliest copy wins, so the thread keeps its day.
    assert_eq!(index.thread("v1-0@x").expect("found")[0].time, T0);
    assert!(matches!(index.thread("spam@x"), Err(Error::NotFound(_))));
    let thread = index.thread("old@x").expect("found");
    assert_eq!(thread[0].parent.as_deref(), Some("gone@x"));
    let versions = index.versions("review@x").expect("found");
    let ids: Vec<_> = versions
        .iter()
        .map(|v| (v.version, v.id.as_str()))
        .collect();
    assert_eq!(ids, [(1, "v1-0@x"), (2, "v2-0@x")]);

    // Which of some Message-IDs the lists hold, and which list holds them.
    std::fs::write(
        work.0.join("ids"),
        "v1-0@x\nold@x\nnobody@x\nspam@x\nv1-0@x\n",
    )
    .unwrap();
    let said = work.ok(&[
        "covers",
        "--state",
        "state",
        "--ids",
        "ids",
        "--missing",
        "rest",
    ]);
    assert_eq!(
        said,
        "Message-IDs: 4\nheld by linux-mm: 2\nheld by lkml: 2\nadds linux-mm: 2, 2 held\nadds lkml: 1, 3 held\nheld: 3\n"
    );
    assert_eq!(
        std::fs::read_to_string(work.0.join("rest")).unwrap(),
        "nobody@x\n"
    );

    // --since leaves out the old mail and nothing else.
    let said = work.ok(&[
        "index",
        "--state",
        "state",
        "--out",
        "out",
        "--since",
        "2024-03-01",
    ]);
    assert!(
        said.contains("mails: 5 (8 read, 1 before --since"),
        "{said}"
    );
    let index = Mail::open(&data).expect("opens");
    assert_eq!(index.root.since, T0);
    assert!(matches!(index.thread("old@x"), Err(Error::NotFound(_))));
    assert_eq!(index.thread("late@x").expect("found").len(), 4);
}

#[test]
fn appends_the_index_to_a_data_directory_and_carries_it_to_new_commits() {
    use kex_data::{Memory, Sink, Site};
    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let work = Work::new("data");
    let ada = "Ada <ada@example.org>";
    work.commits(
        "lkml-0.git",
        &[
            Step::Mail(T0, T0, &mail("one@x", None, ada, "[PATCH] one")),
            Step::Mail(
                T0 + 9,
                T0 + 9,
                &mail("re@x", Some("one@x"), ada, "Re: [PATCH] one"),
            ),
        ],
    );
    work.extract("lkml-0.git", "lkml", "0");

    // A data directory as kex-build leaves it, with chunks of 64 bytes.
    let save = |memory: &Memory| {
        let chunks = memory
            .objects
            .keys()
            .filter(|k| k.starts_with("pack/"))
            .count();
        for (key, bytes) in &memory.objects {
            let path = work.0.join("data").join(key);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        std::fs::write(
            work.0.join("data/build/blobs"),
            format!("end {}\n", chunks * 64),
        )
        .unwrap();
    };
    let mut memory = Memory::publish(64, &[("master", A, &[("a.c", false, b"one\n")])]);
    memory.put("build/index", b"kex-index 1\n").unwrap();
    std::fs::create_dir_all(work.0.join("data/build")).unwrap();
    save(&memory);
    let index = ["index", "--state", "state", "--data", "data"];
    let said = work.ok(&index);
    assert!(said.contains("mails: 2\nthreads: 1\n"), "{said}");
    assert!(said.contains(&format!("named on {A}")), "{said}");

    let data = Directory(work.0.join("data"));
    let tagged = |commit: &str| {
        let site = Site::open(&data).unwrap();
        let row = site.releases().iter().find(|r| r.commit == commit).unwrap();
        row.extra
            .iter()
            .find(|(tag, _)| tag == "mail")
            .map(|(_, at)| at.offset)
    };
    let thread = || {
        let site = Site::open(&data).unwrap();
        shape(&Mail::of(&site, &data).unwrap(), "re@x")
    };
    assert_eq!(thread(), pairs(&[("one@x", 0), ("re@x", 1)]));
    let first = tagged(A).expect("tagged");
    // The index went to chunk files of its own, which the record lists.
    let record = std::fs::read_to_string(work.0.join("data/build/index")).unwrap();
    assert!(record.lines().count() > 1, "{record}");
    let end = std::fs::read_to_string(work.0.join("data/build/blobs")).unwrap();
    assert!(work.ok(&index).contains("unchanged"));
    assert_eq!(
        std::fs::read_to_string(work.0.join("data/build/blobs")).unwrap(),
        end
    );

    // A new commit arrives. The same state gives the same index, which is
    // named on the new commit without growing the pack.
    let read = |key: &str| std::fs::read(work.0.join("data").join(key)).unwrap();
    let list = String::from_utf8(read("releases")).unwrap();
    let rows = list.split_once('\n').unwrap().1;
    let row_b = rows.lines().next().unwrap().replace(A, B);
    let row_b = row_b.split("\tmail:").next().unwrap().to_string();
    let head = list.lines().next().unwrap();
    std::fs::write(
        work.0.join("data/releases"),
        format!("{head}\n{row_b}\n{rows}"),
    )
    .unwrap();
    let said = work.ok(&index);
    assert!(
        said.contains(&format!("carried the index from {A} to {B}")),
        "{said}"
    );
    assert_eq!(tagged(B), Some(first));
    assert_eq!(
        std::fs::read_to_string(work.0.join("data/build/blobs")).unwrap(),
        end
    );
    assert_eq!(thread(), pairs(&[("one@x", 0), ("re@x", 1)]));

    // New mail gives a new index after the old one.
    work.commits(
        "lkml-0.git",
        &[Step::Mail(
            T0 + 20,
            T0 + 20,
            &mail("two@x", Some("re@x"), ada, "Re: [PATCH] one"),
        )],
    );
    work.extract("lkml-0.git", "lkml", "0");
    let said = work.ok(&[
        "index", "--state", "state", "--data", "data", "--rev", "master",
    ]);
    assert!(said.contains("mails: 3\n"), "{said}");
    assert!(tagged(B).expect("tagged") > first);
    assert_eq!(thread(), pairs(&[("one@x", 0), ("re@x", 1), ("two@x", 2)]));
    let site = Site::open(&data).unwrap();
    let release = site.release(A).unwrap();
    let file = release.stat("a.c").unwrap();
    assert_eq!(release.bytes(&file).unwrap(), b"one\n");
}

#[test]
fn fetches_the_epochs_a_period_needs_and_then_only_the_open_ones() {
    let work = Work::new("fetch");
    let ada = "Ada <ada@example.org>";
    let at = |id: &str, parent: Option<&str>, time: i64| (mail(id, parent, ada, id), time);
    let steps = |mails: &[(String, i64)]| -> Vec<(String, i64)> { mails.to_vec() };
    let commit = |repo: &str, mails: Vec<(String, i64)>| {
        let steps: Vec<Step> = mails
            .iter()
            .map(|(raw, time)| Step::Mail(*time, *time, raw))
            .collect();
        work.commits(repo, &steps);
    };
    commit(
        "arch/lkml/0",
        steps(&[at("ancient@x", None, T0 - 900 * DAY)]),
    );
    commit(
        "arch/lkml/1",
        steps(&[
            at("older@x", None, T0 - 500 * DAY),
            at("old@x", None, T0 - 400 * DAY),
            at("a@x", None, T0),
        ]),
    );
    // One mail of the newest epoch carries a date of years ago.
    commit(
        "arch/lkml/2",
        steps(&[
            at("stray@x", None, T0 - 9000 * DAY),
            at("b@x", Some("a@x"), T0 + DAY),
        ]),
    );
    let archive = work.0.join("arch");
    let fetch = || {
        work.ok(&[
            "fetch",
            "--list",
            "lkml",
            "--state",
            "state",
            "--work",
            "clones",
            "--since",
            "2024-03-01",
            "--archive",
            archive.to_str().unwrap(),
        ])
    };
    let epochs = |said: &str| -> Vec<String> {
        said.lines()
            .map(|l| l.split(' ').nth(1).unwrap().to_string())
            .collect()
    };
    // Most of epoch 1 is from before the day, so epoch 0 is not needed.
    // The stray mail of epoch 2 does not end the walk there.
    let said = fetch();
    assert_eq!(epochs(&said), ["2", "1"], "{said}");
    assert!(!work.0.join("state/lkml.0.z").exists());
    assert_eq!(std::fs::read_dir(work.0.join("clones")).unwrap().count(), 0);
    // Only the newest epoch can have grown.
    let said = fetch();
    assert_eq!(epochs(&said), ["2"], "{said}");
    assert!(said.contains("0 commits, 0 mails"), "{said}");

    // A new epoch starts after epoch 2 got one more mail.
    commit(
        "arch/lkml/2",
        steps(&[at("c@x", Some("b@x"), T0 + 2 * DAY)]),
    );
    commit(
        "arch/lkml/3",
        steps(&[at("d@x", Some("c@x"), T0 + 3 * DAY)]),
    );
    let said = fetch();
    assert_eq!(epochs(&said), ["3", "2"], "{said}");
    assert!(
        said.contains("lkml 2") && said.contains("1 commits, 1 mails"),
        "{said}"
    );
    assert_eq!(epochs(&fetch()), ["3"]);

    work.ok(&[
        "index",
        "--state",
        "state",
        "--out",
        "out",
        "--since",
        "2024-03-01",
    ]);
    let data = work.data();
    let index = Mail::open(&data).expect("opens");
    assert_eq!(
        shape(&index, "d@x"),
        pairs(&[("a@x", 0), ("b@x", 1), ("c@x", 2), ("d@x", 3)])
    );
    assert!(matches!(index.thread("old@x"), Err(Error::NotFound(_))));

    // A list the archive lacks.
    let out = work.build(&[
        "fetch",
        "--list",
        "nolist",
        "--state",
        "state",
        "--work",
        "clones",
        "--archive",
        archive.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("not a public-inbox epoch"));
}

#[test]
fn refuses_a_repository_that_does_not_continue_the_state() {
    let work = Work::new("gap");
    let one = mail("one@x", None, "A <a@x>", "one");
    work.commits("a.git", &[Step::Mail(T0, T0, &one)]);
    work.commits(
        "b.git",
        &[Step::Mail(T0, T0, &mail("two@x", None, "A <a@x>", "two"))],
    );
    work.extract("a.git", "lkml", "0");
    let state = std::fs::read(work.0.join("state/lkml.0.z")).unwrap();
    let out = work.build(&[
        "extract", "--repo", "b.git", "--list", "lkml", "--epoch", "0", "--state", "state",
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("does not continue"));
    assert_eq!(std::fs::read(work.0.join("state/lkml.0.z")).unwrap(), state);
}

#[test]
fn reports_bad_arguments_and_bad_input() {
    let work = Work::new("args");
    for args in [
        &[][..],
        &["frobnicate"],
        &["extract", "--repo", "a.git"],
        &[
            "extract", "--repo", "a.git", "--list", "a/b", "--epoch", "0", "--state", "s",
        ],
        &[
            "extract", "--repo", "a.git", "--list", "lkml", "--epoch", "x", "--state", "s",
        ],
        &["index", "--state", "s"],
        &[
            "index",
            "--state",
            "s",
            "--out",
            "o",
            "--since",
            "yesterday",
        ],
        &["index", "--state", "s", "--out", "o", "--more"],
        &["fetch", "--list", "lkml", "--state", "s"],
        &["fetch", "--list", "a/b", "--state", "s", "--work", "w"],
        &[
            "fetch",
            "--list",
            "lkml",
            "--state",
            "s",
            "--work",
            "w",
            "--archive",
            "-x",
        ],
        &["index", "--state", "s", "--out", "o", "--data", "d"],
        &["index", "--state", "s", "--out", "o", "--rev", "master"],
    ] {
        assert_eq!(work.build(args).status.code(), Some(2), "{args:?}");
    }
    // No repository, no state, a state file that is not one.
    let no_repo = [
        "extract", "--repo", "none.git", "--list", "lkml", "--epoch", "0", "--state", "s",
    ];
    assert_eq!(work.build(&no_repo).status.code(), Some(1));
    std::fs::create_dir_all(work.0.join("empty")).unwrap();
    assert_eq!(
        work.build(&["index", "--state", "empty", "--out", "o"])
            .status
            .code(),
        Some(1)
    );
    std::fs::write(work.0.join("empty/lkml.0.z"), b"junk").unwrap();
    assert_eq!(
        work.build(&["index", "--state", "empty", "--out", "o"])
            .status
            .code(),
        Some(1)
    );
    assert!(!work.0.join("o/mail.z").exists());
}

#[test]
fn indexes_the_sample_mails_of_the_repository() {
    let work = Work::new("sample");
    let sample = concat!(env!("CARGO_MANIFEST_DIR"), "/../../samples/mail.txt");
    let said = work.ok(&["index", "--records", sample, "--out", "out"]);
    assert!(said.contains("threads: 4\n"), "{said}");

    let data = work.data();
    let index = Mail::open(&data).expect("opens");
    assert_eq!(index.root.sources[0].list, "sample");
    // The Message-IDs that the commits of samples/history-v6.12.txt name.
    let named = [
        ("20240813224016.051225657@infradead.org", 4),
        ("20240809092240.6921-1-kprateek.nayak@amd.com", 2),
        ("20230908162254.999499-4-bigeasy@linutronix.de", 3),
    ];
    for (id, mails) in named {
        assert_eq!(index.thread(id).expect("found").len(), mails, "{id}");
    }
    let versions = index
        .versions("20240809092240.6921-1-kprateek.nayak@amd.com")
        .expect("found");
    let seen: Vec<(u32, &str)> = versions
        .iter()
        .map(|v| (v.version, v.id.as_str()))
        .collect();
    assert_eq!(
        seen,
        [
            (1, "sample-v1@example.org"),
            (2, "20240809092240.6921-1-kprateek.nayak@amd.com")
        ]
    );

    let out = work.build(&[
        "index",
        "--state",
        "state",
        "--records",
        sample,
        "--out",
        "out",
    ]);
    assert_eq!(out.status.code(), Some(2));
}
