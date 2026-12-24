//! Formats shared by the browser, the bundler and the command line.
//!
//! Every function here is pure: it takes bytes or text and returns values.
//! Fetching and decompression live in `kex-data`.

pub mod address;
/// The decisions proved in Lean, shared with `crates/kex-core`.
#[path = "../../kex-core/src/lib.rs"]
pub mod checked;
pub mod defs;
pub mod index;
pub mod kbuild;
pub mod paths;
pub mod site;
pub mod text;
