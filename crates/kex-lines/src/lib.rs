//! The line index: for every line of a file, the commit that last changed
//! it. This is the `changed-by` relation, what `git blame` prints.
//!
//! Every function here is pure. `kex-lines-build` runs `git blame` and
//! writes the index, `kex-data` fetches it, and the same text can be parsed
//! in the browser.
//!
//! The published form is laid out like the history index of `kex-history`:
//! zlib-compressed shards one after another, and the zlib-compressed
//! [`index::Root`], which says where each shard starts and which shard
//! holds a path. They are stored in the pack of the published data, or
//! beside it as `lines.pack` and `lines.z`.
//!
//! A reader fetches the root once, then one shard per file. The shard names
//! commits by ID only; their subjects and mail links are in the history
//! index.

pub mod blame;
pub mod index;
