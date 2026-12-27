//! `kex search` against a small site directory with a text index.

use kex_data::text::{Options, index, searched};
use kex_data::{Entry, Memory, Writer};
use kex_format::text::classify;
use std::path::{Path, PathBuf};

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

fn site(name: &str, with_index: bool) -> PathBuf {
    let files: [(&str, &[u8]); 4] = [
        ("Makefile", b"all:\n\tSchedule\n"),
        (
            "kernel/core.c",
            b"void schedule(void)\n{\n\t__schedule_loop();\n}\n",
        ),
        (
            "kernel/idle.c",
            b"/* calls schedule() */\nint x;\nschedule();\n",
        ),
        ("raw", b"schedule\0"),
    ];
    let mut writer = Writer::create(Memory::default(), 64).unwrap();
    let mut entries = Vec::new();
    for (path, bytes) in files {
        let (kind, lines) = classify(bytes, false);
        let at = writer.append(bytes).unwrap();
        entries.push(Entry {
            path: path.into(),
            at,
            lines,
            kind,
        });
    }
    let built = index(Options::default(), |add| {
        for ((_, bytes), entry) in files.iter().zip(&entries) {
            add(if searched(entry.kind) { bytes } else { &[] });
        }
        Ok::<(), ()>(())
    })
    .unwrap();
    let extra = if with_index {
        writer.text(SHA, &entries, &built).unwrap()
    } else {
        Vec::new()
    };
    writer.release("v1", SHA, &entries, &extra).unwrap();
    let memory = writer.finish().unwrap();
    let dir = std::env::temp_dir().join(format!("kex-cli-text-{name}-{}", std::process::id()));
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
fn prints_matching_lines_in_pages() {
    let dir = site("pages", true);
    let (code, out, _) = kex(&dir, &["search", "v1", "schedule"]);
    assert_eq!(code, 0);
    assert_eq!(
        out,
        "Makefile:2:\tSchedule\n\
         kernel/core.c:1:void schedule(void)\n\
         kernel/core.c:3:\t__schedule_loop();\n\
         kernel/idle.c:1:/* calls schedule() */\n\
         kernel/idle.c:3:schedule();\n"
    );
    // Two lines per page: each page says where the next one starts.
    let (_, first, _) = kex(&dir, &["search", "v1", "schedule", "-n", "2"]);
    let (lines, more) = first.trim_end().rsplit_once('\n').unwrap();
    assert_eq!(
        lines,
        "Makefile:2:\tSchedule\nkernel/core.c:1:void schedule(void)"
    );
    let after = more.strip_prefix("... --after ").expect(more);
    let (_, second, _) = kex(
        &dir,
        &["search", "v1", "schedule", "-n", "2", "--after", after],
    );
    assert!(
        second.starts_with("kernel/core.c:3:\t__schedule_loop();\nkernel/idle.c:1:"),
        "{second}"
    );
    let json = kex(&dir, &["--json", "search", "v1", "LOOP();", "--cost"]).1;
    let mut rows = json.lines();
    assert_eq!(
        rows.next().unwrap(),
        format!(
            "{{\"v\":1,\"commit\":\"{SHA}\",\"path\":\"kernel/core.c\",\"line\":3,\"column\":12,\"text\":\"\\t__schedule_loop();\"}}"
        )
    );
    assert!(
        rows.next()
            .unwrap()
            .contains("\"candidates\":1,\"scanned\":1,")
    );
}

#[test]
fn tells_no_match_from_no_index_and_bad_arguments() {
    let dir = site("codes", true);
    assert_eq!(kex(&dir, &["search", "v1", "preempt"]).0, 1);
    assert_eq!(kex(&dir, &["search", "v1", ""]).0, 2);
    assert_eq!(kex(&dir, &["search"]).0, 2);
    // One word is the text, searched in the newest release.
    assert_eq!(
        kex(&dir, &["search", "schedule", "-n", "2"]),
        kex(&dir, &["search", "v1", "schedule", "-n", "2"])
    );
    assert_eq!(kex(&dir, &["search", "--", "->next"]).0, 1);
    assert_eq!(kex(&dir, &["search", "v1", "x", "--after", "soon"]).0, 2);
    assert_eq!(kex(&dir, &["search", "v9", "schedule"]).0, 1);
    let bare = site("bare", false);
    let (code, _, err) = kex(&bare, &["search", "v1", "schedule"]);
    assert_eq!(code, 1);
    assert!(err.contains("no text index"), "{err}");
    // A damaged index is a data error, not an empty result.
    let releases = std::fs::read_to_string(dir.join("releases")).unwrap();
    let chunk = releases
        .lines()
        .last()
        .unwrap()
        .rsplit_once("text:")
        .unwrap()
        .1;
    let offset: u64 = chunk.split(' ').next().unwrap().parse().unwrap();
    std::fs::remove_file(dir.join(format!("pack/{}", offset / 64))).unwrap();
    assert_eq!(kex(&dir, &["search", "v1", "schedule"]).0, 3);
}

#[test]
fn searches_a_text_that_starts_with_a_dash_after_two_dashes() {
    let dir = site("dash", true);
    // No line holds these, so each search runs and finds nothing.
    for text in ["->next", "-n", "--help", "-h"] {
        let (code, _, err) = kex(&dir, &["search", "v1", "--", text]);
        assert_eq!(code, 1, "{text}: {err}");
        assert!(err.contains(&format!("{text:?} in v1")), "{err}");
    }
    assert_eq!(kex(&dir, &["search", "v1", "->next"]).0, 2);
    assert_eq!(kex(&dir, &["--", "search", "v1", "schedule"]).0, 0);
}
