//! Runs `kex refs` against a small site directory written to disk.

use kex_data::Memory;
use std::path::{Path, PathBuf};

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

const MAINTAINERS: &str = "\
List of maintainers

ALPHA DRIVER
M:\tAda Example <ada@example.org>
L:\talpha@lists.example.org
S:\tMaintained
T:\tgit git://example.org/alpha.git
F:\tdrivers/alpha
X:\tdrivers/alpha/legacy/

THE REST
L:\tkernel@lists.example.org
S:\tBuried alive in reporters
F:\t*/
";

fn site(name: &str, maintainers: Option<&str>) -> PathBuf {
    let mut files: Vec<(&str, bool, &[u8])> = vec![
        ("drivers/alpha/legacy/old.c", false, b"old\n"),
        ("drivers/alpha/main.c", false, b"main\n"),
        ("top.c", false, b"top\n"),
    ];
    if let Some(text) = maintainers {
        files.insert(0, ("MAINTAINERS", false, text.as_bytes()));
    }
    let memory = Memory::publish(64, &[("v1", SHA, &files)]);
    let dir = std::env::temp_dir().join(format!("kex-refs-{name}-{}", std::process::id()));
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
fn lists_who_maintains_a_file_with_the_line_that_says_so() {
    let dir = site("list", Some(MAINTAINERS));
    assert_eq!(
        kex(&dir, &["refs", "v1:drivers/alpha/main.c"]),
        (
            0,
            "maintained-by\tmaintainer\tAda Example <ada@example.org>\tALPHA DRIVER\tMAINTAINERS:8\n\
             maintained-by\tlist\talpha@lists.example.org\tALPHA DRIVER\tMAINTAINERS:8\n\
             maintained-by\ttree\tgit git://example.org/alpha.git\tALPHA DRIVER\tMAINTAINERS:8\n\
             maintained-by\tlist\tkernel@lists.example.org\tTHE REST\tMAINTAINERS:14\n"
                .into(),
            String::new()
        )
    );
    // The excluded directory keeps only the catch-all section, and a line
    // range names the same file.
    assert_eq!(
        kex(
            &dir,
            &[
                "refs",
                "--kind",
                "maintained-by",
                "v1:drivers/alpha/legacy/old.c:L1"
            ]
        )
        .1,
        "maintained-by\tlist\tkernel@lists.example.org\tTHE REST\tMAINTAINERS:14\n"
    );
}

#[test]
fn prints_one_json_record_per_reference() {
    let dir = site("json", Some(MAINTAINERS));
    let (code, out, _) = kex(&dir, &["--json", "refs", "0123456:drivers/alpha/main.c"]);
    assert_eq!(code, 0);
    assert_eq!(
        out.lines().next().unwrap(),
        format!(
            "{{\"v\":1,\"commit\":\"{SHA}\",\"kind\":\"maintained-by\",\
             \"from\":{{\"path\":\"drivers/alpha/main.c\"}},\
             \"to\":{{\"type\":\"maintainer\",\"value\":\"ada@example.org\",\"name\":\"Ada Example\",\"role\":\"maintainer:ALPHA DRIVER\"}},\
             \"subsystem\":\"ALPHA DRIVER\",\
             \"evidence\":{{\"path\":\"MAINTAINERS\",\"line\":8,\"text\":\"F:\\tdrivers/alpha\"}}}}"
        )
    );
    assert_eq!(out.lines().count(), 4);
}

#[test]
fn separates_no_match_usage_and_data_errors() {
    let dir = site("errors", Some(MAINTAINERS));
    // No section covers a file at the top of the tree.
    assert_eq!(kex(&dir, &["refs", "v1:top.c"]).0, 1);
    assert_eq!(kex(&dir, &["refs", "v1:missing.c"]).0, 1);
    assert_eq!(kex(&dir, &["refs", "v1"]).0, 2);
    assert_eq!(kex(&dir, &["refs", "--kind", "fixes", "v1:top.c"]).0, 2);
    assert_eq!(kex(&dir, &["refs", "--kind"]).0, 2);
    // A release without the file has no such references.
    let bare = site("bare", None);
    assert_eq!(kex(&bare, &["refs", "v1:top.c"]).0, 1);
    // A pattern that cannot be evaluated is an error, not a shorter answer.
    let odd = site(
        "odd",
        Some("ODD\nL:\todd@example.org\nN:\t(?<=a)b\nF:\t*\n"),
    );
    let (code, out, err) = kex(&odd, &["refs", "v1:top.c"]);
    assert_eq!((code, out.as_str()), (3, ""));
    assert!(err.contains("MAINTAINERS:3"), "{err}");
}
