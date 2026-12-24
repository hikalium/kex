//! The mail index: who wrote which mail when, under which subject, and how
//! the mails of a thread reply to each other.
//!
//! The source is a public-inbox archive such as the ones lore.kernel.org
//! publishes. Only header fields are kept; no mail body is stored.
//!
//! Every function here is pure. `kex-mail-build` reads the archive with Git
//! and writes the index, `kex-data` fetches it, and a browser can parse the
//! same text. A mail is named by its Message-ID without angle brackets, the
//! same string `kex-history` stores for a commit's `Link:`.
//!
//! The published form is two files at the root of the data directory:
//!
//! - `mail.pack`: zlib-compressed shards, one after another.
//! - `mail.z`: the zlib-compressed [`index::Root`], which says where each
//!   shard starts and which shard answers a question.
//!
//! A reader fetches the root once. To show the thread of a mail it then
//! fetches one ID shard, which names the day the thread started, and that
//! day's shard, which holds the whole thread.

pub mod build;
pub mod header;
pub mod index;
pub mod subject;
