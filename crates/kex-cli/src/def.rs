//! `kex def`: where a name is defined.

use crate::{Failure, Options, Outcome, SCHEMA, json, usage};
use kex_data::{BuildRule, Definition, Error, Site};
use kex_format::kbuild;
use kex_scan::cond::{self, Macro};
use std::io::Write;

/// What choosing an architecture says about preprocessor macros: the names
/// that are defined on it, and the names that are not defined on it because
/// they belong to another architecture or word size. Every other name is
/// left unknown.
struct Arch {
    name: &'static str,
    /// Directory under `arch/`.
    dir: &'static str,
    defined: &'static [&'static str],
}

const ARCHES: [Arch; 4] = [
    Arch {
        name: "x86_64",
        dir: "x86",
        defined: &["CONFIG_X86", "CONFIG_X86_64", "CONFIG_64BIT", "__x86_64__"],
    },
    Arch {
        name: "arm64",
        dir: "arm64",
        defined: &["CONFIG_ARM64", "CONFIG_64BIT", "__aarch64__"],
    },
    Arch {
        name: "riscv64",
        dir: "riscv",
        defined: &["CONFIG_RISCV", "CONFIG_64BIT", "__riscv"],
    },
    Arch {
        name: "ppc64",
        dir: "powerpc",
        defined: &[
            "CONFIG_PPC",
            "CONFIG_PPC64",
            "CONFIG_64BIT",
            "__powerpc__",
            "__powerpc64__",
        ],
    },
];

/// Names that are defined on some architecture or word size only. Under a
/// chosen architecture, the ones it does not define are undefined.
const EXCLUSIVE: [&str; 44] = [
    "CONFIG_32BIT",
    "CONFIG_64BIT",
    "CONFIG_ALPHA",
    "CONFIG_ARC",
    "CONFIG_ARM",
    "CONFIG_ARM64",
    "CONFIG_CSKY",
    "CONFIG_HEXAGON",
    "CONFIG_LOONGARCH",
    "CONFIG_M68K",
    "CONFIG_MICROBLAZE",
    "CONFIG_MIPS",
    "CONFIG_NIOS2",
    "CONFIG_OPENRISC",
    "CONFIG_PARISC",
    "CONFIG_PPC",
    "CONFIG_PPC32",
    "CONFIG_PPC64",
    "CONFIG_RISCV",
    "CONFIG_S390",
    "CONFIG_SUPERH",
    "CONFIG_SPARC",
    "CONFIG_SPARC32",
    "CONFIG_SPARC64",
    "CONFIG_UML",
    "CONFIG_X86",
    "CONFIG_X86_32",
    "CONFIG_X86_64",
    "CONFIG_XTENSA",
    "__aarch64__",
    "__alpha__",
    "__arm__",
    "__i386__",
    "__ia64__",
    "__loongarch__",
    "__m68k__",
    "__mips__",
    "__powerpc__",
    "__powerpc64__",
    "__riscv",
    "__s390__",
    "__s390x__",
    "__sparc__",
    "__x86_64__",
];

impl Arch {
    fn lookup(&self, name: &str) -> Macro {
        if self.defined.contains(&name) {
            Macro::Defined(Some(1))
        } else if EXCLUSIVE.contains(&name) {
            Macro::Undefined
        } else {
            Macro::Unknown
        }
    }

    /// The value of a `CONFIG_` symbol in every configuration of the
    /// architecture, if it has one.
    fn value(&self, symbol: &str) -> Option<&'static str> {
        match self.lookup(symbol) {
            Macro::Defined(_) => Some("y"),
            Macro::Undefined => Some("n"),
            Macro::Unknown => None,
        }
    }

    /// Whether a Kbuild rule can compile its file for the architecture.
    fn builds(&self, rule: &BuildRule) -> bool {
        (rule.arch == kbuild::EVERY_ARCH || rule.arch == self.name)
            && kbuild::eval(&rule.condition, &|symbol| self.value(symbol)) != Some(false)
    }

    /// Whether the candidate can be part of a build for the architecture:
    /// it is not in another architecture's directory, its condition is not
    /// known to be false, and if Kbuild has rules for its file, one of them
    /// can compile it.
    fn applies(&self, def: &Definition, rules: &[BuildRule]) -> bool {
        if !rules.is_empty() && !rules.iter().any(|rule| self.builds(rule)) {
            return false;
        }
        let elsewhere = ["arch/", "tools/arch/"].iter().any(|root| {
            def.path
                .strip_prefix(root)
                .is_some_and(|rest| rest.split_once('/').is_some_and(|(dir, _)| dir != self.dir))
        });
        !elsewhere && cond::eval(&def.condition, &|name| self.lookup(name)) != Some(false)
    }

    fn own(&self, def: &Definition) -> bool {
        def.path
            .strip_prefix("arch/")
            .and_then(|rest| rest.strip_prefix(self.dir))
            .is_some_and(|rest| rest.starts_with('/'))
    }
}

pub fn arch_names() -> String {
    ARCHES.map(|a| a.name).join(", ")
}

pub fn def(out: &mut dyn Write, o: &Options, site: &Site, rev: &str, name: &str) -> Outcome {
    let arch = match &o.arch {
        None => None,
        Some(wanted) => match ARCHES.iter().find(|a| a.name == wanted) {
            Some(arch) => Some(arch),
            None => return usage(format!("--arch takes one of {}", arch_names())),
        },
    };
    let r = site.release(rev)?;
    let found = r.definitions(name)?;
    if found.is_empty() {
        return Err(Failure::Query(Error::NotFound(format!(
            "definition of {name} in {}",
            r.name
        ))));
    }
    // With an architecture: its own directory first, then the other
    // candidates that apply, then the ones that do not. Each group keeps
    // the order of the index (path, then line).
    let index = r.build_rules()?;
    let mut rows: Vec<(u8, &Definition, Vec<BuildRule>)> = Vec::new();
    for def in &found {
        let mut rules = match &index {
            Some(index) => index.of(&def.path)?,
            None => Vec::new(),
        };
        let group = match arch {
            None => 0,
            Some(arch) if !arch.applies(def, &rules) => 2,
            Some(arch) if arch.own(def) => 0,
            Some(_) => 1,
        };
        // With an architecture, only its rules are shown.
        if let Some(arch) = arch {
            rules.retain(|rule| rule.arch == kbuild::EVERY_ARCH || rule.arch == arch.name);
        }
        rows.push((group, def, rules));
    }
    rows.sort_by_key(|(group, ..)| *group);
    for (group, def, rules) in rows {
        let applies = group < 2;
        if o.json {
            let built: Vec<String> = rules
                .iter()
                .map(|rule| {
                    format!(
                        "{{\"arch\":{},\"condition\":{},\"makefile\":{},\"line\":{}}}",
                        json(rule.arch),
                        json(&rule.condition),
                        json(&rule.makefile),
                        rule.line
                    )
                })
                .collect();
            let built = built.join(",");
            let arch = match arch {
                Some(arch) => format!(",\"arch\":{},\"applies\":{applies}", json(arch.name)),
                None => String::new(),
            };
            writeln!(
                out,
                "{{\"v\":{SCHEMA},\"commit\":{},\"name\":{},\"kind\":{},\"path\":{},\"line\":{},\"condition\":{},\"built_when\":[{built}]{arch}}}",
                json(r.commit()),
                json(&def.name),
                json(def.kind),
                json(&def.path),
                def.line,
                json(&def.condition)
            )?;
        } else {
            let mark = match arch {
                Some(_) if applies => "\tapplies",
                Some(_) => "\tother",
                None => "",
            };
            let built: Vec<String> = rules
                .iter()
                .map(|rule| {
                    if arch.is_some() || rule.arch == kbuild::EVERY_ARCH {
                        rule.condition.clone()
                    } else {
                        format!("{}: {}", rule.arch, rule.condition)
                    }
                })
                .collect();
            writeln!(
                out,
                "{}:{}:L{}\t{}\t{}\t{}\t{}{mark}",
                r.name,
                def.path,
                def.line,
                def.kind,
                def.name,
                def.condition,
                built.join("; ")
            )?;
        }
    }
    Ok(())
}
