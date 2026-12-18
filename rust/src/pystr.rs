//! Python text (`str`) as the Python package sees it: a sequence of code
//! points that may hold lone surrogates. File names and arguments are
//! decoded from bytes as Python does on POSIX (UTF-8 with surrogateescape),
//! so names sort, encode and print as they do there.

use std::cmp::Ordering;
use std::ffi::{OsStr, OsString};
use std::fmt;

use crate::unicode_tables::{NFKD_ASCII, NONPRINTABLE};

#[derive(Clone, PartialEq, Eq, Hash, Default, Debug)]
pub struct PyStr(pub Vec<u32>);

impl PartialOrd for PyStr {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for PyStr {
    /// Python compares strings by code point.
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.cmp(&other.0)
    }
}

impl From<&str> for PyStr {
    fn from(s: &str) -> Self {
        PyStr(s.chars().map(|c| c as u32).collect())
    }
}

impl From<String> for PyStr {
    fn from(s: String) -> Self {
        PyStr::from(s.as_str())
    }
}

impl fmt::Display for PyStr {
    /// As Python writes it to stderr: lone surrogates as `\udcXX`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for &cp in &self.0 {
            match char::from_u32(cp) {
                Some(c) => write!(f, "{c}")?,
                None => write!(f, "\\u{cp:04x}")?,
            }
        }
        Ok(())
    }
}

impl PyStr {
    pub fn new() -> Self {
        PyStr(Vec::new())
    }

    /// UTF-8 with surrogateescape (Python's file system decoding on POSIX).
    pub fn from_bytes(mut b: &[u8]) -> Self {
        let mut out = Vec::with_capacity(b.len());
        loop {
            match std::str::from_utf8(b) {
                Ok(s) => {
                    out.extend(s.chars().map(|c| c as u32));
                    return PyStr(out);
                }
                Err(e) => {
                    let good = e.valid_up_to();
                    let s = std::str::from_utf8(&b[..good]).unwrap_or("");
                    out.extend(s.chars().map(|c| c as u32));
                    let bad = e.error_len().unwrap_or(b.len() - good);
                    out.extend(b[good..good + bad].iter().map(|&x| 0xDC00 + x as u32));
                    b = &b[good + bad..];
                }
            }
        }
    }

    pub fn from_os(s: &OsStr) -> Self {
        PyStr::from_bytes(&os_bytes(s))
    }

    /// UTF-8 with surrogateescape: the bytes the name came from. (Other lone
    /// surrogates are written as their 3-byte form, as "surrogatepass".)
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.0.len());
        for &cp in &self.0 {
            if (0xDC80..=0xDCFF).contains(&cp) {
                out.push((cp - 0xDC00) as u8);
            } else if let Some(c) = char::from_u32(cp) {
                let mut buf = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            } else {
                out.push(0xE0 | (cp >> 12) as u8);
                out.push(0x80 | ((cp >> 6) & 0x3F) as u8);
                out.push(0x80 | (cp & 0x3F) as u8);
            }
        }
        out
    }

    pub fn to_os(&self) -> OsString {
        os_from_bytes(self.to_bytes())
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn starts_with_char(&self, c: char) -> bool {
        self.0.first() == Some(&(c as u32))
    }

    pub fn eq_str(&self, s: &str) -> bool {
        self.0.len() == s.chars().count() && self.0.iter().zip(s.chars()).all(|(&a, b)| a == b as u32)
    }

    pub fn is_ascii(&self) -> bool {
        self.0.iter().all(|&c| c < 0x80)
    }

    /// The text when every code point is a character (else lossy).
    pub fn to_string_lossy(&self) -> String {
        self.0.iter().map(|&c| char::from_u32(c).unwrap_or('\u{FFFD}')).collect()
    }

    /// `str.upper()`: full Unicode upper case (lone surrogates unchanged).
    pub fn upper(&self) -> PyStr {
        let mut out = Vec::with_capacity(self.0.len());
        for &cp in &self.0 {
            match char::from_u32(cp) {
                Some(c) => out.extend(c.to_uppercase().map(|u| u as u32)),
                None => out.push(cp),
            }
        }
        PyStr(out)
    }

    /// `str.isprintable()`.
    pub fn is_printable(&self) -> bool {
        self.0.iter().all(|&c| is_printable(c))
    }

    /// `str.strip()` leaves something.
    pub fn strip_is_empty(&self) -> bool {
        self.0.iter().all(|&c| is_space(c))
    }

    /// `repr(str)`.
    pub fn repr(&self) -> String {
        let has_single = self.0.contains(&('\'' as u32));
        let has_double = self.0.contains(&('"' as u32));
        let quote = if has_single && !has_double { '"' } else { '\'' };
        let mut out = String::with_capacity(self.0.len() + 2);
        out.push(quote);
        for &cp in &self.0 {
            match cp {
                _ if cp == quote as u32 || cp == '\\' as u32 => {
                    out.push('\\');
                    out.push(char::from_u32(cp).unwrap());
                }
                0x09 => out.push_str("\\t"),
                0x0A => out.push_str("\\n"),
                0x0D => out.push_str("\\r"),
                _ if cp < 0x20 || cp == 0x7F => out.push_str(&format!("\\x{cp:02x}")),
                _ if cp < 0x7F => out.push(char::from_u32(cp).unwrap()),
                _ if is_printable(cp) => out.push(char::from_u32(cp).unwrap()),
                _ if cp <= 0xFF => out.push_str(&format!("\\x{cp:02x}")),
                _ if cp <= 0xFFFF => out.push_str(&format!("\\u{cp:04x}")),
                _ => out.push_str(&format!("\\U{cp:08x}")),
            }
        }
        out.push(quote);
        out
    }
}

/// `repr()` of a list of strings: `['A', 'B']`.
pub fn repr_list(items: &[PyStr]) -> String {
    let parts: Vec<String> = items.iter().map(PyStr::repr).collect();
    format!("[{}]", parts.join(", "))
}

/// Python's `str.isprintable()` for one code point.
pub fn is_printable(cp: u32) -> bool {
    NONPRINTABLE
        .binary_search_by(|&(lo, hi)| {
            if hi < cp {
                Ordering::Less
            } else if lo > cp {
                Ordering::Greater
            } else {
                Ordering::Equal
            }
        })
        .is_err()
}

/// Python's `str.isspace()` for one code point.
pub fn is_space(cp: u32) -> bool {
    matches!(cp, 0x09..=0x0D | 0x1C..=0x20 | 0x85 | 0xA0 | 0x1680 | 0x2000..=0x200A
        | 0x2028 | 0x2029 | 0x202F | 0x205F | 0x3000)
}

/// The ASCII characters of the NFKD decomposition of one code point
/// (`unicodedata.normalize("NFKD", c).encode("ascii", "ignore")`).
pub fn nfkd_ascii(cp: u32, out: &mut String) {
    if cp < 0x80 {
        out.push(cp as u8 as char);
    } else if let Ok(i) = NFKD_ASCII.binary_search_by_key(&cp, |&(c, _)| c) {
        out.push_str(NFKD_ASCII[i].1);
    }
}

#[cfg(unix)]
pub fn os_bytes(s: &OsStr) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    s.as_bytes().to_vec()
}

#[cfg(not(unix))]
pub fn os_bytes(s: &OsStr) -> Vec<u8> {
    s.to_string_lossy().into_owned().into_bytes()
}

#[cfg(unix)]
pub fn os_from_bytes(b: Vec<u8>) -> OsString {
    use std::os::unix::ffi::OsStringExt;
    OsString::from_vec(b)
}

#[cfg(not(unix))]
pub fn os_from_bytes(b: Vec<u8>) -> OsString {
    OsString::from(String::from_utf8_lossy(&b).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surrogateescape_round_trip() {
        let raw = b"a\xff\xe3\x81b\xe3\x81\x82";
        let s = PyStr::from_bytes(raw);
        assert_eq!(s.0, vec![0x61, 0xDCFF, 0xDCE3, 0xDC81, 0x62, 0x3042]);
        assert_eq!(s.to_bytes(), raw.to_vec());
        assert_eq!(s.to_string(), "a\\udcff\\udce3\\udc81b\u{3042}");
    }

    #[test]
    fn repr_like_python() {
        assert_eq!(PyStr::from("bad label").repr(), "'bad label'");
        assert_eq!(PyStr::from("it's").repr(), "\"it's\"");
        assert_eq!(PyStr::from("a'b\"c").repr(), "'a\\'b\"c'");
        assert_eq!(PyStr::from("tab\there\n\x7f\u{a0}").repr(), "'tab\\there\\n\\x7f\\xa0'");
        assert_eq!(PyStr::from("さくら \u{1F483}\u{200b}").repr(), "'さくら \u{1F483}\\u200b'");
        assert_eq!(PyStr(vec![0xDCFF]).repr(), "'\\udcff'");
        assert_eq!(PyStr::from("\u{E0001}").repr(), "'\\U000e0001'");
        assert_eq!(repr_list(&[PyStr::from("A"), PyStr::from("B")]), "['A', 'B']");
    }

    #[test]
    fn upper_and_nfkd() {
        assert_eq!(PyStr::from("vts_01_0.ifo").upper(), PyStr::from("VTS_01_0.IFO"));
        assert_eq!(PyStr::from("\u{fb01}.\u{131}").upper(), PyStr::from("FI.I"));
        let mut s = String::new();
        for c in "Café Ünï ㎏ 写".chars() {
            nfkd_ascii(c as u32, &mut s);
        }
        assert_eq!(s, "Cafe Uni kg ");
    }

    #[test]
    fn printable_and_space() {
        assert!(is_printable('A' as u32) && is_printable(0x3042) && is_printable(0x1F483));
        assert!(!is_printable(0x09) && !is_printable(0xA0) && !is_printable(0xD800));
        assert!(is_space(0x3000) && !is_space('x' as u32));
        assert!(PyStr::from(" \u{3000}\t").strip_is_empty());
    }
}
