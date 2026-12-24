//! `kex refs`: the cross references of a position.
//!
//! One kind exists so far: `maintained-by`, from a file to the mailing
//! lists, people and trees that `MAINTAINERS` names for it.

use crate::{Failure, Options, Outcome, SCHEMA, file, json, position, usage};
use kex_data::{Error, Site};
use kex_maintainers::{Directories, FILE, KIND, Maintainers};
use std::io::Write;

pub(crate) fn refs(out: &mut dyn Write, o: &Options, site: &Site, arg: &str) -> Outcome {
    let Some(p) = position(arg) else {
        return usage("refs takes <position>");
    };
    if o.kind.as_deref().is_some_and(|kind| kind != KIND) {
        return usage(format!("--kind takes one of: {KIND}"));
    }
    let r = site.release(&p.rev)?;
    let e = file(&r, &p)?;
    let text = String::from_utf8(r.bytes(&r.stat(FILE)?)?)
        .map_err(|_| Error::Data(format!("{}:{FILE} is not UTF-8", r.name)))?;
    let directories = Directories::named(r.directories());
    let maintainers = Maintainers::parse(&text, &directories);
    // A pattern that cannot be evaluated could hide an answer, so it is an
    // error and not a shorter list.
    if let Some((entry, why)) = maintainers.unsupported().first() {
        return Err(Error::Data(format!("{}:{FILE}:{}: {why}", r.name, entry.line)).into());
    }
    let found = maintainers
        .references(&e.path, None)
        .map_err(|why| Error::Data(format!("{}:{FILE}: {why}", r.name)))?;
    if found.is_empty() {
        return Err(Failure::Query(Error::NotFound(format!(
            "{KIND} for {}:{}",
            r.name, e.path
        ))));
    }
    for x in found {
        let role = x.to.role.name();
        if o.json {
            writeln!(
                out,
                "{{\"v\":{SCHEMA},\"commit\":{},\"kind\":{},\"from\":{{\"path\":{}}},\"to\":{{\"type\":{},\"value\":{},\"name\":{},\"role\":{}}},\"subsystem\":{},\"evidence\":{{\"path\":{},\"line\":{},\"text\":{}}}}}",
                json(r.commit()),
                json(KIND),
                json(&e.path),
                json(role),
                json(x.to.value),
                json(x.to.name),
                json(&x.to.label),
                json(x.subsystem),
                json(FILE),
                x.evidence_line,
                json(x.evidence_text)
            )?;
        } else {
            let who = if x.to.name.is_empty() {
                x.to.value.to_string()
            } else {
                format!("{} <{}>", x.to.name, x.to.value)
            };
            writeln!(
                out,
                "{KIND}\t{role}\t{who}\t{}\t{FILE}:{}",
                x.subsystem, x.evidence_line
            )?;
        }
    }
    Ok(())
}
