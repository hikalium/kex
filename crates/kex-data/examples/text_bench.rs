//! Measures what text searches fetch, as the table of `docs/text-index.md`.
//!
//! ```text
//! cargo run --release -p kex-data --example text_bench -- <data dir> <rev> [<text>...]
//! ```

use kex_data::text::fold;
use kex_data::{Directory, Site};
use std::time::Instant;

/// The symbols that the production requirements measure, then needles that
/// stress the index: phrases, a miss, and one too short to narrow.
const NEEDLES: [&str; 9] = [
    "schedule",
    "task_struct",
    "start_kernel",
    "handle_mm_fault",
    "do_sys_open",
    "if (unlikely(!",
    "EXPORT_SYMBOL_GPL(kvm_",
    "no_such_identifier_anywhere",
    "rq",
];

/// The network of the production requirements: 20 Mbit/s, 40 ms round trip.
fn modelled_ms(rounds: usize, bytes: u64) -> f64 {
    rounds as f64 * 40.0 + bytes as f64 * 8.0 / 20_000.0
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [data, rev, texts @ ..] = args.as_slice() else {
        return Err("usage: text_bench <data dir> <rev> [<text>...]".into());
    };
    let store = Directory(data.into());
    let site = Site::open(&store)?;
    let release = site.release(rev)?;
    let root = release.text_index()?.root_bytes;
    println!("root: {root} bytes packed");
    println!(
        "| needle | candidates | scanned | lines | more | requests | rounds | index bytes | file bytes | CPU ms | modelled ms | with the root too |"
    );
    println!("|---|---:|---:|---:|---|---:|---:|---:|---:|---:|---:|---:|");
    let texts: Vec<&str> = match texts {
        [] => NEEDLES.to_vec(),
        texts => texts.iter().map(String::as_str).collect(),
    };
    for text in texts {
        let needle = fold(text).ok_or("the text must be 1 to 256 bytes on one line")?;
        let mut best = f64::MAX;
        let mut page = None;
        for _ in 0..5 {
            // A new index each time, so that no part of the table is held.
            let index = release.text_index()?;
            let start = Instant::now();
            page = Some(index.search(&needle, None, 20)?);
            best = best.min(start.elapsed().as_secs_f64() * 1000.0);
        }
        let page = page.expect("searched");
        let t = page.trace;
        println!(
            "| `{text}` | {} | {} | {} | {} | {} | {} | {} | {} | {best:.1} | {:.0} | {:.0} |",
            page.candidates,
            page.scanned,
            page.hits.len(),
            if page.next.is_some() { "yes" } else { "no" },
            t.requests,
            t.rounds,
            t.index_bytes,
            t.file_bytes,
            modelled_ms(t.rounds, t.index_bytes + t.file_bytes) + best,
            modelled_ms(t.rounds + 1, t.index_bytes + t.file_bytes + root) + best,
        );
    }
    Ok(())
}
