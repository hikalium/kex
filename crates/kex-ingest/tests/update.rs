//! Runs `kex-ingest` against a small Git repository and the real
//! `kex-build`, through two rounds of releases.

use std::path::{Path, PathBuf};
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=kex",
            "-c",
            "user.email=kex@example.invalid",
        ])
        .args(args)
        .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

fn commit(dir: &Path, file: &str, text: &str) -> String {
    let path = dir.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", file]);
    git(dir, &["rev-parse", "HEAD"])
}

fn releases(dir: &Path, longterm: &str) -> PathBuf {
    let path = dir.join("releases.json");
    let text = format!(
        r#"{{"releases":[
            {{"moniker":"mainline","version":"7.4","iseol":false}},
            {{"moniker":"longterm","version":"{longterm}","iseol":false}},
            {{"moniker":"longterm","version":"5.10.276","iseol":true}}]}}"#
    );
    std::fs::write(&path, text).unwrap();
    path
}

struct World {
    dir: PathBuf,
    url: String,
}

impl World {
    fn run(&self, command: &str, extra: &[&str]) -> (i32, String, String) {
        let path = |name: &str| self.dir.join(name).to_str().unwrap().to_string();
        let mut args = vec![command.to_string(), "--out".into(), path("data")];
        if matches!(command, "plan" | "update") {
            args.extend(["--releases".into(), path("releases.json")]);
            args.extend(["--mainline".into(), self.url.clone()]);
            args.extend(["--stable".into(), self.url.clone()]);
        }
        if command == "update" {
            args.extend(["--git".into(), path("linux.git")]);
            args.extend(["--kex-build".into(), path("kex-build")]);
            args.extend(["--upload-list".into(), path("upload")]);
        }
        args.extend(extra.iter().map(|s| s.to_string()));
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = kex_ingest::run(&args, &mut out, &mut err);
        (
            code,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    fn uploads(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.dir.join("upload")).unwrap();
        text.lines().map(str::to_string).collect()
    }
}

#[cfg(unix)]
#[test]
fn publishes_new_commits_and_uploads_only_new_files() {
    use std::os::unix::fs::PermissionsExt;

    let dir = std::env::temp_dir().join(format!("kex-ingest-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let source = dir.join("source");
    std::fs::create_dir_all(&source).unwrap();

    // The real builder, run through Cargo so the test does not depend on
    // which binaries the caller built.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let script = format!(
        "#!/bin/sh\nexec \"{}\" run -q --locked --manifest-path \"{}\" -p kex-build -- \"$@\"\n",
        env!("CARGO"),
        root.join("Cargo.toml").display()
    );
    std::fs::write(dir.join("kex-build"), script).unwrap();
    std::fs::set_permissions(
        dir.join("kex-build"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();

    git(&source, &["init", "-q", "-b", "master"]);
    let first = commit(&source, "kernel/a.c", "int a;\n");
    git(&source, &["tag", "-a", "-m", "v6.12.1", "v6.12.1"]);
    let second = commit(&source, "include/b.h", "#define B 1\n");
    let world = World {
        url: format!("file://{}", source.display()),
        dir: dir.clone(),
    };
    releases(&dir, "6.12.1");

    // Nothing is published yet, and `plan` changes nothing.
    let (code, out, err) = world.run("plan", &[]);
    assert_eq!((code, err.as_str()), (0, ""));
    assert_eq!(
        out,
        format!(
            "master\t{second}\trefs/heads/master\tnew\n6.12\t{first}\trefs/tags/v6.12.1\tnew\n"
        )
    );
    assert!(!dir.join("data").exists());

    // The first run uploads everything, with the release list last.
    let (code, out, err) = world.run("update", &[]);
    assert_eq!(code, 0, "{err}");
    assert!(
        out.ends_with("upload\tingest/files\nupload\treleases\n"),
        "{out}"
    );
    let uploads = world.uploads();
    assert_eq!(
        uploads,
        ["pack/0", "build/blobs", "ingest/files", "releases"]
    );
    let list = std::fs::read_to_string(dir.join("data/releases")).unwrap();
    assert!(list.contains(&format!("master\t{second}\t")), "{list}");
    assert!(list.contains(&format!("6.12\t{first}\t")), "{list}");

    // A second run finds both commits published and uploads nothing.
    let (code, out, _) = world.run("update", &[]);
    assert_eq!(code, 0);
    assert_eq!(
        out,
        format!(
            "master\t{second}\trefs/heads/master\tpublished\n6.12\t{first}\trefs/tags/v6.12.1\tpublished\n"
        )
    );
    assert_eq!(world.uploads(), Vec::<String>::new());

    // The next run starts from the two state files and the list only.
    std::fs::remove_dir_all(dir.join("data/pack")).unwrap();
    std::fs::remove_dir_all(dir.join("linux.git")).unwrap();
    assert_eq!(world.run("missing", &[]), (0, String::new(), String::new()));
    assert_eq!(world.run("missing", &["--all"]).1, "pack/0\n");
    assert_eq!(world.run("verify", &[]).0, 0);
    let (code, _, err) = world.run("verify", &["--all"]);
    assert_eq!(code, 1);
    assert!(
        err.contains("pack/0: listed in ingest/files but absent"),
        "{err}"
    );

    // New commits arrive on both series.
    let third = commit(&source, "kernel/a.c", "int a;\nint c;\n");
    git(&source, &["tag", "-a", "-m", "v6.12.2", "v6.12.2"]);
    let fourth = commit(&source, "kernel/d.c", "int d;\n");
    releases(&dir, "6.12.2");
    let (code, out, err) = world.run("update", &[]);
    assert_eq!(code, 0, "{err}");
    assert!(out.starts_with(&format!("master\t{fourth}\trefs/heads/master\tnew\n")));
    let uploads = world.uploads();
    assert_eq!(
        uploads,
        ["pack/1", "build/blobs", "ingest/files", "releases"]
    );
    // Older commits stay published, and the list still names the chunk that
    // is not held locally.
    let list = std::fs::read_to_string(dir.join("data/releases")).unwrap();
    for id in [&first, &second, &third, &fourth] {
        assert!(list.contains(id.as_str()), "{id} in {list}");
    }
    let files = std::fs::read_to_string(dir.join("data/ingest/files")).unwrap();
    assert!(
        files.contains(" pack/0\n") && files.contains(" pack/1\n"),
        "{files}"
    );

    // A published chunk that comes back with other bytes stops the run.
    std::fs::write(dir.join("data/pack/0"), "tampered").unwrap();
    let (code, _, err) = world.run("update", &[]);
    assert_eq!(code, 1);
    assert!(err.contains("pack/0: a published file changed"), "{err}");
    let (code, _, err) = world.run("verify", &[]);
    assert_eq!(code, 1);
    assert!(err.contains("pack/0: expected"), "{err}");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn reports_wrong_arguments_and_unreadable_input() {
    let run = |args: &[&str]| {
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = kex_ingest::run(&args, &mut out, &mut err);
        (code, String::from_utf8(err).unwrap())
    };
    assert_eq!(run(&[]).0, 2);
    assert_eq!(run(&["publish"]).0, 2);
    assert_eq!(run(&["plan", "--out"]).0, 2);
    assert_eq!(run(&["plan", "--out", "x"]).0, 2);
    assert_eq!(
        run(&[
            "plan",
            "--out",
            "x",
            "--releases",
            "y",
            "--stable",
            "--upload-pack=x"
        ])
        .0,
        2
    );
    assert!(
        run(&["update", "--out", "x"])
            .1
            .contains("--git is required")
    );
    let (code, err) = run(&[
        "plan",
        "--out",
        "x",
        "--releases",
        "/nonexistent/releases.json",
    ]);
    assert_eq!(code, 1);
    assert!(
        err.starts_with("kex-ingest: /nonexistent/releases.json: "),
        "{err}"
    );
    assert_eq!(run(&["verify", "--out", "/nonexistent"]).0, 1);
}

#[test]
fn lists_a_data_directory_inside_a_git_work_tree() {
    // Cargo's target directory lies inside this repository's work tree.
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("scan-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("pack")).unwrap();
    std::fs::write(dir.join("pack/0"), "hello\n").unwrap();
    let listing = kex_ingest::files::scan(&dir).unwrap();
    assert_eq!(listing.len(), 1);
    // `git hash-object` of "hello\n".
    assert_eq!(
        listing["pack/0"].id,
        "ce013625030ba8dba906f756967f9e9ca394464a"
    );
    assert_eq!(listing["pack/0"].size, 6);
    std::fs::remove_dir_all(&dir).unwrap();
}
