use kex_defcheck::{compare, cond, ctags, defs, dwarf};
use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Write};
use std::process::{Command, ExitCode, Stdio};

const USAGE: &str = "\
kex-defcheck: check extracted definitions against clang and universal-ctags

  kex-defcheck dwarf-defs --source-root DIR [--build-root DIR]
                        [--dwarfdump PROGRAM] FILE
      List the definitions in the DWARF of FILE (a vmlinux), read through
      llvm-dwarfdump. FILE `-` reads the text of
      `llvm-dwarfdump --debug-info` from standard input instead.

  kex-defcheck ctags-defs
      Convert the output of defcheck/ctags-defs.sh on standard input.

  kex-defcheck compare --truth FILE --candidate FILE --kinds A,B,...
                     [--partial-truth] [--config FILE] [--known FILE]
                     [--source DIR]
                     [--baseline FILE] [--label NAME] [--examples N]
                     [--diff-out FILE] [--summary-out FILE]
      Print recall, precision and the differences by class as Markdown.
      --partial-truth says the truth holds one configuration only (DWARF).
      --config gives its .config, to evaluate the candidate's conditions.
      --source gives the kernel tree, to tell the differences a macro
      causes (classes `pasted` and `macro-arg`) from the rest.
      Exits with 1 when a limit set for NAME in the baseline is broken.

Lists are tab separated: name, kind, path, line, condition.
";

struct Args(Vec<String>);

impl Args {
    fn flag(&mut self, name: &str) -> bool {
        let at = self.0.iter().position(|a| a == name);
        at.map(|i| self.0.remove(i)).is_some()
    }

    fn value(&mut self, name: &str) -> Result<Option<String>, String> {
        let Some(i) = self.0.iter().position(|a| a == name) else {
            return Ok(None);
        };
        if i + 1 >= self.0.len() {
            return Err(format!("{name} needs a value"));
        }
        self.0.remove(i);
        Ok(Some(self.0.remove(i)))
    }

    fn required(&mut self, name: &str) -> Result<String, String> {
        self.value(name)?
            .ok_or_else(|| format!("{name} is required"))
    }

    fn done(self, positional: usize) -> Result<Vec<String>, String> {
        if let Some(extra) = self.0.iter().find(|a| a.starts_with("--")) {
            return Err(format!("unknown option {extra}"));
        }
        if self.0.len() != positional {
            return Err(format!("want {positional} file argument(s)"));
        }
        Ok(self.0)
    }
}

fn open(path: &str) -> Result<BufReader<File>, String> {
    File::open(path)
        .map(BufReader::new)
        .map_err(|e| format!("{path}: {e}"))
}

fn text(e: io::Error) -> String {
    e.to_string()
}

fn dwarf_defs(mut args: Args) -> Result<ExitCode, String> {
    let roots = dwarf::Roots {
        source: dwarf::normalize(&args.required("--source-root")?),
        build: args.value("--build-root")?.map(|b| dwarf::normalize(&b)),
    };
    let dumper = args
        .value("--dwarfdump")?
        .unwrap_or("llvm-dwarfdump".into());
    let file = args.done(1)?.remove(0);
    let (found, stats) = if file == "-" {
        dwarf::parse(io::stdin().lock(), &roots).map_err(text)?
    } else {
        let mut child = Command::new(&dumper)
            .args(["--debug-info", &file])
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| format!("{dumper}: {e}"))?;
        let pipe = BufReader::with_capacity(1 << 20, child.stdout.take().unwrap());
        let parsed = dwarf::parse(pipe, &roots).map_err(text)?;
        if !child.wait().map_err(text)?.success() {
            return Err(format!("{dumper} failed on {file}"));
        }
        parsed
    };
    eprintln!(
        "{} definitions ({} before merging compile units) from {} named entries; \
         left out: {} declarations, {} local, {} generated, {} outside the trees, {} without a line",
        found.len(),
        stats.kept,
        stats.named,
        stats.declarations,
        stats.local,
        stats.generated,
        stats.external,
        stats.no_location
    );
    if found.is_empty() {
        return Err("no definitions: is there debug info, and is --source-root right?".into());
    }
    defs::write(BufWriter::new(io::stdout().lock()), &found).map_err(text)?;
    Ok(ExitCode::SUCCESS)
}

fn ctags_defs(args: Args) -> Result<ExitCode, String> {
    args.done(0)?;
    let (found, skipped) = ctags::convert(io::stdin().lock()).map_err(text)?;
    eprintln!("{} definitions, {skipped} lines left out", found.len());
    if found.is_empty() {
        return Err("no definitions on standard input".into());
    }
    defs::write(BufWriter::new(io::stdout().lock()), &found).map_err(text)?;
    Ok(ExitCode::SUCCESS)
}

fn read_defs(path: &str) -> Result<Vec<defs::Def>, String> {
    defs::read(open(path)?).map_err(|e| format!("{path}: {e}"))
}

fn run_compare(mut args: Args) -> Result<ExitCode, String> {
    let truth_path = args.required("--truth")?;
    let candidate_path = args.required("--candidate")?;
    let kinds: BTreeSet<String> = args
        .required("--kinds")?
        .split(',')
        .map(str::to_string)
        .collect();
    let partial_truth = args.flag("--partial-truth");
    let source = args.value("--source")?;
    // Every line of a tree that is not there would look made by a macro.
    if let Some(dir) = source
        .as_deref()
        .filter(|dir| !std::path::Path::new(dir).is_dir())
    {
        return Err(format!("--source {dir} is not a directory"));
    }
    let config = match args.value("--config")? {
        Some(path) => {
            let config = cond::Config::read(open(&path)?).map_err(text)?;
            if config.is_empty() {
                return Err(format!("{path}: no CONFIG_ options"));
            }
            Some(config)
        }
        None => None,
    };
    let rules = match args.value("--known")? {
        Some(path) => compare::read_rules(open(&path)?).map_err(text)?,
        None => Vec::new(),
    };
    let label = args.value("--label")?.unwrap_or("comparison".into());
    let baseline = match args.value("--baseline")? {
        Some(path) => compare::read_baseline(open(&path)?, &label).map_err(text)?,
        None => compare::Baseline::default(),
    };
    let examples = match args.value("--examples")? {
        Some(n) => n.parse().map_err(|_| "--examples wants a number")?,
        None => 20,
    };
    let diff_out = args.value("--diff-out")?;
    let summary_out = args.value("--summary-out")?;
    args.done(0)?;

    let truth = read_defs(&truth_path)?;
    let candidate = read_defs(&candidate_path)?;
    let options = compare::Options {
        kinds,
        partial_truth,
        config: config.as_ref(),
        rules: &rules,
        source: source.as_deref().map(std::path::Path::new),
    };
    let outcome = compare::compare(&truth, &candidate, &options);
    if outcome.total.truth == 0 {
        return Err(format!("{truth_path}: nothing of the kinds to compare"));
    }
    let mut out = io::stdout().lock();
    out.write_all(compare::report(&label, &outcome, examples).as_bytes())
        .map_err(text)?;
    if let Some(path) = diff_out {
        std::fs::write(&path, compare::diff_list(&outcome)).map_err(|e| format!("{path}: {e}"))?;
    }
    if let Some(path) = summary_out {
        std::fs::write(&path, compare::summary(&label, &outcome))
            .map_err(|e| format!("{path}: {e}"))?;
    }
    let failures = baseline.failures(&outcome);
    for failure in &failures {
        writeln!(out, "\n**Failed:** {failure}.").map_err(text)?;
    }
    Ok(if failures.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn main() -> ExitCode {
    let mut all: Vec<String> = std::env::args().skip(1).collect();
    let command = if all.is_empty() {
        String::new()
    } else {
        all.remove(0)
    };
    let args = Args(all);
    let result = match command.as_str() {
        "dwarf-defs" => dwarf_defs(args),
        "ctags-defs" => ctags_defs(args),
        "compare" => run_compare(args),
        "help" | "--help" | "-h" => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        _ => {
            eprint!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(code) => code,
        Err(message) => {
            eprintln!("kex-defcheck: {message}");
            ExitCode::from(2)
        }
    }
}
