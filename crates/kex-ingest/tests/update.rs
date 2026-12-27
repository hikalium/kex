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
            args.extend(["--delete-list".into(), path("delete")]);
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

    /// The upload list, with the builder's records shown as one `build/`:
    /// which records exist is up to the builder.
    fn uploads(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.dir.join("upload")).unwrap();
        let mut paths: Vec<String> = text
            .lines()
            .map(|path| match path.starts_with("build/") {
                true => "build/".to_string(),
                false => path.to_string(),
            })
            .collect();
        paths.dedup();
        paths
    }

    /// The upload list as it is.
    fn upload_paths(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.dir.join("upload")).unwrap();
        text.lines().map(str::to_string).collect()
    }

    fn deletes(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.dir.join("delete")).unwrap();
        text.lines().map(str::to_string).collect()
    }

    /// Does what a deployment does: copies the files to upload to the
    /// site, in order, and then deletes the files to delete.
    fn deploy(&self) {
        for path in self.upload_paths() {
            let to = self.dir.join("site").join(&path);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::copy(self.dir.join("data").join(&path), to).unwrap();
        }
        for path in self.deletes() {
            std::fs::remove_file(self.dir.join("site").join(path)).unwrap();
        }
    }

    /// Fetches from the site what `missing` asks for.
    fn restore(&self) {
        for path in self.run("missing", &[]).1.lines() {
            let to = self.dir.join("data").join(path);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::copy(self.dir.join("site").join(path), to).unwrap();
        }
    }

    /// Every file on the site, sorted.
    fn published(&self) -> Vec<String> {
        fn walk(dir: &Path, prefix: &str, found: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let path = format!("{prefix}{}", entry.file_name().to_str().unwrap());
                if entry.file_type().unwrap().is_dir() {
                    walk(&entry.path(), &format!("{path}/"), found);
                } else {
                    found.push(path);
                }
            }
        }
        let mut found = Vec::new();
        walk(&self.dir.join("site"), "", &mut found);
        found.sort();
        found
    }
}

/// Writes a script that runs a real builder of this workspace through
/// Cargo, so the test does not depend on which binaries the caller built.
#[cfg(unix)]
fn wrapper(dir: &Path, package: &str) {
    use std::os::unix::fs::PermissionsExt;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let script = format!(
        "#!/bin/sh\nexec \"{}\" run -q --locked --manifest-path \"{}\" -p {package} -- \"$@\"\n",
        env!("CARGO"),
        root.join("Cargo.toml").display()
    );
    std::fs::write(dir.join(package), script).unwrap();
    std::fs::set_permissions(dir.join(package), std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[test]
fn publishes_new_commits_and_uploads_only_new_files() {
    let dir = std::env::temp_dir().join(format!("kex-ingest-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let source = dir.join("source");
    std::fs::create_dir_all(&source).unwrap();

    wrapper(&dir, "kex-build");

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

    // The first run uploads everything, with the release list last. Each
    // commit has one chunk of files and tables and one of indexes.
    let (code, out, err) = world.run("update", &[]);
    assert_eq!(code, 0, "{err}");
    assert!(
        out.ends_with("upload\tingest/files\nupload\treleases\n"),
        "{out}"
    );
    assert_eq!(
        world.uploads(),
        [
            "pack/0",
            "pack/1",
            "pack/2",
            "pack/3",
            "build/",
            "ingest/files",
            "releases"
        ]
    );
    assert_eq!(world.deletes(), Vec::<String>::new());
    assert_eq!(
        std::fs::read_to_string(dir.join("data/build/index")).unwrap(),
        "kex-index 1\n1 1\n3 1\n"
    );
    let list = std::fs::read_to_string(dir.join("data/releases")).unwrap();
    assert!(list.contains(&format!("master\t{second}\t")), "{list}");
    assert!(list.contains(&format!("6.12\t{first}\t")), "{list}");
    world.deploy();

    // A second run finds both commits published and changes nothing.
    let (code, out, _) = world.run("update", &[]);
    assert_eq!(code, 0);
    assert_eq!(
        out,
        format!(
            "master\t{second}\trefs/heads/master\tpublished\n6.12\t{first}\trefs/tags/v6.12.1\tpublished\n"
        )
    );
    assert_eq!(world.uploads(), Vec::<String>::new());
    assert_eq!(world.deletes(), Vec::<String>::new());

    // The next run starts from the list alone. It asks for the state files,
    // and then for the chunks with the tables of the indexes.
    std::fs::remove_dir_all(dir.join("data/pack")).unwrap();
    std::fs::remove_dir_all(dir.join("data/build")).unwrap();
    std::fs::remove_file(dir.join("data/releases")).unwrap();
    std::fs::remove_dir_all(dir.join("linux.git")).unwrap();
    let missing = world.run("missing", &[]).1;
    let state: Vec<&str> = missing.lines().collect();
    assert!(state.contains(&"build/blobs") && state.contains(&"build/index"));
    assert_eq!(state.last(), Some(&"releases"));
    assert!(
        state
            .iter()
            .all(|p| p.starts_with("build/") || *p == "releases")
    );
    assert_eq!(world.run("verify", &[]).0, 1);
    world.restore();
    assert_eq!(world.run("missing", &[]).1, "pack/1\npack/3\n");
    let (code, _, err) = world.run("verify", &[]);
    assert_eq!(code, 1);
    assert!(
        err.contains("pack/1: listed in ingest/files but absent"),
        "{err}"
    );
    world.restore();
    assert_eq!(world.run("missing", &[]), (0, String::new(), String::new()));
    assert_eq!(world.run("verify", &[]).0, 0);
    assert_eq!(world.run("missing", &["--all"]).1, "pack/0\npack/2\n");
    assert_eq!(world.run("verify", &["--all"]).0, 1);

    // New commits arrive on both series. The commits they replace lose
    // their indexes, and the chunks of those indexes are deleted.
    let third = commit(&source, "kernel/a.c", "int a;\nint c;\n");
    git(&source, &["tag", "-a", "-m", "v6.12.2", "v6.12.2"]);
    let fourth = commit(&source, "kernel/d.c", "int d;\n");
    releases(&dir, "6.12.2");
    let (code, out, err) = world.run("update", &[]);
    assert_eq!(code, 0, "{err}");
    assert!(out.starts_with(&format!("master\t{fourth}\trefs/heads/master\tnew\n")));
    assert!(err.contains("2 older commits lost indexes"), "{err}");
    let uploads = world.uploads();
    assert_eq!(uploads[0], "pack/4");
    assert_eq!(uploads[uploads.len() - 2..], ["ingest/files", "releases"]);
    // With the chunks go the builder's records of the commits that no
    // later index can be laid over.
    let deletes = world.deletes();
    assert_eq!(deletes[..2], ["pack/1", "pack/3"]);
    let record = format!("build/uses/{second}");
    assert!(deletes.contains(&record), "{deletes:?}");
    assert!(deletes[2..].iter().all(|p| p.starts_with("build/")));
    // Older commits stay published.
    let list = std::fs::read_to_string(dir.join("data/releases")).unwrap();
    for id in [&first, &second, &third, &fourth] {
        assert!(list.contains(id.as_str()), "{id} in {list}");
    }
    let files = std::fs::read_to_string(dir.join("data/ingest/files")).unwrap();
    for (path, listed) in [("pack/0", true), ("pack/1", false), ("pack/4", true)] {
        assert_eq!(files.contains(&format!(" {path}\n")), listed, "{path}");
    }
    assert!(!files.contains(&record), "{files}");
    world.deploy();

    // The site holds exactly the listed files, and every commit ever
    // published still shows its files there. Only the latest of each
    // series answers from an index.
    let mut listed: Vec<&str> = files
        .lines()
        .skip(1)
        .map(|row| row.rsplit(' ').next().unwrap())
        .collect();
    listed.push("ingest/files");
    listed.sort_unstable();
    assert_eq!(world.published(), listed);
    let store = kex_data::Directory(dir.join("site"));
    let site = kex_data::Site::open(&store).unwrap();
    assert_eq!(site.releases().len(), 4);
    let read = |commit: &str, path: &str| {
        let release = site.release(commit).unwrap();
        let file = release.stat(path).unwrap();
        String::from_utf8(release.bytes(&file).unwrap()).unwrap()
    };
    for (commit, text) in [
        (&first, "int a;\n"),
        (&second, "int a;\n"),
        (&third, "int a;\nint c;\n"),
        (&fourth, "int a;\nint c;\n"),
    ] {
        assert_eq!(read(commit, "kernel/a.c"), text, "{commit}");
    }
    assert_eq!(read(&second, "include/b.h"), "#define B 1\n");
    assert!(site.release(&first).unwrap().stat("include/b.h").is_err());
    for (commit, indexed) in [
        (&first, false),
        (&second, false),
        (&third, true),
        (&fourth, true),
    ] {
        let release = site.release(commit).unwrap();
        assert_eq!(release.definitions("a").is_ok(), indexed, "{commit}");
        assert_eq!(release.uses().is_ok(), indexed, "{commit}");
    }
    let defined = site.release("master").unwrap().definitions("d").unwrap();
    assert_eq!(defined[0].path, "kernel/d.c");
    let stable = site.release("6.12").unwrap();
    assert_eq!(stable.uses().unwrap().find("c").unwrap().len(), 1);

    // With --keep-indexes 0 nothing is deleted.
    let fifth = commit(&source, "kernel/e.c", "int e;\n");
    let (code, _, err) = world.run("update", &["--keep-indexes", "0"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(world.deletes(), Vec::<String>::new());
    world.deploy();
    let site = kex_data::Site::open(&store).unwrap();
    for commit in [&fourth, &fifth] {
        assert!(site.release(commit).unwrap().definitions("d").is_ok());
    }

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

#[cfg(unix)]
#[test]
fn indexes_the_history_of_every_commit_and_of_its_base() {
    let dir = std::env::temp_dir().join(format!("kex-ingest-history-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let source = dir.join("source");
    std::fs::create_dir_all(&source).unwrap();
    wrapper(&dir, "kex-build");
    wrapper(&dir, "kex-history-build");

    // v6.12, its stable release, the latest release and master, in one line.
    git(&source, &["init", "-q", "-b", "master"]);
    let base = commit(&source, "kernel/a.c", "int a;\n");
    git(&source, &["tag", "-a", "-m", "v6.12", "v6.12"]);
    let stable = commit(&source, "kernel/a.c", "int a;\nint fix;\n");
    git(&source, &["tag", "-a", "-m", "v6.12.1", "v6.12.1"]);
    let latest = commit(&source, "include/b.h", "#define B 1\n");
    git(&source, &["tag", "-a", "-m", "v7.4", "v7.4"]);
    let master = commit(&source, "kernel/d.c", "int d;\n");
    let world = World {
        url: format!("file://{}", source.display()),
        dir: dir.clone(),
    };
    std::fs::write(
        dir.join("releases.json"),
        r#"{"latest_stable":{"version":"7.4"},"releases":[
            {"moniker":"mainline","version":"7.4","iseol":false},
            {"moniker":"longterm","version":"6.12.1","iseol":false}]}"#,
    )
    .unwrap();
    let rows = |state: [&str; 4]| {
        format!(
            "v6.12\t{base}\trefs/tags/v6.12\t{}\nv7.4\t{latest}\trefs/tags/v7.4\t{}\n\
             master\t{master}\trefs/heads/master\t{}\n6.12\t{stable}\trefs/tags/v6.12.1\t{}\n",
            state[0], state[1], state[2], state[3]
        )
    };
    let history = |world: &World| {
        let path = |name: &str| world.dir.join(name).to_str().unwrap().to_string();
        world.run(
            "update",
            &[
                "--history-build",
                &path("kex-history-build"),
                "--history-git",
                &path("linux-history.git"),
                "--history-mainline",
                &world.url,
                "--history-stable",
                &world.url,
                "--kex-build-arg",
                "--text",
            ],
        )
    };

    // Published without indexes first, as a run that stopped half way.
    assert_eq!(world.run("plan", &["--with-bases"]).1, rows(["new"; 4]));
    let (code, _, err) = world.run("update", &["--with-bases"]);
    assert_eq!(code, 0, "{err}");
    let list = std::fs::read_to_string(dir.join("data/releases")).unwrap();
    assert!(!list.contains("history:"), "{list}");
    assert_eq!(
        world.run("plan", &["--with-bases"]).1,
        rows(["published"; 4])
    );

    // The next run adds the missing indexes and uploads them.
    let (code, out, err) = history(&world);
    assert_eq!(code, 0, "{err}");
    assert!(out.starts_with(&rows(["unindexed"; 4])), "{out}");
    let list = std::fs::read_to_string(dir.join("data/releases")).unwrap();
    for id in [&base, &stable, &latest, &master] {
        let row = list.lines().find(|row| row.contains(id.as_str())).unwrap();
        assert!(row.contains("\thistory:"), "{row}");
    }
    assert_eq!(world.uploads().last().unwrap(), "releases");
    assert!(world.uploads().iter().any(|path| path.starts_with("pack/")));

    // Then nothing is left to do.
    let (code, out, _) = history(&world);
    assert_eq!(code, 0);
    assert_eq!(out, rows(["published"; 4]));
    assert_eq!(world.uploads(), Vec::<String>::new());

    // The history builder needs its repository.
    let (code, _, err) = world.run("update", &["--history-build", "x"]);
    assert_eq!(code, 2);
    assert!(err.contains("--history-git is required"), "{err}");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
#[test]
fn gives_base_releases_definitions_and_uses_and_restores_the_ones_they_lost() {
    use kex_data::{Directory, Site};
    let dir = std::env::temp_dir().join(format!("kex-ingest-bases-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let source = dir.join("source");
    std::fs::create_dir_all(&source).unwrap();
    wrapper(&dir, "kex-build");

    git(&source, &["init", "-q", "-b", "master"]);
    let base = commit(&source, "kernel/a.c", "int a;\n");
    git(&source, &["tag", "-a", "-m", "v6.12", "v6.12"]);
    let stable = commit(&source, "kernel/a.c", "int a;\nint fix;\n");
    git(&source, &["tag", "-a", "-m", "v6.12.1", "v6.12.1"]);
    let latest = commit(&source, "include/b.h", "#define B 1\n");
    git(&source, &["tag", "-a", "-m", "v7.4", "v7.4"]);
    let master = commit(&source, "kernel/d.c", "int d;\n");
    let world = World {
        url: format!("file://{}", source.display()),
        dir: dir.clone(),
    };
    std::fs::write(
        dir.join("releases.json"),
        r#"{"latest_stable":{"version":"7.4"},"releases":[
            {"moniker":"mainline","version":"7.4","iseol":false},
            {"moniker":"longterm","version":"6.12.1","iseol":false}]}"#,
    )
    .unwrap();
    let rows = |state: [&str; 4]| {
        format!(
            "v6.12\t{base}\trefs/tags/v6.12\t{}\nv7.4\t{latest}\trefs/tags/v7.4\t{}\n\
             master\t{master}\trefs/heads/master\t{}\n6.12\t{stable}\trefs/tags/v6.12.1\t{}\n",
            state[0], state[1], state[2], state[3]
        )
    };
    // What `kex def <rev> a` and `kex uses <rev> a` find, as counts.
    let answers = |rev: &str| {
        let store = Directory(dir.join("data"));
        let site = Site::open(&store).unwrap();
        let release = site.release(rev).unwrap();
        let definitions = release.definitions("a").map(|found| found.len());
        let uses = (release.uses()).and_then(|index| Ok(index.find("a")?.len()));
        (
            definitions.map_err(|e| e.to_string()),
            uses.map_err(|e| e.to_string()),
        )
    };
    let update =
        |world: &World| world.run("update", &["--with-bases", "--kex-build-arg", "--text"]);

    // A release is asked for by its tag, so the base releases are indexed
    // like the series, except for the text index.
    let (code, _, err) = update(&world);
    assert_eq!(code, 0, "{err}");
    world.deploy();
    for rev in ["v6.12", "6.12", "v7.4", "master"] {
        assert_eq!(answers(rev), (Ok(1), Ok(1)), "{rev}");
    }
    let list = std::fs::read_to_string(dir.join("data/releases")).unwrap();
    let row = |list: &str, id: &str| {
        list.lines()
            .find(|row| row.contains(id))
            .unwrap()
            .to_string()
    };
    assert!(!row(&list, &base).contains("\ttext:"), "{list}");
    assert!(row(&list, &stable).contains("\ttext:"), "{list}");

    // Data that was published while base releases kept no index: their
    // rows name no definitions and no uses, and the records are gone.
    let stripped: String = list
        .lines()
        .map(|row| {
            let is_base = row.starts_with("v6.12\t") || row.starts_with("v7.4\t");
            let fields: Vec<&str> = row
                .split('\t')
                .filter(|field| {
                    let index = ["defs", "kbuild", "uses"]
                        .iter()
                        .any(|tag| field.starts_with(tag));
                    !(is_base && index)
                })
                .collect();
            fields.join("\t") + "\n"
        })
        .collect();
    assert_ne!(stripped, list);
    std::fs::write(dir.join("data/releases"), &stripped).unwrap();
    for id in [&base, &latest] {
        for kind in ["defs", "uses"] {
            let _ = std::fs::remove_file(dir.join(format!("data/build/{kind}/{id}")));
        }
    }
    assert_eq!(
        answers("v6.12"),
        (
            Err("not found: definition index of v6.12".into()),
            Err("not found: index of uses of v6.12".into())
        )
    );
    assert_eq!(
        world.run("plan", &["--with-bases"]).1,
        rows(["unindexed", "unindexed", "published", "published"])
    );

    // The next update gives them the indexes again and keeps them.
    let (code, _, err) = update(&world);
    assert_eq!(code, 0, "{err}");
    world.deploy();
    for rev in ["v6.12", "6.12", "v7.4", "master"] {
        assert_eq!(answers(rev), (Ok(1), Ok(1)), "{rev}");
    }
    let (code, out, err) = update(&world);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, rows(["published"; 4]));
    assert_eq!(world.uploads(), Vec::<String>::new());
    assert_eq!(world.deletes(), Vec::<String>::new());
    for rev in ["v6.12", "6.12", "v7.4", "master"] {
        assert_eq!(answers(rev), (Ok(1), Ok(1)), "{rev}");
    }

    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
#[test]
fn indexes_the_lines_of_series_and_of_the_bases_under_stable_releases() {
    let dir = std::env::temp_dir().join(format!("kex-ingest-lines-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let source = dir.join("source");
    std::fs::create_dir_all(&source).unwrap();
    wrapper(&dir, "kex-build");
    wrapper(&dir, "kex-lines-build");

    git(&source, &["init", "-q", "-b", "master"]);
    let base = commit(&source, "kernel/a.c", "int a;\n");
    git(&source, &["tag", "-a", "-m", "v6.12", "v6.12"]);
    let stable = commit(&source, "kernel/a.c", "int a;\nint fix;\n");
    git(&source, &["tag", "-a", "-m", "v6.12.1", "v6.12.1"]);
    let latest = commit(&source, "include/b.h", "#define B 1\n");
    git(&source, &["tag", "-a", "-m", "v7.4", "v7.4"]);
    let master = commit(&source, "kernel/d.c", "int d;\n");
    let world = World {
        url: format!("file://{}", source.display()),
        dir: dir.clone(),
    };
    std::fs::write(
        dir.join("releases.json"),
        r#"{"latest_stable":{"version":"7.4"},"releases":[
            {"moniker":"mainline","version":"7.4","iseol":false},
            {"moniker":"longterm","version":"6.12.1","iseol":false}]}"#,
    )
    .unwrap();
    let rows = |master: &str, state: [&str; 4]| {
        format!(
            "v6.12\t{base}\trefs/tags/v6.12\t{}\nv7.4\t{latest}\trefs/tags/v7.4\t{}\n\
             master\t{master}\trefs/heads/master\t{}\n6.12\t{stable}\trefs/tags/v6.12.1\t{}\n",
            state[0], state[1], state[2], state[3]
        )
    };
    let lines = |world: &World, limit: &str| {
        let path = |name: &str| world.dir.join(name).to_str().unwrap().to_string();
        world.run(
            "update",
            &[
                "--lines-build",
                &path("kex-lines-build"),
                "--lines-git",
                &path("linux-lines.git"),
                "--lines-limit",
                limit,
            ],
        )
    };
    let lined = || -> Vec<bool> {
        let list = std::fs::read_to_string(dir.join("data/releases")).unwrap();
        [&base, &stable, &latest, &master]
            .iter()
            .map(|id| {
                let row = list.lines().find(|row| row.contains(id.as_str())).unwrap();
                row.contains("\tlines:")
            })
            .collect()
    };

    // With no index to build from nothing, a run publishes the commits and
    // leaves every line index for later.
    let (code, out, err) = lines(&world, "0");
    assert_eq!(code, 0, "{err}");
    assert!(out.starts_with(&rows(&master, ["new"; 4])), "{out}");
    assert!(
        err.contains("the line indexes of master, 6.12 are left for the next run"),
        "{err}"
    );
    assert_eq!(lined(), [false; 4]);
    world.deploy();

    // The release under master alone needs no line index. Master comes
    // first, then the base of the stable release with the stable release
    // on it.
    let (code, out, err) = lines(&world, "1");
    assert_eq!(code, 0, "{err}");
    let unindexed = ["unindexed", "published", "unindexed", "unindexed"];
    assert!(out.starts_with(&rows(&master, unindexed)), "{out}");
    assert!(
        err.contains("the line indexes of 6.12 are left for the next run"),
        "{err}"
    );
    assert_eq!(lined(), [false, false, false, true]);
    world.deploy();
    let (code, out, err) = lines(&world, "1");
    assert_eq!(code, 0, "{err}");
    let unindexed = ["unindexed", "published", "published", "unindexed"];
    assert!(out.starts_with(&rows(&master, unindexed)), "{out}");
    assert!(!err.contains("left for the next run"), "{err}");
    assert_eq!(lined(), [true, true, false, true]);
    assert_eq!(world.uploads().last().unwrap(), "releases");
    world.deploy();
    let (code, out, _) = lines(&world, "0");
    assert_eq!(code, 0);
    assert_eq!(out, rows(&master, ["published"; 4]));

    // A new master is built from the index of the one before, which then
    // loses its index; the base keeps the one the stable release reads.
    let next = commit(&source, "kernel/d.c", "int d;\nint e;\n");
    let (code, out, err) = lines(&world, "0");
    assert_eq!(code, 0, "{err}");
    assert!(
        out.starts_with(&rows(&next, ["published", "published", "new", "published"])),
        "{out}"
    );
    assert_eq!(lined(), [true, true, false, false]);
    let list = std::fs::read_to_string(dir.join("data/releases")).unwrap();
    let row = list
        .lines()
        .find(|row| row.contains(next.as_str()))
        .unwrap();
    assert!(row.contains("\tlines:"), "{row}");

    let (code, _, err) = world.run("update", &["--lines-build", "x"]);
    assert_eq!(code, 2);
    assert!(err.contains("--lines-git is required"), "{err}");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
#[test]
fn fetches_mail_and_keeps_its_index_on_the_latest_master() {
    use kex_data::mail::Mail;
    use kex_data::{Directory, Site};
    let dir = std::env::temp_dir().join(format!("kex-ingest-mail-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let source = dir.join("source");
    let epoch = dir.join("archive/lkml/0");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::create_dir_all(&epoch).unwrap();
    wrapper(&dir, "kex-build");
    wrapper(&dir, "kex-mail-build");

    git(&source, &["init", "-q", "-b", "master"]);
    commit(&source, "kernel/a.c", "int a;\n");
    git(&source, &["tag", "-a", "-m", "v6.12.1", "v6.12.1"]);
    let first = commit(&source, "kernel/b.c", "int b;\n");
    // An epoch of a public-inbox archive: every commit replaces the file m.
    git(&epoch, &["init", "-q", "-b", "master"]);
    let letter = |id: &str, parent: &str| {
        format!(
            "From: A <a@example.org>\nSubject: [PATCH] {id}\nMessage-ID: <{id}>\nIn-Reply-To: <{parent}>\n\nbody\n"
        )
    };
    commit(&epoch, "m", &letter("one@example.org", "none@example.org"));
    commit(&epoch, "m", &letter("two@example.org", "one@example.org"));

    let world = World {
        url: format!("file://{}", source.display()),
        dir: dir.clone(),
    };
    releases(&dir, "6.12.1");
    let path = |name: &str| dir.join(name).to_str().unwrap().to_string();
    let with_fetch = [
        "--mail-build".to_string(),
        path("kex-mail-build"),
        "--mail-archive".into(),
        path("archive"),
        "--mail-work".into(),
        path("mail-work"),
    ];
    let args = |all: &'static [usize]| -> Vec<String> {
        all.iter().map(|&n| with_fetch[n].clone()).collect()
    };
    let update = |all: &'static [usize]| {
        let args = args(all);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        world.run("update", &args)
    };
    let tagged = |commit: &str| {
        let list = std::fs::read_to_string(dir.join("data/releases")).unwrap();
        let row = list
            .lines()
            .find(|row| row.contains(commit))
            .unwrap()
            .to_string();
        row.contains("\tmail:")
    };
    let thread = |root: &str| {
        let data = Directory(dir.join(root));
        let site = Site::open(&data).unwrap();
        let found = Mail::of(&site, &data)
            .unwrap()
            .thread("two@example.org")
            .unwrap();
        found.into_iter().map(|m| m.id).collect::<Vec<_>>()
    };

    // The next run starts from the list of files alone, as on a new runner.
    let forget = || {
        std::fs::remove_dir_all(dir.join("data/pack")).unwrap();
        std::fs::remove_dir_all(dir.join("data/build")).unwrap();
        std::fs::remove_file(dir.join("data/releases")).unwrap();
        world.restore();
        world.restore();
    };
    let (code, _, err) = update(&[0, 1, 2, 3, 4, 5]);
    assert_eq!(code, 0, "{err}");
    assert!(tagged(&first));
    assert_eq!(thread("data"), ["one@example.org", "two@example.org"]);
    assert!(
        world
            .upload_paths()
            .contains(&"build/mail/lkml.0.z".to_string())
    );
    world.deploy();
    assert_eq!(thread("site"), ["one@example.org", "two@example.org"]);

    // Master moves and no mail is fetched: the index moves to the new
    // commit, and what the old commit named is not deleted.
    let second = commit(&source, "kernel/c.c", "int c;\n");
    forget();
    let (code, _, err) = update(&[0, 1]);
    assert_eq!(code, 0, "{err}");
    assert!(tagged(&second));
    assert!(
        !world
            .upload_paths()
            .iter()
            .any(|path| path.starts_with("build/mail/"))
    );
    world.deploy();
    assert_eq!(thread("site"), ["one@example.org", "two@example.org"]);

    // New mail and no new commit: a new index replaces the old one.
    commit(&epoch, "m", &letter("three@example.org", "two@example.org"));
    forget();
    let (code, _, err) = update(&[0, 1, 2, 3, 4, 5]);
    assert_eq!(code, 0, "{err}");
    world.deploy();
    assert_eq!(thread("site").len(), 3);
    assert!(!world.deletes().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn a_series_at_the_commit_of_its_base_is_published_as_the_series() {
    let dir = std::env::temp_dir().join(format!("kex-ingest-shared-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let source = dir.join("source");
    std::fs::create_dir_all(&source).unwrap();
    wrapper(&dir, "kex-build");

    // The day of a release: master is v7.4, and 7.4 has no point release.
    git(&source, &["init", "-q", "-b", "master"]);
    let head = commit(&source, "kernel/a.c", "int a;\n");
    git(&source, &["tag", "-a", "-m", "v7.4", "v7.4"]);
    let world = World {
        url: format!("file://{}", source.display()),
        dir: dir.clone(),
    };
    std::fs::write(
        dir.join("releases.json"),
        r#"{"latest_stable":{"version":"7.4"},"releases":[
            {"moniker":"mainline","version":"7.4","iseol":false},
            {"moniker":"longterm","version":"7.4","iseol":false}]}"#,
    )
    .unwrap();
    let (code, _, err) = world.run("update", &["--with-bases"]);
    assert_eq!(code, 0, "{err}");
    let list = std::fs::read_to_string(dir.join("data/releases")).unwrap();
    let rows: Vec<&str> = list.lines().filter(|l| l.contains(&head)).collect();
    // One row, named for a series and so with the indexes of a series.
    assert_eq!(rows.len(), 1, "{list}");
    assert!(rows[0].starts_with(&format!("master\t{head}\t")), "{list}");
    assert!(rows[0].contains("\tdefs:"), "{list}");

    // The next run finds every target published.
    let (code, out, err) = world.run("plan", &["--with-bases"]);
    assert_eq!(code, 0, "{err}");
    assert!(
        out.lines().all(|line| line.ends_with("\tpublished")),
        "{out}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
