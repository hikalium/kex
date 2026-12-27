//! Runs `kex uses` against a small site with an index of uses.

use kex_data::uses::{Builder, count};
use kex_data::{Entry, Memory, Writer};
use std::path::{Path, PathBuf};

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

const FILES: [(&str, &[u8]); 4] = [
    ("README", b"run() is described here\n"),
    (
        "a/main.c",
        b"int run(int n)\n{\n\treturn n; /* run */\n}\nint x = run(1) + run(2);\n",
    ),
    ("a/main.h", b"#define RUN(n) run(n)\nint run(int n);\n"),
    ("b/start.S", b"start:\n\tcall run\n"),
];

fn site(name: &str, indexed: bool) -> PathBuf {
    let mut writer = Writer::create(Memory::default(), 64).unwrap();
    let mut builder = Builder::new();
    let mut entries = Vec::new();
    for (path, bytes) in FILES {
        let (kind, lines) = kex_format::text::classify(bytes, false);
        let at = writer.append(bytes).unwrap();
        if path != "README" {
            assert!(builder.add(path, &count(bytes)));
        }
        entries.push(Entry {
            path: path.into(),
            at,
            lines,
            kind,
        });
    }
    let extra = if indexed {
        writer.uses(&builder.finish()).unwrap()
    } else {
        Vec::new()
    };
    writer.release("v1", SHA, &entries, &extra).unwrap();
    let memory = writer.finish().unwrap();
    let dir = std::env::temp_dir().join(format!("kex-cli-uses-{name}-{}", std::process::id()));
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
fn prints_lines_files_and_totals() {
    let dir = site("lines", true);
    assert_eq!(
        kex(&dir, &["uses", "v1", "run"]),
        (
            0,
            "a/main.c:1:int run(int n)\n\
             a/main.c:5:int x = run(1) + run(2);\n\
             a/main.h:1:#define RUN(n) run(n)\n\
             a/main.h:2:int run(int n);\n\
             b/start.S:2:\tcall run\n"
                .into(),
            String::new()
        )
    );
    assert_eq!(
        kex(&dir, &["uses", "0123456", "run", "-n", "3"])
            .1
            .lines()
            .count(),
        3
    );
    assert_eq!(
        kex(&dir, &["uses", "v1", "run", "--files"]).1,
        "2\ta/main.c\n2\ta/main.h\n1\tb/start.S\n"
    );
    assert_eq!(
        kex(&dir, &["uses", "v1", "run", "--files", "-n", "1"]).1,
        "2\ta/main.c\n"
    );
    assert_eq!(kex(&dir, &["uses", "v1", "run", "--count"]).1, "5\t3\n");
    assert_eq!(
        kex(&dir, &["uses", "v1", "RUN"]).1,
        "a/main.h:1:#define RUN(n) run(n)\n"
    );
}

#[test]
fn prints_json_records() {
    let dir = site("json", true);
    let head = format!("{{\"v\":1,\"commit\":\"{SHA}\",\"name\":\"n\"");
    assert_eq!(
        kex(&dir, &["--json", "uses", "v1", "n", "-n", "2"]).1,
        format!(
            "{head},\"path\":\"a/main.c\",\"line\":1,\"text\":\"int run(int n)\"}}\n\
             {head},\"path\":\"a/main.c\",\"line\":3,\"text\":\"\\treturn n; /* run */\"}}\n"
        )
    );
    assert_eq!(
        kex(&dir, &["--json", "uses", "v1", "n", "--files"]).1,
        format!(
            "{head},\"path\":\"a/main.c\",\"lines\":2}}\n{head},\"path\":\"a/main.h\",\"lines\":2}}\n"
        )
    );
    assert_eq!(
        kex(&dir, &["--json", "uses", "v1", "n", "--count"]).1,
        format!("{head},\"lines\":4,\"files\":2}}\n")
    );
}

#[test]
fn tells_no_use_from_no_index_and_bad_arguments() {
    let dir = site("missing", true);
    for name in ["described", "walk", "int", "a b", ""] {
        let (code, out, err) = kex(&dir, &["uses", "v1", name]);
        assert_eq!((code, out.as_str()), (1, ""), "{name}");
        assert_eq!(err, format!("kex: not found: uses of {name} in v1\n"));
    }
    assert_eq!(kex(&dir, &["uses", "v2", "run"]).0, 1);
    assert_eq!(kex(&dir, &["uses"]).0, 2);
    // One word is an identifier, looked up in the newest release.
    assert_eq!(
        kex(&dir, &["uses", "run"]),
        kex(&dir, &["uses", "v1", "run"])
    );
    assert_eq!(kex(&dir, &["uses", "run"]).0, 0);
    assert_eq!(
        kex(&dir, &["uses", "v1"]).2,
        "kex: not found: uses of v1 in v1\n"
    );
    assert_eq!(kex(&dir, &["uses", "v1", "run", "-n", "x"]).0, 2);

    let bare = site("bare", false);
    let (code, _, err) = kex(&bare, &["uses", "v1", "run"]);
    assert_eq!(
        (code, err.as_str()),
        (1, "kex: not found: index of uses of v1\n")
    );
}
