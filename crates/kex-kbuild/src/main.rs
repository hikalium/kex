use kex_kbuild::check::{Known, built_sources, check};
use kex_kbuild::{Arch, Config, Tree, scan};
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

const USAGE: &str = "\
usage: kex-kbuild scan  <tree> [--arch LIST]
       kex-kbuild check <tree> --arch ARCH --config FILE --built FILE
                        [--known FILE] [--min-recall N] [--min-precision N]

<tree> is --tree DIR (a checked-out Linux tree) or --git-dir DIR --rev REV.
scan prints one rule per line: path, architecture (* for all), condition,
makefile:line. check compares the rules with a real build: --built lists
the source files it compiled, one path per line (see verify/build.sh), and
--config is its .config. It fails if a difference is not listed in the
known-differences file.
";

struct Args {
    values: Vec<(String, String)>,
}

impl Args {
    fn get(&self, name: &str) -> Option<&str> {
        self.values
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    fn need(&self, name: &str) -> Result<&str, String> {
        self.get(name).ok_or(format!("missing {name}"))
    }
}

fn run() -> Result<bool, String> {
    let mut argv = std::env::args().skip(1);
    let command = argv.next().ok_or(USAGE)?;
    let mut values = Vec::new();
    while let Some(name) = argv.next() {
        // A flag with a wrong letter would otherwise loosen a check unseen.
        const FLAGS: [&str; 9] = [
            "--tree",
            "--git-dir",
            "--rev",
            "--arch",
            "--config",
            "--built",
            "--known",
            "--min-recall",
            "--min-precision",
        ];
        if !FLAGS.contains(&name.as_str()) {
            return Err(format!("unknown option {name}\n{USAGE}"));
        }
        let value = argv.next().ok_or(format!("{name} needs a value"))?;
        values.push((name, value));
    }
    let args = Args { values };
    let tree = match (args.get("--tree"), args.get("--git-dir")) {
        (Some(dir), None) => Tree::from_dir(Path::new(dir)),
        (None, Some(dir)) => Tree::from_git(Path::new(dir), args.need("--rev")?),
        _ => return Err(USAGE.to_string()),
    }
    .map_err(|e| format!("cannot read the tree: {e}"))?;
    let arches = match args.get("--arch") {
        None => Arch::ALL.to_vec(),
        Some(list) => list
            .split(',')
            .map(|name| Arch::parse(name).ok_or(format!("unknown architecture {name}")))
            .collect::<Result<_, _>>()?,
    };
    let read = |name: &str| -> Result<String, String> {
        let path = args.need(name)?;
        std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))
    };
    let number = |name: &str| -> Result<f64, String> {
        args.get(name)
            .map_or(Ok(0.0), |v| v.parse().map_err(|_| format!("bad {name}")))
    };
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    match command.as_str() {
        "scan" => {
            let index = scan(&tree, &arches);
            index.write_tsv(&mut out).map_err(|e| e.to_string())?;
            out.flush().map_err(|e| e.to_string())?;
            for dir in index.incomplete() {
                eprintln!("incomplete: the Makefiles of {dir} need more work than allowed");
            }
            Ok(true)
        }
        "check" => {
            let [arch] = arches[..] else {
                return Err("check needs one --arch".to_string());
            };
            let config = Config::parse(&read("--config")?);
            let sources = read("--built")?;
            let known = match args.get("--known") {
                Some(_) => Known::parse(&read("--known")?),
                None => Vec::new(),
            };
            let index = scan(&tree, &[arch]);
            let built = built_sources(&tree, sources.lines());
            let report = check(&index, arch, &config, &built, &known);
            report.write(arch, &mut out).map_err(|e| e.to_string())?;
            out.flush().map_err(|e| e.to_string())?;
            let mut ok = true;
            if !report.missed.is_empty() || !report.extra.is_empty() {
                eprintln!("differences that are not in the known-differences file");
                ok = false;
            }
            if report.recall() < number("--min-recall")? {
                eprintln!("recall is below --min-recall");
                ok = false;
            }
            if report.precision() < number("--min-precision")? {
                eprintln!("precision is below --min-precision");
                ok = false;
            }
            Ok(ok)
        }
        _ => Err(USAGE.to_string()),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(message) => {
            eprintln!("{}", message.trim_end());
            ExitCode::from(2)
        }
    }
}
