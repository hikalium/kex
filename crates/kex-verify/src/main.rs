//! Checks that the Lean files generated from `crates/kex-core` are current
//! and that the handwritten proofs about them hold.
//!
//! 1. Charon and Aeneas translate the crate to Lean again. The result must
//!    equal the committed files byte for byte.
//! 2. The handwritten Lean files must not contain words that skip a proof.
//! 3. `lake build --wfail` must succeed and leave the manifest unchanged.
//! 4. Every theorem listed in `Axioms.lean` may depend only on Lean's three
//!    standard axioms.
//!
//! Without the tools the check is skipped, unless `KEX_REQUIRE_LEAN=1` (set
//! in the verification image), where a missing tool is a failure.
//!
//! Everything is printed to standard output, so that a log keeps the order
//! in which it was written.
//!
//! Exit codes: 0 pass or skip, 1 the check failed, 2 the check could not run.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const CRATE_DIR: &str = "crates/kex-core";
const PROJECT_DIR: &str = "crates/kex-core/lean";
const GENERATED_DIR: &str = "crates/kex-core/lean/KexCore";
/// Handwritten files inside the generated directory.
const HANDWRITTEN_IN_GENERATED_DIR: &[&str] = &["Spec.lean"];
/// Handwritten files at the root of the Lean project.
const HANDWRITTEN_AT_ROOT: &[&str] = &["KexCore.lean", "Axioms.lean"];
/// Where the image keeps the built Aeneas Lean library and Mathlib.
const AENEAS_LEAN: &str = "/opt/aeneas-lean";
const ALLOWED_AXIOMS: &[&str] = &["propext", "Classical.choice", "Quot.sound"];
/// Words that let a Lean file pass without a proof checked by the kernel.
const FORBIDDEN_WORDS: &[&str] = &[
    "sorry",
    "sorryAx",
    "admit",
    "axiom",
    "native_decide",
    "implemented_by",
    "unsafe",
    "extern",
];
const REQUIRE_ENV: &str = "KEX_REQUIRE_LEAN";

enum Failure {
    /// The check ran and found a problem.
    Red(String),
    /// The check could not run.
    NotRun(String),
}

fn not_run(e: impl std::fmt::Display) -> Failure {
    Failure::NotRun(e.to_string())
}

fn on_path(tool: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(tool).is_file()))
}

fn run(what: &str, cmd: &mut Command) -> Result<(), Failure> {
    println!("--- {what}");
    let status = cmd
        .status()
        .map_err(|e| Failure::NotRun(format!("{what}: {e}")))?;
    if status.success() {
        Ok(())
    } else {
        Err(Failure::Red(format!("{what}: {status}")))
    }
}

fn files_under(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if path.is_dir() {
                walk(base, &path, out)?;
            } else if let Ok(rel) = path.strip_prefix(base) {
                out.push(rel.to_path_buf());
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out)?;
    out.sort();
    Ok(out)
}

/// Compares the freshly generated files with the committed ones. A file
/// that differs is printed in full so that it can be committed.
fn compare_generated(fresh_dir: &Path, committed_dir: &Path) -> Result<(), Failure> {
    let fresh = files_under(fresh_dir).map_err(not_run)?;
    let mut kept = files_under(committed_dir).unwrap_or_default();
    kept.retain(|rel| {
        !HANDWRITTEN_IN_GENERATED_DIR
            .iter()
            .any(|h| Path::new(h) == rel)
    });
    let mut problems = Vec::new();
    for rel in &fresh {
        let new = fs::read(fresh_dir.join(rel)).map_err(not_run)?;
        if fs::read(committed_dir.join(rel)).ok().as_deref() != Some(new.as_slice()) {
            let path = Path::new(GENERATED_DIR).join(rel);
            println!("--- regenerated {}:", path.display());
            println!("{}", String::from_utf8_lossy(&new));
            println!("--- end of {}", path.display());
            problems.push(format!(
                "{} differs from what Aeneas generates",
                path.display()
            ));
        }
    }
    for rel in kept.iter().filter(|rel| !fresh.contains(rel)) {
        problems.push(format!(
            "{} is not generated any more; delete it",
            Path::new(GENERATED_DIR).join(rel).display()
        ));
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(Failure::Red(problems.join("\n")))
    }
}

/// Lines and forbidden words found in `src`. A word counts only when it is
/// not part of a longer identifier.
fn forbidden_words(src: &str) -> Vec<(usize, &'static str)> {
    let ident = |c: char| c.is_alphanumeric() || c == '_' || c == '\'' || c == '.';
    let mut found = Vec::new();
    for (n, line) in src.lines().enumerate() {
        for word in FORBIDDEN_WORDS {
            let hit = line.match_indices(word).any(|(at, _)| {
                let before = line[..at].chars().next_back();
                let after = line[at + word.len()..].chars().next();
                !before.is_some_and(ident) && !after.is_some_and(ident)
            });
            if hit {
                found.push((n + 1, *word));
            }
        }
    }
    found
}

fn check_handwritten(project: &Path) -> Result<(), Failure> {
    let files = HANDWRITTEN_AT_ROOT.iter().map(PathBuf::from).chain(
        HANDWRITTEN_IN_GENERATED_DIR
            .iter()
            .map(|name| Path::new("KexCore").join(name)),
    );
    let mut problems = Vec::new();
    for rel in files {
        let path = project.join(&rel);
        let src = fs::read_to_string(&path)
            .map_err(|e| Failure::Red(format!("{}: {e}", path.display())))?;
        for (line, word) in forbidden_words(&src) {
            problems.push(format!("{}:{line}: {word}", rel.display()));
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(Failure::Red(format!(
            "handwritten Lean uses forbidden words:\n{}",
            problems.join("\n")
        )))
    }
}

/// Points the project's packages at the ones built into the image, so that
/// lake neither downloads nor rebuilds Mathlib.
fn link_packages(project: &Path) -> Result<(), Failure> {
    let dot_lake = project.join(".lake");
    fs::create_dir_all(&dot_lake).map_err(not_run)?;
    let link = dot_lake.join("packages");
    let target = Path::new(AENEAS_LEAN).join(".lake/packages");
    if fs::read_link(&link).ok().as_deref() == Some(target.as_path()) {
        return Ok(());
    }
    if link.symlink_metadata().is_ok() {
        return Err(Failure::NotRun(format!(
            "{} exists and is not a link to {}; remove it",
            link.display(),
            target.display()
        )));
    }
    std::os::unix::fs::symlink(&target, &link).map_err(not_run)
}

/// The Aeneas lakefile changes its configuration when `CI` is set, and the
/// image builds the library with `CI=true`, so every call uses the same.
fn lake(project: &Path) -> Command {
    let mut lake = Command::new("lake");
    lake.current_dir(project).env("CI", "true");
    lake
}

/// Reads the output of `#print axioms` for `asked` theorems. Every answer
/// must be present and name only allowed axioms.
fn axioms_ok(text: &str, asked: usize) -> Result<(), String> {
    let joined = text.replace("\n ", " ");
    let mut answers = 0;
    for line in joined.lines() {
        if line.contains("does not depend on any axioms") {
            answers += 1;
        } else if let Some((_, list)) = line.split_once("depends on axioms: [") {
            answers += 1;
            // A list cut short would hide the axioms after the cut.
            let Some(list) = list.trim_end().strip_suffix(']') else {
                return Err(format!("the list of axioms does not end in: {line}"));
            };
            for axiom in list.split(',').map(str::trim).filter(|a| !a.is_empty()) {
                if !ALLOWED_AXIOMS.contains(&axiom) {
                    return Err(format!("forbidden axiom {axiom} in: {line}"));
                }
            }
        }
    }
    if answers == asked && asked > 0 {
        Ok(())
    } else {
        Err(format!("{asked} theorems asked, {answers} answers read"))
    }
}

fn check_axioms(project: &Path) -> Result<(), Failure> {
    let file = project.join("Axioms.lean");
    let asked = fs::read_to_string(&file)
        .map_err(|e| Failure::Red(format!("{}: {e}", file.display())))?
        .lines()
        .filter(|l| l.trim_start().starts_with("#print axioms"))
        .count();
    println!("--- lake env lean Axioms.lean");
    let out = lake(project)
        .args(["env", "lean", "Axioms.lean"])
        .output()
        .map_err(not_run)?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    print!("{text}");
    eprint!("{}", String::from_utf8_lossy(&out.stderr));
    if !out.status.success() {
        return Err(Failure::Red(format!("lean Axioms.lean: {}", out.status)));
    }
    axioms_ok(&text, asked).map_err(Failure::Red)
}

fn check(repo: &Path) -> Result<(), Failure> {
    let repo = &repo.canonicalize().map_err(not_run)?;
    let work = repo.join("target/kex-verify");
    if work.exists() {
        fs::remove_dir_all(&work).map_err(not_run)?;
    }
    let generated = work.join("gen");
    fs::create_dir_all(&generated).map_err(not_run)?;
    let llbc = work.join("kex_core.llbc");
    run(
        "charon",
        Command::new("charon")
            .current_dir(repo.join(CRATE_DIR))
            .env("CARGO_TARGET_DIR", work.join("cargo"))
            .args(["cargo", "--preset=aeneas", "--dest-file"])
            .arg(&llbc)
            .args(["--", "--offline", "--locked"]),
    )?;
    run(
        "aeneas",
        Command::new("aeneas")
            .args(["-backend", "lean", "-split-files", "-dest"])
            .arg(&generated)
            .arg(&llbc),
    )?;
    let project = repo.join(PROJECT_DIR);
    let regenerated = compare_generated(&generated, &repo.join(GENERATED_DIR));
    check_handwritten(&project)?;
    regenerated?;
    link_packages(&project)?;
    let manifest = project.join("lake-manifest.json");
    let before =
        fs::read(&manifest).map_err(|e| Failure::Red(format!("{}: {e}", manifest.display())))?;
    let built = run(
        "lake build --wfail",
        lake(&project).args(["build", "--wfail"]),
    );
    let after = fs::read(&manifest).map_err(not_run)?;
    if before != after {
        println!("--- lake rewrote {} to:", manifest.display());
        println!("{}", String::from_utf8_lossy(&after));
        println!("--- end of {}", manifest.display());
        return Err(Failure::Red(format!(
            "lake rewrote {}; commit the content printed above",
            manifest.display()
        )));
    }
    built?;
    check_axioms(&project)
}

fn main() {
    let repo = std::env::args().nth(1).unwrap_or_else(|| ".".into());
    let missing: Vec<&str> = ["charon", "aeneas", "lake"]
        .into_iter()
        .filter(|tool| !on_path(tool))
        .chain((!Path::new(AENEAS_LEAN).is_dir()).then_some(AENEAS_LEAN))
        .collect();
    if !missing.is_empty() {
        if std::env::var(REQUIRE_ENV).as_deref() == Ok("1") {
            eprintln!(
                "kex-verify: {REQUIRE_ENV}=1 but {} is missing",
                missing.join(", ")
            );
            std::process::exit(1);
        }
        println!(
            "SKIP: kex-verify needs {} (the verification image has them)",
            missing.join(", ")
        );
        return;
    }
    match check(Path::new(&repo)) {
        Ok(()) => println!("kex-verify: PASS"),
        Err(Failure::Red(why)) => {
            println!("kex-verify: {why}");
            std::process::exit(1);
        }
        Err(Failure::NotRun(why)) => {
            println!("kex-verify: the check could not run: {why}");
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forbidden_words_are_whole_words() {
        let src = "theorem t : True := by\n  sorry\n-- sorryish and mainly are parts of words\nopen Classical in\ntheorem u : 1 = 1 := by native_decide\n";
        assert_eq!(
            forbidden_words(src),
            vec![(2, "sorry"), (5, "native_decide")]
        );
        assert_eq!(forbidden_words("axiom cheat : False\n"), vec![(1, "axiom")]);
        assert!(forbidden_words("#print axioms kex_core.entry_end_spec\n").is_empty());
        assert!(forbidden_words("theorem unsafe_looking_name : True := trivial\n").is_empty());
    }

    #[test]
    fn axiom_answers_must_be_complete_and_standard() {
        let ok = "'A' depends on axioms: [propext, Classical.choice, Quot.sound]\n'B' does not depend on any axioms\n";
        assert_eq!(axioms_ok(ok, 2), Ok(()));
        let wrapped = "'kex_core.a_long_theorem_name' depends on axioms: [propext,\n Classical.choice,\n Quot.sound]\n";
        assert_eq!(axioms_ok(wrapped, 1), Ok(()));
        assert!(axioms_ok(ok, 3).is_err());
        assert!(axioms_ok("", 0).is_err());
        assert!(axioms_ok("'A' depends on axioms: [propext, sorryAx]\n", 1).is_err());
        assert!(axioms_ok("'A' depends on axioms: [Lean.ofReduceBool]\n", 1).is_err());
    }
}
