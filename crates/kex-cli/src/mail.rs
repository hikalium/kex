//! `kex thread`: the mail index on the command line.

use super::{Failure, Options, Outcome, SCHEMA, json, usage};
use kex_data::mail::Mail;
use kex_data::{Site, Store};
use kex_history::{iso_date, lore};
use kex_mail::subject;
use std::io::Write;

/// A mail as a JSON object: the form every kex record uses for one.
fn endpoint(id: &str) -> String {
    format!(
        "{{\"message-id\":{},\"url\":{}}}",
        json(id),
        json(&lore::url(id))
    )
}

/// `kex thread <Message-ID or archive URL>`: every mail of the thread, the
/// first mail first and each answer below the mail it answers, then the
/// other versions of the patch series when there are any.
pub fn thread(
    out: &mut dyn Write,
    o: &Options,
    site: &Site,
    store: &dyn Store,
    text: &str,
) -> Outcome {
    let Some(id) = lore::from_input(text) else {
        return usage(format!("{text} is not a Message-ID or a lore URL"));
    };
    let mail = Mail::of(site, store).map_err(Failure::Query)?;
    let thread = mail.thread(&id)?;
    let versions = mail.versions(&id)?;
    let Some(first) = thread.first().map(|m| &m.id) else {
        return Err(kex_data::Error::NotFound(format!("mail {id}")).into());
    };
    for m in &thread {
        if o.json {
            let parent = m.parent.as_deref().map_or("null".into(), endpoint);
            let patch = subject::parse(&m.subject).patch.map_or("null".into(), |p| {
                let part = p
                    .part
                    .map_or("null".into(), |(n, total)| format!("[{n},{total}]"));
                format!(
                    "{{\"version\":{},\"part\":{part},\"rfc\":{},\"resend\":{}}}",
                    p.version, p.rfc, p.resend
                )
            });
            writeln!(
                out,
                "{{\"v\":{SCHEMA},\"thread\":{},\"mail\":{},\"selected\":{},\"depth\":{},\"parent\":{parent},\"time\":{},\"date\":{},\"from\":{},\"subject\":{},\"patch\":{patch}}}",
                json(first),
                endpoint(&m.id),
                m.id == id,
                m.depth,
                m.time,
                json(&iso_date(m.time)),
                json(&m.from),
                json(&m.subject)
            )?;
        } else {
            writeln!(
                out,
                "{} {}\t{}{}\t{}\t{}",
                if m.id == id { '*' } else { ' ' },
                iso_date(m.time),
                "  ".repeat(m.depth),
                m.subject,
                m.from,
                m.id
            )?;
        }
    }
    // A series with one version has nothing to relate.
    for v in versions.iter().filter(|_| versions.len() > 1) {
        if o.json {
            writeln!(
                out,
                "{{\"v\":{SCHEMA},\"kind\":\"version-of\",\"from\":{},\"to\":{},\"version\":{},\"time\":{},\"date\":{},\"subject\":{},\"evidence\":{{\"mail\":{},\"header\":\"Subject\"}}}}",
                endpoint(first),
                endpoint(&v.id),
                v.version,
                v.time,
                json(&iso_date(v.time)),
                json(&v.subject),
                endpoint(&v.id)
            )?;
        } else {
            writeln!(
                out,
                "{} v{} {}\t{}\t{}",
                if v.id == *first { '=' } else { ' ' },
                v.version,
                iso_date(v.time),
                v.subject,
                v.id
            )?;
        }
    }
    Ok(())
}
