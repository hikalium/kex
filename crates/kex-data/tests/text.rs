//! Searches through the index must return exactly what scanning every file
//! returns, for any index options and any page size.

use kex_data::text::{Cursor, Hit, Page, TAG};
use kex_data::{Entry, Error, Memory, Site, Writer};
use kex_format::text::classify;
use kex_text::{Options, fold};
use std::sync::Mutex;

const COMMIT: &str = "adc218676eef25575469234709c2d87185ca223a";

/// Deterministic pseudo-random numbers, so failures reproduce.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self, below: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) as usize % below
    }
}

/// Files of C-like lines drawn from a small vocabulary, so that many grams
/// are common enough to be split when the options say so.
fn corpus() -> Vec<(String, bool, Vec<u8>)> {
    let words = [
        "schedule",
        "__schedule_loop",
        "task_struct",
        "do_sys_open",
        "do_sys_openat2",
        "sys_open",
        "int",
        "void",
        "struct",
        "return",
        "if",
        "(",
        ")",
        "{",
        "}",
        ";",
        "*/",
        "/*",
        "Schedule",
        "preempt_disable",
        "rq",
        "->",
        "=",
        "0",
        "  ",
        "\t",
        "é",
        "unlikely(!",
    ];
    let mut rng = Lcg(1);
    let mut files = Vec::new();
    for f in 0..60 {
        let mut text = String::new();
        for _ in 0..1 + rng.next(40) {
            for _ in 0..rng.next(7) {
                text.push_str(words[rng.next(words.len())]);
                if rng.next(3) > 0 {
                    text.push(' ');
                }
            }
            text.push_str(if rng.next(9) == 0 { "\r\n" } else { "\n" });
        }
        if rng.next(4) == 0 {
            text.push_str("no newline at the end */");
        }
        files.push((
            format!("dir{}/file{f:02}.c", f % 5),
            false,
            text.into_bytes(),
        ));
    }
    files.push(("binary".into(), false, b"schedule\0schedule".to_vec()));
    files.push(("empty".into(), false, Vec::new()));
    files.push(("latin1".into(), false, b"caf\xe9 schedule\n".to_vec()));
    files.push(("link".into(), true, b"dir0/schedule".to_vec()));
    files.sort();
    files
}

/// A store holding the corpus as release `v1` with its text index. The
/// chunks are small, so that objects cross chunk boundaries.
fn publish(options: Options) -> Memory {
    // Building is the slow part, so each set of options is built once.
    type Objects = Vec<(String, Vec<u8>)>;
    static BUILT: Mutex<Vec<(String, Objects)>> = Mutex::new(Vec::new());
    let mut built = BUILT.lock().unwrap();
    let key = format!("{options:?}");
    if !built.iter().any(|b| b.0 == key) {
        let files = corpus();
        let mut writer = Writer::create(Memory::default(), 4096).unwrap();
        let mut entries = Vec::new();
        for (path, link, bytes) in &files {
            let (kind, lines) = classify(bytes, *link);
            let at = writer.append(bytes).unwrap();
            entries.push(Entry {
                path: path.clone(),
                at,
                lines,
                kind,
            });
        }
        let index = kex_text::index(options, |add| {
            for ((_, _, bytes), entry) in files.iter().zip(&entries) {
                add(if kex_data::text::searched(entry.kind) {
                    bytes
                } else {
                    &[]
                });
            }
            Ok::<(), ()>(())
        })
        .unwrap();
        let extra = writer.text(COMMIT, &entries, &index).unwrap();
        writer.release("v1", COMMIT, &entries, &extra).unwrap();
        let store = writer.finish().unwrap();
        built.push((key.clone(), store.objects.into_iter().collect()));
    }
    let objects = &built.iter().find(|b| b.0 == key).unwrap().1;
    Memory {
        objects: objects.iter().cloned().collect(),
    }
}

fn search(
    store: &Memory,
    needle: &str,
    after: Option<Cursor>,
    limit: usize,
) -> Result<Page, Error> {
    let site = Site::open(store)?;
    let release = site.release("v1")?;
    release
        .text_index()?
        .search(&fold(needle).unwrap(), after, limit)
}

/// What a search must return: every matching line of every searched file.
fn scan(needle: &str) -> Vec<(String, usize)> {
    let needle = needle.to_ascii_lowercase();
    let mut found = Vec::new();
    for (path, _, bytes) in corpus() {
        if bytes.contains(&0) {
            continue;
        }
        for (n, line) in bytes.split(|&b| b == b'\n').enumerate() {
            let line = line.to_ascii_lowercase();
            if line.windows(needle.len()).any(|w| w == needle.as_bytes()) {
                found.push((path.clone(), n + 1));
            }
        }
    }
    found
}

fn all_pages(store: &Memory, needle: &str, limit: usize) -> Vec<Hit> {
    let mut hits = Vec::new();
    let mut after: Option<Cursor> = None;
    loop {
        let page = search(store, needle, after, limit).unwrap();
        assert!(page.hits.len() <= limit);
        hits.extend(page.hits);
        match page.next {
            Some(next) => {
                assert_ne!(Some(next), after, "{needle}: the cursor must advance");
                after = Some(next);
            }
            None => return hits,
        }
    }
}

fn needles() -> Vec<String> {
    let mut rng = Lcg(7);
    let mut needles: Vec<String> = [
        "schedule",
        "SCHEDULE",
        "do_sys_open",
        "sys_open",
        "chedule_l",
        "*/",
        " */",
        "rq",
        "q",
        "é",
        "no newline at the end */",
        "the end */",
        "absent_word",
        "sched ule",
        "  ",
        "\t\t",
        "unlikely(!",
        "openat2",
        "at2",
        "t2",
        "dir0/schedule",
        "caf",
        "struct task_struct",
        "zzz",
        "sys_openx",
        "do_sys_openat2 ",
        "(((",
        "ule",
    ]
    .map(String::from)
    .to_vec();
    // Substrings of real lines, and the same with one byte changed.
    for (path, _, bytes) in corpus() {
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        if !path.ends_with(".c") {
            continue;
        }
        for line in text.lines().filter(|l| l.is_ascii() && l.len() > 3).take(3) {
            let start = rng.next(line.len() - 2);
            let len = 1 + rng.next((line.len() - start).min(14));
            let piece = &line[start..start + len];
            needles.push(piece.into());
            let mut changed = piece.to_string().into_bytes();
            let at = rng.next(changed.len());
            changed[at] = b"axq_ ("[rng.next(6)];
            needles.push(String::from_utf8(changed).unwrap());
        }
    }
    needles
}

#[test]
fn every_search_returns_exactly_the_lines_a_full_scan_finds() {
    let options = [
        Options::default(),
        Options {
            common: 0,
            leaf: 1,
            longest: 8,
        },
        Options {
            common: 1,
            leaf: 3,
            longest: 5,
        },
        Options {
            common: 5,
            leaf: 7,
            longest: 8,
        },
        Options {
            common: 20,
            leaf: 512,
            longest: 4,
        },
    ];
    for options in options {
        let store = publish(options);
        for (n, needle) in needles().into_iter().enumerate() {
            let expected = scan(&needle);
            // One line per page is slow, so only the hand-picked needles get it.
            for limit in [1000, 7, 1].into_iter().take(if n < 28 { 3 } else { 2 }) {
                let hits = all_pages(&store, &needle, limit);
                let got: Vec<_> = hits.iter().map(|h| (h.path.clone(), h.line)).collect();
                assert_eq!(
                    got, expected,
                    "{needle:?} with {options:?}, {limit} per page"
                );
            }
        }
    }
}

#[test]
fn hits_carry_the_line_and_the_column_of_the_first_match() {
    let store = publish(Options::default());
    let hits = all_pages(&store, "CAF", 20);
    assert_eq!(hits.len(), 1);
    assert_eq!(
        hits[0],
        Hit {
            path: "latin1".into(),
            line: 1,
            column: 0,
            text: "caf\u{e9} schedule".into()
        }
    );
    let link = all_pages(&store, "dir0/sched", 20);
    assert_eq!((link[0].path.as_str(), link[0].column), ("link", 0));
}

#[test]
fn a_page_ends_at_its_limit_and_the_cursor_resumes_inside_a_file() {
    let store = publish(Options::default());
    let first = search(&store, "schedule", None, 3).unwrap();
    assert_eq!(first.hits.len(), 3);
    let next = first.next.expect("more lines match");
    let second = search(&store, "schedule", Some(next), 3).unwrap();
    let both = first.hits.iter().chain(&second.hits);
    let both: Vec<_> = both.map(|h| (h.path.clone(), h.line)).collect();
    assert_eq!(both, scan("schedule")[..6]);
    // The first page stops reading files once it is full.
    assert!(first.scanned < first.candidates);
}

#[test]
fn a_search_reads_only_what_the_needle_needs() {
    let store = publish(Options {
        common: 5,
        leaf: 16,
        longest: 8,
    });
    let chunks = store.objects.iter().filter(|o| o.0.starts_with("pack/"));
    let pack: u64 = chunks.map(|o| o.1.len() as u64).sum();
    let page = search(&store, "do_sys_openat2 rq", None, 20).unwrap();
    assert!(
        page.trace.index_bytes < pack / 20,
        "{} of {pack}",
        page.trace.index_bytes
    );
    assert!(page.candidates < 30, "{}", page.candidates);
    // A needle that the index rules out fetches no file at all.
    let none = search(&store, "absent_word", None, 20).unwrap();
    assert_eq!(
        (none.hits.len(), none.scanned, none.trace.file_bytes),
        (0, 0, 0)
    );
    assert_eq!(none.next, None);
}

#[test]
fn a_commit_without_a_text_index_is_not_found() {
    let store = Memory::publish(4096, &[("v1", COMMIT, &[("a.c", false, b"schedule\n")])]);
    assert!(matches!(
        search(&store, "schedule", None, 20),
        Err(Error::NotFound(_))
    ));
}

#[test]
fn damaged_indexes_are_data_errors_and_never_invent_lines() {
    let options = Options {
        common: 5,
        leaf: 16,
        longest: 8,
    };
    let good = publish(options);
    let expected = scan("schedule").len().min(20);
    assert_eq!(
        search(&good, "schedule", None, 20).unwrap().hits.len(),
        expected
    );

    let site = Site::open(&good).unwrap();
    let root = site.releases()[0]
        .extra
        .iter()
        .find(|e| e.0 == TAG)
        .unwrap()
        .1;
    let end = root.offset + root.packed;

    let mut missing = publish(options);
    missing
        .objects
        .remove(&format!("pack/{}", root.offset / 4096));
    assert!(matches!(
        search(&missing, "schedule", None, 20),
        Err(Error::Data(_))
    ));

    // Flipping any byte of the pack never panics and never invents hits.
    let mut tried = 0;
    for at in (0..end).step_by(end as usize / 400 + 1) {
        let mut damaged = publish(options);
        let chunk = damaged
            .objects
            .get_mut(&format!("pack/{}", at / 4096))
            .unwrap();
        // The last chunk of the source is short: the index starts in a
        // chunk of its own, and the offsets between the two hold nothing.
        let Some(byte) = chunk.get_mut((at % 4096) as usize) else {
            continue;
        };
        *byte ^= 0x55;
        if let Ok(page) = search(&damaged, "schedule", None, 20) {
            assert!(page.hits.len() <= expected);
            let has = |h: &Hit| h.text.to_ascii_lowercase().contains("schedule");
            assert!(page.hits.iter().all(has));
        }
        tried += 1;
    }
    assert!(tried > 300, "{tried}");
}

#[test]
fn needles_are_one_line_of_bounded_length() {
    assert_eq!(fold("AbC_é"), Some("abc_é".as_bytes().to_vec()));
    assert_eq!(fold(""), None);
    assert_eq!(fold("a\nb"), None);
    assert_eq!(fold(&"x".repeat(256)).map(|n| n.len()), Some(256));
    assert_eq!(fold(&"x".repeat(257)), None);
}

type Files = Vec<(String, bool, Vec<u8>)>;

/// The corpus some commits later: files changed, removed and added,
/// including before the first and after the last path of the base.
fn later() -> Files {
    let mut files = corpus();
    files.retain(|f| !matches!(f.0.as_str(), "binary" | "dir2/file07.c" | "link"));
    for (n, file) in files.iter_mut().enumerate() {
        if n % 9 == 3 {
            file.2
                .extend_from_slice(b"added line: do_sys_open schedule\n");
        }
        if n % 13 == 5 {
            file.2 = b"rewritten\nvoid __schedule_loop(void)\n".to_vec();
        }
    }
    let new = |path: &str, text: &str| (path.to_string(), false, text.as_bytes().to_vec());
    files.push(new("Aaa", "first of all: schedule\n"));
    files.push(new(
        "dir2/file07.c.rej",
        "takes the place of a removed file */\n",
    ));
    files.push(new("dir2/new.c", "task_struct schedule\nrq\n"));
    files.push(new("zzz", "last of all: SCHEDULE */"));
    files.push(("link".into(), false, b"dir0/schedule".to_vec()));
    files.sort();
    files
}

fn ids(files: &Files) -> Vec<(String, String)> {
    files.iter().map(|f| (id(f), f.0.clone())).collect()
}

fn borrow(rows: &[(String, String)]) -> Vec<(&str, &str)> {
    rows.iter().map(|(i, p)| (i.as_str(), p.as_str())).collect()
}

fn id(file: &(String, bool, Vec<u8>)) -> String {
    format!("{}{:?}", file.1, file.2)
}

/// A store with the corpus as `v1`, with a full index, and `later` as
/// `v2`, indexed as its difference from `v1`.
fn publish_pair(options: Options, later: &Files) -> Memory {
    let base = corpus();
    let mut writer = Writer::create(Memory::default(), 4096).unwrap();
    let mut stored = std::collections::BTreeMap::new();
    let mut entries = |writer: &mut Writer<Memory>, files: &Files| -> Vec<Entry> {
        let entry = |f: &(String, bool, Vec<u8>)| {
            let (kind, lines) = classify(&f.2, f.1);
            let at = *stored
                .entry(id(f))
                .or_insert_with(|| writer.append(&f.2).unwrap());
            Entry {
                path: f.0.clone(),
                at,
                lines,
                kind,
            }
        };
        files.iter().map(entry).collect()
    };
    let build = |files: &[&(String, bool, Vec<u8>)]| {
        kex_text::index(options, |add| {
            for (_, link, bytes) in files {
                let kind = classify(bytes, *link).0;
                add(if kex_data::text::searched(kind) {
                    bytes
                } else {
                    &[]
                });
            }
            Ok::<(), ()>(())
        })
        .unwrap()
    };
    let old = entries(&mut writer, &base);
    let extra = writer
        .text(COMMIT, &old, &build(&base.iter().collect::<Vec<_>>()))
        .unwrap();
    writer.release("v1", COMMIT, &old, &extra).unwrap();

    let (old_ids, new_ids) = (ids(&base), ids(later));
    let (delta, changed) = kex_data::text::Delta::between(&borrow(&old_ids), &borrow(&new_ids));
    let new = entries(&mut writer, later);
    let changed_files: Vec<_> = changed.iter().map(|&f| &later[f]).collect();
    let changed_entries: Vec<Entry> = changed.iter().map(|&f| new[f].clone()).collect();
    let built = build(&changed_files);
    let extra = writer
        .text_delta(COMMIT, LATER, &delta, &changed_entries, &built)
        .unwrap();
    writer.release("v2", LATER, &new, &extra).unwrap();
    writer.finish().unwrap()
}

const LATER: &str = "ffc253263a1375a65fa6c9f62a893e9767fbebfa";

fn scan_in(files: &Files, needle: &str) -> Vec<(String, usize)> {
    let needle = needle.to_ascii_lowercase();
    let mut found = Vec::new();
    for (path, _, bytes) in files {
        if bytes.contains(&0) {
            continue;
        }
        for (n, line) in bytes.split(|&b| b == b'\n').enumerate() {
            let line = line.to_ascii_lowercase();
            if line.windows(needle.len()).any(|w| w == needle.as_bytes()) {
                found.push((path.clone(), n + 1));
            }
        }
    }
    found
}

fn all_pages_of(store: &Memory, rev: &str, needle: &str, limit: usize) -> Vec<(String, usize)> {
    let site = Site::open(store).unwrap();
    let release = site.release(rev).unwrap();
    let index = release.text_index().unwrap();
    let folded = fold(needle).unwrap();
    let mut hits = Vec::new();
    let mut after: Option<Cursor> = None;
    loop {
        // The cursor survives being printed and read back.
        let resumed = after.map(|c| c.to_string().parse().unwrap());
        let page = index.search(&folded, resumed, limit).unwrap();
        assert!(page.hits.len() <= limit);
        hits.extend(page.hits.into_iter().map(|h| (h.path, h.line)));
        match page.next {
            Some(next) => {
                assert_ne!(Some(next), after, "{needle}: the cursor must advance");
                after = Some(next);
            }
            None => return hits,
        }
    }
}

#[test]
fn an_index_laid_over_a_base_finds_what_a_scan_of_the_later_commit_finds() {
    let files = later();
    for options in [
        Options::default(),
        Options {
            common: 3,
            leaf: 5,
            longest: 6,
        },
    ] {
        let store = publish_pair(options, &files);
        for (n, needle) in needles()
            .into_iter()
            .chain([
                "rewritten".into(),
                "first of all".into(),
                "added line".into(),
                "takes the place".into(),
            ])
            .enumerate()
        {
            for limit in [1000, 5, 1].into_iter().take(if n < 28 { 3 } else { 2 }) {
                let got = all_pages_of(&store, "v2", &needle, limit);
                assert_eq!(
                    got,
                    scan_in(&files, &needle),
                    "{needle:?}, {limit} per page"
                );
            }
            // The base commit still reads as it was published.
            let got = all_pages_of(&store, "v1", &needle, 1000);
            assert_eq!(got, scan(&needle), "{needle:?} in the base");
        }
    }
}

#[test]
fn a_commit_that_only_lost_files_shares_the_whole_base_index() {
    let mut files = corpus();
    files.retain(|f| !f.0.starts_with("dir3/") && f.0 != "latin1");
    let store = publish_pair(Options::default(), &files);
    let site = Site::open(&store).unwrap();
    let row = &site.releases().iter().find(|r| r.name == "v2").unwrap();
    assert!(row.extra.iter().all(|e| e.0 != kex_data::text::DELTA_TAG));
    for needle in ["schedule", "caf", "rq", "absent_word"] {
        let got = all_pages_of(&store, "v2", needle, 7);
        assert_eq!(got, scan_in(&files, needle), "{needle}");
    }
}

#[test]
fn cursors_are_read_back_only_in_the_form_they_are_printed() {
    for good in ["0:0", "12:345", "+7:0"] {
        assert_eq!(good.parse::<Cursor>().unwrap().to_string(), good);
    }
    for bad in [
        "", "1", ":", "1:", "+:1", "-1:2", "1:+2", "++1:2", "1:2:3", "a:1",
    ] {
        assert!(bad.parse::<Cursor>().is_err(), "{bad}");
    }
}
