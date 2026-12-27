//! Paths that a file writes: the file an `#include` names, and a file or a
//! directory that a comment, a document or a build file points to.

use crate::catalog::{Catalog, Entry};
use crate::source::Text;

/// What a written path names in a commit.
pub enum Found<'a> {
    /// Listings to fetch before the answer is known.
    Need(Vec<String>),
    /// The file, or every file that it may be, depending on the architecture.
    Files(Vec<&'a Entry>),
    /// A directory, whose listing and those above it are loaded.
    Dir(Text),
    Nothing,
}

/// `rel` as seen from the directory `dir`, without `.` and `..`. `None`
/// when it leaves the tree.
fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

fn join(dir: &str, rel: &str) -> Option<String> {
    let mut parts: Vec<&str> = dir.split('/').filter(|p| !p.is_empty()).collect();
    for part in rel.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// Where the path `text` may lead from the file `from`, the likeliest place
/// first. `kind` is `<` or `"` for the path of an include directive, and a
/// space for a path in other text, which starts at the root of the tree or
/// at the directory of the file.
///
/// An include is looked up the way the kernel build does it: for `"`, beside
/// the file first; under tools/, in the headers that tools/ keeps; then in
/// the headers of the architecture of the file and the generic ones, the
/// kernel's own before the ones exported to user space; and `asm/` of an
/// architecture at last in `asm-generic/`, which the build falls back to.
fn places(from: &str, kind: char, text: &str) -> Vec<String> {
    let dir = parent(from);
    let mut places = Vec::new();
    if kind == ' ' {
        places.extend(join("", text));
    }
    if kind != '<' {
        places.extend(join(dir, text));
    }
    if kind != ' ' {
        let arch = from.strip_prefix("arch/").and_then(|p| p.split('/').next());
        let arch = arch.map(|arch| format!("arch/{arch}/include"));
        let tools = from.starts_with("tools/").then(|| "tools/include".into());
        for uapi in ["", "/uapi"] {
            for base in [&tools, &arch, &Some("include".into())] {
                let base = base.iter();
                places.extend(base.filter_map(|base| join(&format!("{base}{uapi}"), text)));
            }
        }
        if let Some(rest) = text.strip_prefix("asm/").filter(|_| arch.is_some()) {
            places.extend(join("include/asm-generic", rest));
            places.extend(join("include/uapi/asm-generic", rest));
        }
    }
    places
}

/// The file or directory that `text` names in the file `from`; see [`places`].
/// The header that `<asm/…>` names in a file of no architecture depends on
/// the one the kernel is built for: there, every such header is found.
pub fn find<'a>(index: &'a Catalog, from: &str, kind: char, text: &str) -> Found<'a> {
    for place in places(from, kind, text) {
        // The listing of a directory that does not exist is never asked for.
        if let Some(want) = index.dir_want(parent(&place)) {
            return Found::Need(vec![want]);
        }
        if let Some(entry) = index.file(&place) {
            return Found::Files(vec![entry]);
        }
        let named = kind == ' ' && !place.is_empty();
        if let Some(dir) = index.directory(&place).filter(|_| named) {
            return match index.missing(&format!("{dir}/")) {
                Some(wants) if !wants.is_empty() => Found::Need(wants),
                _ => Found::Dir(dir),
            };
        }
    }
    let rest = text.strip_prefix("asm/").filter(|_| kind != ' ');
    let Some(rest) = rest.filter(|_| !from.starts_with("arch/")) else {
        return Found::Nothing;
    };
    let headers = index.directories().filter(|dir| {
        let arch = dir.starts_with("arch/")
            && (dir.ends_with("/include/asm") || dir.ends_with("/include/uapi/asm"));
        arch || matches!(*dir, "include/asm-generic" | "include/uapi/asm-generic")
    });
    let places: Vec<String> = headers.filter_map(|dir| join(dir, rest)).collect();
    let wants: Vec<String> = places
        .iter()
        .filter_map(|place| index.dir_want(parent(place)))
        .collect();
    if !wants.is_empty() {
        return Found::Need(wants);
    }
    let files: Vec<&Entry> = places.iter().filter_map(|p| index.file(p)).collect();
    if files.is_empty() {
        Found::Nothing
    } else {
        Found::Files(files)
    }
}
