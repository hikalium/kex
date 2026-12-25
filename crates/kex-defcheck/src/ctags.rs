//! Converts the listing made by `defcheck/ctags-defs.sh` (name, kind,
//! language, path, line, separated by tabs) into a definition list.

use crate::defs::Def;
use std::collections::BTreeSet;
use std::io::{self, BufRead};

fn kind(language: &str, kind: &str) -> Option<&'static str> {
    Some(match (language, kind) {
        ("C", "function") => "function",
        ("C", "variable") => "variable",
        ("C", "struct") => "struct",
        ("C", "union") => "union",
        ("C", "enum") => "enum",
        ("C", "enumerator") => "enumerator",
        ("C", "typedef") => "typedef",
        ("C", "macro") | ("Asm", "define") => "macro",
        ("C", "member") => "member",
        ("Asm", "label") => "label",
        // `.macro` of the assembler, which is not a C macro.
        ("Asm", "macro") => "asmmacro",
        _ => return None,
    })
}

/// Returns the definitions and the number of lines left out: kinds that are
/// not definitions and the names ctags invents for anonymous types.
pub fn convert(input: impl BufRead) -> io::Result<(BTreeSet<Def>, u64)> {
    let mut out = BTreeSet::new();
    let mut skipped = 0;
    for line in input.lines() {
        let line = line?;
        let cols: Vec<&str> = line.split('\t').collect();
        let def = match cols[..] {
            [name, k, language, path, number] if !name.starts_with("__anon") => kind(language, k)
                .zip(number.parse().ok().filter(|&n: &u32| n > 0))
                .map(|(k, n)| (k, path.strip_prefix("./").unwrap_or(path), n))
                // What the list of definitions would not read back.
                .filter(|(_, path, _)| !name.is_empty() && !path.is_empty())
                .map(|(k, path, n)| Def::new(name, k, path, n)),
            _ => None,
        };
        match def {
            Some(def) => {
                out.insert(def);
            }
            None => skipped += 1,
        }
    }
    Ok((out, skipped))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_kinds_and_drops_the_rest() {
        let raw = "early_hostname\tfunction\tC\t./init/version.c\t20\n\
                   __anon1f2e3d4c0108\tenum\tC\t./a.h\t3\n\
                   idtentry\tmacro\tAsm\t./arch/x86/entry/entry_64.S\t329\n\
                   PAGE_SIZE\tdefine\tAsm\t./a.S\t4\n\
                   printk\tprototype\tC\t./a.h\t9\n\
                   first_nmi\tlabel\tAsm\t./arch/x86/entry/entry_64.S\t1321\n";
        let (defs, skipped) = convert(raw.as_bytes()).unwrap();
        let got: Vec<String> = defs
            .iter()
            .map(|d| format!("{} {} {}:{}", d.name, d.kind, d.path, d.line))
            .collect();
        assert_eq!(
            got,
            [
                "PAGE_SIZE macro a.S:4",
                "idtentry asmmacro arch/x86/entry/entry_64.S:329",
                "first_nmi label arch/x86/entry/entry_64.S:1321",
                "early_hostname function init/version.c:20",
            ]
        );
        assert_eq!(skipped, 2);
    }
}
