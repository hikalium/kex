//! Ground truth and comparison for the definition scanner.
//!
//! Every list of definitions is the same tab separated text, one definition
//! per line: `name`, `kind`, `path`, `line`, `cond`. `path` is relative to
//! the kernel source tree, `line` counts from 1 and `cond` is the
//! preprocessor condition the scanner recorded (empty when there is none,
//! and always empty in the lists made from DWARF and ctags).

pub mod compare;
pub mod cond;
pub mod ctags;
pub mod defs;
pub mod dwarf;
