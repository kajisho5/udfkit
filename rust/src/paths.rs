//! POSIX path handling as Python's `posixpath` does it (`join`, `normpath`,
//! `abspath`, `realpath`, `basename`), on the bytes of a path, so the paths
//! the writers print and compare are the ones the Python package prints.

use std::collections::HashMap;
use std::path::PathBuf;

use crate::pystr::{os_bytes, os_from_bytes};

/// A path given as bytes, for the file system calls.
pub fn os(p: &[u8]) -> PathBuf {
    PathBuf::from(os_from_bytes(p.to_vec()))
}

/// `os.path.join(a, b)`.
pub fn join(a: &[u8], b: &[u8]) -> Vec<u8> {
    if b.first() == Some(&b'/') {
        return b.to_vec();
    }
    let mut out = a.to_vec();
    if !(a.is_empty() || a.ends_with(b"/")) {
        out.push(b'/');
    }
    out.extend_from_slice(b);
    out
}

/// `os.path.split(p)`.
pub fn split(p: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let i = p.iter().rposition(|&c| c == b'/').map_or(0, |i| i + 1);
    let (mut head, tail) = (p[..i].to_vec(), p[i..].to_vec());
    if !head.is_empty() && !head.iter().all(|&c| c == b'/') {
        while head.last() == Some(&b'/') {
            head.pop();
        }
    }
    (head, tail)
}

/// `os.path.basename(p)`.
pub fn basename(p: &[u8]) -> &[u8] {
    let i = p.iter().rposition(|&c| c == b'/').map_or(0, |i| i + 1);
    &p[i..]
}

/// `os.path.normpath(p)`.
pub fn normpath(p: &[u8]) -> Vec<u8> {
    if p.is_empty() {
        return b".".to_vec();
    }
    let mut initial = if p.starts_with(b"/") { 1 } else { 0 };
    if initial == 1 && p.starts_with(b"//") && !p.starts_with(b"///") {
        initial = 2;
    }
    let mut comps: Vec<&[u8]> = Vec::new();
    for comp in p.split(|&c| c == b'/') {
        if comp.is_empty() || comp == b"." {
            continue;
        }
        if comp != b".." || (initial == 0 && comps.is_empty())
            || comps.last().is_some_and(|l| *l == b"..")
        {
            comps.push(comp);
        } else if !comps.is_empty() {
            comps.pop();
        }
    }
    let mut out = vec![b'/'; initial];
    out.extend_from_slice(&comps.join(&b'/'));
    if out.is_empty() {
        out.push(b'.');
    }
    out
}

/// The current directory (`os.getcwd()`).
pub fn getcwd() -> Vec<u8> {
    std::env::current_dir().map(|p| os_bytes(p.as_os_str())).unwrap_or_else(|_| b"/".to_vec())
}

/// `os.path.abspath(p)`.
pub fn abspath(p: &[u8]) -> Vec<u8> {
    if p.starts_with(b"/") {
        normpath(p)
    } else {
        normpath(&join(&getcwd(), p))
    }
}

/// `os.path.realpath(p)` (not strict: a part that does not exist is kept as it is).
pub fn realpath(p: &[u8]) -> Vec<u8> {
    let mut seen = HashMap::new();
    let (path, _) = join_realpath(Vec::new(), p, &mut seen);
    abspath(&path)
}

fn is_link(p: &[u8]) -> bool {
    std::fs::symlink_metadata(os(p)).map(|m| m.file_type().is_symlink()).unwrap_or(false)
}

fn join_realpath(mut path: Vec<u8>, rest: &[u8], seen: &mut HashMap<Vec<u8>, Option<Vec<u8>>>)
                 -> (Vec<u8>, bool) {
    let mut rest = rest;
    if rest.starts_with(b"/") {
        rest = &rest[1..];
        path = b"/".to_vec();
    }
    while !rest.is_empty() {
        let (name, tail) = match rest.iter().position(|&c| c == b'/') {
            Some(i) => (&rest[..i], &rest[i + 1..]),
            None => (rest, &rest[rest.len()..]),
        };
        rest = tail;
        if name.is_empty() || name == b"." {
            continue;
        }
        if name == b".." {
            if !path.is_empty() {
                let (head, last) = split(&path);
                path = head;
                if last == b".." {
                    path = join(&join(&path, b".."), b"..");
                }
            } else {
                path = b"..".to_vec();
            }
            continue;
        }
        let newpath = join(&path, name);
        if !is_link(&newpath) {
            path = newpath;
            continue;
        }
        if let Some(known) = seen.get(&newpath) {
            match known {
                Some(resolved) => {
                    path = resolved.clone();
                    continue;
                }
                None => return (join(&newpath, rest), false),
            }
        }
        seen.insert(newpath.clone(), None);
        let target = match std::fs::read_link(os(&newpath)) {
            Ok(t) => os_bytes(t.as_os_str()),
            Err(_) => {
                path = newpath;
                continue;
            }
        };
        let (resolved, ok) = join_realpath(path, &target, seen);
        if !ok {
            return (join(&resolved, rest), false);
        }
        seen.insert(newpath, Some(resolved.clone()));
        path = resolved;
    }
    (path, true)
}


/// One entry of a directory, as `os.scandir` gives it.
pub struct DirEntry {
    pub name: crate::pystr::PyStr,
    /// `os.path.join(directory, name)`.
    pub path: Vec<u8>,
    /// `entry.is_dir()` / `entry.is_file()` (both follow symbolic links).
    pub is_dir: bool,
    pub is_file: bool,
    /// `entry.stat().st_size`.
    pub size: u64,
}

/// `sorted(os.scandir(path), key=lambda e: e.name)`.
pub fn scandir_sorted(path: &[u8]) -> std::io::Result<Vec<DirEntry>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(os(path))? {
        let entry = entry?;
        let raw = os_bytes(&entry.file_name());
        let full = join(path, &raw);
        let meta = std::fs::metadata(os(&full));
        let (is_dir, is_file, size) = match &meta {
            Ok(m) => (m.is_dir(), m.is_file(), m.len()),
            Err(_) => (false, false, 0),
        };
        out.push(DirEntry { name: crate::pystr::PyStr::from_bytes(&raw), path: full, is_dir,
                            is_file, size });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// `os.path.isdir(p)`.
pub fn isdir(p: &[u8]) -> bool {
    std::fs::metadata(os(p)).map(|m| m.is_dir()).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normpath_like_python() {
        for (p, want) in [("", "."), ("/", "/"), ("//", "//"), ("///", "/"), ("a/./b/", "a/b"),
                          ("a/../..", ".."), ("/../a", "/a"), ("//a//b/../c", "//a/c"),
                          ("../../a", "../../a"), ("a/..", ".")] {
            assert_eq!(normpath(p.as_bytes()), want.as_bytes(), "{p}");
        }
        assert_eq!(join(b"a", b"b"), b"a/b");
        assert_eq!(join(b"a/", b"b"), b"a/b");
        assert_eq!(join(b"a", b"/b"), b"/b");
        assert_eq!(join(b"", b"b"), b"b");
        assert_eq!(split(b"/a/b//c"), (b"/a/b".to_vec(), b"c".to_vec()));
        assert_eq!(split(b"//c"), (b"//".to_vec(), b"c".to_vec()));
        assert_eq!(basename(b"/x/d.iso"), b"d.iso");
    }
}
