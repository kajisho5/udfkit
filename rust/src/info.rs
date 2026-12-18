//! Read the volume names out of a UDF (+ ISO 9660) image (Python:
//! `udfkit.info.volume_names`).

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

use crate::error::{uncaught_os, Error, Result};
use crate::json::Value;
use crate::paths;
use crate::pystr::PyStr;
use crate::udf::{utf16be_replace, SECTOR};

/// The volume names an image carries (`None` where it has none).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Names {
    pub iso9660: Option<String>,
    pub udf_volume: Option<String>,
    pub udf_logical: Option<String>,
}

impl Names {
    pub fn to_json(&self) -> Value {
        let v = |s: &Option<String>| s.as_ref().map_or(Value::Null, |s| Value::str(s.as_str()));
        Value::Obj(vec![
            ("iso9660".into(), v(&self.iso9660)),
            ("udf_volume".into(), v(&self.udf_volume)),
            ("udf_logical".into(), v(&self.udf_logical)),
        ])
    }
}

/// OSTA CS0 dstring: [compression id][chars...][length byte].
pub fn dstring(raw: &[u8]) -> String {
    let Some(&length) = raw.last() else {
        return String::new();
    };
    if length == 0 {
        return String::new();
    }
    let body = &raw[1.min(raw.len())..(length as usize).min(raw.len()).max(1)];
    match raw[0] {
        8 => body.iter().map(|&b| b as char).collect(),
        16 => utf16be_replace(body),
        _ => String::new(),
    }
}

fn read_at(f: &mut File, sector: u64) -> std::io::Result<Vec<u8>> {
    f.seek(SeekFrom::Start(sector * SECTOR))?;
    let mut buf = Vec::with_capacity(SECTOR as usize);
    f.take(SECTOR).read_to_end(&mut buf)?;
    Ok(buf)
}

/// The ISO 9660 name and the UDF primary volume and logical volume names
/// of the image at `path` (the bytes of its path).
pub fn volume_names(path: &[u8]) -> Result<Names> {
    let name = PyStr::from_bytes(path);
    let fail = |e: std::io::Error| uncaught_os(&e, Some(&name));
    let mut out = Names::default();
    let mut f = File::open(paths::os(path)).map_err(fail)?;
    if f.metadata().map(|m| m.is_dir()).unwrap_or(false) {
        return Err(fail(std::io::Error::from_raw_os_error(21)));
    }
    let pvd = read_at(&mut f, 16).map_err(fail)?;
    if pvd.len() >= 6 && &pvd[1..6] == b"CD001" && pvd[0] == 1 {
        let raw = &pvd[40.min(pvd.len())..72.min(pvd.len())];
        let s: String = raw.iter().map(|&b| if b < 0x80 { b as char } else { '\u{FFFD}' }).collect();
        out.iso9660 = Some(s.trim_end_matches([' ', '\0']).to_string());
    }
    let avdp = read_at(&mut f, 256).map_err(fail)?;
    if avdp.len() < 24 || u16::from_le_bytes([avdp[0], avdp[1]]) != 2 {
        return Ok(out);
    }
    let le32 = |b: &[u8], o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
    let (length, loc) = (le32(&avdp, 16), le32(&avdp, 20));
    for i in 0..(length as u64 / SECTOR).max(1) {
        let d = read_at(&mut f, loc as u64 + i).map_err(fail)?;
        if d.len() < 2 {
            return Err(Error::Uncaught(format!(
                "struct.error: unpack_from requires a buffer of at least 2 bytes for unpacking 2 \
                 bytes at offset 0 (actual buffer size is {})", d.len())));
        }
        let slice = |a: usize, b: usize| &d[a.min(d.len())..b.min(d.len())];
        match u16::from_le_bytes([d[0], d[1]]) {
            1 => out.udf_volume = Some(dstring(slice(24, 56))),
            6 => out.udf_logical = Some(dstring(slice(84, 212))),
            8 => break,
            _ => {}
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dstrings() {
        let mut raw = vec![8u8];
        raw.extend_from_slice(b"SAMPLE_DISC");
        raw.resize(31, 0);
        raw.push(12);
        assert_eq!(dstring(&raw), "SAMPLE_DISC");
        let body: Vec<u8> = "ディスク".encode_utf16().flat_map(|u| u.to_be_bytes()).collect();
        let mut raw = vec![16u8];
        raw.extend_from_slice(&body);
        raw.resize(31, 0);
        raw.push(1 + body.len() as u8);
        assert_eq!(dstring(&raw), "ディスク");
        assert_eq!(dstring(&[0u8; 32]), "");
    }
}
