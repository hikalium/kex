//! Formats shared by the browser, the bundler and the command line.
//!
//! Every function here is pure: it takes bytes or text and returns values.
//! Fetching and decompression live in `kex-data`.

pub mod address;
pub mod index;
pub mod text;
