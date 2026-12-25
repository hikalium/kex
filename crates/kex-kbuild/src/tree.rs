//! The set of paths in one kernel tree and the text of its Makefiles.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::rc::Rc;

type Reader = Box<dyn Fn(&str) -> Option<String>>;

/// A kernel source tree: every path, plus file contents read on demand.
pub struct Tree {
    paths: BTreeSet<String>,
    dirs: HashSet<String>,
    /// The names directly inside each directory.
    children: HashMap<String, Vec<String>>,
    reader: Reader,
    cache: RefCell<HashMap<String, Option<Rc<str>>>>,
}

impl Tree {
    /// `paths` are relative to the root of the tree and use `/`. `reader`
    /// returns the text of a path, and is only called for Makefiles, Kbuild
    /// files and Kconfig files.
    pub fn new(
        paths: impl IntoIterator<Item = String>,
        reader: impl Fn(&str) -> Option<String> + 'static,
    ) -> Tree {
        let paths: BTreeSet<String> = paths.into_iter().collect();
        let mut dirs = HashSet::new();
        for path in &paths {
            let mut dir = path.as_str();
            while let Some((parent, _)) = dir.rsplit_once('/') {
                if !dirs.insert(parent.to_string()) {
                    break;
                }
                dir = parent;
            }
        }
        dirs.insert(String::new());
        let mut children: HashMap<String, Vec<String>> = HashMap::new();
        for path in paths.iter().chain(dirs.iter()).filter(|p| !p.is_empty()) {
            let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
            children
                .entry(parent.to_string())
                .or_default()
                .push(name.to_string());
        }
        Tree {
            paths,
            dirs,
            children,
            reader: Box::new(reader),
            cache: RefCell::new(HashMap::new()),
        }
    }

    /// Reads a checked-out tree from the file system.
    pub fn from_dir(root: &Path) -> io::Result<Tree> {
        let mut paths = Vec::new();
        let mut pending = vec![String::new()];
        while let Some(dir) = pending.pop() {
            for entry in std::fs::read_dir(root.join(&dir))? {
                let entry = entry?;
                let Ok(name) = entry.file_name().into_string() else {
                    continue;
                };
                let path = if dir.is_empty() {
                    name
                } else {
                    format!("{dir}/{name}")
                };
                if entry.file_type()?.is_dir() {
                    if path != ".git" {
                        pending.push(path);
                    }
                } else {
                    paths.push(path);
                }
            }
        }
        let root = root.to_path_buf();
        Ok(Tree::new(paths, move |path| {
            std::fs::read(root.join(path))
                .ok()
                .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        }))
    }

    /// Reads one revision of a Git repository without checking it out.
    pub fn from_git(git_dir: &Path, rev: &str) -> io::Result<Tree> {
        let git = || {
            let mut cmd = Command::new("git");
            cmd.arg("--no-replace-objects")
                .arg("--git-dir")
                .arg(git_dir);
            cmd
        };
        let listing = git()
            .args(["ls-tree", "-rz", "--name-only", rev])
            .output()?;
        if !listing.status.success() {
            return Err(io::Error::other(
                String::from_utf8_lossy(&listing.stderr).into_owned(),
            ));
        }
        let paths: Vec<String> = String::from_utf8_lossy(&listing.stdout)
            .split_terminator('\0')
            .map(str::to_string)
            .collect();
        // Load every Makefile and Kconfig file through one `cat-file` process.
        let wanted: Vec<String> = paths
            .iter()
            .filter(|path| {
                let name = path.rsplit('/').next().unwrap_or(path);
                ["Makefile", "Kbuild", "Kconfig"]
                    .iter()
                    .any(|prefix| name.starts_with(prefix))
            })
            .cloned()
            .collect();
        let mut child = git()
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut stdin = child.stdin.take().unwrap();
        let requests: String = wanted.iter().map(|p| format!("{rev}:{p}\n")).collect();
        let writer = std::thread::spawn(move || stdin.write_all(requests.as_bytes()));
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let mut texts = HashMap::new();
        for path in &wanted {
            let mut header = String::new();
            if stdout.read_line(&mut header)? == 0 {
                return Err(io::Error::other("git cat-file ended early"));
            }
            let mut fields = header.split_whitespace();
            let (Some(_), Some(kind), Some(size)) = (fields.next(), fields.next(), fields.next())
            else {
                continue; // "<name> missing"
            };
            let size: usize = size.parse().map_err(io::Error::other)?;
            let mut data = vec![0; size + 1];
            stdout.read_exact(&mut data)?;
            data.pop();
            if kind == "blob" {
                texts.insert(path.clone(), String::from_utf8_lossy(&data).into_owned());
            }
        }
        writer
            .join()
            .map_err(|_| io::Error::other("git writer"))??;
        if !child.wait()?.success() {
            return Err(io::Error::other("git cat-file failed"));
        }
        // The tree keeps what it has read, so a text is handed over once.
        let texts = RefCell::new(texts);
        let git_dir = git_dir.to_path_buf();
        let rev = rev.to_string();
        Ok(Tree::new(paths, move |path| {
            if let Some(text) = texts.borrow_mut().remove(path) {
                return Some(text);
            }
            let out = Command::new("git")
                .arg("--no-replace-objects")
                .arg("--git-dir")
                .arg(&git_dir)
                .args(["cat-file", "blob", &format!("{rev}:{path}")])
                .output()
                .ok()?;
            out.status
                .success()
                .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
        }))
    }

    pub fn has(&self, path: &str) -> bool {
        self.paths.contains(path)
    }

    pub fn is_dir(&self, dir: &str) -> bool {
        self.dirs.contains(dir)
    }

    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.paths.iter().map(String::as_str)
    }

    pub fn read(&self, path: &str) -> Option<Rc<str>> {
        if !self.has(path) {
            return None;
        }
        self.cache
            .borrow_mut()
            .entry(path.to_string())
            .or_insert_with(|| (self.reader)(path).map(Rc::from))
            .clone()
    }

    /// Files and directories matching a pattern in which `*` and `?` stand
    /// for characters other than `/`.
    pub fn glob(&self, pattern: &str) -> Vec<String> {
        // Walk one path component at a time, so the cost follows the
        // number of matches and not the size of the tree.
        if pattern.is_empty() {
            return Vec::new();
        }
        let mut found = vec![String::new()];
        for part in pattern.split('/') {
            let mut next = Vec::new();
            for dir in &found {
                let join = |name: &str| {
                    if dir.is_empty() {
                        name.to_string()
                    } else {
                        format!("{dir}/{name}")
                    }
                };
                if !part.contains(['*', '?']) {
                    let path = join(part);
                    if self.has(&path) || self.is_dir(&path) {
                        next.push(path);
                    }
                } else if let Some(names) = self.children.get(dir) {
                    next.extend(
                        names
                            .iter()
                            .filter(|name| glob_match(part.as_bytes(), name.as_bytes()))
                            .map(|name| join(name)),
                    );
                }
            }
            found = next;
        }
        found.sort();
        found
    }
}

/// Matches one path component, so neither side holds a `/`.
fn glob_match(pattern: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0, 0);
    // Where to resume when the text after the last `*` stops matching: the
    // pattern after that `*`, and the text it has not yet taken.
    let mut star = None;
    while t < text.len() {
        match pattern.get(p) {
            Some(b'*') => {
                p += 1;
                star = Some((p, t));
            }
            Some(&c) if c == b'?' || c == text[t] => {
                p += 1;
                t += 1;
            }
            _ => {
                let Some((after, taken)) = star else {
                    return false;
                };
                p = after;
                t = taken + 1;
                star = Some((after, t));
            }
        }
    }
    pattern[p..].iter().all(|&c| c == b'*')
}

/// Resolves `.` and `..` and removes repeated slashes.
pub fn normalize(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    parts.join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs_within_one_directory_level() {
        let tree = Tree::new(
            ["a/x.c", "a/y.c", "a/b/z.c", "a/x.h"].map(String::from),
            |_| None,
        );
        assert_eq!(tree.glob("a/*.c"), ["a/x.c", "a/y.c"]);
        assert_eq!(tree.glob("a/b"), ["a/b"]);
        assert_eq!(tree.glob("a/?"), ["a/b"]);
        assert!(tree.glob("a/missing").is_empty());
        assert!(tree.is_dir("a/b") && tree.is_dir(""));
    }

    #[test]
    fn globs_in_time_linear_in_the_pattern() {
        let name = "a".repeat(200);
        let tree = Tree::new([name.clone(), "b.c".to_string()], |_| None);
        assert!(tree.glob(&format!("{}b", "*a".repeat(40))).is_empty());
        assert_eq!(tree.glob(&"*".repeat(1_000_000)), [name.as_str(), "b.c"]);
        assert_eq!(tree.glob("*a*?"), [name.as_str()]);
        assert_eq!(tree.glob("?.?"), ["b.c"]);
        assert_eq!(tree.glob("*.c*"), ["b.c"]);
        assert!(tree.glob("b.c?").is_empty());
    }

    #[test]
    fn normalizes_relative_paths() {
        assert_eq!(normalize("./arch/x86/../arm64//lib/"), "arch/arm64/lib");
        assert_eq!(normalize("a/./b"), "a/b");
    }
}
