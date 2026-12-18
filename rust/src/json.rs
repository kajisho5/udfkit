//! The little JSON the command line reads and writes, as Python's `json`
//! module does: `dumps(..., indent=2)` output, and `loads` with its error
//! messages (the manifest reader reports them).

use crate::pystr::PyStr;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i128),
    /// An integer too large for i128, kept as its digits.
    BigInt(String),
    Float(f64),
    Str(String),
    List(Vec<Value>),
    /// Keys in first-seen order; a repeated key keeps its place and takes
    /// the last value, as a Python dict does.
    Obj(Vec<(String, Value)>),
}

impl Value {
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Obj(items) => items.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn str(s: impl Into<String>) -> Value {
        Value::Str(s.into())
    }

    /// `json.dumps(value, indent=2, ensure_ascii=...)`.
    pub fn dumps(&self, ensure_ascii: bool) -> String {
        let mut out = String::new();
        self.write(&mut out, 0, ensure_ascii);
        out
    }

    fn write(&self, out: &mut String, level: usize, ascii: bool) {
        match self {
            Value::Null => out.push_str("null"),
            Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Value::Int(i) => out.push_str(&i.to_string()),
            Value::BigInt(s) => out.push_str(s),
            Value::Float(f) => out.push_str(&float_json(*f)),
            Value::Str(s) => write_str(out, s, ascii),
            Value::List(items) => {
                if items.is_empty() {
                    out.push_str("[]");
                    return;
                }
                out.push('[');
                for (i, v) in items.iter().enumerate() {
                    out.push_str(if i == 0 { "\n" } else { ",\n" });
                    out.push_str(&"  ".repeat(level + 1));
                    v.write(out, level + 1, ascii);
                }
                out.push('\n');
                out.push_str(&"  ".repeat(level));
                out.push(']');
            }
            Value::Obj(items) => {
                if items.is_empty() {
                    out.push_str("{}");
                    return;
                }
                out.push('{');
                for (i, (k, v)) in items.iter().enumerate() {
                    out.push_str(if i == 0 { "\n" } else { ",\n" });
                    out.push_str(&"  ".repeat(level + 1));
                    write_str(out, k, ascii);
                    out.push_str(": ");
                    v.write(out, level + 1, ascii);
                }
                out.push('\n');
                out.push_str(&"  ".repeat(level));
                out.push('}');
            }
        }
    }

    /// Python's `repr()` of the value as `json.loads` gives it.
    pub fn py_repr(&self) -> String {
        match self {
            Value::Null => "None".into(),
            Value::Bool(b) => if *b { "True" } else { "False" }.into(),
            Value::Int(i) => i.to_string(),
            Value::BigInt(s) => s.clone(),
            Value::Float(f) => float_repr(*f),
            Value::Str(s) => PyStr::from(s.as_str()).repr(),
            Value::List(items) => {
                let parts: Vec<String> = items.iter().map(Value::py_repr).collect();
                format!("[{}]", parts.join(", "))
            }
            Value::Obj(items) => {
                let parts: Vec<String> = items.iter()
                    .map(|(k, v)| format!("{}: {}", PyStr::from(k.as_str()).repr(), v.py_repr()))
                    .collect();
                format!("{{{}}}", parts.join(", "))
            }
        }
    }

    /// Python's `str()` of the value.
    pub fn py_str(&self) -> String {
        match self {
            Value::Str(s) => s.clone(),
            other => other.py_repr(),
        }
    }
}

fn write_str(out: &mut String, s: &str, ascii: bool) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c if ascii && (c as u32) > 0x7E => {
                let mut units = [0u16; 2];
                for u in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{:04x}", u));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Python's `repr(float)`.
pub fn float_repr(f: f64) -> String {
    if f.is_nan() {
        return "nan".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "inf".into() } else { "-inf".into() };
    }
    let sci = format!("{f:e}"); // shortest digits: "-1.2345e-7"
    let (mant, exp) = sci.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let neg = mant.starts_with('-');
    let digits: String = mant.chars().filter(|c| c.is_ascii_digit()).collect();
    let sign = if neg { "-" } else { "" };
    if (-4..16).contains(&exp) {
        let point = exp + 1;
        let s = if point <= 0 {
            format!("0.{}{}", "0".repeat((-point) as usize), digits)
        } else if point as usize >= digits.len() {
            format!("{}{}.0", digits, "0".repeat(point as usize - digits.len()))
        } else {
            format!("{}.{}", &digits[..point as usize], &digits[point as usize..])
        };
        format!("{sign}{s}")
    } else {
        let m = if digits.len() > 1 {
            format!("{}.{}", &digits[..1], &digits[1..])
        } else {
            digits.clone()
        };
        let es = if exp < 0 { "-" } else { "+" };
        format!("{sign}{m}e{es}{:02}", exp.abs())
    }
}

fn float_json(f: f64) -> String {
    if f.is_nan() {
        "NaN".into()
    } else if f.is_infinite() {
        if f > 0.0 { "Infinity".into() } else { "-Infinity".into() }
    } else {
        float_repr(f)
    }
}

// ==============================================================================
// json.loads
// ==============================================================================

/// A `json.JSONDecodeError`: its message, as `str(err)` gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeError(pub String);

struct Parser<'a> {
    s: &'a [char],
}

fn errmsg(s: &[char], msg: &str, pos: usize) -> DecodeError {
    let lineno = s[..pos].iter().filter(|&&c| c == '\n').count() + 1;
    let colno = match s[..pos].iter().rposition(|&c| c == '\n') {
        Some(i) => pos - i,
        None => pos + 1,
    };
    DecodeError(format!("{msg}: line {lineno} column {colno} (char {pos})"))
}

enum Fail {
    Stop(usize),
    Err(DecodeError),
}

type PResult<T> = Result<T, Fail>;

fn is_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r')
}

impl Parser<'_> {
    fn ws(&self, mut i: usize) -> usize {
        while i < self.s.len() && is_ws(self.s[i]) {
            i += 1;
        }
        i
    }

    fn err(&self, msg: &str, pos: usize) -> Fail {
        Fail::Err(errmsg(self.s, msg, pos))
    }

    fn lit(&self, i: usize, word: &str) -> bool {
        let w: Vec<char> = word.chars().collect();
        self.s.len() >= i + w.len() && self.s[i..i + w.len()] == w[..]
    }

    fn scan_once(&self, i: usize) -> PResult<(Value, usize)> {
        let Some(&c) = self.s.get(i) else {
            return Err(Fail::Stop(i));
        };
        match c {
            '"' => self.string(i + 1).map(|(s, e)| (Value::Str(s), e)),
            '{' => self.object(i + 1),
            '[' => self.array(i + 1),
            'n' if self.lit(i, "null") => Ok((Value::Null, i + 4)),
            't' if self.lit(i, "true") => Ok((Value::Bool(true), i + 4)),
            'f' if self.lit(i, "false") => Ok((Value::Bool(false), i + 5)),
            'N' if self.lit(i, "NaN") => Ok((Value::Float(f64::NAN), i + 3)),
            'I' if self.lit(i, "Infinity") => Ok((Value::Float(f64::INFINITY), i + 8)),
            '-' if self.lit(i, "-Infinity") => Ok((Value::Float(f64::NEG_INFINITY), i + 9)),
            _ => self.number(i),
        }
    }

    fn number(&self, start: usize) -> PResult<(Value, usize)> {
        let s = self.s;
        let digit = |i: usize| s.get(i).is_some_and(|c| c.is_ascii_digit());
        let mut i = start;
        if s.get(i) == Some(&'-') {
            i += 1;
            if i >= s.len() {
                return Err(Fail::Stop(start));
            }
        }
        match s.get(i) {
            Some(&c) if ('1'..='9').contains(&c) => {
                i += 1;
                while digit(i) {
                    i += 1;
                }
            }
            Some(&'0') => i += 1,
            _ => return Err(Fail::Stop(start)),
        }
        let mut is_float = false;
        if s.get(i) == Some(&'.') && digit(i + 1) {
            is_float = true;
            i += 2;
            while digit(i) {
                i += 1;
            }
        }
        if matches!(s.get(i), Some(&'e') | Some(&'E')) {
            let save = i;
            i += 1;
            if matches!(s.get(i), Some(&'-') | Some(&'+')) {
                i += 1;
            }
            if digit(i) {
                while digit(i) {
                    i += 1;
                }
                is_float = true;
            } else {
                i = save;
            }
        }
        let text: String = s[start..i].iter().collect();
        if is_float {
            Ok((Value::Float(text.parse().unwrap_or(f64::NAN)), i))
        } else {
            match text.parse::<i128>() {
                Ok(v) => Ok((Value::Int(v), i)),
                Err(_) => Ok((Value::BigInt(text), i)),
            }
        }
    }

    /// `scanstring` (strict): `i` is just past the opening quote.
    fn string(&self, i: usize) -> PResult<(String, usize)> {
        let s = self.s;
        let begin = i - 1;
        let mut out = String::new();
        let mut next = i;
        loop {
            let mut j = next;
            while j < s.len() && s[j] != '"' && s[j] != '\\' {
                if (s[j] as u32) < 0x20 {
                    return Err(self.err("Invalid control character at", j));
                }
                j += 1;
            }
            if j >= s.len() {
                return Err(self.err("Unterminated string starting at", begin));
            }
            out.extend(&s[next..j]);
            if s[j] == '"' {
                return Ok((out, j + 1));
            }
            next = j + 1;
            if next == s.len() {
                return Err(self.err("Unterminated string starting at", begin));
            }
            let c = s[next];
            if c != 'u' {
                let end = next + 1;
                let v = match c {
                    '"' => '"',
                    '\\' => '\\',
                    '/' => '/',
                    'b' => '\u{8}',
                    'f' => '\u{c}',
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    _ => return Err(self.err("Invalid \\escape", end - 2)),
                };
                out.push(v);
                next = end;
            } else {
                next += 1;
                let mut end = next + 4;
                if end >= s.len() {
                    return Err(self.err("Invalid \\uXXXX escape", next - 1));
                }
                let hex4 = |from: usize| -> Option<u32> {
                    let t: String = s[from..from + 4].iter().collect();
                    if t.chars().all(|c| c.is_ascii_hexdigit()) {
                        u32::from_str_radix(&t, 16).ok()
                    } else {
                        None
                    }
                };
                let Some(mut u) = hex4(next) else {
                    return Err(self.err("Invalid \\uXXXX escape", end - 5));
                };
                next = end;
                if (0xD800..0xDC00).contains(&u) && end + 6 < s.len()
                    && s[next] == '\\' && s[next + 1] == 'u'
                {
                    end += 6;
                    let Some(u2) = hex4(next + 2) else {
                        return Err(self.err("Invalid \\uXXXX escape", end - 5));
                    };
                    if (0xDC00..0xE000).contains(&u2) {
                        u = 0x10000 + ((u - 0xD800) << 10) + (u2 - 0xDC00);
                        next = end;
                    }
                }
                // a lone surrogate cannot be held in a Rust string
                out.push(char::from_u32(u).unwrap_or('\u{FFFD}'));
            }
        }
    }

    fn object(&self, i: usize) -> PResult<(Value, usize)> {
        let s = self.s;
        let mut items: Vec<(String, Value)> = Vec::new();
        let mut i = self.ws(i);
        if s.get(i) == Some(&'}') {
            return Ok((Value::Obj(items), i + 1));
        }
        loop {
            if s.get(i) != Some(&'"') {
                return Err(self.err("Expecting property name enclosed in double quotes", i));
            }
            let (key, e) = self.string(i + 1)?;
            i = self.ws(e);
            if s.get(i) != Some(&':') {
                return Err(self.err("Expecting ':' delimiter", i));
            }
            i = self.ws(i + 1);
            let (val, e) = self.scan_once(i)?;
            match items.iter_mut().find(|(k, _)| *k == key) {
                Some(slot) => slot.1 = val,
                None => items.push((key, val)),
            }
            i = self.ws(e);
            match s.get(i) {
                Some(&'}') => return Ok((Value::Obj(items), i + 1)),
                Some(&',') => {}
                _ => return Err(self.err("Expecting ',' delimiter", i)),
            }
            let comma = i;
            i = self.ws(i + 1);
            if s.get(i) == Some(&'}') {
                return Err(self.err("Illegal trailing comma before end of object", comma));
            }
        }
    }

    fn array(&self, i: usize) -> PResult<(Value, usize)> {
        let s = self.s;
        let mut items = Vec::new();
        let mut i = self.ws(i);
        if s.get(i) == Some(&']') {
            return Ok((Value::List(items), i + 1));
        }
        loop {
            let (val, e) = self.scan_once(i)?;
            items.push(val);
            i = self.ws(e);
            match s.get(i) {
                Some(&']') => return Ok((Value::List(items), i + 1)),
                Some(&',') => {}
                _ => return Err(self.err("Expecting ',' delimiter", i)),
            }
            let comma = i;
            i = self.ws(i + 1);
            if s.get(i) == Some(&']') {
                return Err(self.err("Illegal trailing comma before end of array", comma));
            }
        }
    }
}

/// `json.loads(text)`.
pub fn loads(text: &str) -> Result<Value, DecodeError> {
    let s: Vec<char> = text.chars().collect();
    if s.first() == Some(&'\u{FEFF}') {
        return Err(errmsg(&s, "Unexpected UTF-8 BOM (decode using utf-8-sig)", 0));
    }
    let p = Parser { s: &s };
    let start = p.ws(0);
    match p.scan_once(start) {
        Ok((v, end)) => {
            let end = p.ws(end);
            if end != s.len() {
                return Err(errmsg(&s, "Extra data", end));
            }
            Ok(v)
        }
        Err(Fail::Stop(pos)) => Err(errmsg(&s, "Expecting value", pos)),
        Err(Fail::Err(e)) => Err(e),
    }
}

/// `bytes.decode("utf-8")`, with the message of Python's `UnicodeDecodeError`.
pub fn decode_utf8(b: &[u8]) -> Result<&str, String> {
    std::str::from_utf8(b).map_err(|e| {
        let start = e.valid_up_to();
        let (end, reason) = match e.error_len() {
            None => (b.len(), "unexpected end of data"),
            Some(n) => {
                let lead = b[start];
                let bad_start = n == 1 && ((0x80..=0xC1).contains(&lead) || lead >= 0xF5);
                (start + n, if bad_start { "invalid start byte" } else { "invalid continuation byte" })
            }
        };
        if end - start == 1 {
            format!("'utf-8' codec can't decode byte 0x{:02x} in position {start}: {reason}",
                    b[start])
        } else {
            format!("'utf-8' codec can't decode bytes in position {start}-{}: {reason}", end - 1)
        }
    })
}

/// Python's universal newlines on reading text: "\r\n" and "\r" become "\n".
pub fn universal_newlines(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dumps_like_python() {
        let v = Value::Obj(vec![
            ("a".into(), Value::Int(1)),
            ("b".into(), Value::List(vec![Value::Bool(true), Value::Null])),
            ("c".into(), Value::List(vec![])),
            ("d".into(), Value::Obj(vec![])),
            ("e".into(), Value::str("日本\"\\\n\u{1}")),
        ]);
        assert_eq!(v.dumps(false), "{\n  \"a\": 1,\n  \"b\": [\n    true,\n    null\n  ],\n  \
            \"c\": [],\n  \"d\": {},\n  \"e\": \"日本\\\"\\\\\\n\\u0001\"\n}");
        assert_eq!(Value::str("é\u{1F483}").dumps(true), "\"\\u00e9\\ud83d\\udc83\"");
    }

    #[test]
    fn errors_like_python() {
        let e = |s: &str| loads(s).unwrap_err().0;
        assert_eq!(e(""), "Expecting value: line 1 column 1 (char 0)");
        assert_eq!(e("garbage"), "Expecting value: line 1 column 1 (char 0)");
        assert_eq!(e("{}x"), "Extra data: line 1 column 3 (char 2)");
        assert_eq!(e("{\"a\" 1}"), "Expecting ':' delimiter: line 1 column 6 (char 5)");
        assert_eq!(e("{\"a\": 1 \"b\"}"), "Expecting ',' delimiter: line 1 column 9 (char 8)");
        assert_eq!(e("{\n 1}"), "Expecting property name enclosed in double quotes: line 2 column 2 (char 3)");
        assert_eq!(e("[1, ]"), "Illegal trailing comma before end of array: line 1 column 3 (char 2)");
        assert_eq!(e("\"ab"), "Unterminated string starting at: line 1 column 1 (char 0)");
        assert_eq!(e("\"a\\x\""), "Invalid \\escape: line 1 column 3 (char 2)");
        assert_eq!(e("\"\\u12g4\""), "Invalid \\uXXXX escape: line 1 column 3 (char 2)");
        assert_eq!(e("\"a\tb\""), "Invalid control character at: line 1 column 3 (char 2)");
        assert_eq!(e("[1,"), "Expecting value: line 1 column 4 (char 3)");
        assert_eq!(e("-"), "Expecting value: line 1 column 1 (char 0)");
    }

    #[test]
    fn values() {
        assert_eq!(loads(" [1, -0, 2.5, 1e2, \"\\u00e9\\ud83d\\udc83\", null] ").unwrap(),
                   Value::List(vec![Value::Int(1), Value::Int(0), Value::Float(2.5),
                                    Value::Float(100.0), Value::str("é\u{1F483}"), Value::Null]));
        assert_eq!(loads("{\"a\": 1, \"b\": 2, \"a\": 3}").unwrap(),
                   Value::Obj(vec![("a".into(), Value::Int(3)), ("b".into(), Value::Int(2))]));
    }

    #[test]
    fn reprs() {
        assert_eq!(float_repr(1e16), "1e+16");
        assert_eq!(float_repr(123.0), "123.0");
        assert_eq!(float_repr(0.0001), "0.0001");
        assert_eq!(float_repr(0.00001), "1e-05");
        assert_eq!(float_repr(-2.5), "-2.5");
        assert_eq!(loads("[{\"k\": true}, null, \"x\"]").unwrap().py_repr(),
                   "[{'k': True}, None, 'x']");
        assert_eq!(decode_utf8(b"ab\xff").unwrap_err(),
                   "'utf-8' codec can't decode byte 0xff in position 2: invalid start byte");
        assert_eq!(decode_utf8(b"ab\xe3\x81").unwrap_err(),
                   "'utf-8' codec can't decode bytes in position 2-3: unexpected end of data");
        assert_eq!(decode_utf8(b"\xe3\x81A").unwrap_err(),
                   "'utf-8' codec can't decode bytes in position 0-1: invalid continuation byte");
    }
}
