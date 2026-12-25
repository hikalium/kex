//! What the index builders share: running Git on a repository, reading
//! their arguments and compressing the shards they write.

use kex_history::index::full_id;
use miniz_oxide::deflate::compress_to_vec_zlib;
use miniz_oxide::inflate::decompress_to_vec_zlib_with_limit;
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;

pub fn other(message: impl Into<String>) -> io::Error {
    io::Error::other(message.into())
}

/// The value after each of `names` among the arguments of the process, in
/// the order of `names`. Every argument is a name followed by its value.
pub fn values<const N: usize>(names: [&str; N]) -> Result<[Option<String>; N], String> {
    read_values(names, std::env::args().skip(1))
}

fn read_values<const N: usize>(
    names: [&str; N],
    mut words: impl Iterator<Item = String>,
) -> Result<[Option<String>; N], String> {
    let mut found = [const { None }; N];
    while let Some(word) = words.next() {
        let at = names
            .iter()
            .position(|n| *n == word)
            .ok_or_else(|| format!("unknown argument {word}"))?;
        found[at] = Some(
            words
                .next()
                .ok_or_else(|| format!("{word} needs a value"))?,
        );
    }
    Ok(found)
}

/// Git on the bare repository or `.git` directory `repo`, reading the
/// objects as they are stored.
pub fn git(repo: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("--no-replace-objects").arg("--git-dir").arg(repo);
    cmd
}

/// Runs a Git command and returns the bytes it printed.
pub fn output(mut cmd: Command) -> io::Result<Vec<u8>> {
    let out = cmd.stderr(Stdio::inherit()).output()?;
    if !out.status.success() {
        return Err(other(format!("{cmd:?} failed")));
    }
    Ok(out.stdout)
}

/// Runs a Git command and returns the text it printed.
pub fn text(cmd: Command) -> io::Result<String> {
    let what = format!("{cmd:?}");
    String::from_utf8(output(cmd)?).map_err(|_| other(format!("{what}: output is not UTF-8")))
}

/// Feeds `input` to a Git command while `read` consumes what it prints.
pub fn pipe<T>(
    mut cmd: Command,
    input: Vec<u8>,
    read: impl FnOnce(&mut dyn BufRead) -> io::Result<T>,
) -> io::Result<T> {
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    let mut stdin = child.stdin.take().expect("piped");
    let writer = thread::spawn(move || stdin.write_all(&input));
    let mut out = BufReader::with_capacity(1 << 20, child.stdout.take().expect("piped"));
    let result = read(&mut out);
    if result.is_err() {
        let _ = child.kill();
    }
    // A command that still prints must not wait for a reader that is gone.
    drop(out);
    let status = child.wait()?;
    let wrote = writer.join().map_err(|_| other("writer panicked"))?;
    let value = result?;
    // A command that failed also closed its input: its failure says more.
    if !status.success() {
        return Err(other(format!("{cmd:?} failed")));
    }
    wrote?;
    Ok(value)
}

/// The full ID of the commit that `rev` names in `repo`.
pub fn commit_id(repo: &Path, rev: &str) -> io::Result<String> {
    let mut cmd = git(repo);
    cmd.args(["rev-parse", "--verify", "--quiet", "--end-of-options"])
        .arg(format!("{rev}^{{commit}}"));
    let id = text(cmd)
        .map_err(|_| other(format!("{rev} does not name a commit")))?
        .trim()
        .to_string();
    if !full_id(&id) {
        return Err(other(format!("{rev} resolves to {id:?}")));
    }
    Ok(id)
}

/// Compresses a shard and checks that it reads back.
pub fn zlib(text: &str) -> io::Result<Vec<u8>> {
    let packed = compress_to_vec_zlib(text.as_bytes(), 9);
    let back = decompress_to_vec_zlib_with_limit(&packed, text.len());
    if back.ok().as_deref() != Some(text.as_bytes()) {
        return Err(other("a shard does not decompress to its text"));
    }
    Ok(packed)
}

/// `pack` of every text, in order, computed on every processor.
pub fn compress(
    texts: &[&str],
    pack: impl Fn(&str) -> io::Result<Vec<u8>> + Sync,
) -> io::Result<Vec<Vec<u8>>> {
    let workers = thread::available_parallelism().map_or(1, |n| n.get());
    let chunk = texts.len().div_ceil(workers).max(1);
    let pack = &pack;
    let packed: Vec<io::Result<Vec<Vec<u8>>>> = thread::scope(|scope| {
        let handles: Vec<_> = texts
            .chunks(chunk)
            .map(|part| scope.spawn(move || part.iter().map(|text| pack(text)).collect()))
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or_else(|_| Err(other("worker panicked"))))
            .collect()
    });
    let mut all = Vec::with_capacity(texts.len());
    for part in packed {
        all.extend(part?);
    }
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_are_names_followed_by_values() {
        let words = |text: &str| text.split(' ').map(String::from).collect::<Vec<_>>();
        let read = |text: &str| read_values(["--a", "--b"], words(text).into_iter());
        assert_eq!(
            read("--b 2 --a 1"),
            Ok([Some("1".into()), Some("2".into())])
        );
        assert_eq!(read("--b --a"), Ok([None, Some("--a".into())]));
        assert_eq!(read("--c 1"), Err("unknown argument --c".into()));
        assert_eq!(read("--a"), Err("--a needs a value".into()));
    }

    #[test]
    fn texts_are_compressed_in_order() {
        let texts: Vec<String> = (0..100).map(|n| format!("shard {n}\n").repeat(n)).collect();
        let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
        let packed = compress(&texts, zlib).unwrap();
        for (text, packed) in texts.iter().zip(&packed) {
            let back = decompress_to_vec_zlib_with_limit(packed, text.len()).unwrap();
            assert_eq!(back, text.as_bytes());
        }
        assert!(compress(&texts, |_| Err(other("no"))).is_err());
        assert!(compress(&[], zlib).unwrap().is_empty());
    }
}
