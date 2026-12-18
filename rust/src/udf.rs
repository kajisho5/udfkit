//! The primitives both writers share: ECMA-167 descriptor tags (checksum,
//! CRC), OSTA CS0 strings, charspecs, entity identifiers, timestamps, and
//! the volume label checks.

use crate::date::Date;
use crate::error::{udf_hint, Result};
use crate::pystr::PyStr;

pub const SECTOR: u64 = 2048;
pub const SECTOR_USIZE: usize = 2048;

// --- ECMA-167 descriptor tag identifiers (3/7.2.1, 4/7.2.1) -------------------
pub const TAG_PRIMARY_VOLUME: u16 = 1;
pub const TAG_ANCHOR_POINTER: u16 = 2;
pub const TAG_IMPLEMENTATION_USE: u16 = 4;
pub const TAG_PARTITION: u16 = 5;
pub const TAG_LOGICAL_VOLUME: u16 = 6;
pub const TAG_UNALLOCATED_SPACE: u16 = 7;
pub const TAG_TERMINATING: u16 = 8;
pub const TAG_LOGICAL_VOLUME_INTEGRITY: u16 = 9;
pub const TAG_FILE_SET: u16 = 256;
pub const TAG_FILE_IDENTIFIER: u16 = 257;
pub const TAG_FILE_ENTRY: u16 = 261;

// --- other field values (the same in UDF 1.02 and 2.50) -------------------------
pub const DOMAIN_ID: &[u8] = b"*OSTA UDF Compliant";
pub const DOMAIN_FLAGS: u8 = 0x03; // hard + soft write protect (read-only disc)
pub const LV_INFO_ID: &[u8] = b"*UDF LV Info";
pub const IMPLEMENTATION_ID: &[u8] = b"*udfkit";
pub const OSTA_CHARSET: &[u8] = b"OSTA Compressed Unicode";
pub const PARTITION_FLAG_ALLOCATED: u16 = 1; // ECMA-167 3/10.5.3
pub const ACCESS_READ_ONLY: u32 = 1; // ECMA-167 3/10.5.7
pub const INTEGRITY_CLOSE: u32 = 1; // ECMA-167 3/10.10.3
pub const FILE_TYPE_DIRECTORY: u8 = 4; // ECMA-167 4/14.6.6
pub const FILE_TYPE_FILE: u8 = 5;
pub const ICB_STRATEGY: u16 = 4; // ECMA-167 4/A.2
/// ICB tag flags, ECMA-167 4/14.6.8: short_ad, non-relocatable, archive, contiguous.
pub const ICB_FLAGS: u16 = 0x0010 | 0x0020 | 0x0200;
pub const FID_DIRECTORY: u8 = 0x02; // ECMA-167 4/14.4.3
pub const FID_PARENT: u8 = 0x08;
/// Permissions, ECMA-167 4/14.9.5: read for owner, group, other.
pub const PERM_FILE: u32 = 0x1000 | 0x0080 | 0x0004;
pub const PERM_DIRECTORY: u32 = PERM_FILE | 0x0400 | 0x0020 | 0x0001;
pub const UID_NONE: u32 = 0xFFFF_FFFF; // UDF 3.3.3.3: "not specified"
pub const MAX_EXTENT: u64 = 0x3FFF_F800; // < 2^30, a whole number of blocks
pub const FIRST_UNIQUE_ID: u64 = 16; // UDF 3.2.1.1: 1..15 are reserved
pub const CHUNK: usize = 1 << 20;

pub fn sectors(nbytes: u64) -> u64 {
    nbytes.div_ceil(SECTOR)
}

pub fn put_u16(buf: &mut [u8], off: usize, v: u16) {
    buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
}

pub fn put_u32(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

pub fn put_u64(buf: &mut [u8], off: usize, v: u64) {
    buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

pub fn put(buf: &mut [u8], off: usize, data: &[u8]) {
    buf[off..off + data.len()].copy_from_slice(data);
}

const fn crc_table() -> [u16; 256] {
    let mut table = [0u16; 256];
    let mut byte = 0;
    while byte < 256 {
        let mut r = (byte as u32) << 8;
        let mut i = 0;
        while i < 8 {
            r = if r & 0x8000 != 0 { (r << 1) ^ 0x1021 } else { r << 1 };
            i += 1;
        }
        table[byte] = (r & 0xFFFF) as u16;
        byte += 1;
    }
    table
}

static CRC_TABLE: [u16; 256] = crc_table();

/// CRC-ITU-T (x^16 + x^12 + x^5 + 1, initial 0, no final xor), the
/// descriptor CRC of ECMA-167 3/7.2.6.
pub fn crc_itu_t(data: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for &b in data {
        crc = (crc << 8) ^ CRC_TABLE[(((crc >> 8) as u8) ^ b) as usize];
    }
    crc
}

/// ECMA-167 3/7.2.3: sum of tag bytes 0-3 and 5-15, modulo 256.
pub fn tag_checksum(tag: &[u8]) -> u8 {
    tag[0..4].iter().chain(&tag[5..16]).fold(0u8, |a, &b| a.wrapping_add(b))
}

/// Fill in the 16-byte descriptor tag (ECMA-167 3/7.2) of `buf`, whose
/// length is the descriptor length; the CRC covers everything after the tag.
pub fn tagged(mut buf: Vec<u8>, tag_id: u16, version: u16, location: u32) -> Vec<u8> {
    let crc = crc_itu_t(&buf[16..]);
    let len = (buf.len() - 16) as u16;
    put_u16(&mut buf, 0, tag_id);
    put_u16(&mut buf, 2, version);
    buf[4] = 0;
    buf[5] = 0;
    put_u16(&mut buf, 6, 0);
    put_u16(&mut buf, 8, crc);
    put_u16(&mut buf, 10, len);
    put_u32(&mut buf, 12, location);
    buf[4] = tag_checksum(&buf);
    buf
}

/// OSTA CS0 d-characters (UDF 2.1.1): compression ID 8 + Latin-1 bytes when
/// every character fits, else 16 + UTF-16BE (lone surrogates as they are).
pub fn cs0(text: &PyStr) -> Vec<u8> {
    if text.0.iter().all(|&c| c < 256) {
        let mut out = vec![8u8];
        out.extend(text.0.iter().map(|&c| c as u8));
        return out;
    }
    let mut out = vec![16u8];
    for &c in &text.0 {
        if c > 0xFFFF {
            let v = c - 0x10000;
            out.extend_from_slice(&((0xD800 + (v >> 10)) as u16).to_be_bytes());
            out.extend_from_slice(&((0xDC00 + (v & 0x3FF)) as u16).to_be_bytes());
        } else {
            out.extend_from_slice(&(c as u16).to_be_bytes());
        }
    }
    out
}

/// Fixed-size dstring (ECMA-167 1/7.2.12): CS0 characters, zero padding,
/// used length in the last byte; cut on a character boundary if too long.
pub fn dstring(text: &PyStr, size: usize) -> Vec<u8> {
    let mut out = vec![0u8; size];
    if text.is_empty() {
        return out;
    }
    let mut data = cs0(text);
    if data.len() > size - 1 {
        let step = if data[0] == 8 { 1 } else { 2 };
        data.truncate(1 + (size - 2) / step * step);
    }
    out[..data.len()].copy_from_slice(&data);
    out[size - 1] = data.len() as u8;
    out
}

/// A dstring read back as text (Latin-1 or UTF-16BE with replacement).
pub fn dstring_text(raw: &[u8]) -> PyStr {
    let length = raw[raw.len() - 1] as usize;
    if length == 0 {
        return PyStr::new();
    }
    let body = &raw[1.min(raw.len())..length.min(raw.len())];
    if raw[0] == 8 {
        PyStr(body.iter().map(|&b| b as u32).collect())
    } else {
        PyStr::from(utf16be_replace(body).as_str())
    }
}

/// `bytes.decode("utf-16-be", "replace")`.
pub fn utf16be_replace(b: &[u8]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < b.len() {
        if b.len() - i < 2 {
            out.push('\u{FFFD}');
            break;
        }
        let u = u16::from_be_bytes([b[i], b[i + 1]]) as u32;
        if (0xD800..0xDC00).contains(&u) {
            if b.len() - i < 4 {
                out.push('\u{FFFD}');
                break;
            }
            let u2 = u16::from_be_bytes([b[i + 2], b[i + 3]]) as u32;
            if (0xDC00..0xE000).contains(&u2) {
                out.push(char::from_u32(0x10000 + ((u - 0xD800) << 10) + (u2 - 0xDC00)).unwrap());
                i += 4;
            } else {
                out.push('\u{FFFD}');
                i += 2;
            }
        } else if (0xDC00..0xE000).contains(&u) {
            out.push('\u{FFFD}');
            i += 2;
        } else {
            out.push(char::from_u32(u).unwrap());
            i += 2;
        }
    }
    out
}

/// ECMA-167 1/7.2.1 charspec: type 0 (CS0) "OSTA Compressed Unicode".
pub fn charspec() -> [u8; 64] {
    let mut out = [0u8; 64];
    out[1..1 + OSTA_CHARSET.len()].copy_from_slice(OSTA_CHARSET);
    out
}

/// ECMA-167 1/7.4 regid: flags, 23-byte identifier, 8-byte suffix.
pub fn entity_id(ident: &[u8], suffix: &[u8], flags: u8) -> [u8; 32] {
    let mut out = [0u8; 32];
    out[0] = flags;
    out[1..1 + ident.len()].copy_from_slice(ident);
    out[24..24 + suffix.len()].copy_from_slice(suffix);
    out
}

pub fn domain_id(udf_revision: u16) -> [u8; 32] {
    let r = udf_revision.to_le_bytes();
    entity_id(DOMAIN_ID, &[r[0], r[1], DOMAIN_FLAGS], 0)
}

pub fn impl_id() -> [u8; 32] {
    entity_id(IMPLEMENTATION_ID, b"", 0)
}

/// ECMA-167 1/7.3 timestamp, type 1 (local time) with the zone offset in
/// minutes as a 12-bit two's complement number.
pub fn udf_timestamp(date: &Date) -> [u8; 12] {
    let (t, offset) = date.local();
    let us = t.microsecond;
    let mut out = [0u8; 12];
    put_u16(&mut out, 0, 0x1000 | (offset & 0x0FFF) as u16);
    put_u16(&mut out, 2, t.year as u16);
    out[4] = t.month as u8;
    out[5] = t.day as u8;
    out[6] = t.hour as u8;
    out[7] = t.minute as u8;
    out[8] = t.second as u8;
    out[9] = (us / 10000) as u8;
    out[10] = (us / 100 % 100) as u8;
    out[11] = (us % 100) as u8;
    out
}

/// ECMA-167 2/9.1 volume structure descriptor (BEA01, NSR02, NSR03, TEA01).
pub fn volume_recognition(ident: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; SECTOR_USIZE];
    out[1..6].copy_from_slice(ident);
    out[6] = 1;
    out
}

/// zlib's CRC-32.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

/// UDF 2.2.2.5: the volume set identifier starts with 16 "unique" hex
/// digits, derived from the date and label so output is reproducible.
pub fn volume_set(date: &Date, label: &str) -> PyStr {
    PyStr::from(format!("{:08X}{:08X}", date.timestamp() as u32, crc32(label.as_bytes())))
}

/// The volume label: 1-32 characters from A-Z, 0-9 and _. Returns it as ASCII.
pub fn validate_label(label: &PyStr) -> Result<String> {
    let ok = (1..=32).contains(&label.len())
        && label.0.iter().all(|&c| matches!(c, 0x41..=0x5A | 0x30..=0x39 | 0x5F));
    if !ok {
        return udf_hint(format!("invalid volume label {}", label.repr()),
                        "DVD labels are 1-32 characters from A-Z, 0-9 and _");
    }
    Ok(label.to_string_lossy())
}

/// The name a disc shows on a computer: 1-32 printable characters of the
/// Basic Multilingual Plane, written as OSTA CS0 in the logical volume and
/// file set identifiers (see the Python `validate_udf_label`).
pub fn validate_udf_label(label: &PyStr) -> Result<PyStr> {
    let n = label.len();
    if !(1..=32).contains(&n) || label.strip_is_empty() || !label.is_printable()
        || label.0.iter().any(|&c| c > 0xFFFF)
    {
        return udf_hint(format!("invalid UDF volume name {}", label.repr()),
                        "1-32 printable characters (no emoji or control characters)");
    }
    Ok(label.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn crc_ecma_example() {
        // ECMA-167 3/7.2.6: "the CRC of the three bytes #70 #6A #77 is #3299"
        assert_eq!(crc_itu_t(&[0x70, 0x6A, 0x77]), 0x3299);
        assert_eq!(crc_itu_t(b""), 0);
    }

    #[test]
    fn terminating_descriptor_matches_genisoimage() {
        let mut want = hex("08000200200000000000f00125000000");
        want.resize(512, 0);
        assert_eq!(tagged(vec![0u8; 512], TAG_TERMINATING, 2, 37), want);
        assert_eq!(tag_checksum(&want), 0x20);
    }

    #[test]
    fn crc32_like_zlib() {
        assert_eq!(crc32(b""), 0);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b"MY_DISC"), 0x3C0C_AD7A);
    }

    #[test]
    fn dstrings() {
        let want = hex("0853414d504c455f44495343000000000000000000000000000000000000000c");
        assert_eq!(dstring(&PyStr::from("SAMPLE_DISC"), 32), want);
        assert_eq!(dstring(&PyStr::new(), 32), vec![0u8; 32]);
        assert_eq!(dstring_text(&dstring(&PyStr::from("A".repeat(32).as_str()), 32)),
                   PyStr::from("A".repeat(30).as_str()));
        assert_eq!(dstring_text(&dstring(&PyStr::from("ア".repeat(20).as_str()), 32)),
                   PyStr::from("ア".repeat(15).as_str()));
        assert_eq!(cs0(&PyStr::from("Café")), b"\x08Caf\xe9".to_vec());
        assert_eq!(cs0(&PyStr::from("写")), vec![0x10, 0x51, 0x99]);
        assert_eq!(cs0(&PyStr::from("\u{1F483}")), vec![0x10, 0xD8, 0x3D, 0xDC, 0x83]);
    }

    #[test]
    fn utf16_replace_like_python() {
        assert_eq!(utf16be_replace(&[0xD8, 0x00, 0x41]), "\u{FFFD}");
        assert_eq!(utf16be_replace(&[0xD8, 0x00, 0x00, 0x41]), "\u{FFFD}A");
        assert_eq!(utf16be_replace(&[0xDC, 0x00, 0x00, 0x41]), "\u{FFFD}A");
        assert_eq!(utf16be_replace(&[0xD8, 0x00, 0xD8, 0x00, 0xDC, 0x00]), "\u{FFFD}\u{10000}");
        assert_eq!(utf16be_replace(&[0x00]), "\u{FFFD}");
    }

    #[test]
    fn timestamps() {
        let d = Date::utc(2026, 10, 10, 14, 4, 59);
        assert_eq!(udf_timestamp(&d).to_vec(), hex("0010ea070a0a0e043b000000"));
        let jst = Date { microsecond: 678901, offset: Some(9 * 3600), ..Date::utc(2026, 1, 2, 3, 4, 5) };
        let ts = udf_timestamp(&jst);
        assert_eq!(u16::from_le_bytes([ts[0], ts[1]]), 0x1000 | 540);
        assert_eq!(ts[2..].to_vec(), vec![0xEA, 0x07, 1, 2, 3, 4, 5, 67, 89, 1]);
        let est = Date { offset: Some(-5 * 3600), ..d };
        assert_eq!(u16::from_le_bytes([udf_timestamp(&est)[0], udf_timestamp(&est)[1]]),
                   0x1000 | ((-300i32) & 0xFFF) as u16);
        let naive = Date { offset: None, ..d };
        assert_eq!(udf_timestamp(&naive), udf_timestamp(&d));
    }

    #[test]
    fn labels() {
        for good in ["SAMPLE_DISC", "A", &"X".repeat(32), "DISC_2026"] {
            assert_eq!(validate_label(&PyStr::from(good)).unwrap(), good);
        }
        for bad in ["", "lower", &"X".repeat(33), "A-B", "SPACE BAR", "ÄB"] {
            assert!(validate_label(&PyStr::from(bad)).is_err());
        }
        for bad in ["", "   ", &"x".repeat(33), "tab\there", "emoji \u{1F483}"] {
            assert!(validate_udf_label(&PyStr::from(bad)).is_err());
        }
        assert!(validate_udf_label(&PyStr::from("さくら幼稚園 発表会")).is_ok());
    }
}
