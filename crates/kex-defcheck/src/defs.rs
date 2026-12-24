use std::io::{self, BufRead, Write};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Def {
    pub path: String,
    pub line: u32,
    pub name: String,
    pub kind: String,
    pub cond: String,
}

impl Def {
    pub fn new(name: &str, kind: &str, path: &str, line: u32) -> Self {
        Def {
            path: path.into(),
            line,
            name: name.into(),
            kind: kind.into(),
            cond: String::new(),
        }
    }
}

fn bad(n: usize, what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("line {n}: {what}"))
}

/// Reads a definition list. The fifth column may be missing.
pub fn read(input: impl BufRead) -> io::Result<Vec<Def>> {
    let mut out = Vec::new();
    for (i, line) in input.lines().enumerate() {
        let line = line?;
        if line.is_empty() {
            continue;
        }
        let mut cols = line.splitn(5, '\t');
        let mut next = |what| cols.next().ok_or_else(|| bad(i + 1, what));
        let name = next("no name")?.to_string();
        let kind = next("no kind")?.to_string();
        let path = next("no path")?.to_string();
        let number = next("no line number")?;
        let line_no = number
            .parse()
            .map_err(|_| bad(i + 1, "line number is not a number"))?;
        let cond = cols.next().unwrap_or("").trim().to_string();
        if name.is_empty() || kind.is_empty() || path.is_empty() || line_no == 0 {
            return Err(bad(i + 1, "empty name, kind or path, or line 0"));
        }
        out.push(Def {
            path,
            line: line_no,
            name,
            kind,
            cond,
        });
    }
    Ok(out)
}

pub fn write<'a>(mut out: impl Write, defs: impl IntoIterator<Item = &'a Def>) -> io::Result<()> {
    for d in defs {
        writeln!(
            out,
            "{}\t{}\t{}\t{}\t{}",
            d.name, d.kind, d.path, d.line, d.cond
        )?;
    }
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_optional_condition() {
        let text = "schedule\tfunction\tkernel/sched/core.c\t6775\n\
                    x\tmacro\ta b.h\t2\tdefined(CONFIG_SMP)\n";
        let defs = read(text.as_bytes()).unwrap();
        assert_eq!(
            defs[0],
            Def::new("schedule", "function", "kernel/sched/core.c", 6775)
        );
        assert_eq!(defs[1].path, "a b.h");
        assert_eq!(defs[1].cond, "defined(CONFIG_SMP)");
        let mut out = Vec::new();
        write(&mut out, &defs).unwrap();
        assert_eq!(read(&out[..]).unwrap(), defs);
    }

    #[test]
    fn rejects_malformed_lines() {
        assert!(read("a\tfunction\tf.c\n".as_bytes()).is_err());
        assert!(read("a\tfunction\tf.c\tx\n".as_bytes()).is_err());
        assert!(read("a\tfunction\tf.c\t0\n".as_bytes()).is_err());
    }
}
