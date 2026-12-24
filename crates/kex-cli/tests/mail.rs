//! Runs `thread` against a small site directory on disk.

use kex_data::Memory;
use kex_mail::index::Record;
use std::path::{Path, PathBuf};

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
/// 2023-09-08 00:00:00 UTC.
const T0: i64 = 1_694_131_200;

fn record(time: i64, id: &str, parent: Option<&str>, from: &str, subject: &str) -> Record {
    Record {
        time,
        id: id.into(),
        parent: parent.map(str::to_string),
        from: from.into(),
        subject: subject.into(),
    }
}

fn site(name: &str, mail: bool) -> PathBuf {
    let mut memory = Memory::publish(64, &[("v1", SHA, &[("a.c", false, b"one\n")])]);
    if mail {
        let ada = "Ada \"L\" <ada@example.org>";
        memory.publish_mail(vec![
            record(
                T0,
                "v2-0@example.org",
                None,
                ada,
                "[PATCH v2 0/1] sched: Add a thing",
            ),
            record(
                T0 + 1,
                "v2-1@example.org",
                Some("v2-0@example.org"),
                ada,
                "[PATCH v2 1/1] sched: Add it",
            ),
            record(
                T0 + 86_400,
                "re/1@example.org",
                Some("v2-1@example.org"),
                "Bob <bob@example.org>",
                "Re: [PATCH v2 1/1] sched: Add it",
            ),
            record(
                T0 - 7 * 86_400,
                "v1-0@example.org",
                None,
                ada,
                "[RFC PATCH 0/1] sched: add a thing",
            ),
            record(
                T0,
                "alone@example.org",
                Some("lost@example.org"),
                ada,
                "Re: something else",
            ),
        ]);
    }
    let dir = std::env::temp_dir().join(format!("kex-mail-cli-{name}-{}", std::process::id()));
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
fn thread_prints_the_mails_and_the_versions_of_the_series() {
    let dir = site("thread", true);
    let (code, out, err) = kex(&dir, &["thread", "<v2-1@example.org>"]);
    assert_eq!((code, err.as_str()), (0, ""));
    assert_eq!(
        out,
        "  2023-09-08\t[PATCH v2 0/1] sched: Add a thing\tAda \"L\" <ada@example.org>\tv2-0@example.org\n\
         * 2023-09-08\t  [PATCH v2 1/1] sched: Add it\tAda \"L\" <ada@example.org>\tv2-1@example.org\n\
         \x20 2023-09-09\t    Re: [PATCH v2 1/1] sched: Add it\tBob <bob@example.org>\tre/1@example.org\n\
         \x20 v1 2023-09-01\t[RFC PATCH 0/1] sched: add a thing\tv1-0@example.org\n\
         = v2 2023-09-08\t[PATCH v2 0/1] sched: Add a thing\tv2-0@example.org\n"
    );
    for url in [
        "https://lore.kernel.org/all/v2-1@example.org/",
        "https://lore.kernel.org/r/v2-1@example.org",
        "v2-1@example.org",
    ] {
        assert_eq!(kex(&dir, &["thread", url]).1, out, "{url}");
    }
    // A thread that is not a patch series has no versions.
    let (code, out, _) = kex(&dir, &["thread", "alone@example.org"]);
    assert_eq!(code, 0);
    assert_eq!(
        out,
        "* 2023-09-08\tRe: something else\tAda \"L\" <ada@example.org>\talone@example.org\n"
    );
}

#[test]
fn thread_prints_json_records() {
    let dir = site("json", true);
    let (code, out, _) = kex(
        &dir,
        &[
            "--json",
            "thread",
            "https://lore.kernel.org/r/re%2F1@example.org",
        ],
    );
    assert_eq!(code, 0);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 5);
    assert_eq!(
        lines[0],
        "{\"v\":1,\"thread\":\"v2-0@example.org\",\"mail\":{\"message-id\":\"v2-0@example.org\",\"url\":\"https://lore.kernel.org/all/v2-0@example.org/\"},\"selected\":false,\"depth\":0,\"parent\":null,\"time\":1694131200,\"date\":\"2023-09-08\",\"from\":\"Ada \\\"L\\\" <ada@example.org>\",\"subject\":\"[PATCH v2 0/1] sched: Add a thing\",\"patch\":{\"version\":2,\"part\":[0,1],\"rfc\":false,\"resend\":false}}"
    );
    assert!(lines[2].contains("\"mail\":{\"message-id\":\"re/1@example.org\",\"url\":\"https://lore.kernel.org/all/re%2F1@example.org/\"},\"selected\":true,\"depth\":2,\"parent\":{\"message-id\":\"v2-1@example.org\","), "{}", lines[2]);
    assert_eq!(
        lines[3],
        "{\"v\":1,\"kind\":\"version-of\",\"from\":{\"message-id\":\"v2-0@example.org\",\"url\":\"https://lore.kernel.org/all/v2-0@example.org/\"},\"to\":{\"message-id\":\"v1-0@example.org\",\"url\":\"https://lore.kernel.org/all/v1-0@example.org/\"},\"version\":1,\"time\":1693526400,\"date\":\"2023-09-01\",\"subject\":\"[RFC PATCH 0/1] sched: add a thing\",\"evidence\":{\"mail\":{\"message-id\":\"v1-0@example.org\",\"url\":\"https://lore.kernel.org/all/v1-0@example.org/\"},\"header\":\"Subject\"}}"
    );
    let (_, out, _) = kex(&dir, &["--json", "thread", "alone@example.org"]);
    assert!(
        out.contains("\"parent\":{\"message-id\":\"lost@example.org\","),
        "{out}"
    );
    assert!(out.contains("\"patch\":null"), "{out}");
    assert_eq!(out.lines().count(), 1);
}

#[test]
fn separates_no_match_usage_and_data_errors() {
    let dir = site("errors", true);
    let (code, out, err) = kex(&dir, &["thread", "nobody@example.org"]);
    assert_eq!((code, out.as_str()), (1, ""));
    assert!(err.contains("not found: mail nobody@example.org"), "{err}");
    for args in [
        &["thread"][..],
        &["thread", "schedule"],
        &["thread", "a@b", "c@d"],
    ] {
        assert_eq!(kex(&dir, args).0, 2, "{args:?}");
    }
    // A site without a mail index has no answer; a broken one is an error.
    let dir = site("none", false);
    let (code, _, err) = kex(&dir, &["thread", "v2-1@example.org"]);
    assert_eq!(code, 1);
    assert!(err.contains("not found: mail index"), "{err}");
    std::fs::write(dir.join("mail.z"), b"junk").unwrap();
    assert_eq!(kex(&dir, &["thread", "v2-1@example.org"]).0, 3);
}
