//! Derives, from the Makefiles and Kbuild files of a Linux tree, the
//! `CONFIG_` condition under which each source file is compiled.
//!
//! This is the second of the three layers kex records for a definition: the
//! `arch/<arch>/` path, the Kbuild condition of the file, and the `#if`
//! around the definition. It is the evidence for the `built-when`
//! cross-reference.
//!
//! ```
//! use kex_kbuild::{Arch, Tree, scan};
//! let tree = Tree::new(
//!     ["Kbuild", "kernel/Makefile", "kernel/fork.c", "kernel/kexec.c", "arch/x86/Makefile"]
//!         .map(String::from),
//!     |path| match path {
//!         "Kbuild" => Some("obj-y += kernel/\n".into()),
//!         "kernel/Makefile" => Some("obj-y += fork.o\nobj-$(CONFIG_KEXEC) += kexec.o\n".into()),
//!         _ => Some(String::new()),
//!     },
//! );
//! let index = scan(&tree, &[Arch::X86_64]);
//! let rule = &index.rules("kernel/kexec.c")[0];
//! assert_eq!(rule.cond.to_string(), "CONFIG_KEXEC");
//! assert_eq!((rule.makefile.as_str(), rule.line), ("kernel/Makefile", 2));
//! ```

pub mod check;
pub mod cond;
mod kconfig;
mod make;
pub mod tree;

pub use cond::{Cond, Config};
pub use tree::Tree;

use kconfig::Kind;
use make::{Eval, Pattern, Word, guard, nonempty, pattern_stem, placeholder};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::rc::Rc;
use tree::normalize;

/// An architecture kex shows conditions for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Arch {
    X86_64,
    Arm64,
    Riscv64,
    Ppc64,
}

impl Arch {
    pub const ALL: [Arch; 4] = [Arch::X86_64, Arch::Arm64, Arch::Riscv64, Arch::Ppc64];

    pub fn name(self) -> &'static str {
        match self {
            Arch::X86_64 => "x86_64",
            Arch::Arm64 => "arm64",
            Arch::Riscv64 => "riscv64",
            Arch::Ppc64 => "ppc64",
        }
    }

    /// The directory under `arch/`, which is also `$(SRCARCH)`.
    pub fn src_dir(self) -> &'static str {
        match self {
            Arch::X86_64 => "x86",
            Arch::Arm64 => "arm64",
            Arch::Riscv64 => "riscv",
            Arch::Ppc64 => "powerpc",
        }
    }

    pub fn parse(name: &str) -> Option<Arch> {
        Arch::ALL.into_iter().find(|arch| arch.name() == name)
    }
}

impl fmt::Display for Arch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// One way a file gets compiled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    /// `None` if the rule is the same for every scanned architecture (when
    /// more than one was scanned).
    pub arch: Option<Arch>,
    /// The condition on the file itself and on every directory above it.
    pub cond: Cond,
    /// The Makefile line that names the object.
    pub makefile: String,
    pub line: u32,
}

/// The rules of every source file Kbuild can compile.
#[derive(Default, Debug)]
pub struct Index {
    rules: BTreeMap<String, Vec<Rule>>,
    arches: Vec<Arch>,
    incomplete: Vec<String>,
}

impl Index {
    /// The rules for a path; a file is compiled if any of them holds. Empty
    /// for headers, host tools and anything else Kbuild does not compile
    /// into the kernel or a module.
    pub fn rules(&self, path: &str) -> &[Rule] {
        self.rules.get(path).map_or(&[], Vec::as_slice)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &[Rule])> {
        self.rules.iter().map(|(p, r)| (p.as_str(), r.as_slice()))
    }

    pub fn arches(&self) -> &[Arch] {
        &self.arches
    }

    /// Directories whose Makefiles needed more work than the evaluator
    /// allows. Their files and subdirectories may lack rules. Empty for
    /// every kernel release checked so far.
    pub fn incomplete(&self) -> &[String] {
        &self.incomplete
    }

    /// Whether a configuration compiles the file. `None` means a rule
    /// depends on something other than `CONFIG_` symbols.
    pub fn built(&self, path: &str, arch: Arch, config: &Config) -> Option<bool> {
        let mut unknown = false;
        for rule in self.rules(path) {
            if rule.arch.is_some_and(|a| a != arch) {
                continue;
            }
            match rule.cond.eval(config) {
                Some(true) => return Some(true),
                None => unknown = true,
                Some(false) => {}
            }
        }
        (!unknown).then_some(false)
    }

    /// One line per rule: path, architecture (`*` for all), condition, and
    /// `makefile:line`, separated by tabs.
    pub fn write_tsv(&self, out: &mut impl std::io::Write) -> std::io::Result<()> {
        for (path, rules) in self.iter() {
            for rule in rules {
                let arch = rule.arch.map_or("*", Arch::name);
                writeln!(
                    out,
                    "{path}\t{arch}\t{}\t{}:{}",
                    rule.cond, rule.makefile, rule.line
                )?;
            }
        }
        Ok(())
    }
}

/// Reads the Kbuild files reachable for each architecture.
pub fn scan(tree: &Tree, arches: &[Arch]) -> Index {
    type Key = (Cond, String, u32);
    let mut per_path: BTreeMap<String, BTreeMap<Arch, Vec<Key>>> = BTreeMap::new();
    let types = kconfig::symbol_types(tree);
    let mut incomplete = Vec::new();
    for &arch in arches {
        for found in scan_arch(tree, &types, arch, &mut incomplete) {
            per_path
                .entry(found.path)
                .or_default()
                .entry(arch)
                .or_default()
                .push((found.cond, found.makefile.to_string(), found.line));
        }
    }
    let mut rules = BTreeMap::new();
    for (path, mut by_arch) in per_path {
        for keys in by_arch.values_mut() {
            keys.sort_by(|a, b| (&a.1, a.2, &a.0).cmp(&(&b.1, b.2, &b.0)));
        }
        let first = by_arch.values().next().unwrap();
        let shared = arches.len() > 1
            && by_arch.len() == arches.len()
            && by_arch.values().all(|keys| keys == first);
        let mut out = Vec::new();
        for (arch, keys) in &by_arch {
            for (cond, makefile, line) in keys {
                out.push(Rule {
                    arch: (!shared).then_some(*arch),
                    cond: cond.clone(),
                    makefile: makefile.clone(),
                    line: *line,
                });
            }
            if shared {
                break;
            }
        }
        rules.insert(path, out);
    }
    incomplete.sort();
    incomplete.dedup();
    Index {
        rules,
        arches: arches.to_vec(),
        incomplete,
    }
}

struct Found {
    path: String,
    cond: Cond,
    makefile: Rc<str>,
    line: u32,
}

/// What one directory's Kbuild file says, before the condition of the
/// directory itself is applied.
#[derive(Default)]
struct Local {
    files: Vec<Found>,
    subdirs: Vec<(String, Cond)>,
    gave_up: bool,
}

fn scan_arch(
    tree: &Tree,
    types: &HashMap<String, Kind>,
    arch: Arch,
    incomplete: &mut Vec<String>,
) -> Vec<Found> {
    let literal = |text: &str| {
        vec![Word {
            text: text.to_string(),
            cond: Cond::True,
            file: Rc::from(""),
            line: 0,
        }]
    };
    let mut globals: HashMap<String, Vec<Word>> = HashMap::new();
    globals.insert("ARCH".into(), literal(arch.src_dir()));
    globals.insert("SRCARCH".into(), literal(arch.src_dir()));
    if arch == Arch::X86_64 {
        globals.insert("ARCH".into(), literal("x86_64"));
    }

    // The architecture Makefile adds directories and exports variables such
    // as BITS to every Kbuild file.
    let arch_makefile = format!("arch/{}/Makefile", arch.src_dir());
    let mut roots: Vec<(String, Cond)> = vec![(String::new(), Cond::True)];
    let mut inherited = HashMap::new();
    {
        let mut eval = Eval::new(tree, types, &globals, ".");
        // Trees before v6.1 list the top-level directories in the Makefile.
        if let Some(text) = tree.read("Makefile") {
            for (i, line) in text.lines().enumerate() {
                let Some((name, value)) = line.split_once('=') else {
                    continue;
                };
                let name = name.trim_end_matches([':', '+', ' ', '\t']);
                if ["init-y", "core-y", "drivers-y", "net-y", "libs-y", "virt-y"].contains(&name) {
                    for word in eval.expand_text(value, "Makefile", i as u32 + 1) {
                        roots.push((normalize(&word.text), word.cond));
                    }
                }
            }
        }
        eval.run_file(&arch_makefile);
        let mut lists = HashMap::new();
        for name in ["core-y", "libs-y", "drivers-y", "drivers-m", "head-y"] {
            lists.insert(name, eval.words(name));
        }
        let dirs = |names: &[&str]| -> Vec<Word> {
            names
                .iter()
                .flat_map(|name| lists[name].iter())
                .filter(|word| word.text.ends_with('/'))
                .cloned()
                .collect()
        };
        inherited.insert("ARCH_CORE".to_string(), dirs(&["core-y"]));
        inherited.insert("ARCH_LIB".to_string(), dirs(&["libs-y"]));
        inherited.insert(
            "ARCH_DRIVERS".to_string(),
            dirs(&["drivers-y", "drivers-m"]),
        );
        for words in lists.values() {
            for word in words.iter().filter(|w| w.text.ends_with('/')) {
                roots.push((normalize(&word.text), word.cond.clone()));
            }
        }
        for name in eval.exports.clone() {
            let words = eval.words(&name);
            inherited.insert(name, words);
        }
        // Boot images, vDSOs and the like are built by explicit rules.
        for word in eval.build_dirs() {
            roots.push((normalize(&word.text), word.cond));
        }
        if eval.gave_up() {
            incomplete.push(format!("arch/{}", arch.src_dir()));
        }
    }
    globals.extend(inherited);

    let mut locals: HashMap<String, Rc<Local>> = HashMap::new();
    let mut reach: BTreeMap<String, Cond> = BTreeMap::new();
    let mut pending = roots;
    while let Some((dir, cond)) = pending.pop() {
        if !tree.is_dir(&dir) {
            continue;
        }
        let old = reach.get(&dir).cloned().unwrap_or(Cond::False);
        let new = old.clone().or(cond.clone());
        if new == old {
            continue;
        }
        reach.insert(dir.clone(), new);
        let local = locals
            .entry(dir.clone())
            .or_insert_with(|| Rc::new(eval_dir(tree, types, &globals, &dir)))
            .clone();
        if local.gave_up {
            incomplete.push(dir.clone());
        }
        for (sub, c) in &local.subdirs {
            let c = cond.clone().and(c.clone());
            if c != Cond::False {
                pending.push((sub.clone(), c));
            }
        }
    }

    // A file named on one Makefile line gets one rule.
    let mut merged: BTreeMap<(String, Rc<str>, u32), Cond> = BTreeMap::new();
    for (dir, cond) in &reach {
        for found in &locals[dir].files {
            let c = cond.clone().and(found.cond.clone());
            if c == Cond::False {
                continue;
            }
            let key = (found.path.clone(), found.makefile.clone(), found.line);
            let slot = merged.entry(key).or_insert(Cond::False);
            *slot = slot.clone().or(c);
        }
    }
    merged
        .into_iter()
        .map(|((path, makefile, line), cond)| Found {
            path,
            cond,
            makefile,
            line,
        })
        .collect()
}

fn join(dir: &str, name: &str) -> String {
    normalize(&format!("{dir}/{name}"))
}

fn eval_dir(
    tree: &Tree,
    types: &HashMap<String, Kind>,
    globals: &HashMap<String, Vec<Word>>,
    dir: &str,
) -> Local {
    let mut local = Local::default();
    let Some(makefile) = ["Kbuild", "Makefile"]
        .iter()
        .map(|name| join(dir, name))
        .find(|path| tree.has(path))
    else {
        return local;
    };
    let mut eval = Eval::new(tree, types, globals, if dir.is_empty() { "." } else { dir });
    eval.run_file(&makefile);
    // (variable, whether its objects are modules)
    let lists = [
        ("obj-y", false),
        ("obj-m", true),
        ("lib-y", false),
        ("lib-m", false),
        ("extra-y", false),
        ("always-y", false),
        // Objects that explicit rules link, as in arch/x86/boot.
        ("targets", false),
        ("subdir-y", false),
        ("subdir-m", false),
    ];
    // An object can be in several lists (`obj-y` and `obj-m` for a tristate
    // symbol), so join the conditions before looking at its parts.
    struct Object {
        word: Word,
        modular: Cond,
    }
    let mut objects: Vec<Object> = Vec::new();
    let mut subdirs: Vec<(String, Cond)> = Vec::new();
    let mut add_subdir = |sub: String, cond: Cond| {
        if sub == dir {
            return;
        }
        match subdirs.iter_mut().find(|(s, _)| *s == sub) {
            Some((_, c)) => *c = c.clone().or(cond),
            None => subdirs.push((sub, cond)),
        }
    };
    for (list, modular) in lists {
        for word in eval.words(list) {
            if word.text.contains(make::UNKNOWN) {
                continue;
            }
            if word.text.ends_with('/') || list.starts_with("subdir") {
                if !word.text.contains(make::PH_OPEN) {
                    add_subdir(join(dir, &word.text), word.cond);
                }
                continue;
            }
            if !word.text.ends_with(".o") {
                continue;
            }
            let in_module = if modular {
                word.cond.clone()
            } else {
                Cond::False
            };
            match objects.iter_mut().find(|o| o.word.text == word.text) {
                Some(object) => {
                    object.word.cond = object.word.cond.clone().or(word.cond);
                    object.modular = object.modular.clone().or(in_module);
                }
                None => objects.push(Object {
                    word,
                    modular: in_module,
                }),
            }
        }
    }
    for word in eval.build_dirs() {
        add_subdir(normalize(&word.text), word.cond);
    }
    for Object { word, modular } in objects {
        let stem = word.text.strip_suffix(".o").unwrap();
        // `foo.o` is linked from `foo-objs` and `foo-y` if they exist;
        // modules also take `foo-m`.
        let mut parts = Vec::new();
        for (suffix, cond) in [("-objs", &word.cond), ("-y", &word.cond), ("-m", &modular)] {
            parts.extend(guard(eval.words(&format!("{stem}{suffix}")), cond));
        }
        parts.retain(|part| part.text.ends_with(".o") && !part.text.contains(make::UNKNOWN));
        let composite = nonempty(&parts);
        for part in &parts {
            add_object(tree, dir, part, &eval.patterns, &mut local);
        }
        for single in guard(vec![word], &composite.negated()) {
            add_object(tree, dir, &single, &eval.patterns, &mut local);
        }
    }
    local.subdirs = subdirs;
    local.gave_up = eval.gave_up();
    local
}

/// Records the source file an object is compiled from, if the tree has one.
fn add_object(tree: &Tree, dir: &str, object: &Word, patterns: &[Pattern], local: &mut Local) {
    // `$(obj)/foo.o` already carries the directory.
    let name = match object
        .text
        .strip_prefix(dir)
        .and_then(|rest| rest.strip_prefix('/'))
    {
        Some(rest) if !dir.is_empty() => rest,
        _ => &object.text,
    };
    let stem = join(dir, name.strip_suffix(".o").unwrap_or(name));
    let mut push = |path: String, cond: Cond| {
        local.files.push(Found {
            path,
            cond,
            makefile: object.file.clone(),
            line: object.line,
        });
    };
    // `head_$(CONFIG_WORD_SIZE).o`: every file that fits gives one value.
    if let Some((before, sym, after)) = placeholder(&stem) {
        for ext in SOURCES {
            for path in tree.glob(&format!("{before}*{after}{ext}")) {
                // A wildcard written in the name itself leaves no value.
                let value = path.strip_prefix(before).and_then(|rest| {
                    rest.strip_suffix(ext)
                        .and_then(|rest| rest.strip_suffix(after))
                });
                if let Some(value) = value {
                    let bound = Cond::Str(sym.to_string(), value.to_string());
                    push(path.clone(), object.cond.clone().and(bound));
                }
            }
        }
        return;
    }
    if stem.contains(make::PH_OPEN) {
        return;
    }
    if let Some(path) = source_of(tree, &stem) {
        push(path, object.cond.clone());
        return;
    }
    // No source of the same name: a pattern rule may name another one.
    for pattern in patterns {
        if let Some(part) = pattern_stem(&pattern.target, name) {
            let path = join(dir, &pattern.source.replacen('%', part, 1));
            if tree.has(&path) {
                push(path, object.cond.clone().and(pattern.cond.clone()));
            }
        }
    }
}

/// The suffixes Kbuild compiles objects from, in the order it tries them.
const SOURCES: [&str; 3] = [".c", ".S", ".rs"];

/// The source file of `stem.o`.
fn source_of(tree: &Tree, stem: &str) -> Option<String> {
    SOURCES
        .iter()
        .map(|ext| format!("{stem}{ext}"))
        .find(|path| tree.has(path))
}
