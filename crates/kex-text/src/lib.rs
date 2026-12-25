//! Full-text search over published sources, served as static files.
//!
//! The index maps grams, short runs of bytes, to the documents that contain
//! them. A document is a number that the caller gives a meaning to, such as
//! the position of a file in a commit. `docs/text-index.md` describes the
//! stored layout and the measurements behind the defaults.
//!
//! A gram is three bytes, unless more documents than [`Options::common`]
//! contain it: then it is replaced by the longer grams that start with it,
//! up to [`Options::longest`] bytes. So no gram is a prefix of another, a
//! rare run of bytes keeps a short key, and a common one is told apart by
//! what follows it. Letters are indexed in lower case, and a gram never
//! spans lines; one that reaches the end of a line while still common takes
//! a line feed as its last byte.
//!
//! A reader holds the root, then for each search fetches only what the
//! needle needs:
//!
//! 1. [`Plan::new`] names the leaves that hold the needle's grams.
//! 2. [`Plan::lists`] reads those leaves and names the rarest posting lists.
//! 3. [`Lists::candidates`] intersects them into candidate documents.
//! 4. The caller fetches candidates in order and confirms each one with
//!    [`scan::matches`], stopping as soon as it has enough lines to show.
//!
//! When every gram of the needle is common, or the needle is shorter than
//! three bytes, the index cannot narrow it: every document is a candidate
//! and the caller scans them a page at a time. Such a needle matches often,
//! so the first page fills quickly.
//!
//! Everything here is pure. `kex-data` stores and fetches the parts.

pub mod bits;
mod build;
mod query;
pub mod scan;

pub use build::{Built, Found, Indexer, Leaf, Options, Pass, index};
pub use query::{Candidates, Lists, Plan, Root, Span};

/// The index bytes contradict the format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Malformed(pub &'static str);

/// Longest needle accepted, in bytes.
pub const MAX_NEEDLE: usize = 256;

/// The needle as it is matched: ASCII letters in lower case. `None` when the
/// needle is empty, longer than [`MAX_NEEDLE`], or spans lines.
pub fn fold(needle: &str) -> Option<Vec<u8>> {
    (!needle.is_empty() && needle.len() <= MAX_NEEDLE && !needle.contains('\n'))
        .then(|| needle.bytes().map(|b| b.to_ascii_lowercase()).collect())
}
