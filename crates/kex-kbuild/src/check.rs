//! Compares the index with the files a real build compiled.

use crate::tree::normalize;
use crate::{Arch, Config, Index, Tree};
use std::collections::BTreeSet;
use std::io::{self, Write};

/// How the index and one build differ.
#[derive(Debug, Default)]
pub struct Report {
    /// Source files the build compiled.
    pub built: usize,
    /// Source files whose condition holds for the configuration.
    pub predicted: usize,
    /// Files in both sets.
    pub agreed: usize,
    /// Compiled, but the index has no rule that holds.
    pub missed: Vec<String>,
    /// A rule holds, but the build did not compile the file.
    pub extra: Vec<String>,
    /// The condition depends on something other than `CONFIG_` symbols.
    pub unknown: Vec<String>,
    /// Differences listed in the known-differences file.
    pub known: usize,
}

impl Report {
    /// The share of compiled files the index predicts.
    pub fn recall(&self) -> f64 {
        self.agreed as f64 / self.built.max(1) as f64
    }

    /// The share of predicted files the build compiled.
    pub fn precision(&self) -> f64 {
        self.agreed as f64 / self.predicted.max(1) as f64
    }

    pub fn write(&self, arch: Arch, out: &mut impl Write) -> io::Result<()> {
        writeln!(
            out,
            "{arch}\tbuilt={}\tpredicted={}\tagreed={}\trecall={:.4}\tprecision={:.4}\tmissed={}\textra={}\tunknown={}\tknown={}",
            self.built,
            self.predicted,
            self.agreed,
            self.recall(),
            self.precision(),
            self.missed.len(),
            self.extra.len(),
            self.unknown.len(),
            self.known,
        )?;
        for (label, paths) in [
            ("missed", &self.missed),
            ("extra", &self.extra),
            ("unknown", &self.unknown),
        ] {
            for path in paths {
                writeln!(out, "{label}\t{arch}\t{path}")?;
            }
        }
        Ok(())
    }
}

/// A difference that was looked at and explained: `kind`, `arch` (or `*`),
/// a path that may end in `*`, and the reason, separated by tabs.
#[derive(Debug)]
pub struct Known {
    kind: String,
    arch: String,
    pattern: String,
}

impl Known {
    pub fn parse(text: &str) -> Vec<Known> {
        text.lines()
            .filter(|line| !line.starts_with('#'))
            .filter_map(|line| {
                let mut fields = line.split('\t');
                Some(Known {
                    kind: fields.next()?.to_string(),
                    arch: fields.next()?.to_string(),
                    pattern: fields.next()?.to_string(),
                })
            })
            .collect()
    }

    fn covers(&self, kind: &str, arch: Arch, path: &str) -> bool {
        self.kind == kind
            && (self.arch == "*" || self.arch == arch.name())
            && match self.pattern.strip_suffix('*') {
                Some(prefix) => path.starts_with(prefix),
                None => path == self.pattern,
            }
    }
}

/// The kernel sources among the files a build compiled. `sources` are the
/// paths Kbuild records as `source_<object> := <path>` in the `.cmd` file
/// next to each object, relative to the tree. Host programs (under
/// `scripts/` and `tools/`) and generated sources are left out.
pub fn built_sources<'a>(tree: &Tree, sources: impl Iterator<Item = &'a str>) -> BTreeSet<String> {
    sources
        // Kbuild records paths such as arch/powerpc/kvm/../../../virt/kvm/x.c.
        .map(|path| normalize(path.trim()))
        .filter(|path| !path.starts_with("scripts/") && !path.starts_with("tools/"))
        .filter(|path| tree.has(path))
        .collect()
}

pub fn check(
    index: &Index,
    arch: Arch,
    config: &Config,
    built: &BTreeSet<String>,
    known: &[Known],
) -> Report {
    let mut report = Report {
        built: built.len(),
        ..Report::default()
    };
    let is_known = |kind: &str, path: &str| known.iter().any(|k| k.covers(kind, arch, path));
    let mut predicted = BTreeSet::new();
    for (path, _) in index.iter() {
        match index.built(path, arch, config) {
            Some(true) => {
                predicted.insert(path);
            }
            None => report.unknown.push(path.to_string()),
            Some(false) => {}
        }
    }
    report.predicted = predicted.len();
    for path in built {
        if predicted.contains(path.as_str()) {
            report.agreed += 1;
        } else if is_known("missed", path) {
            report.known += 1;
        } else if !report.unknown.contains(path) {
            report.missed.push(path.clone());
        }
    }
    for path in predicted {
        if !built.contains(path) {
            if is_known("extra", path) {
                report.known += 1;
            } else {
                report.extra.push(path.to_string());
            }
        }
    }
    report
}
