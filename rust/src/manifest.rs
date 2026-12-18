//! The checksum manifest of an image, and reading an image back against it
//! (Python: `udfkit.manifest`). Two files are written beside `disc.iso`:
//! `disc.iso.sha256` (`<hex>  disc.iso`, as `sha256sum -c` reads it) and
//! `disc.iso.manifest.json` (the image's size and SHA-256, and every file's
//! path, first sector, size and SHA-256, read back from the image).

use std::fs::File;
use std::io::{Read, Write};
use std::sync::mpsc;
use std::sync::Arc;

use crate::error::{oserror_str, strerror, udf, udf_hint, uncaught_os, Error, Result};
use crate::json::{decode_utf8, loads, universal_newlines, Value};
use crate::paths;
use crate::pystr::{is_space, PyStr};
use crate::sha256::Sha256;
use crate::udf::{CHUNK, SECTOR};

pub const FORMAT: &str = "udfkit-manifest/1";

pub fn sha256_path(image: &[u8]) -> Vec<u8> {
    [image, b".sha256"].concat()
}

pub fn manifest_path(image: &[u8]) -> Vec<u8> {
    [image, b".manifest.json"].concat()
}

/// Read `image` once: (bytes read, image SHA-256, SHA-256 of each span).
/// `spans` are (first sector, bytes) and may lie anywhere.
fn hash_pass(image: &[u8], spans: &[(i128, i128)]) -> Result<(u64, String, Vec<String>)> {
    let fail = |e: &std::io::Error| {
        Error::Udf(crate::error::UdfError::new(format!("cannot read {}: {}",
                                                       PyStr::from_bytes(image), strerror(e))))
    };
    let mut order: Vec<usize> = (0..spans.len()).collect();
    let bounds: Vec<(i128, i128)> = spans.iter()
        .map(|&(s, n)| (s * SECTOR as i128, s * SECTOR as i128 + n)).collect();
    order.sort_by_key(|&i| bounds[i]);
    let mut f = File::open(paths::os(image)).map_err(|e| fail(&e))?;

    // the whole image is hashed on another thread while this one reads the
    // chunks and hashes the files' spans
    let (tx, rx) = mpsc::sync_channel::<Arc<Vec<u8>>>(4);
    let whole = std::thread::spawn(move || {
        let mut h = Sha256::new();
        for chunk in rx {
            h.update(&chunk);
        }
        h.hexdigest()
    });
    let mut digests: Vec<Sha256> = vec![Sha256::new(); spans.len()];
    let (mut active, mut nxt, mut pos): (Vec<usize>, usize, i128) = (Vec::new(), 0, 0);
    let result = (|| -> Result<()> {
        loop {
            let mut chunk = Vec::with_capacity(CHUNK);
            (&mut f).take(CHUNK as u64).read_to_end(&mut chunk).map_err(|e| fail(&e))?;
            if chunk.is_empty() {
                return Ok(());
            }
            let chunk = Arc::new(chunk);
            let end = pos + chunk.len() as i128;
            let _ = tx.send(Arc::clone(&chunk));
            while nxt < order.len() && bounds[order[nxt]].0 < end {
                active.push(order[nxt]);
                nxt += 1;
            }
            for &i in &active {
                let (start, stop) = bounds[i];
                let (lo, hi) = (start.max(pos), stop.min(end));
                if lo < hi {
                    digests[i].update(&chunk[(lo - pos) as usize..(hi - pos) as usize]);
                }
            }
            active.retain(|&i| bounds[i].1 > end);
            pos = end;
        }
    })();
    drop(tx);
    let whole = whole.join().expect("hash thread");
    result?;
    Ok((pos as u64, whole, digests.into_iter().map(Sha256::hexdigest).collect()))
}

/// Write `image`.sha256 and `image`.manifest.json beside `image`.
/// `extents` are a writer's (path, first sector, bytes). Returns the two
/// paths written.
pub fn write_manifest(image: &[u8], extents: &[(PyStr, u64, u64)]) -> Result<(Vec<u8>, Vec<u8>)> {
    let image = paths::abspath(image);
    let spans: Vec<(i128, i128)> = extents.iter().map(|(_, s, n)| (*s as i128, *n as i128)).collect();
    let (size, whole, digests) = hash_pass(&image, &spans)?;
    for (path, sector, n) in extents {
        if sector * SECTOR + n > size {
            return udf(format!("{} ends past the end of {}", path, PyStr::from_bytes(&image)));
        }
    }
    let name = PyStr::from_bytes(paths::basename(&image));
    let mut order: Vec<usize> = (0..extents.len()).collect();
    order.sort_by(|&a, &b| (extents[a].1, &extents[a].0).cmp(&(extents[b].1, &extents[b].0)));
    let files = order.iter().map(|&i| {
        let (path, sector, n) = &extents[i];
        Value::Obj(vec![
            ("path".into(), Value::str(path.to_string_lossy())),
            ("sector".into(), Value::Int(*sector as i128)),
            ("bytes".into(), Value::Int(*n as i128)),
            ("sha256".into(), Value::str(digests[i].as_str())),
        ])
    }).collect();
    let doc = Value::Obj(vec![
        ("format".into(), Value::str(FORMAT)),
        ("image".into(), Value::str(name.to_string_lossy())),
        ("bytes".into(), Value::Int(size as i128)),
        ("sha256".into(), Value::str(whole.as_str())),
        ("sector_size".into(), Value::Int(SECTOR as i128)),
        ("files".into(), Value::List(files)),
    ]);
    let (out_sum, out_json) = (sha256_path(&image), manifest_path(&image));
    let mut sum = whole.clone().into_bytes();
    sum.extend_from_slice(b"  ");
    sum.extend(name.to_bytes());
    sum.push(b'\n');
    write_file(&out_sum, &sum)?;
    write_file(&out_json, format!("{}\n", doc.dumps(false)).as_bytes())?;
    Ok((out_sum, out_json))
}

fn write_file(path: &[u8], data: &[u8]) -> Result<()> {
    let p = PyStr::from_bytes(path);
    let mut f = File::create(paths::os(path)).map_err(|e| uncaught_os(&e, Some(&p)))?;
    f.write_all(data).map_err(|e| uncaught_os(&e, None))
}

/// `int(value)` for what a manifest holds: `Err(None)` where Python raises
/// an error the reader catches (TypeError, ValueError), `Err(Some(line))`
/// where it raises one it does not (OverflowError).
fn py_int(v: &Value) -> std::result::Result<i128, Option<String>> {
    match v {
        Value::Int(i) => Ok(*i),
        Value::Bool(b) => Ok(*b as i128),
        Value::Float(f) if f.is_nan() => Err(None),
        Value::Float(f) if f.is_infinite() => {
            Err(Some("OverflowError: cannot convert float infinity to integer".into()))
        }
        Value::Float(f) => {
            let t = f.trunc();
            if t.abs() < 1e38 { Ok(t as i128) } else { Err(None) }
        }
        Value::Str(s) => parse_int(s).ok_or(None),
        _ => Err(None),
    }
}

/// `int(str)`: surrounding white space, a sign, digits with single
/// underscores between them.
fn parse_int(s: &str) -> Option<i128> {
    let t = s.trim_matches(|c: char| is_space(c as u32));
    let (neg, digits) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    if digits.is_empty() || digits.starts_with('_') || digits.ends_with('_')
        || digits.contains("__") || !digits.chars().all(|c| c.is_ascii_digit() || c == '_')
    {
        return None;
    }
    let v: i128 = digits.replace('_', "").parse().ok()?;
    Some(if neg { -v } else { v })
}

struct Loaded {
    bytes: i128,
    sha256: String,
    /// (path, sector, bytes, sha256), the last of a repeated path kept.
    files: Vec<(String, i128, i128, String)>,
}

fn load(path: &[u8]) -> Result<Loaded> {
    let shown = PyStr::from_bytes(path);
    let raw = match std::fs::read(paths::os(path)) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return udf_hint(format!("{shown} does not exist"),
                            "write the image with udfkit dvd or udfkit bluray to get a manifest, \
                             or give one with --manifest");
        }
        Err(e) => {
            return udf(format!("cannot read the manifest {shown}: {}", oserror_str(&e, Some(&shown))));
        }
    };
    let text = match decode_utf8(&raw) {
        Ok(t) => universal_newlines(t),
        Err(msg) => return udf(format!("cannot read the manifest {shown}: {msg}")),
    };
    let doc = match loads(&text) {
        Ok(d) => d,
        Err(e) => return udf(format!("cannot read the manifest {shown}: {}", e.0)),
    };
    if !matches!(&doc, Value::Obj(_)) || doc.get("format") != Some(&Value::str(FORMAT)) {
        return udf(format!("{shown} is not a udfkit manifest ({FORMAT})"));
    }
    let incomplete = || udf(format!("{shown} is not a complete udfkit manifest"));
    let int = |v: Option<&Value>| -> std::result::Result<i128, Option<String>> {
        match v {
            Some(v) => py_int(v),
            None => Err(None),
        }
    };
    let mut files: Vec<(String, i128, i128, String)> = Vec::new();
    let entries: &[Value] = match doc.get("files") {
        Some(Value::List(items)) => items,
        Some(Value::Obj(items)) if items.is_empty() => &[],
        Some(Value::Str(s)) if s.is_empty() => &[],
        _ => return incomplete(),
    };
    for e in entries {
        let Value::Obj(_) = e else { return incomplete() };
        let Some(p) = e.get("path") else { return incomplete() };
        let parsed = (|| Ok::<_, Option<String>>((int(e.get("sector"))?, int(e.get("bytes"))?)))();
        let (sector, n) = match parsed {
            Ok(v) => v,
            Err(Some(uncaught)) => return Err(Error::Uncaught(uncaught)),
            Err(None) => return incomplete(),
        };
        let Some(sha) = e.get("sha256") else { return incomplete() };
        // (only text paths: a number or null as a path is not read)
        let Value::Str(p) = p else { return incomplete() };
        let sha = sha.py_str();
        match files.iter_mut().find(|f| f.0 == *p) {
            Some(slot) => *slot = (p.clone(), sector, n, sha),
            None => files.push((p.clone(), sector, n, sha)),
        }
    }
    let bytes = match int(doc.get("bytes")) {
        Ok(b) => b,
        Err(Some(uncaught)) => return Err(Error::Uncaught(uncaught)),
        Err(None) => return incomplete(),
    };
    let Some(sha256) = doc.get("sha256") else { return incomplete() };
    Ok(Loaded { bytes, sha256: sha256.py_str(), files })
}

/// The result of [`verify`] (the Python dict, in its order).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verified {
    pub image: PyStr,
    pub manifest: PyStr,
    pub ok: bool,
    pub bytes: u64,
    pub expected_bytes: i128,
    pub sha256: String,
    pub expected_sha256: String,
    pub files: usize,
    pub bad_files: Vec<String>,
    pub outside_files: bool,
    pub sha256_file: Option<bool>,
}

impl Verified {
    pub fn to_json(&self) -> Value {
        Value::Obj(vec![
            ("image".into(), Value::str(self.image.to_string_lossy())),
            ("manifest".into(), Value::str(self.manifest.to_string_lossy())),
            ("ok".into(), Value::Bool(self.ok)),
            ("bytes".into(), Value::Int(self.bytes as i128)),
            ("expected_bytes".into(), Value::Int(self.expected_bytes)),
            ("sha256".into(), Value::str(self.sha256.as_str())),
            ("expected_sha256".into(), Value::str(self.expected_sha256.as_str())),
            ("files".into(), Value::Int(self.files as i128)),
            ("bad_files".into(), Value::List(self.bad_files.iter().map(|p| Value::str(p.as_str())).collect())),
            ("outside_files".into(), Value::Bool(self.outside_files)),
            ("sha256_file".into(), self.sha256_file.map_or(Value::Null, Value::Bool)),
        ])
    }
}

/// Read `image` back against its manifest (`image`.manifest.json unless
/// `manifest` is given), and against `image`.sha256 when that is there.
pub fn verify(image: &[u8], manifest: Option<&[u8]>) -> Result<Verified> {
    let image = paths::abspath(image);
    let manifest = paths::abspath(&manifest.map(<[u8]>::to_vec).unwrap_or_else(|| manifest_path(&image)));
    let loaded = load(&manifest)?;
    let spans: Vec<(i128, i128)> = loaded.files.iter().map(|f| (f.1, f.2)).collect();
    let (size, whole, digests) = hash_pass(&image, &spans)?;
    let mut order: Vec<usize> = (0..loaded.files.len()).collect();
    order.sort_by(|&a, &b| (loaded.files[a].1, &loaded.files[a].0)
        .cmp(&(loaded.files[b].1, &loaded.files[b].0)));
    let bad: Vec<String> = order.iter().copied()
        .filter(|&i| {
            let (_, s, n, h) = &loaded.files[i];
            digests[i] != *h || s * SECTOR as i128 + n > size as i128
        })
        .map(|i| loaded.files[i].0.clone())
        .collect();
    let sum_path = sha256_path(&image);
    let sum_file = match std::fs::read(paths::os(&sum_path)) {
        Ok(raw) => {
            let text = decode_utf8(&raw).map_err(|m| Error::Uncaught(format!("UnicodeDecodeError: {m}")))?;
            let first = text.split(|c: char| is_space(c as u32)).find(|t| !t.is_empty());
            Some(first == Some(loaded.sha256.as_str()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            return udf(format!("cannot read {}: {}", PyStr::from_bytes(&sum_path), strerror(&e)));
        }
    };
    let image_ok = size as i128 == loaded.bytes && whole == loaded.sha256;
    Ok(Verified {
        image: PyStr::from_bytes(&image),
        manifest: PyStr::from_bytes(&manifest),
        ok: image_ok && bad.is_empty() && sum_file != Some(false),
        bytes: size,
        expected_bytes: loaded.bytes,
        sha256: whole,
        expected_sha256: loaded.sha256,
        files: loaded.files.len(),
        outside_files: !image_ok && bad.is_empty(),
        bad_files: bad,
        sha256_file: sum_file,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn int_like_python() {
        assert_eq!(parse_int(" 12 "), Some(12));
        assert_eq!(parse_int("-1_000"), Some(-1000));
        assert_eq!(parse_int("1__0"), None);
        assert_eq!(parse_int("_1"), None);
        assert_eq!(parse_int("0x10"), None);
        assert_eq!(py_int(&Value::Float(2.9)), Ok(2));
        assert_eq!(py_int(&Value::Bool(true)), Ok(1));
        assert_eq!(py_int(&Value::Null), Err(None));
        assert!(matches!(py_int(&Value::Float(f64::INFINITY)), Err(Some(_))));
    }
}
