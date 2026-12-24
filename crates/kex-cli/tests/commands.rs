//! Runs each command against a small site directory written to disk.

use kex_data::Memory;
use std::path::{Path, PathBuf};

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

/// Chunk size of the test site: small, so that files span chunk files.
const CHUNK: u64 = 64;

fn site(name: &str) -> PathBuf {
    let memory = Memory::publish(
        CHUNK,
        &[(
            "v1",
            SHA,
            &[
                ("Makefile", false, b"all:\n\ttrue\n"),
                ("src/a b.c", false, b"one\ntwo\n\"three\"\nfour\nfive"),
                ("src/raw", false, &[0, 255]),
            ],
        )],
    );
    let dir = std::env::temp_dir().join(format!("kex-cli-{name}-{}", std::process::id()));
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
        String::from_utf8_lossy(&out).into_owned(),
        String::from_utf8(err).unwrap(),
    )
}

#[test]
fn lists_releases_directories_and_files() {
    let dir = site("ls");
    assert_eq!(kex(&dir, &["revs"]).1, format!("v1\t{SHA}\tlatest\n"));
    assert_eq!(
        kex(&dir, &["ls", "v1"]).1,
        "dir\t-\t-\tsrc/\ntext\t2\t11\tMakefile\n"
    );
    assert_eq!(
        kex(&dir, &["ls", "-r", "0123456:src"]).1,
        "text\t5\t25\tsrc/a b.c\nhex\t1\t2\tsrc/raw\n"
    );
    let stat = kex(&dir, &["--json", "stat", "v1:src/raw"]).1;
    assert!(stat.starts_with(&format!(
        "{{\"v\":1,\"commit\":\"{SHA}\",\"path\":\"src/raw\",\"type\":\"file\",\"kind\":\"hex\",\"size\":2,\"lines\":1,\"pack_offset\":"
    )));
}

#[test]
fn prints_whole_files_ranges_context_and_json() {
    let dir = site("cat");
    assert_eq!(
        kex(&dir, &["cat", "v1:src/a b.c"]).1,
        "one\ntwo\n\"three\"\nfour\nfive"
    );
    assert_eq!(kex(&dir, &["cat", "v1:src/a b.c:L3"]).1, "3:\"three\"\n");
    assert_eq!(
        kex(&dir, &["cat", "v1:src/a b.c:L2-L3", "-C", "1"]).1,
        "1-one\n2:two\n3:\"three\"\n4-four\n"
    );
    assert_eq!(
        kex(&dir, &["cat", "v1:src/a b.c:L5", "-C", "9"])
            .1
            .lines()
            .count(),
        5
    );
    let link = format!("http://127.0.0.1:8080/#/linux/{SHA}/src/a%20b.c:L3");
    assert_eq!(
        kex(&dir, &["cat", "--json", &link]).1,
        format!(
            "{{\"v\":1,\"commit\":\"{SHA}\",\"path\":\"src/a b.c\",\"line\":3,\"selected\":true,\"text\":\"\\\"three\\\"\"}}\n"
        )
    );
    assert_eq!(
        kex(&dir, &["cat", "v1:src/raw:L1"]).1,
        "1:00000000  00 ff \n"
    );
    let (mut raw, mut err) = (Vec::new(), Vec::new());
    let args = ["cat".to_string(), "v1:src/raw".to_string()];
    assert_eq!(kex_cli::run(&args, dir.to_str(), &mut raw, &mut err), 0);
    assert_eq!(raw, [0, 255]);
}

#[test]
fn separates_no_match_usage_and_data_errors() {
    let dir = site("codes");
    for args in [
        &["cat", "v1:missing"][..],
        &["cat", "v2:Makefile"],
        &["cat", "v1:Makefile:L3"],
        &["cat", "v1:Makefile:L2-L1"],
        &["cat", "v1:Makefile:L0"],
        &["ls", "v1:nowhere"],
        &["stat", "fffffff:Makefile"],
    ] {
        let (code, out, err) = kex(&dir, args);
        assert_eq!((code, out.as_str()), (1, ""), "{args:?}");
        assert!(err.starts_with("kex: not found"), "{err}");
    }
    for args in [
        &[][..],
        &["frobnicate"],
        &["cat"],
        &["cat", "v1"],
        &["cat", "v1:Makefile", "-C", "2"],
        &["cat", "v1:Makefile", "-C", "x"],
        &["ls", "v1:src:L1"],
        &["cat", "--wat", "v1:Makefile"],
        &["--data", "https://example.org/data", "revs"],
    ] {
        assert_eq!(kex(&dir, args).0, 2, "{args:?}");
    }
    assert_eq!(
        kex(&dir, &["verify"]).1,
        format!("v1\t{SHA}\t3/3 files\t38 bytes\t8 lines\n")
    );
    let stat = kex(&dir, &["--json", "stat", "v1:src/raw"]).1;
    let field = |name: &str| -> u64 {
        let rest = stat.split_once(&format!("\"{name}\":")).unwrap().1;
        rest[..rest.find([',', '}']).unwrap()].parse().unwrap()
    };
    let last = field("pack_offset") + field("pack_length") - 1;
    let pack = dir.join(format!("pack/{}", last / CHUNK));
    let mut bytes = std::fs::read(&pack).unwrap();
    bytes[(last % CHUNK) as usize] ^= 0xff;
    std::fs::write(&pack, bytes).unwrap();
    let (code, out, _) = kex(&dir, &["verify", "v1"]);
    assert_eq!(code, 3);
    assert!(out.starts_with("FAIL\tsrc/raw\t"), "{out}");
    assert_eq!(kex(&dir, &["cat", "v1:src/raw"]).0, 3);
    assert_eq!(kex(Path::new("/nonexistent/kex"), &["revs"]).0, 3);
    assert_eq!(kex(&dir, &["--help"]).0, 0);
}
