//! A lexical scanner for kernel sources.
//!
//! [`scan`] reads one file without preprocessing it and returns every
//! definition candidate with the `#if` condition of its line. All branches
//! are read, so a symbol defined differently per configuration yields one
//! candidate per definition. The scanner is pure and never fails: text it
//! cannot classify is skipped and counted in [`Health`].
//!
//! Conditions come in layers. This crate records the layer inside the file
//! and the architecture a path belongs to ([`arch`]); the conditions that
//! Kbuild puts on whole files are extracted elsewhere.

mod asm;
mod c;
pub mod cond;
pub mod lex;
pub mod rules;

pub use cond::Unbalanced;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum DefKind {
    Function,
    Variable,
    Struct,
    Union,
    Enum,
    Enumerator,
    Typedef,
    Macro,
    /// A label in an assembly source.
    Label,
}

impl DefKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Function => "function",
            Self::Variable => "variable",
            Self::Struct => "struct",
            Self::Union => "union",
            Self::Enum => "enum",
            Self::Enumerator => "enumerator",
            Self::Typedef => "typedef",
            Self::Macro => "macro",
            Self::Label => "label",
        }
    }
}

/// One definition candidate.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Def {
    pub name: String,
    pub kind: DefKind,
    /// Line of the name, counted from 1. For a symbol that a macro
    /// generates, the line of the argument that names it.
    pub line: u32,
    /// Index into [`FileScan::conds`].
    pub cond: u32,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Include {
    pub line: u32,
    pub path: String,
    /// True for `<…>`, false for `"…"`.
    pub system: bool,
    pub cond: u32,
}

/// Signs that the scanner lost track of the structure of a file.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Health {
    /// Conditional directives without a partner.
    pub unbalanced: Vec<Unbalanced>,
    /// `}` at file scope with no open brace.
    pub stray_close: u32,
    /// Braces still open at the end of the file.
    pub unclosed: u32,
    /// Statements given up because they grew too long.
    pub overflow: u32,
    /// `{` at file scope that opened none of a function, an aggregate or an
    /// initializer.
    pub other_blocks: u32,
    /// Macros that were invoked with a body, or that built a function name,
    /// and have no rule: their definitions are missing.
    pub unknown_macros: Vec<String>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FileScan {
    /// Sorted by line.
    pub defs: Vec<Def>,
    /// Condition texts as C preprocessor expressions. Index 0 is the empty
    /// text, which means unconditional. The include guard of a header is
    /// not part of any condition.
    pub conds: Vec<String>,
    pub includes: Vec<Include>,
    pub health: Health,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Language {
    C,
    Assembly,
}

/// The language of a file by its name, or `None` when it is not scanned.
pub fn language(path: &str) -> Option<Language> {
    if path.ends_with(".c") || path.ends_with(".h") {
        Some(Language::C)
    } else if path.ends_with(".S") {
        Some(Language::Assembly)
    } else {
        None
    }
}

pub fn scan(language: Language, src: &[u8]) -> FileScan {
    match language {
        Language::C => c::scan(src),
        Language::Assembly => asm::scan(src),
    }
}

/// Architectures whose configurations kex evaluates, with the directory
/// under `arch/` that holds each.
pub const TARGETS: [(&str, &str); 4] = [
    ("x86_64", "x86"),
    ("arm64", "arm64"),
    ("riscv64", "riscv"),
    ("ppc64", "powerpc"),
];

/// The directory name under `arch/` that `path` belongs to: a definition
/// there is a candidate for that architecture only.
pub fn arch(path: &str) -> Option<&str> {
    let rest = path.strip_prefix("arch/")?;
    let (name, _) = rest.split_once('/')?;
    Some(name)
}
