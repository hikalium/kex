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
//! The published form is zlib-compressed shards, one after another, and the
//! zlib-compressed [`index::Root`], which says where each shard starts and
//! which shard answers a question. They are stored in the pack of the
//! published data, or at the root of the data directory as `mail.pack` and
//! `mail.z`.
//!
//! A reader fetches the root once. To show the thread of a mail it then
//! fetches one ID shard, which names the day the thread started, and that
//! day's shard, which holds the whole thread.

pub mod build;
pub mod header;
pub mod index;
pub mod subject;
