//! Reads the text that `llvm-dwarfdump --debug-info` prints and keeps the
//! definitions a scanner of the source could also see: functions, global
//! variables, named types and assembly labels, each with the file and line
//! the compiler recorded.

use crate::defs::Def;
use std::collections::BTreeSet;
use std::io::{self, BufRead};

/// Where the kernel was built, to turn the paths in DWARF into paths in the
/// source tree.
pub struct Roots {
    pub source: String,
    pub build: Option<String>,
}

#[derive(Default, Debug, PartialEq, Eq)]
pub struct Stats {
    /// Entries of a kind we keep that carry a name.
    pub named: u64,
    pub declarations: u64,
    /// Inside a function body.
    pub local: u64,
    pub no_location: u64,
    /// In a file the build wrote, such as include/generated.
    pub generated: u64,
    /// Outside both trees, such as the compiler's own headers.
    pub external: u64,
    /// Definitions before duplicates across compile units are merged.
    pub kept: u64,
}

#[derive(Default)]
struct Die {
    kind: Option<&'static str>,
    local: bool,
    name: Option<String>,
    file: Option<String>,
    line: u32,
    declaration: bool,
}

fn kind_of(tag: &[u8]) -> Option<&'static str> {
    Some(match tag {
        b"DW_TAG_subprogram" => "function",
        b"DW_TAG_variable" => "variable",
        b"DW_TAG_structure_type" => "struct",
        b"DW_TAG_union_type" => "union",
        b"DW_TAG_enumeration_type" => "enum",
        b"DW_TAG_typedef" => "typedef",
        b"DW_TAG_label" => "label",
        _ => return None,
    })
}

fn opens_function_scope(tag: &[u8]) -> bool {
    matches!(
        tag,
        b"DW_TAG_subprogram" | b"DW_TAG_lexical_block" | b"DW_TAG_inlined_subroutine"
    )
}

/// Resolves `.` and `..` without touching the file system.
pub fn normalize(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if matches!(parts.last(), Some(&p) if p != "..") {
                    parts.pop();
                } else if !path.starts_with('/') {
                    parts.push("..");
                }
            }
            p => parts.push(p),
        }
    }
    let joined = parts.join("/");
    if path.starts_with('/') {
        format!("/{joined}")
    } else {
        joined
    }
}

fn under<'a>(path: &'a str, root: &str) -> Option<&'a str> {
    let rest = path.strip_prefix(root)?;
    if root.ends_with('/') {
        Some(rest)
    } else {
        rest.strip_prefix('/')
    }
}

enum Place {
    Source(String),
    Generated,
    External,
}

fn place(file: &str, roots: &Roots) -> Place {
    let path = normalize(file);
    // The build directory may sit inside the source tree, so test it first.
    if let Some(build) = &roots.build
        && under(&path, build).is_some()
    {
        return Place::Generated;
    }
    match under(&path, &roots.source) {
        Some(rel) if !rel.is_empty() => Place::Source(rel.to_string()),
        _ => Place::External,
    }
}

/// The text between `("` and `")`, or between `(` and `)`.
fn value(attr: &[u8]) -> Option<&str> {
    let open = attr.iter().position(|&b| b == b'(')?;
    let close = attr.iter().rposition(|&b| b == b')')?;
    let inner = attr.get(open + 1..close)?;
    let inner = match inner {
        [b'"', middle @ .., b'"'] => middle,
        other => other,
    };
    std::str::from_utf8(inner).ok()
}

struct Parser<'a> {
    roots: &'a Roots,
    stats: Stats,
    out: BTreeSet<Def>,
    /// For each open depth, whether that entry makes its children local.
    scopes: Vec<bool>,
    die: Die,
}

impl Parser<'_> {
    fn finish(&mut self) {
        let die = std::mem::take(&mut self.die);
        let (Some(kind), Some(name)) = (die.kind, die.name.filter(|n| !n.is_empty())) else {
            return;
        };
        self.stats.named += 1;
        if die.declaration {
            self.stats.declarations += 1;
        } else if die.local {
            self.stats.local += 1;
        } else if let (Some(file), true) = (die.file, die.line > 0) {
            match place(&file, self.roots) {
                Place::Source(path) => {
                    self.stats.kept += 1;
                    self.out.insert(Def::new(&name, kind, &path, die.line));
                }
                Place::Generated => self.stats.generated += 1,
                Place::External => self.stats.external += 1,
            }
        } else {
            self.stats.no_location += 1;
        }
    }

    fn line(&mut self, line: &[u8]) {
        if line.starts_with(b"0x") {
            let Some(colon) = line.iter().position(|&b| b == b':') else {
                return;
            };
            let rest = line.get(colon + 2..).unwrap_or(b"");
            let indent = rest.iter().take_while(|&&b| b == b' ').count();
            let tag = &rest[indent..];
            if !tag.starts_with(b"DW_TAG_") && tag != b"NULL" {
                return; // A unit header.
            }
            self.finish();
            let depth = indent / 2;
            self.scopes.truncate(depth);
            if tag != b"NULL" {
                self.die.kind = kind_of(tag);
                self.die.local = self.scopes.contains(&true);
                self.scopes.push(opens_function_scope(tag));
            }
            return;
        }
        if self.die.kind.is_none() {
            return;
        }
        let start = line.iter().take_while(|&&b| b == b' ').count();
        let attr = &line[start..];
        let Some(tab) = attr.iter().position(|&b| b == b'\t') else {
            return;
        };
        let (key, rest) = attr.split_at(tab);
        match key {
            b"DW_AT_name" => self.die.name = value(rest).map(str::to_string),
            b"DW_AT_decl_file" => self.die.file = value(rest).map(str::to_string),
            b"DW_AT_decl_line" => {
                self.die.line = value(rest).and_then(|v| v.parse().ok()).unwrap_or(0)
            }
            b"DW_AT_declaration" => self.die.declaration = value(rest) != Some("false"),
            _ => {}
        }
    }
}

/// Parses the whole dump. Definitions repeated in many compile units come
/// out once, ordered by path and line.
pub fn parse(mut input: impl BufRead, roots: &Roots) -> io::Result<(BTreeSet<Def>, Stats)> {
    let mut parser = Parser {
        roots,
        stats: Stats::default(),
        out: BTreeSet::new(),
        scopes: Vec::new(),
        die: Die::default(),
    };
    let mut line = Vec::new();
    loop {
        line.clear();
        if input.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        while matches!(line.last(), Some(b'\n' | b'\r')) {
            line.pop();
        }
        parser.line(&line);
    }
    parser.finish();
    Ok((parser.out, parser.stats))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DUMP: &str = r#"vmlinux:	file format elf64-x86-64

.debug_info contents:
0x00000000: Compile Unit: length = 0x000026e1, format = DWARF32, version = 0x0005, unit_type = DW_UT_compile, abbr_offset = 0x0000, addr_size = 0x08 (next unit at 0x000026e5)

0x0000000c: DW_TAG_compile_unit
              DW_AT_producer	("clang version 18.1.3")
              DW_AT_name	("/src/linux/init/version.c")
              DW_AT_ranges	(0x0000000c
                 [0x0000000000000000, 0x00000000000000c6))
              DW_AT_comp_dir	("/src/out")

0x00000027:   DW_TAG_variable
                DW_AT_name	("linux_banner")
                DW_AT_type	(0x00000033 "const char[]")
                DW_AT_decl_file	("/src/linux/init/version.c")
                DW_AT_decl_line	(50)

0x00000030:   DW_TAG_variable
                DW_AT_name	("jiffies")
                DW_AT_decl_file	("/src/linux/include/linux/jiffies.h")
                DW_AT_decl_line	(86)
                DW_AT_declaration	(true)

0x00000033:   DW_TAG_structure_type
                DW_AT_name	("obs_kernel_param")
                DW_AT_byte_size	(0x18)
                DW_AT_decl_file	("/src/out/../linux/include/linux/init.h")
                DW_AT_decl_line	(323)

0x00000039:     DW_TAG_member
                  DW_AT_name	("str")
                  DW_AT_decl_file	("/src/linux/include/linux/init.h")
                  DW_AT_decl_line	(324)

0x00000057:     NULL

0x00000058:   DW_TAG_structure_type
                DW_AT_name	("list_head")
                DW_AT_declaration	(true)

0x00000060:   DW_TAG_subprogram
                DW_AT_name	("early_hostname")
                DW_AT_decl_file	("/src/linux/init/version.c")
                DW_AT_decl_line	(20)

0x00000070:     DW_TAG_formal_parameter
                  DW_AT_name	("arg")
                  DW_AT_decl_file	("/src/linux/init/version.c")
                  DW_AT_decl_line	(20)

0x00000078:     DW_TAG_lexical_block

0x00000080:       DW_TAG_variable
                    DW_AT_name	("__warned")
                    DW_AT_decl_file	("/src/linux/init/version.c")
                    DW_AT_decl_line	(22)

0x00000088:       NULL

0x00000089:     DW_TAG_structure_type
                  DW_AT_name	("in_function")
                  DW_AT_decl_file	("/src/linux/init/version.c")
                  DW_AT_decl_line	(23)

0x00000090:     NULL

0x00000091:   DW_TAG_typedef
                DW_AT_type	(0x00000033 "obs_kernel_param")
                DW_AT_name	("u32")
                DW_AT_decl_file	("/src/out/include/generated/x.h")
                DW_AT_decl_line	(3)

0x00000095:   DW_TAG_enumeration_type
                DW_AT_name	("pid_type")
                DW_AT_decl_file	("/src/linux/include/linux/pid_types.h")
                DW_AT_decl_line	(5)

0x00000097:     DW_TAG_enumerator
                  DW_AT_name	("PIDTYPE_PID")
                  DW_AT_const_value	(0)

0x00000098:     NULL

0x00000099:   DW_TAG_typedef
                DW_AT_name	("size_t")
                DW_AT_decl_file	("/usr/lib/llvm-18/lib/clang/18/include/stddef.h")
                DW_AT_decl_line	(18)

0x000000a0:   DW_TAG_subprogram
                DW_AT_abstract_origin	(0x00000060 "early_hostname")

0x000000a1:   DW_TAG_variable
                DW_AT_name	("after_function")
                DW_AT_decl_file	("/src/linux/init/version.c")
                DW_AT_decl_line	(60)

0x000000a8:   NULL
0x000000b0: Compile Unit: length = 0x10, format = DWARF32, version = 0x0005, unit_type = DW_UT_compile, abbr_offset = 0x0000, addr_size = 0x08 (next unit at 0x000026e5)

0x000000bc: DW_TAG_compile_unit
              DW_AT_language	(DW_LANG_Mips_Assembler)

0x000000c0:   DW_TAG_label
                DW_AT_name	("entry_SYSCALL_64")
                DW_AT_decl_file	("/src/linux/arch/x86/entry/entry_64.S")
                DW_AT_decl_line	(996)

0x000000c8:   DW_TAG_variable
                DW_AT_name	("linux_banner")
                DW_AT_decl_file	("/src/linux/init/version.c")
                DW_AT_decl_line	(50)

0x000000d0:   NULL
"#;

    fn roots() -> Roots {
        Roots {
            source: "/src/linux".into(),
            build: Some("/src/out".into()),
        }
    }

    #[test]
    fn keeps_global_definitions_once() {
        let (defs, stats) = parse(DUMP.as_bytes(), &roots()).unwrap();
        let got: Vec<String> = defs
            .iter()
            .map(|d| format!("{} {} {}:{}", d.name, d.kind, d.path, d.line))
            .collect();
        assert_eq!(
            got,
            [
                "entry_SYSCALL_64 label arch/x86/entry/entry_64.S:996",
                "obs_kernel_param struct include/linux/init.h:323",
                "pid_type enum include/linux/pid_types.h:5",
                "early_hostname function init/version.c:20",
                "linux_banner variable init/version.c:50",
                "after_function variable init/version.c:60",
            ]
        );
        assert_eq!(
            stats,
            Stats {
                named: 13,
                declarations: 2,
                local: 2,
                no_location: 0,
                generated: 1,
                external: 1,
                kept: 7,
            }
        );
    }

    #[test]
    fn build_directory_inside_the_source_tree_is_generated() {
        let roots = Roots {
            source: "/src/linux".into(),
            build: Some("/src/linux/out".into()),
        };
        assert!(matches!(
            place("/src/linux/out/a.h", &roots),
            Place::Generated
        ));
        assert!(
            matches!(place("/src/linux/outer/a.h", &roots), Place::Source(p) if p == "outer/a.h")
        );
        assert!(matches!(place("/src/linux2/a.h", &roots), Place::External));
    }

    #[test]
    fn normalizes_paths() {
        assert_eq!(normalize("/a/b/../c/./d"), "/a/c/d");
        assert_eq!(normalize("/a//b/"), "/a/b");
        assert_eq!(normalize("../x/../y"), "../y");
        assert_eq!(normalize("/../a"), "/a");
    }
}
