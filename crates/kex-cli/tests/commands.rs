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
fn answers_help_and_version_without_data_and_says_what_is_wrong() {
    let nowhere = std::env::temp_dir().join("kex-cli-no-such-data");
    let help = kex(&nowhere, &["--help"]).1;
    assert!(help.starts_with("Usage: kex [--data <dir or URL>] [--json] <command> [<args>]\n"));
    // The help fits a terminal: the commands, and where to read more.
    assert!(help.lines().count() <= 40 && help.lines().all(|line| line.len() <= 80));
    assert!(help.contains("See 'kex <command> --help' for the arguments of a command."));
    for command in [
        "revs", "ls", "cat", "stat", "verify", "refs", "log", "commit", "mail", "thread", "def",
        "uses", "search",
    ] {
        assert!(help.contains(&format!("\n  {command} ")), "{command}");
        // Every command describes its own arguments.
        for flag in ["--help", "-h"] {
            let (code, out, err) = kex(&nowhere, &[command, flag]);
            assert_eq!((code, err.as_str()), (0, ""), "{command}");
            assert!(out.starts_with(&format!("Usage: kex {command}")), "{out}");
        }
    }
    // kex alone prints the same help, as cargo and gh do.
    for args in [&["-h"][..], &["help"], &[], &["--json"]] {
        let (code, out, err) = kex(&nowhere, args);
        assert_eq!((code, out.as_str(), err.as_str()), (0, help.as_str(), ""));
    }
    for args in [&["--version"][..], &["-V"]] {
        let (code, out, _) = kex(&nowhere, args);
        assert_eq!(code, 0);
        assert_eq!(out, format!("kex {}\n", env!("CARGO_PKG_VERSION")));
    }
    // A mistake is named in a few lines, without the help.
    let (code, out, err) = kex(&nowhere, &["frobnicate"]);
    assert_eq!((code, out.as_str()), (2, ""));
    assert_eq!(
        err,
        "kex: unknown command: frobnicate\nTry 'kex --help' for the commands.\n"
    );
    // A command with wrong arguments is known: its synopsis follows.
    let wrong = |args: &[&str], said: &str, synopsis: &str| {
        let (code, out, err) = kex(&nowhere, args);
        assert_eq!((code, out.as_str()), (2, ""), "{args:?}");
        let command = args.iter().find(|a| !a.starts_with('-')).unwrap();
        assert_eq!(
            err,
            format!(
                "kex: {command}: {said}\nUsage: kex {synopsis}\n\
                 Try 'kex {command} --help' for its arguments.\n"
            )
        );
    };
    wrong(
        &["cat"],
        "an argument is missing",
        "cat <position> [-C <n>]",
    );
    wrong(
        &["--json", "def", "--arch", "arm64"],
        "an argument is missing",
        "def [<rev>] <name> [--arch <arch>]",
    );
    wrong(
        &["ls", "v1", "v2"],
        "Unrecognized argument: v2",
        "ls [-r] [<rev>][:<dir>]",
    );
    wrong(
        &["ls", "--frobnicate"],
        "Unrecognized argument: --frobnicate",
        "ls [-r] [<rev>][:<dir>]",
    );
    wrong(
        &["cat", "v1:Makefile:L1", "-C", "-1"],
        "Error parsing option '-C' with value '-1': a number is required",
        "cat <position> [-C <n>]",
    );
    let (code, _, err) = kex(&nowhere, &["revs", "--data"]);
    assert_eq!(code, 2);
    assert_eq!(
        err,
        "kex: --data needs a directory or a URL\nTry 'kex --help' for the options.\n"
    );
    // A directory without data is named, with the ways to name another.
    let (code, out, err) = kex(&nowhere, &["revs"]);
    assert_eq!((code, out.as_str()), (3, ""));
    assert!(err.contains("no kex data in") && err.contains("kex-cli-no-such-data"));
    assert!(err.contains("--data or $KEX_DATA"), "{err}");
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
        &["frobnicate"][..],
        &["cat"],
        &["cat", "v1"],
        &["cat", "v1:Makefile", "-C", "2"],
        &["cat", "v1:Makefile", "-C", "x"],
        &["ls", "v1:src:L1"],
        &["cat", "--wat", "v1:Makefile"],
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

/// A site whose only release has a definition index.
fn site_with_definitions(name: &str) -> PathBuf {
    use kex_data::{Entry, Memory, Writer};
    use kex_format::defs::Def;
    let def = |name, path, line, kind, condition| Def {
        name,
        path,
        line,
        kind,
        condition,
    };
    let mut rows = vec![
        def(
            "switch_to",
            "arch/arm64/kernel/process.c",
            5,
            "function",
            "",
        ),
        def(
            "switch_to",
            "arch/x86/kernel/process_32.c",
            7,
            "function",
            "",
        ),
        def(
            "switch_to",
            "arch/x86/kernel/process_64.c",
            9,
            "function",
            "",
        ),
        def(
            "switch_to",
            "include/linux/sched.h",
            3,
            "macro",
            "!defined(CONFIG_64BIT) && defined(CONFIG_SMP)",
        ),
        def(
            "switch_to",
            "kernel/sched/core.c",
            40,
            "function",
            "defined(CONFIG_SMP)",
        ),
        def("word", "a.h", 1, "typedef", "defined(CONFIG_X86_32)"),
        def("word", "a.h", 3, "typedef", "!defined(CONFIG_X86_32)"),
    ];
    rows.sort();
    let mut writer = Writer::create(Memory::default(), CHUNK).unwrap();
    let table = writer.definitions(rows).unwrap();
    let rule = |path, arch, condition, line| kex_format::kbuild::Rule {
        path,
        arch,
        condition,
        makefile: "arch/x86/kernel/Makefile",
        line,
    };
    let rules = writer
        .build_rules([
            rule("arch/x86/kernel/process_32.c", "x86_64", "CONFIG_X86_32", 4),
            rule(
                "arch/x86/kernel/process_64.c",
                "x86_64",
                "!CONFIG_X86_32",
                4,
            ),
            rule("kernel/sched/core.c", "*", "1", 8),
            rule("kernel/sched/core.c", "arm64", "CONFIG_A || CONFIG_B", 9),
        ])
        .unwrap();
    let files = [Entry {
        path: "a.h".into(),
        at: writer.append(b"x\n").unwrap(),
        lines: 1,
        kind: "text",
    }];
    writer
        .release("v1", SHA, &files, &[("defs", table), ("kbuild", rules)])
        .unwrap();
    let memory = writer.finish().unwrap();
    let dir = std::env::temp_dir().join(format!("kex-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (key, bytes) in &memory.objects {
        let path = dir.join(key);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
    dir
}

#[test]
fn lists_definition_candidates_and_ranks_them_for_an_architecture() {
    let dir = site_with_definitions("def");
    assert_eq!(
        kex(&dir, &["def", "v1", "word"]),
        (
            0,
            "v1:a.h:L1\ttypedef\tword\tdefined(CONFIG_X86_32)\t\n\
             v1:a.h:L3\ttypedef\tword\t!defined(CONFIG_X86_32)\t\n"
                .into(),
            String::new()
        )
    );
    // Without an architecture every rule is shown, with its architecture.
    assert_eq!(
        kex(&dir, &["def", "v1", "switch_to"]).1,
        "v1:arch/arm64/kernel/process.c:L5\tfunction\tswitch_to\t\t\n\
         v1:arch/x86/kernel/process_32.c:L7\tfunction\tswitch_to\t\tx86_64: CONFIG_X86_32\n\
         v1:arch/x86/kernel/process_64.c:L9\tfunction\tswitch_to\t\tx86_64: !CONFIG_X86_32\n\
         v1:include/linux/sched.h:L3\tmacro\tswitch_to\t!defined(CONFIG_64BIT) && defined(CONFIG_SMP)\t\n\
         v1:kernel/sched/core.c:L40\tfunction\tswitch_to\tdefined(CONFIG_SMP)\t1; arm64: CONFIG_A || CONFIG_B\n"
    );
    // process_32.c is in the directory of x86, but its Kbuild rule is false
    // on x86_64.
    assert_eq!(
        kex(&dir, &["def", "v1", "switch_to", "--arch", "x86_64"]).1,
        "v1:arch/x86/kernel/process_64.c:L9\tfunction\tswitch_to\t\t!CONFIG_X86_32\tapplies\n\
         v1:kernel/sched/core.c:L40\tfunction\tswitch_to\tdefined(CONFIG_SMP)\t1\tapplies\n\
         v1:arch/arm64/kernel/process.c:L5\tfunction\tswitch_to\t\t\tother\n\
         v1:arch/x86/kernel/process_32.c:L7\tfunction\tswitch_to\t\tCONFIG_X86_32\tother\n\
         v1:include/linux/sched.h:L3\tmacro\tswitch_to\t!defined(CONFIG_64BIT) && defined(CONFIG_SMP)\t\tother\n"
    );
    assert_eq!(
        kex(
            &dir,
            &["--json", "def", "0123456", "word", "--arch", "arm64"]
        )
        .1,
        format!(
            "{{\"v\":1,\"commit\":\"{SHA}\",\"name\":\"word\",\"kind\":\"typedef\",\"path\":\"a.h\",\"line\":3,\"condition\":\"!defined(CONFIG_X86_32)\",\"built_when\":[],\"arch\":\"arm64\",\"applies\":true}}\n\
             {{\"v\":1,\"commit\":\"{SHA}\",\"name\":\"word\",\"kind\":\"typedef\",\"path\":\"a.h\",\"line\":1,\"condition\":\"defined(CONFIG_X86_32)\",\"built_when\":[],\"arch\":\"arm64\",\"applies\":false}}\n"
        )
    );
    let json = kex(
        &dir,
        &["--json", "def", "v1", "switch_to", "--arch", "arm64"],
    )
    .1;
    assert!(json.lines().any(|row| row.contains(
        "\"path\":\"kernel/sched/core.c\",\"line\":40,\"condition\":\"defined(CONFIG_SMP)\",\"built_when\":[{\"arch\":\"*\",\"condition\":\"1\",\"makefile\":\"arch/x86/kernel/Makefile\",\"line\":8},{\"arch\":\"arm64\",\"condition\":\"CONFIG_A || CONFIG_B\",\"makefile\":\"arch/x86/kernel/Makefile\",\"line\":9}],\"arch\":\"arm64\",\"applies\":true"
    )));
    let (code, out, err) = kex(&dir, &["def", "v1", "missing"]);
    assert_eq!(
        (code, out.as_str(), err.as_str()),
        (1, "", "kex: not found: definition of missing in v1\n")
    );
    assert_eq!(kex(&dir, &["def", "v1", "word", "--arch", "mips"]).0, 2);
    assert_eq!(kex(&dir, &["def"]).0, 2);
    // One word is a name, looked up in the newest release.
    assert_eq!(
        kex(&dir, &["def", "word", "--arch", "arm64"]),
        kex(&dir, &["def", "v1", "word", "--arch", "arm64"])
    );
    assert_eq!(
        kex(&dir, &["def", "v1"]).2,
        "kex: not found: definition of v1 in v1\n"
    );
    // A release without a definition index has nothing to match.
    let plain = site("def-plain");
    let (code, _, err) = kex(&plain, &["def", "v1", "word"]);
    assert_eq!(
        (code, err.as_str()),
        (1, "kex: not found: definition index of v1\n")
    );
}

/// A reader that goes away, as in `kex ... | head`, is not a failure.
#[test]
fn a_closed_pipe_is_not_an_error() {
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let status = std::process::Command::new(env!("CARGO_BIN_EXE_kex"))
        .arg("--help")
        .stdout(writer)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
}

/// A site with releases in the order a builder added them.
fn releases(name: &str, names: &[&str]) -> PathBuf {
    let files: Vec<[(&str, bool, Vec<u8>); 2]> = names
        .iter()
        .map(|name| {
            [
                ("VERSION", false, format!("{name}\n").into_bytes()),
                ("src/main.c", false, format!("int {name};\n").into_bytes()),
            ]
        })
        .collect();
    let files: Vec<Vec<kex_data::Sample>> = files
        .iter()
        .map(|files| files.iter().map(|(p, x, b)| (*p, *x, &b[..])).collect())
        .collect();
    let shas: Vec<String> = (0..names.len())
        .map(|n| format!("{:x}", n + 1).repeat(40))
        .collect();
    let list: Vec<(&str, &str, &[kex_data::Sample])> = (0..names.len())
        .map(|n| (names[n], shas[n].as_str(), &files[n][..]))
        .collect();
    let memory = Memory::publish(CHUNK, &list);
    let dir = std::env::temp_dir().join(format!("kex-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (key, bytes) in &memory.objects {
        let path = dir.join(key);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
    dir
}

#[test]
fn reads_the_newest_release_when_none_is_named() {
    // Without a branch, the highest version is the newest release.
    let dir = releases("newest", &["v6.6", "v6.12", "v6.12-rc1"]);
    let root = "dir\t-\t-\tsrc/\ntext\t1\t6\tVERSION\n";
    assert_eq!(kex(&dir, &["ls"]), (0, root.into(), String::new()));
    assert_eq!(kex(&dir, &["ls"]), kex(&dir, &["ls", "v6.12"]));
    assert_eq!(kex(&dir, &["cat", ":VERSION"]).1, "v6.12\n");
    assert_eq!(kex(&dir, &["cat", ":VERSION:L1"]).1, "1:v6.12\n");
    assert_eq!(kex(&dir, &["ls", ":src"]).1, "text\t1\t11\tsrc/main.c\n");
    assert_eq!(
        kex(&dir, &["ls", "-r"]).1,
        "text\t1\t6\tVERSION\ntext\t1\t11\tsrc/main.c\n"
    );
    assert_eq!(
        kex(&dir, &["stat", ":src/main.c"]),
        kex(&dir, &["stat", "v6.12:src/main.c"])
    );
    let json = kex(&dir, &["ls", "--json"]).1;
    assert!(
        json.contains(&format!("\"commit\":\"{}\"", "2".repeat(40))),
        "{json}"
    );
    // A release that is named is still the one that is read.
    assert_eq!(kex(&dir, &["cat", "v6.6:VERSION"]).1, "v6.6\n");
    assert_eq!(kex(&dir, &["cat", "v9:VERSION"]).0, 1);
    assert_eq!(
        kex(&dir, &["cat", ":missing"]).2,
        "kex: not found: v6.12:missing\n"
    );
    // A branch is ahead of every release, as on the page.
    let dir = releases("branch", &["v6.6", "master", "v7.4"]);
    assert_eq!(kex(&dir, &["cat", ":VERSION"]).1, "master\n");
    assert_eq!(kex(&dir, &["ls"]), kex(&dir, &["ls", "master"]));
}
