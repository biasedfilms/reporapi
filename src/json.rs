// Bounded JSON for GitHub responses and deterministic on-disk records.
// Preserve number spelling and reject duplicate keys, including escaped aliases.
use crate::{Error, Result};
use std::{
    collections::BTreeMap,
    fmt::{self, Write},
    ops::Index,
};
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub enum J {
    #[default]
    Null,
    Bool(bool),
    Num(String),
    Str(String),
    List(Vec<J>),
    Obj(BTreeMap<String, J>),
}
macro_rules! obj {
 ($($k:expr => $v:expr),* $(,)?) => {
 $crate::json::J::Obj(std::collections::BTreeMap::from([$(($k.to_string(),$crate::json::J::from($v))),*]))
 };
}
impl From<&str> for J {
    fn from(s: &str) -> Self {
        Self::Str(s.into())
    }
}
impl From<String> for J {
    fn from(s: String) -> Self {
        Self::Str(s)
    }
}
impl From<&J> for J {
    fn from(s: &J) -> Self {
        s.clone()
    }
}
impl From<bool> for J {
    fn from(s: bool) -> Self {
        Self::Bool(s)
    }
}
impl From<u64> for J {
    fn from(s: u64) -> Self {
        Self::Num(s.to_string())
    }
}
impl From<usize> for J {
    fn from(s: usize) -> Self {
        Self::Num(s.to_string())
    }
}
impl<T: Into<J>> From<Vec<T>> for J {
    fn from(s: Vec<T>) -> Self {
        Self::List(s.into_iter().map(Into::into).collect())
    }
}
impl<T: Into<J>> From<Option<T>> for J {
    fn from(s: Option<T>) -> Self {
        s.map(Into::into).unwrap_or_default()
    }
}
impl Index<&str> for J {
    type Output = J;
    fn index(&self, k: &str) -> &J {
        if let Self::Obj(m) = self {
            m.get(k).unwrap_or(&J::Null)
        } else {
            &J::Null
        }
    }
}
impl J {
    pub fn s(&self) -> Result<&str> {
        if let Self::Str(x) = self {
            Ok(x)
        } else {
            Err(Error::Data)
        }
    }
    pub fn text(&self) -> &str {
        self.s().unwrap_or("")
    }
    pub fn num(&self) -> Result<u64> {
        if let Self::Num(n) = self {
            n.parse().map_err(|_| Error::Data)
        } else {
            Err(Error::Data)
        }
    }
    pub fn flag(&self) -> Result<bool> {
        if let Self::Bool(b) = self {
            Ok(*b)
        } else {
            Err(Error::Data)
        }
    }
    pub fn list(&self) -> Result<&[J]> {
        if let Self::List(x) = self {
            Ok(x)
        } else {
            Err(Error::Data)
        }
    }
    pub fn map(&self) -> Result<&BTreeMap<String, J>> {
        if let Self::Obj(x) = self {
            Ok(x)
        } else {
            Err(Error::Data)
        }
    }
    pub fn keys(&self, names: &[&str]) -> Result<()> {
        let m = self.map()?;
        if names.len() == m.len() && names.iter().all(|k| m.contains_key(*k)) {
            Ok(())
        } else {
            Err(Error::Data)
        }
    }
    pub fn put(&mut self, k: &str, v: impl Into<J>) {
        if let Self::Obj(m) = self {
            m.insert(k.into(), v.into());
        }
    }
    pub fn display(&self) -> String {
        match self {
            Self::Null => "unknown".into(),
            Self::Str(s) => s.clone(),
            Self::List(l) => l.iter().map(Self::display).collect::<Vec<_>>().join(", "),
            _ => self.to_string(),
        }
    }
    pub fn parse(s: &str) -> Result<Self> {
        let mut p = Parser { s, left: 1_500_000 };
        let v = p.value(0)?;
        p.ws();
        if p.s.is_empty() {
            Ok(v)
        } else {
            Err(Error::Data)
        }
    }
}
fn quote(f: &mut fmt::Formatter<'_>, s: &str) -> fmt::Result {
    f.write_char('"')?;
    for c in s.chars() {
        match c {
            '"' | '\\' => write!(f, "\\{c}")?,
            '\n' => f.write_str("\\n")?,
            '\r' => f.write_str("\\r")?,
            '\t' => f.write_str("\\t")?,
            c if c < ' ' => write!(f, "\\u{:04x}", c as u32)?,
            _ => f.write_char(c)?,
        }
    }
    f.write_char('"')
}
impl fmt::Display for J {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Null => f.write_str("null"),
            Self::Bool(b) => write!(f, "{b}"),
            Self::Num(n) => f.write_str(n),
            Self::Str(s) => quote(f, s),
            Self::List(a) => {
                f.write_char('[')?;
                for (i, v) in a.iter().enumerate() {
                    if i > 0 {
                        f.write_char(',')?
                    }
                    v.fmt(f)?
                }
                f.write_char(']')
            }
            Self::Obj(o) => {
                f.write_char('{')?;
                for (i, (k, v)) in o.iter().enumerate() {
                    if i > 0 {
                        f.write_char(',')?
                    }
                    quote(f, k)?;
                    f.write_char(':')?;
                    v.fmt(f)?
                }
                f.write_char('}')
            }
        }
    }
}
struct Parser<'a> {
    s: &'a str,
    left: usize,
}
impl Parser<'_> {
    fn ws(&mut self) {
        self.s = self.s.trim_start_matches([' ', '\n', '\r', '\t'])
    }
    fn eat(&mut self, s: &str) -> bool {
        if let Some(t) = self.s.strip_prefix(s) {
            self.s = t;
            true
        } else {
            false
        }
    }
    fn hex(&mut self) -> Result<u32> {
        let h = self.s.get(..4).ok_or(Error::Data)?;
        if !h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::Data);
        }
        self.s = &self.s[4..];
        u32::from_str_radix(h, 16).map_err(|_| Error::Data)
    }
    fn string(&mut self) -> Result<String> {
        if !self.eat("\"") {
            return Err(Error::Data);
        }
        let mut out = String::new();
        loop {
            let n = self
                .s
                .bytes()
                .position(|b| b == 34 || b == 92 || b < 32)
                .ok_or(Error::Data)?;
            out.push_str(&self.s[..n]);
            self.s = &self.s[n..];
            if self.eat("\"") {
                return Ok(out);
            }
            if !self.eat("\\") {
                return Err(Error::Data);
            }
            let c = self.s.chars().next().ok_or(Error::Data)?;
            self.s = &self.s[c.len_utf8()..];
            out.push(match c {
                '"' | '/' | '\\' => c,
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                'b' => '\x08',
                'f' => '\x0c',
                'u' => {
                    let mut x = self.hex()?;
                    if (0xd800..=0xdbff).contains(&x) && self.eat("\\u") {
                        let y = self.hex()?;
                        if !(0xdc00..=0xdfff).contains(&y) {
                            return Err(Error::Data);
                        }
                        x = 65536 + (x - 0xd800) * 1024 + y - 0xdc00
                    }
                    char::from_u32(x).ok_or(Error::Data)?
                }
                _ => return Err(Error::Data),
            })
        }
    }
    fn digits(&mut self) -> Result<()> {
        let n = self.s.bytes().take_while(u8::is_ascii_digit).count();
        if n == 0 {
            return Err(Error::Data);
        }
        self.s = &self.s[n..];
        Ok(())
    }
    fn value(&mut self, d: usize) -> Result<J> {
        if d > 48 || self.left == 0 {
            return Err(Error::Data);
        }
        self.left -= 1;
        self.ws();
        if self.eat("null") {
            return Ok(J::Null);
        }
        if self.eat("true") {
            return Ok(true.into());
        }
        if self.eat("false") {
            return Ok(false.into());
        }
        if self.s.starts_with('"') {
            return self.string().map(J::Str);
        }
        if self.eat("{") {
            let mut m = BTreeMap::new();
            self.ws();
            if !self.eat("}") {
                loop {
                    self.ws();
                    let k = self.string()?;
                    self.ws();
                    if !self.eat(":") || m.insert(k, self.value(d + 1)?).is_some() {
                        return Err(Error::Data);
                    }
                    self.ws();
                    if self.eat("}") {
                        break;
                    }
                    if !self.eat(",") {
                        return Err(Error::Data);
                    }
                }
            }
            return Ok(J::Obj(m));
        }
        if self.eat("[") {
            let mut a = vec![];
            self.ws();
            if !self.eat("]") {
                loop {
                    a.push(self.value(d + 1)?);
                    self.ws();
                    if self.eat("]") {
                        break;
                    }
                    if !self.eat(",") {
                        return Err(Error::Data);
                    }
                }
            }
            return Ok(J::List(a));
        }
        let orig = self.s;
        self.eat("-");
        if !self.eat("0") {
            self.digits()?
        }
        if self.eat(".") {
            self.digits()?
        }
        if self.eat("e") || self.eat("E") {
            if !self.eat("+") {
                self.eat("-");
            }
            self.digits()?
        }
        Ok(J::Num(orig[..orig.len() - self.s.len()].into()))
    }
}
#[test]
fn strict() {
    for bad in [
        r#"{"a":0,"\u0061":2}"#,
        "[[1,]]",
        "01",
        "NaN",
        "-",
        "[1]x",
        r#""\ud800""#,
        &"[".repeat(100),
    ] {
        assert!(J::parse(bad).is_err())
    }
    let a = J::parse(r#"{"ok":[true,false,1.5e-8,null,"\ud83d\ude04\n"]}"#).unwrap();
    assert_eq!(J::parse(&a.to_string()).unwrap(), a);
}
