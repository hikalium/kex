//! The index of uses: which files mention a name, and on which lines.
//! `docs/uses.md` describes the published layout.

use crate::{Error, Release, Result, Sink, Writer};
use kex_format::defs;
use kex_format::site::Location;
use kex_format::text::Text;
use std::cell::RefCell;

pub use kex_uses::{Builder, FileUse, Index, count};

/// The index of uses of one commit (see [`Release::uses`]).
pub struct Uses<'r, 's> {
    release: &'r Release<'s>,
    table: String,
    /// Number of indexed files.
    files: u32,
    chunks: Vec<Location>,
    /// The chunk of the path list read last, with its number.
    cached: RefCell<Option<(u32, Vec<String>)>>,
}

fn location(row: &str) -> Option<Location> {
    let mut fields = row.split(' ').map(|n| {
        n.parse()
            .ok()
            .filter(|parsed: &u64| parsed.to_string() == n)
    });
    let (offset, packed, size) = (fields.next()??, fields.next()??, fields.next()??);
    kex_format::checked::location_end(offset, packed, size, 1)?;
    (fields.next().is_none() && size != 0).then_some(Location {
        offset,
        packed,
        size,
    })
}

/// Reads the list of path chunks: the number of files, then the location
/// of each chunk.
fn parse_paths(text: &str) -> Option<(u32, Vec<Location>)> {
    let mut rows = text.lines();
    let first = rows.next()?;
    let files: u32 = first
        .parse()
        .ok()
        .filter(|n: &u32| n.to_string() == first)?;
    let chunks = rows.map(location).collect::<Option<Vec<_>>>()?;
    let complete = u32::try_from(chunks.len()).is_ok_and(|n| {
        kex_uses::chunk_len(files, n) == 0 && (n == 0 || kex_uses::chunk_len(files, n - 1) != 0)
    });
    complete.then_some((files, chunks))
}

impl<'s> Release<'s> {
    /// The index of uses of this commit; [`Error::NotFound`] when the
    /// commit was published without one. Reads the table of shards and the
    /// list of path chunks.
    pub fn uses(&self) -> Result<Uses<'_, 's>> {
        let (Some(table), Some(paths)) =
            (self.object(kex_uses::TAG), self.object(kex_uses::PATHS_TAG))
        else {
            return Err(Error::NotFound(format!("index of uses of {}", self.name)));
        };
        let what = format!("{}: table of uses", self.name);
        let table = self.site.text(table, &what)?;
        if defs::parse_table(&table).is_none() {
            return Err(Error::Data(format!("malformed {what}")));
        }
        let what = format!("{}: path list of uses", self.name);
        let (files, chunks) = parse_paths(&self.site.text(paths, &what)?)
            .ok_or_else(|| Error::Data(format!("malformed {what}")))?;
        Ok(Uses {
            release: self,
            table,
            files,
            chunks,
            cached: RefCell::new(None),
        })
    }
}

impl Uses<'_, '_> {
    /// Number of files the index covers.
    pub fn files(&self) -> u32 {
        self.files
    }

    /// The files that mention `name`, in path order, each with the number
    /// of lines that mention it. Empty when no indexed file does. Reads
    /// one shard.
    pub fn find(&self, name: &str) -> Result<Vec<FileUse>> {
        if !kex_uses::valid_name(name) {
            return Ok(Vec::new());
        }
        let table = defs::parse_table(&self.table).expect("validated in Release::uses");
        let Some(at) = defs::bucket_of(&table, name) else {
            return Ok(Vec::new());
        };
        let what = format!("{}: uses near {name}", self.release.name);
        let shard = self.release.site.text(at, &what)?;
        kex_uses::find(&shard, name, self.files)
            .ok_or_else(|| Error::Data(format!("malformed {what}")))
    }

    /// The path of file number `file`. Reads one chunk of the path list
    /// unless it is the chunk read last.
    pub fn path(&self, file: u32) -> Result<String> {
        let chunk = file / kex_uses::PATHS_PER_CHUNK;
        let row = (file % kex_uses::PATHS_PER_CHUNK) as usize;
        let name = &self.release.name;
        let mut cached = self.cached.borrow_mut();
        if cached.as_ref().is_none_or(|(number, _)| *number != chunk) {
            let at = self
                .chunks
                .get(chunk as usize)
                .filter(|_| file < self.files)
                .ok_or_else(|| {
                    Error::Data(format!("{name}: no file {file} in the index of uses"))
                })?;
            let what = format!("{name}: paths of uses, chunk {chunk}");
            let text = self.release.site.text(*at, &what)?;
            let paths = kex_uses::path_chunk(&text, kex_uses::chunk_len(self.files, chunk))
                .ok_or_else(|| Error::Data(format!("malformed {what}")))?;
            *cached = Some((chunk, paths.into_iter().map(String::from).collect()));
        }
        let (_, paths) = cached.as_ref().expect("filled above");
        paths
            .get(row)
            .cloned()
            .ok_or_else(|| Error::Data(format!("{name}: no file {file} in the index of uses")))
    }

    /// The lines of the file at `path` that mention `name`, each with its
    /// number and text. Reads the file and finds the lines the way the
    /// index was built, so the result has as many lines as [`FileUse`]
    /// says unless the file is shown as something other than text.
    pub fn lines(&self, path: &str, name: &str) -> Result<Vec<(u64, String)>> {
        let file = self.release.stat(path)?;
        if !matches!(file.kind, "text" | "bytes") {
            return Ok(Vec::new());
        }
        let bytes = self.release.bytes(&file)?;
        let found = kex_uses::lines(&bytes, name);
        let text = Text::decode(file.kind, bytes)
            .ok_or_else(|| Error::Data(format!("{path}: not valid {}", file.kind)))?;
        Ok(found
            .into_iter()
            .filter(|&line| line as usize <= text.len())
            .map(|line| (u64::from(line), text.line(line as usize).to_string()))
            .collect())
    }
}

impl<S: Sink> Writer<S> {
    /// Appends an index of uses and returns the objects to hand to
    /// [`Writer::release`] with their tags.
    pub fn uses(&mut self, index: &kex_uses::Index) -> Result<[(&'static str, Location); 2]> {
        let mut table = String::new();
        for (first, shard) in &index.shards {
            let at = self.append(shard.as_bytes())?;
            table.push_str(&defs::format_table_row(first, at));
        }
        let mut paths = format!("{}\n", index.files);
        for chunk in &index.paths {
            let at = self.append(chunk.as_bytes())?;
            paths.push_str(&format!("{} {} {}\n", at.offset, at.packed, at.size));
        }
        if defs::parse_table(&table).is_none() || parse_paths(&paths).is_none() {
            return Err(Error::Data("the index of uses cannot be published".into()));
        }
        Ok([
            (kex_uses::TAG, self.append(table.as_bytes())?),
            (kex_uses::PATHS_TAG, self.append(paths.as_bytes())?),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Entry, Memory, Site};

    const COMMIT: &str = "abababababababababababababababababababab";

    fn store(with_index: bool) -> Memory {
        let files: Vec<(String, Vec<u8>)> = (0..1500)
            .map(|i| {
                let text = match i % 3 {
                    0 => format!(
                        "int f{i}(void)\n{{\n\treturn shared + shared;\n}}\n/* f{i} */\nshared\n"
                    ),
                    1 => format!("#define M{i} f{}(\"shared\")\n", i - 1),
                    _ => format!("label{i}:\n"),
                };
                let extension = ["c", "h", "S"][i % 3];
                (
                    format!("d{:02}/f{i:04}.{extension}", i % 7),
                    text.into_bytes(),
                )
            })
            .collect();
        let mut sorted: Vec<&(String, Vec<u8>)> = files.iter().collect();
        sorted.sort();
        let mut writer = Writer::create(Memory::default(), 64).unwrap();
        let mut builder = kex_uses::Builder::new();
        let mut entries = Vec::new();
        for (path, bytes) in sorted {
            let (kind, lines) = kex_format::text::classify(bytes, false);
            let at = writer.append(bytes).unwrap();
            assert!(builder.add(path, &kex_uses::count(bytes)));
            entries.push(Entry {
                path: path.clone(),
                at,
                lines,
                kind,
            });
        }
        let extra = if with_index {
            writer.uses(&builder.finish()).unwrap().to_vec()
        } else {
            Vec::new()
        };
        writer.release("v1", COMMIT, &entries, &extra).unwrap();
        writer.finish().unwrap()
    }

    #[test]
    fn finds_files_paths_and_lines_of_a_name() {
        let m = store(true);
        let site = Site::open(&m).unwrap();
        let r = site.release("v1").unwrap();
        let uses = r.uses().unwrap();
        assert_eq!(uses.files(), 1500);

        let shared = uses.find("shared").unwrap();
        assert_eq!(shared.len(), 500);
        assert!(shared.iter().all(|u| u.lines == 2));
        assert!(shared.windows(2).all(|pair| pair[0].file < pair[1].file));

        let f3 = uses.find("f3").unwrap();
        let paths: Vec<String> = f3.iter().map(|u| uses.path(u.file).unwrap()).collect();
        assert_eq!(paths, ["d03/f0003.c", "d04/f0004.h"]);
        assert_eq!(
            uses.lines("d03/f0003.c", "f3").unwrap(),
            [(1, "int f3(void)".to_string())]
        );
        assert_eq!(
            uses.lines("d03/f0003.c", "shared").unwrap(),
            [
                (3, "\treturn shared + shared;".to_string()),
                (6, "shared".to_string())
            ]
        );
        // The last file is in the second chunk of the path list.
        assert_eq!(uses.path(1499).unwrap(), "d06/f1497.c");
        let last = uses.find("f1497").unwrap();
        assert_eq!(last.last().map(|u| u.file), Some(1499));
        assert_eq!(uses.path(0).unwrap(), "d00/f0000.c");
        assert!(matches!(uses.path(1500), Err(Error::Data(_))));

        for missing in ["nothing", "if", "", "9", "f", "zzzz", "A"] {
            assert_eq!(uses.find(missing), Ok(Vec::new()), "{missing}");
        }
        assert!(matches!(
            uses.lines("missing.c", "f3"),
            Err(Error::NotFound(_))
        ));
    }

    #[test]
    fn tells_a_missing_index_from_no_uses() {
        let m = store(false);
        let site = Site::open(&m).unwrap();
        assert!(matches!(
            site.release("v1").unwrap().uses(),
            Err(Error::NotFound(_))
        ));
    }

    #[test]
    fn rejects_path_lists_that_do_not_match_the_file_count() {
        assert_eq!(parse_paths("0\n"), Some((0, Vec::new())));
        assert!(parse_paths("1\n0 5 9\n").is_some());
        assert!(parse_paths("1024\n0 5 9\n").is_some());
        for bad in [
            "",
            "1\n",
            "0\n0 5 9\n",
            "1025\n0 5 9\n",
            "1\n0 5 0\n",
            "01\n0 5 9\n",
            "1\n0 5 9 1\n",
        ] {
            assert_eq!(parse_paths(bad), None, "{bad:?}");
        }
    }
}
