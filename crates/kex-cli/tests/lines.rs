//! Runs `log` with a line range against a small site directory on disk.

use kex_data::Memory;
use kex_history::index::{Commit, Kind, Ref, Touch};
use kex_lines::index::{Blamed, By};
use std::path::{Path, PathBuf};

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

fn id(n: u8) -> String {
    format!("{n:02x}").repeat(20)
}

fn commit(n: u8, mail: Option<&str>) -> Commit {
    Commit {
        id: id(n),
        time: 1_694_190_174 + i64::from(n) * 86400,
        author: format!("Author {n}"),
        subject: format!("sched: change \"{n}\""),
        refs: mail
            .iter()
            .map(|m| Ref {
                kind: Kind::Link,
                target: m.to_string(),
            })
            .collect(),
        paths: vec![Touch {
            status: 'M',
            path: "kernel/a b.c".into(),
        }],
        more_paths: 0,
    }
}

/// A site whose only file has six lines. Commit 7 is not in the history
/// index, as a merge would not be, and line 6 is older than the base.
fn site(name: &str, lines: bool, history: bool) -> PathBuf {
    let text = b"1\n2\n3\n4\n5\n6\n";
    let mut memory = Memory::publish(64, &[("v1", SHA, &[("kernel/a b.c", false, text)])]);
    if history {
        memory.publish_history(
            "v1",
            SHA,
            vec![commit(4, Some("m4/x@example.org")), commit(2, None)],
        );
    }
    if lines {
        let runs = vec![
            (1, By::Commit(id(2))),
            (1, By::Commit(id(4))),
            (1, By::Commit(id(7))),
            (2, By::Commit(id(2))),
            (1, By::Older(Some(3))),
        ];
        let file = Blamed {
            path: "kernel/a b.c".into(),
            runs,
        };
        memory.publish_lines("v1", SHA, Some(&id(9)), vec![file]);
    }
    let dir = std::env::temp_dir().join(format!("kex-lines-cli-{name}-{}", std::process::id()));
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
fn a_range_lists_the_commits_that_last_changed_it_with_their_mails() {
    let dir = site("range", true, true);
    let (code, out, err) = kex(&dir, &["log", "v1:kernel/a b.c:L1-L6"]);
    assert_eq!((code, err.as_str()), (0, ""));
    assert_eq!(
        out,
        format!(
            "{}\t2023-09-12\tAuthor 4\tsched: change \"4\"\n\
             \tlines\tL2\n\
             \tlink\thttps://lore.kernel.org/all/m4%2Fx@example.org/\n\
             {}\t2023-09-10\tAuthor 2\tsched: change \"2\"\n\
             \tlines\tL1,L4-L5\n\
             {}\t\t\t\n\
             \tlines\tL3\n\
             -\t\t\t\n\
             \tlines\tL6\n\
             \tbefore\t{}\n",
            id(4),
            id(2),
            id(7),
            id(9)
        )
    );

    // One line, named by a permalink.
    let link = format!("https://example.org/#/linux/{SHA}/kernel/a%20b.c:L2");
    let (code, out, _) = kex(&dir, &["log", &link]);
    assert_eq!(code, 0);
    assert_eq!(out.lines().count(), 3);
    assert!(out.starts_with(&id(4)));

    // A whole file still lists every commit that changed it.
    let (code, out, _) = kex(&dir, &["log", "v1:kernel/a b.c"]);
    assert_eq!(code, 0);
    assert!(!out.contains("\tlines\t"));
}

#[test]
fn json_rows_are_commit_records_with_the_relation_and_its_lines() {
    let dir = site("json", true, true);
    let (code, out, _) = kex(&dir, &["--json", "log", "v1:kernel/a b.c:L1-L6"]);
    assert_eq!(code, 0);
    let rows: Vec<&str> = out.lines().collect();
    assert_eq!(rows.len(), 4);
    let tail = "\"evidence\":{\"tool\":\"git blame\"}}";
    assert_eq!(
        rows[0],
        format!(
            "{{\"v\":1,\"commit\":\"{SHA}\",\"path\":\"kernel/a b.c\",\"id\":\"{}\",\"time\":1694535774,\
             \"date\":\"2023-09-12\",\"author\":\"Author 4\",\"subject\":\"sched: change \\\"4\\\"\",\
             \"refs\":[{{\"kind\":\"link\",\"to\":{{\"message-id\":\"m4/x@example.org\",\
             \"url\":\"https://lore.kernel.org/all/m4%2Fx@example.org/\"}},\
             \"evidence\":{{\"commit\":\"{}\",\"trailer\":\"Link\"}}}}],\
             \"kind\":\"changed-by\",\"lines\":[[2,2]],{tail}",
            id(4),
            id(4)
        )
    );
    assert!(rows[1].ends_with(&format!(
        "\"refs\":[],\"kind\":\"changed-by\",\"lines\":[[1,1],[4,5]],{tail}"
    )));
    assert_eq!(
        rows[2],
        format!(
            "{{\"v\":1,\"commit\":\"{SHA}\",\"path\":\"kernel/a b.c\",\"id\":\"{}\",\
             \"kind\":\"changed-by\",\"lines\":[[3,3]],{tail}",
            id(7)
        )
    );
    assert_eq!(
        rows[3],
        format!(
            "{{\"v\":1,\"commit\":\"{SHA}\",\"path\":\"kernel/a b.c\",\"id\":null,\"before\":\"{}\",\
             \"kind\":\"changed-by\",\"lines\":[[6,6]],{tail}",
            id(9)
        )
    );
}

#[test]
fn without_a_history_index_the_answer_is_the_commit_ids() {
    let dir = site("bare", true, false);
    let (code, out, _) = kex(&dir, &["log", "v1:kernel/a b.c:L1-L2"]);
    assert_eq!(code, 0);
    assert_eq!(
        out,
        format!(
            "{}\t\t\t\n\tlines\tL1\n{}\t\t\t\n\tlines\tL2\n",
            id(2),
            id(4)
        )
    );
}

#[test]
fn lines_and_files_the_index_lacks_are_reported() {
    let dir = site("missing", true, true);
    let (code, _, err) = kex(&dir, &["log", "v1:kernel/a b.c:L6-L7"]);
    assert_eq!(code, 1);
    assert!(err.contains("L6-L7 (6 lines)"), "{err}");
    assert_eq!(kex(&dir, &["log", "v1:kernel/a b.c:L0"]).0, 1);
    assert_eq!(kex(&dir, &["log", "v1:kernel/none.c:L1"]).0, 1);
    assert_eq!(kex(&dir, &["log", "v9:kernel/a b.c:L1"]).0, 1);

    // No line index is a data error, as for the history index.
    let dir = site("none", false, true);
    let (code, _, err) = kex(&dir, &["log", "v1:kernel/a b.c:L1"]);
    assert_eq!(code, 3);
    assert!(err.contains("v1/lines.z"), "{err}");
}
