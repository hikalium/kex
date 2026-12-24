//! Runs `log`, `commit` and `mail` against a small site directory on disk.

use kex_data::Memory;
use kex_history::index::{Commit, Kind, Ref, Touch};
use std::path::{Path, PathBuf};

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

fn id(n: u8) -> String {
    format!("{n:02x}").repeat(20)
}

fn commit(n: u8, refs: &[(Kind, &str)], paths: &[&str]) -> Commit {
    Commit {
        id: id(n),
        time: 1_694_190_174 + i64::from(n) * 86400,
        author: format!("Author {n}"),
        subject: format!("sched: change \"{n}\""),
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

fn site(name: &str, history: bool) -> PathBuf {
    let mut memory = Memory::publish(
        64,
        &[("v1", SHA, &[("kernel/a b.c", false, b"one\ntwo\n")])],
    );
    if history {
        let upstream = "f".repeat(40);
        memory.publish_history(
            "v1",
            SHA,
            vec![
                commit(
                    4,
                    &[
                        (Kind::Fixes, &id(2)[..12]),
                        (Kind::Link, "m4/x@example.org"),
                        (
                            Kind::WebLink,
                            "https://bugzilla.kernel.org/show_bug.cgi?id=1",
                        ),
                    ],
                    &["kernel/a b.c"],
                ),
                commit(
                    3,
                    &[
                        (Kind::BackportOf, &upstream),
                        (Kind::UpstreamLink, "m2@example.org"),
                    ],
                    &["kernel/other.c"],
                ),
                commit(
                    2,
                    &[(Kind::Link, "m2@example.org")],
                    &["kernel/a b.c", "Makefile"],
                ),
            ],
        );
    }
    let dir = std::env::temp_dir().join(format!("kex-history-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (key, bytes) in &memory.objects {
        let path = dir.join(key);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
    dir
}

fn kex(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = kex_cli::run(&args, dir.to_str(), &mut out, &mut err);
    (
        code,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

#[test]
fn log_lists_commits_newest_first_with_their_mails() {
    let dir = site("log", true);
    let (code, out, _) = kex(&dir, &["log", "v1:kernel/a b.c"]);
    assert_eq!(code, 0);
    assert_eq!(
        out,
        format!(
            "{}\t2023-09-12\tAuthor 4\tsched: change \"4\"\n\
             \tlink\thttps://lore.kernel.org/all/m4%2Fx@example.org/\n\
             {}\t2023-09-10\tAuthor 2\tsched: change \"2\"\n\
             \tlink\thttps://lore.kernel.org/all/m2@example.org/\n",
            id(4),
            id(2)
        )
    );
    let link = format!("https://example.org/#/linux/{SHA}/kernel/a%20b.c:L1");
    // Lines are answered from the line index, which this site lacks.
    assert_eq!(kex(&dir, &["log", &link]).0, 3);
    let json = kex(&dir, &["--json", "log", "0123456:kernel/a b.c"]).1;
    let lines: Vec<&str> = json.lines().collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(
        lines[0],
        format!(
            "{{\"v\":1,\"commit\":\"{SHA}\",\"path\":\"kernel/a b.c\",\"id\":\"{}\",\"time\":1694535774,\
             \"date\":\"2023-09-12\",\"author\":\"Author 4\",\"subject\":\"sched: change \\\"4\\\"\",\
             \"refs\":[{{\"kind\":\"link\",\"to\":{{\"message-id\":\"m4/x@example.org\",\
             \"url\":\"https://lore.kernel.org/all/m4%2Fx@example.org/\"}},\
             \"evidence\":{{\"commit\":\"{}\",\"trailer\":\"Link\"}}}}]}}",
            id(4),
            id(4)
        )
    );
    assert_eq!(
        lines[2],
        format!(
            "{{\"v\":1,\"commit\":\"{SHA}\",\"path\":\"kernel/a b.c\",\"listed\":2,\"total\":2}}"
        )
    );
}

#[test]
fn commit_shows_relations_in_both_directions_and_changed_paths() {
    let dir = site("commit", true);
    assert_eq!(
        kex(&dir, &["commit", "v1", &id(2)[..7]]).1,
        format!(
            "commit\t{}\nauthor\tAuthor 2\ndate\t2023-09-10\nsubject\tsched: change \"2\"\n\
             link\thttps://lore.kernel.org/all/m2@example.org/\nfixed-by\t{}\n\
             M\tkernel/a b.c\nM\tMakefile\n",
            id(2),
            id(4)
        )
    );
    let json = kex(&dir, &["--json", "commit", &id(4).to_uppercase()]).1;
    assert!(json.contains(&format!(
        "{{\"kind\":\"fixes\",\"to\":{{\"commit\":\"{}\"}},\"evidence\":{{\"commit\":\"{}\",\"trailer\":\"Fixes\"}}}}",
        id(2),
        id(4)
    )));
    assert!(json.contains(
        "{\"kind\":\"link\",\"to\":{\"url\":\"https://bugzilla.kernel.org/show_bug.cgi?id=1\"}"
    ));
    assert!(
        json.ends_with(
            "\"paths\":[{\"status\":\"M\",\"path\":\"kernel/a b.c\"}],\"more_paths\":0}\n"
        )
    );

    // A mainline ID finds the commit that backports it, and the mainline
    // commit is the evidence for the link it lends.
    let upstream = "f".repeat(40);
    let text = kex(&dir, &["commit", &upstream[..12]]).1;
    assert!(text.starts_with(&format!("commit\t{}\n", id(3))), "{text}");
    assert!(text.contains(&format!("backport-of\t{upstream}\n")));
    let json = kex(&dir, &["--json", "commit", &upstream]).1;
    assert!(json.contains(&format!(
        "\"evidence\":{{\"commit\":\"{upstream}\",\"trailer\":\"Link\"}}"
    )));
}

#[test]
fn mail_finds_commits_from_an_id_or_a_lore_url() {
    let dir = site("mail", true);
    let by_id = kex(&dir, &["mail", "<m2@example.org>"]);
    assert_eq!(by_id.0, 0);
    let commits: Vec<&str> = by_id
        .1
        .lines()
        .filter(|l| l.starts_with("commit\t"))
        .collect();
    assert_eq!(
        commits,
        [format!("commit\t{}", id(2)), format!("commit\t{}", id(3))]
    );
    assert!(by_id.1.contains("\n\ncommit\t"));
    assert!(by_id.1.contains("M\tkernel/other.c\n"));
    for url in [
        "https://lore.kernel.org/r/m2@example.org",
        "https://lore.kernel.org/lkml/m2@example.org/T/#u",
        "https://patch.msgid.link/m2@example.org",
    ] {
        assert_eq!(kex(&dir, &["mail", "v1", url]).1, by_id.1, "{url}");
    }
    assert_eq!(
        kex(
            &dir,
            &[
                "--json",
                "mail",
                "https://lore.kernel.org/all/m4%2Fx@example.org/"
            ]
        )
        .1
        .lines()
        .count(),
        1
    );
}

#[test]
fn separates_no_match_usage_and_data_errors() {
    let dir = site("codes", true);
    for args in [
        &["log", "v1:kernel/missing.c"][..],
        &["log", "v1:kernel"],
        &["log", "v2:kernel/a b.c"],
        &["commit", "0505050"],
        &["commit", "v1", &id(9)],
        &["commit", "v2", &id(2)],
        &["mail", "nobody@example.org"],
        &["mail", "v1", "https://lore.kernel.org/r/nobody@example.org"],
    ] {
        let (code, out, err) = kex(&dir, args);
        assert_eq!((code, out.as_str()), (1, ""), "{args:?}");
        assert!(err.starts_with("kex: not found"), "{err}");
    }
    for args in [
        &["log"][..],
        &["log", "v1"],
        &["commit"],
        &["commit", "v1", "0202020", "extra"],
        &["mail"],
        &["mail", "schedule"],
        &["mail", "https://example.org/m2@example.org"],
    ] {
        assert_eq!(kex(&dir, args).0, 2, "{args:?}");
    }
    assert_eq!(kex(&dir, &["commit", "020202"]).0, 1);

    let pack = dir.join("v1/history.pack");
    let bytes: Vec<u8> = std::fs::read(&pack)
        .unwrap()
        .iter()
        .map(|b| b ^ 0x55)
        .collect();
    std::fs::write(&pack, bytes).unwrap();
    for args in [
        &["log", "v1:kernel/a b.c"][..],
        &["commit", &id(2)],
        &["mail", "m2@example.org"],
    ] {
        assert_eq!(kex(&dir, args).0, 3, "{args:?}");
    }

    // A release without a history index has nothing to answer with: older
    // commits of a series lose their indexes.
    let bare = site("bare", false);
    for args in [
        &["log", "v1:kernel/a b.c"][..],
        &["commit", &id(2)],
        &["mail", "m2@example.org"],
    ] {
        let (code, _, err) = kex(&bare, args);
        assert_eq!(code, 1, "{args:?}");
        assert!(err.contains("history index"), "{err}");
    }
    assert_eq!(kex(&bare, &["cat", "v1:kernel/a b.c"]).1, "one\ntwo\n");
}
