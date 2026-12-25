//! The types of `CONFIG_` symbols, read from the Kconfig files.
//!
//! A `bool` symbol is never `m` and a `string` symbol is never `y`, so
//! knowing the type keeps impossible cases out of the conditions.

use crate::tree::Tree;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Bool,
    Tristate,
    /// `string`, `int` or `hex`.
    Valued,
}

/// Maps `CONFIG_X` to its type. A symbol declared with different types in
/// different places is left out.
pub fn symbol_types(tree: &Tree) -> HashMap<String, Kind> {
    let mut types: HashMap<String, Option<Kind>> = HashMap::new();
    let files: Vec<&str> = tree
        .paths()
        .filter(|path| path.rsplit('/').next().unwrap().starts_with("Kconfig"))
        .collect();
    for path in files {
        let Some(text) = tree.read(path) else {
            continue;
        };
        let mut current: Option<String> = None;
        for line in text.lines() {
            let mut words = line.split_whitespace();
            match (words.next(), words.next()) {
                (Some("config" | "menuconfig"), Some(name)) => {
                    current = Some(format!("CONFIG_{name}"));
                }
                // The type of an entry stands before these, so a `bool`
                // after them belongs to a choice or is a word of a help text.
                (
                    Some(
                        "choice" | "endchoice" | "menu" | "endmenu" | "comment" | "if" | "endif"
                        | "source" | "mainmenu" | "help" | "---help---",
                    ),
                    _,
                ) => current = None,
                (Some(keyword), _) => {
                    let kind = match keyword {
                        "bool" | "def_bool" => Kind::Bool,
                        "tristate" | "def_tristate" => Kind::Tristate,
                        "string" | "int" | "hex" => Kind::Valued,
                        _ => continue,
                    };
                    if let Some(name) = current.take() {
                        types
                            .entry(name)
                            .and_modify(|old| {
                                if *old != Some(kind) {
                                    *old = None;
                                }
                            })
                            .or_insert(Some(kind));
                    }
                }
                _ => {}
            }
        }
    }
    types
        .into_iter()
        .filter_map(|(name, kind)| Some((name, kind?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_type_line_after_each_symbol() {
        let tree = Tree::new(["Kconfig", "lib/Kconfig.debug"].map(String::from), |path| {
            Some(
                match path {
                    "Kconfig" => "config SMP\n\tbool \"SMP\"\n\thelp\n\t  bool is not a type here\nmenuconfig NET\n\ttristate\nconfig MIXED\n\tbool\n",
                    _ => "config NR_CPUS\n\tint \"CPUs\"\n\tdefault 64\nconfig MIXED\n\tint\nconfig AUTO\n\tdef_bool y\n",
                }
                .to_string(),
            )
        });
        let types = symbol_types(&tree);
        assert_eq!(types.get("CONFIG_SMP"), Some(&Kind::Bool));
        assert_eq!(types.get("CONFIG_NET"), Some(&Kind::Tristate));
        assert_eq!(types.get("CONFIG_NR_CPUS"), Some(&Kind::Valued));
        assert_eq!(types.get("CONFIG_AUTO"), Some(&Kind::Bool));
        assert_eq!(types.get("CONFIG_MIXED"), None);
    }
}
