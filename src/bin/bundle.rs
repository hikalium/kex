use miniz_oxide::{deflate::compress_to_vec_zlib, inflate::decompress_to_vec_zlib};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::Instant;

const REV: &str = "adc218676eef25575469234709c2d87185ca223a";
const REPO: &str = "target/linux.git";
const OUT: &str = "target/site/v6.12";

fn git() -> Command {
    let mut cmd = Command::new("git");
    cmd.args(["--no-replace-objects", "--git-dir", REPO]);
    cmd
}

fn fetch() -> io::Result<()> {
    if !Path::new(REPO).exists()
        && !Command::new("git")
            .args(["init", "--bare", "-q", REPO])
            .status()?
            .success()
    {
        return Err(io::Error::other("cannot initialize Linux cache"));
    }
    if !git().args(["cat-file", "-e", REV]).status()?.success() {
        let start = Instant::now();
        if !git()
            .args([
                "fetch",
                "--depth=1",
                "--no-tags",
                "https://github.com/torvalds/linux.git",
                REV,
            ])
            .status()?
            .success()
        {
            return Err(io::Error::other("fetch Linux v6.12 failed"));
        }
        println!("Fetched {REV} in {:.3}s", start.elapsed().as_secs_f64());
    }
    if !git()
        .args(["update-ref", "refs/heads/v6.12", REV])
        .status()?
        .success()
    {
        return Err(io::Error::other("cannot pin Linux v6.12"));
    }
    Ok(())
}

fn main() -> io::Result<()> {
    fetch()?;
    let start = Instant::now();
    let tree = git().args(["ls-tree", "-rz", REV]).output()?;
    if !tree.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&tree.stderr).into_owned(),
        ));
    }
    let listing = String::from_utf8(tree.stdout).map_err(io::Error::other)?;
    let mut entries = Vec::new();
    let mut ids = String::new();
    for row in listing.split_terminator('\0') {
        let (info, path) = row.split_once('\t').unwrap();
        let (mode, id) = info.split_once(" blob ").unwrap();
        assert!(matches!(mode, "100644" | "100755" | "120000"));
        assert!(
            path.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/._-,+ ".contains(&b))
        );
        entries.push((path, id, mode));
        ids.push_str(id);
        ids.push('\n');
    }
    assert_eq!(entries.len(), 86680);
    let mut batch = git()
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut stdin = batch.stdin.take().unwrap();
    let writer = thread::spawn(move || stdin.write_all(ids.as_bytes()));
    let mut input = BufReader::new(batch.stdout.take().unwrap());
    let out = Path::new(OUT);
    fs::create_dir_all(out)?;
    let mut pack = BufWriter::new(File::create(out.join("source.tmp"))?);
    let mut index = format!("{REV}\n");
    let mut offset = 0;
    let mut raw_bytes = 0;
    let mut binary = 0;
    let mut header = String::new();
    let mut raw = Vec::new();
    for (path, id, mode) in &entries {
        header.clear();
        input.read_line(&mut header)?;
        let size = header
            .trim_end()
            .strip_prefix(&format!("{id} blob "))
            .ok_or_else(|| io::Error::other(format!("bad Git object for {path}")))?
            .parse::<usize>()
            .map_err(io::Error::other)?;
        raw.resize(size + 1, 0);
        input.read_exact(&mut raw)?;
        assert_eq!(raw.pop(), Some(b'\n'));
        let (kind, lines) = if raw.contains(&0) {
            binary += 1;
            ("hex", size.div_ceil(16))
        } else {
            let kind = if *mode == "120000" {
                "link"
            } else if raw.is_empty() {
                "empty"
            } else if std::str::from_utf8(&raw).is_err() {
                "bytes"
            } else {
                "text"
            };
            (kind, raw.split_inclusive(|&b| b == b'\n').count().max(1))
        };
        let compressed = compress_to_vec_zlib(&raw, 6);
        if decompress_to_vec_zlib(&compressed).ok().as_deref() != Some(raw.as_slice()) {
            return Err(io::Error::other(format!("compression failed: {path}")));
        }
        pack.write_all(&compressed)?;
        index.push_str(&format!(
            "{path}\t{offset} {} {size} {lines} {kind}\n",
            compressed.len()
        ));
        offset += compressed.len();
        raw_bytes += size;
    }
    writer.join().unwrap()?;
    if !batch.wait()?.success() {
        return Err(io::Error::other("git cat-file failed"));
    }
    pack.flush()?;
    let catalog = compress_to_vec_zlib(index.as_bytes(), 6);
    fs::write(out.join("index.tmp"), &catalog)?;
    fs::rename(out.join("source.tmp"), out.join("source.pack"))?;
    fs::rename(out.join("index.tmp"), out.join("index.z"))?;
    println!(
        "Linux v6.12: {} files ({binary} binary), {raw_bytes} bytes raw; {offset} pack + {} index = {} bytes in {:.3}s",
        entries.len(),
        catalog.len(),
        offset + catalog.len(),
        start.elapsed().as_secs_f64()
    );
    Ok(())
}
