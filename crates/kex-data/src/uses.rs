//! The index of uses: which files mention a name, and on which lines.
//! `docs/uses.md` describes the published layout.

use crate::{Error, Release, Result, Sink, Writer};
use kex_format::defs;
use kex_format::site::Location;
use kex_format::text::Text;
use std::cell::RefCell;

pub use kex_uses::{Builder, Delta, FileUse, Index, count};

/// One index: the table of its shards and its path list.
struct Layer {
    table: String,
    /// Number of files in the path list.
    files: u32,
    chunks: Vec<Location>,
    /// The chunk of the path list read last, with its number.
    cached: RefCell<Option<(u32, Vec<String>)>>,
}

/// The index of uses of one commit (see [`Release::uses`]).
pub struct Uses<'r, 's> {
    release: &'r Release<'s>,
    /// The full index, of this commit or of the commit it is based on.
    base: Layer,
    /// How this commit differs from the base, and the index of the files
    /// that differ, when there are any.
    delta: Option<(kex_uses::Delta, Option<Layer>)>,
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
pub(crate) fn parse_paths(text: &str) -> Option<(u32, Vec<Location>)> {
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

impl Release<'_> {
    fn uses_layer(&self, table: &str, paths: &str) -> Result<Option<Layer>> {
        let (Some(table), Some(paths)) = (self.object(table), self.object(paths)) else {
            return Ok(None);
        };
        let what = format!("{}: table of uses", self.name);
        let table = self.site.text(table, &what)?;
        if defs::parse_table(&table).is_none() {
            return Err(Error::Data(format!("malformed {what}")));
        }
        let what = format!("{}: path list of uses", self.name);
        let (files, chunks) = parse_paths(&self.site.text(paths, &what)?)
            .ok_or_else(|| Error::Data(format!("malformed {what}")))?;
        Ok(Some(Layer {
            table,
            files,
            chunks,
            cached: RefCell::new(None),
        }))
    }
}

impl<'s> Release<'s> {
    /// The index of uses of this commit; [`Error::NotFound`] when the
    /// commit was published without one. Reads the table of shards and the
    /// list of path chunks, and the same again for the files that differ
    /// when the index is based on that of another commit.
    pub fn uses(&self) -> Result<Uses<'_, 's>> {
        let Some(base) = self.uses_layer(kex_uses::TAG, kex_uses::PATHS_TAG)? else {
            return Err(Error::NotFound(format!("index of uses of {}", self.name)));
        };
        let delta = match self.object(kex_uses::DELTA_FILES_TAG) {
            None => None,
            Some(at) => {
                let what = format!("{}: changed files of uses", self.name);
                let layer = self.uses_layer(kex_uses::DELTA_TAG, kex_uses::DELTA_PATHS_TAG)?;
                let delta = kex_uses::Delta::parse(&self.site.text(at, &what)?)
                    .filter(|delta| {
                        delta.base_files == base.files
                            && delta.ranks.len() == layer.as_ref().map_or(0, |l| l.files as usize)
                    })
                    .ok_or_else(|| Error::Data(format!("malformed {what}")))?;
                Some((delta, layer))
            }
        };
        Ok(Uses {
            release: self,
            base,
            delta,
        })
    }
}

impl Layer {
    fn find(&self, release: &Release, name: &str) -> Result<Vec<FileUse>> {
        let table = defs::parse_table(&self.table).expect("validated in Release::uses");
        let Some(at) = defs::bucket_of(&table, name) else {
            return Ok(Vec::new());
        };
        let what = format!("{}: uses near {name}", release.name);
        let shard = release.site.text(at, &what)?;
        kex_uses::find(&shard, name, self.files)
            .ok_or_else(|| Error::Data(format!("malformed {what}")))
    }

    fn path(&self, release: &Release, file: u32) -> Result<String> {
        let chunk = file / kex_uses::PATHS_PER_CHUNK;
        let row = (file % kex_uses::PATHS_PER_CHUNK) as usize;
        let name = &release.name;
        let missing = || Error::Data(format!("{name}: no file {file} in the index of uses"));
        let mut cached = self.cached.borrow_mut();
        if cached.as_ref().is_none_or(|(number, _)| *number != chunk) {
            let at = self
                .chunks
                .get(chunk as usize)
                .filter(|_| file < self.files)
                .ok_or_else(missing)?;
            let what = format!("{name}: paths of uses, chunk {chunk}");
            let text = release.site.text(*at, &what)?;
            let paths = kex_uses::path_chunk(&text, kex_uses::chunk_len(self.files, chunk))
                .ok_or_else(|| Error::Data(format!("malformed {what}")))?;
            *cached = Some((chunk, paths.into_iter().map(String::from).collect()));
        }
        let (_, paths) = cached.as_ref().expect("filled above");
        paths.get(row).cloned().ok_or_else(missing)
    }
}

impl Uses<'_, '_> {
    /// Number of files the index covers.
    pub fn files(&self) -> u32 {
        match &self.delta {
            Some((delta, _)) => delta.files(),
            None => self.base.files,
        }
    }

    /// True when the index is the full index of another commit plus the
    /// files that differ.
    pub fn is_delta(&self) -> bool {
        self.delta.is_some()
    }

    /// The files that mention `name`, in path order, each with the number
    /// of lines that mention it. Empty when no indexed file does. Reads
    /// one shard, and one more when the index is based on another commit.
    /// [`FileUse::file`] is only good for [`Uses::path`].
    pub fn find(&self, name: &str) -> Result<Vec<FileUse>> {
        if !kex_uses::valid_name(name) {
            return Ok(Vec::new());
        }
        let base = self.base.find(self.release, name)?;
        let Some((delta, layer)) = &self.delta else {
            return Ok(base);
        };
        let changed = match layer {
            Some(layer) => layer.find(self.release, name)?,
            None => Vec::new(),
        };
        delta
            .merge(&base, &changed)
            .ok_or_else(|| Error::Data(format!("{}: malformed uses of {name}", self.release.name)))
    }

    /// The path of a file that [`Uses::find`] returned. Reads one chunk of
    /// a path list unless it is the chunk read last.
    pub fn path(&self, file: u32) -> Result<String> {
        match &self.delta {
            Some((delta, layer)) if file >= delta.base_files => layer
                .as_ref()
                .ok_or_else(|| {
                    Error::Data(format!(
                        "{}: no file {file} in the index of uses",
                        self.release.name
                    ))
                })?
                .path(self.release, file - delta.base_files),
            _ => self.base.path(self.release, file),
        }
    }

    /// The lines of the file at `path` that mention `name`, each with its
    /// number and text. Reads the file and finds the lines the way the
    /// index was built, so the result has as many lines as [`FileUse`]
    /// says unless the file is shown as something other than text.
    pub fn lines(&self, path: &str, name: &str) -> Result<Vec<(u64, String)>> {
        Ok(self.lines_all(&[path], name)?.pop().unwrap_or_default())
    }

    /// [`Uses::lines`] for each of `paths`, in the order given. Reads the
    /// listings and the files together (see [`crate::Site::read_all`]).
    pub fn lines_all(&self, paths: &[&str], name: &str) -> Result<Vec<Vec<(u64, String)>>> {
        let files = self
            .release
            .stat_all(paths)
            .into_iter()
            .collect::<Result<Vec<_>>>()?;
        let shown: Vec<_> = files
            .iter()
            .filter(|file| matches!(file.kind, "text" | "bytes"))
            .cloned()
            .collect();
        let mut bytes = self.release.bytes_all(&shown).into_iter();
        files
            .iter()
            .map(|file| {
                if !matches!(file.kind, "text" | "bytes") {
                    return Ok(Vec::new());
                }
                let bytes = bytes.next().expect("one result per shown file")?;
                let found = kex_uses::lines(&bytes, name);
                let text = Text::decode(file.kind, bytes).ok_or_else(|| {
                    Error::Data(format!("{}: not valid {}", file.path, file.kind))
                })?;
                Ok(found
                    .into_iter()
                    .filter(|&line| line as usize <= text.len())
                    .map(|line| (u64::from(line), text.line(line as usize).to_string()))
                    .collect())
            })
            .collect()
    }
}

impl<S: Sink> Writer<S> {
    fn uses_layer(&mut self, index: &kex_uses::Index) -> Result<(Location, Location)> {
        let shards: Vec<&str> = index.shards.iter().map(|(_, shard)| &**shard).collect();
        let mut table = String::new();
        for ((first, _), at) in index.shards.iter().zip(self.append_all(&shards)?) {
            table.push_str(&defs::format_table_row(first, at));
        }
        let mut paths = format!("{}\n", index.files);
        for at in self.append_all(&index.paths)? {
            paths.push_str(&format!("{} {} {}\n", at.offset, at.packed, at.size));
        }
        if defs::parse_table(&table).is_none() || parse_paths(&paths).is_none() {
            return Err(Error::Data("the index of uses cannot be published".into()));
        }
        Ok((
            self.append(table.as_bytes())?,
            self.append(paths.as_bytes())?,
        ))
    }

    /// Appends a full index of uses and returns the objects to hand to
    /// [`Writer::release`] with their tags.
    pub fn uses(&mut self, index: &kex_uses::Index) -> Result<Vec<(&'static str, Location)>> {
        let (table, paths) = self.index(|writer| writer.uses_layer(index))?;
        Ok(vec![(kex_uses::TAG, table), (kex_uses::PATHS_TAG, paths)])
    }

    /// Appends an index of uses that is the full index of the published
    /// commit `base` plus `changed`, the index of the files that `delta`
    /// lists. Returns the objects to hand to [`Writer::release`].
    pub fn uses_delta(
        &mut self,
        base: &str,
        delta: &kex_uses::Delta,
        changed: &kex_uses::Index,
    ) -> Result<Vec<(&'static str, Location)>> {
        let tag = |tag: &'static str| {
            let row = self.list.rows.iter().find(|row| row.commit == base)?;
            let full = row.extra.iter().all(|e| e.0 != kex_uses::DELTA_FILES_TAG);
            let at = row.extra.iter().find(|e| e.0 == tag)?.1;
            full.then_some((tag, at))
        };
        let (Some(table), Some(paths)) = (tag(kex_uses::TAG), tag(kex_uses::PATHS_TAG)) else {
            return Err(Error::Data(format!("{base} has no full index of uses")));
        };
        let text = delta.format();
        if kex_uses::Delta::parse(&text).as_ref() != Some(delta)
            || delta.ranks.len() != changed.files as usize
        {
            return Err(Error::Data("the index of uses cannot be published".into()));
        }
        let mut tags = vec![table, paths];
        if changed.files != 0 && !changed.shards.is_empty() {
            let (table, paths) = self.index(|writer| writer.uses_layer(changed))?;
            tags.push((kex_uses::DELTA_TAG, table));
            tags.push((kex_uses::DELTA_PATHS_TAG, paths));
        } else if changed.files != 0 {
            return Err(Error::Data(
                "changed files without names cannot be published".into(),
            ));
        }
        let files = self.index(|writer| writer.append(text.as_bytes()))?;
        tags.push((kex_uses::DELTA_FILES_TAG, files));
        Ok(tags)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Entry, Memory, Site};
    use kex_uses::{Builder, Delta, count};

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
            writer.uses(&builder.finish()).unwrap()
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

    /// Publishes `files` (sorted by path) as commit `commit`, with a full
    /// index or, given `base` (a commit and its files), one based on it.
    fn publish(
        writer: &mut Writer<Memory>,
        commit: &str,
        files: &[(&str, &str)],
        base: Option<(&str, &[(&str, &str)])>,
    ) {
        let mut entries = Vec::new();
        let (mut full, mut changed) = (Builder::new(), Builder::new());
        let mut delta = Delta::default();
        for (path, text) in files {
            let (kind, lines) = kex_format::text::classify(text.as_bytes(), false);
            let at = writer.append(text.as_bytes()).unwrap();
            entries.push(Entry {
                path: path.to_string(),
                at,
                lines,
                kind,
            });
            assert!(full.add(path, &count(text.as_bytes())));
            if let Some((_, old)) = base
                && !old.contains(&(*path, *text))
            {
                assert!(changed.add(path, &count(text.as_bytes())));
                delta
                    .ranks
                    .push(old.iter().filter(|o| o.0 < *path).count() as u32);
            }
        }
        let extra = match base {
            None => writer.uses(&full.finish()).unwrap(),
            Some((base, old)) => {
                delta.base_files = old.len() as u32;
                delta.gone = (0..old.len())
                    .filter(|&i| !files.contains(&old[i]))
                    .map(|i| i as u32)
                    .collect();
                writer.uses_delta(base, &delta, &changed.finish()).unwrap()
            }
        };
        writer.release("v", commit, &entries, &extra).unwrap();
    }

    /// Path, number of lines and the lines of one file that uses a name.
    type Answer = (String, u32, Vec<(u64, String)>);

    #[test]
    fn an_index_based_on_another_commit_answers_like_a_full_one() {
        const OLD: &[(&str, &str)] = &[
            ("a.c", "alpha beta\nbeta\n"),
            ("b.c", "beta gamma\n"),
            ("c.h", "gamma\ngamma delta\n"),
            ("d.S", "delta:\n"),
        ];
        const NEW: &[(&str, &str)] = &[
            ("0.c", "alpha\nomega\n"),
            ("a.c", "alpha beta\nbeta\n"),
            ("b.c", "beta\nbeta\nbeta epsilon\n"),
            ("b.h", "gamma\n"),
            ("d.S", "delta:\n"),
            ("e.c", "delta alpha\n"),
        ];
        const SAME: &str = "cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd";
        const GONE: &str = "efefefefefefefefefefefefefefefefefefefef";
        const FULL: &str = "0101010101010101010101010101010101010101";
        let mut writer = Writer::create(Memory::default(), 64).unwrap();
        publish(&mut writer, COMMIT, OLD, None);
        let before = writer.end();
        publish(&mut writer, SAME, OLD, Some((COMMIT, OLD)));
        // Nothing but the release's own tables and the short list of
        // changed files is added for an unchanged tree.
        let unchanged = writer.end() - before;
        publish(&mut writer, GONE, &OLD[..3], Some((COMMIT, OLD)));
        publish(&mut writer, FULL, NEW, None);
        publish(&mut writer, &"9".repeat(40), NEW, Some((COMMIT, OLD)));
        assert!(
            writer
                .uses_delta(SAME, &Delta::default(), &Builder::new().finish())
                .is_err()
        );
        let m = writer.finish().unwrap();
        let site = Site::open(&m).unwrap();

        let answers = |commit: &str, name: &str| -> Vec<Answer> {
            let r = site.release(commit).unwrap();
            let uses = r.uses().unwrap();
            uses.find(name)
                .unwrap()
                .into_iter()
                .map(|u| {
                    let path = uses.path(u.file).unwrap();
                    let lines = uses.lines(&path, name).unwrap();
                    assert_eq!(lines.len(), u.lines as usize, "{commit} {name} {path}");
                    (path, u.lines, lines)
                })
                .collect()
        };
        let based = site.release(&"9".repeat(40)).unwrap();
        assert!(based.uses().unwrap().is_delta());
        assert_eq!(based.uses().unwrap().files(), 6);
        assert!(!site.release(FULL).unwrap().uses().unwrap().is_delta());
        for name in [
            "alpha", "beta", "gamma", "delta", "epsilon", "omega", "zeta",
        ] {
            assert_eq!(
                answers(&"9".repeat(40), name),
                answers(FULL, name),
                "{name}"
            );
            assert_eq!(answers(SAME, name), answers(COMMIT, name), "{name}");
        }
        let paths = |commit: &str, name: &str| -> Vec<String> {
            answers(commit, name).into_iter().map(|a| a.0).collect()
        };
        assert_eq!(paths(&"9".repeat(40), "alpha"), ["0.c", "a.c", "e.c"]);
        assert_eq!(paths(&"9".repeat(40), "gamma"), ["b.h"]);
        assert_eq!(paths(GONE, "delta"), ["c.h"]);
        assert_eq!(site.release(GONE).unwrap().uses().unwrap().files(), 3);
        assert!(unchanged < 400, "{unchanged}");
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
