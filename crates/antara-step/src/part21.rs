//! Reads the text encoding of STEP files (ISO 10303-21).
//!
//! The first pass only finds where each entity is. Its parameters are parsed
//! when someone asks for them, because most of a file is never looked at
//! twice.

/// Nesting limit of parameters.
const MAX_DEPTH: usize = 64;

/// One parameter of an entity.
#[derive(Debug, Clone, PartialEq)]
pub enum Param<'a> {
    /// `$`, or `*` for a value that follows from others.
    Unset,
    /// A whole number.
    Int(i64),
    /// Any other number.
    Real(f64),
    /// Text as it is in the file; see [`text`].
    Text(&'a [u8]),
    /// `.NAME.`, without the dots.
    Enum(&'a str),
    /// Bits in hexadecimal.
    Binary(&'a [u8]),
    /// `#12`
    Ref(u64),
    /// Parameters in parentheses.
    List(Vec<Param<'a>>),
    /// A value with its type, such as `LENGTH_MEASURE(2.5)`.
    Typed(&'a str, Vec<Param<'a>>),
}

impl<'a> Param<'a> {
    /// The entity it refers to.
    pub fn id(&self) -> Option<u64> {
        match self {
            Param::Ref(id) => Some(*id),
            _ => None,
        }
    }

    /// The number, also if it has a type.
    pub fn number(&self) -> Option<f64> {
        match self {
            Param::Int(n) => Some(*n as f64),
            Param::Real(n) => Some(*n),
            Param::Typed(_, all) => all.first()?.number(),
            _ => None,
        }
    }

    /// The items of a list.
    pub fn list(&self) -> Option<&[Param<'a>]> {
        match self {
            Param::List(all) => Some(all),
            _ => None,
        }
    }

    /// Whether it is `.T.`; `None` if it is not a logical value.
    pub fn truth(&self) -> Option<bool> {
        match self {
            Param::Enum("T") => Some(true),
            Param::Enum("F") => Some(false),
            _ => None,
        }
    }

    /// The text, decoded.
    pub fn text(&self) -> Option<String> {
        match self {
            Param::Text(raw) => Some(text(raw)),
            _ => None,
        }
    }
}

/// One entity. Most have a single type; a complex one has several, each with
/// its own parameters.
#[derive(Debug, Clone, PartialEq)]
pub struct Entity<'a> {
    /// Type and parameters.
    pub parts: Vec<(&'a str, Vec<Param<'a>>)>,
}

impl<'a> Entity<'a> {
    /// The type, or an empty text for a complex entity.
    pub fn kind(&self) -> &'a str {
        match &self.parts[..] {
            [(kind, _)] => kind,
            _ => "",
        }
    }

    /// Parameters of the part with this type.
    pub fn part(&self, kind: &str) -> Option<&[Param<'a>]> {
        let part = self.parts.iter().find(|p| p.0 == kind)?;
        Some(&part.1)
    }

    /// A parameter of an entity with a single type.
    pub fn get(&self, n: usize) -> Option<&Param<'a>> {
        match &self.parts[..] {
            [(_, all)] => all.get(n),
            _ => None,
        }
    }
}

/// An indexed file.
pub struct File<'a> {
    bytes: &'a [u8],
    /// Number, start and end of each entity, by number.
    places: Vec<(u64, usize, usize)>,
}

impl<'a> File<'a> {
    /// Finds every entity of a file.
    pub fn read(bytes: &'a [u8]) -> Result<File<'a>, String> {
        let start = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        if !start.trim_ascii_start().starts_with(b"ISO-10303-21") {
            return Err("not a STEP file".into());
        }
        let mut places = Vec::new();
        let mut scan = Scan { bytes, at: 0 };
        let (mut data, mut ended) = (false, false);
        while let Some((start, end)) = scan.statement()? {
            match &bytes[start..end] {
                [b'#', rest @ ..] if data => {
                    let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
                    let id = number(&rest[..digits]).ok_or("damaged entity number")?;
                    let mut inner = Scan {
                        bytes,
                        at: start + 1 + digits,
                    };
                    inner.space();
                    if inner.next() != Some(b'=') {
                        return Err(format!("#{id} has no value"));
                    }
                    inner.space();
                    places.push((id, inner.at, end));
                }
                word if word.starts_with(b"DATA") => data = true,
                b"ENDSEC" => data = false,
                b"END-ISO-10303-21" => {
                    ended = true;
                    break;
                }
                _ => {}
            }
        }
        if !ended {
            return Err("the file is cut off".into());
        }
        if !places.is_sorted_by(|a, b| a.0 < b.0) {
            places.sort_unstable();
            if let Some(twice) = places.windows(2).find(|w| w[0].0 == w[1].0) {
                return Err(format!("#{} exists twice", twice[0].0));
            }
        }
        Ok(File { bytes, places })
    }

    /// Numbers of all entities, in ascending order.
    pub fn ids(&self) -> impl Iterator<Item = u64> {
        self.places.iter().map(|p| p.0)
    }

    /// Where an entity is among all of them.
    pub fn index(&self, id: u64) -> Option<usize> {
        self.places.binary_search_by_key(&id, |p| p.0).ok()
    }

    fn range(&self, id: u64) -> Result<(usize, usize), String> {
        let at = self.index(id).ok_or_else(|| format!("#{id} is missing"))?;
        Ok((self.places[at].1, self.places[at].2))
    }

    /// How many bytes an entity takes.
    pub fn len(&self, id: u64) -> usize {
        self.range(id).map_or(0, |(start, end)| end - start)
    }

    /// The type of an entity without parsing it; empty for a complex one.
    pub fn kind(&self, id: u64) -> &'a str {
        let Ok((start, end)) = self.range(id) else {
            return "";
        };
        let text = &self.bytes[..end];
        Scan {
            bytes: text,
            at: start,
        }
        .word()
    }

    /// Parses an entity.
    pub fn get(&self, id: u64) -> Result<Entity<'a>, String> {
        let (start, end) = self.range(id)?;
        let mut scan = Scan {
            bytes: &self.bytes[..end],
            at: start,
        };
        let damaged = || format!("#{id} is damaged");
        let mut parts = Vec::new();
        if scan.peek() == Some(b'(') {
            scan.at += 1;
            scan.space();
            while scan.peek() != Some(b')') {
                parts.push(scan.record().ok_or_else(damaged)?);
                scan.space();
            }
        } else {
            parts.push(scan.record().ok_or_else(damaged)?);
        }
        if parts.is_empty() {
            return Err(damaged());
        }
        Ok(Entity { parts })
    }

    /// Calls `found` with every entity that this one refers to.
    pub fn refs(&self, id: u64, mut found: impl FnMut(u64)) {
        let Ok((start, end)) = self.range(id) else {
            return;
        };
        let mut scan = Scan {
            bytes: &self.bytes[..end],
            at: start,
        };
        while let Some(b) = scan.next() {
            match b {
                b'\'' | b'"' => scan.quoted(b),
                b'/' if scan.peek() == Some(b'*') => scan.comment(),
                b'#' => {
                    let digits = scan.digits();
                    if let Some(id) = number(digits) {
                        found(id);
                    }
                }
                _ => {}
            }
        }
    }
}

fn number(digits: &[u8]) -> Option<u64> {
    std::str::from_utf8(digits).ok()?.parse().ok()
}

struct Scan<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Scan<'a> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn next(&mut self) -> Option<u8> {
        let byte = self.peek()?;
        self.at += 1;
        Some(byte)
    }

    /// Moves behind the end of quoted text. A doubled quote only ends one text
    /// and starts another, which makes no difference here.
    fn quoted(&mut self, quote: u8) {
        let rest = &self.bytes[self.at..];
        let end = rest.iter().position(|b| *b == quote);
        self.at += end.map_or(rest.len(), |n| n + 1);
    }

    /// Moves behind a comment whose `/` was read.
    fn comment(&mut self) {
        self.at += 1;
        let rest = &self.bytes[self.at.min(self.bytes.len())..];
        let end = rest.windows(2).position(|w| w == b"*/");
        self.at = end.map_or(self.bytes.len(), |n| self.at + n + 2);
    }

    /// Skips white space and comments.
    fn space(&mut self) {
        while let Some(b) = self.peek() {
            if b.is_ascii_whitespace() {
                self.at += 1;
            } else if b == b'/' && self.bytes.get(self.at + 1) == Some(&b'*') {
                self.at += 1;
                self.comment();
            } else {
                break;
            }
        }
    }

    /// Start and end of the next statement, without its semicolon.
    fn statement(&mut self) -> Result<Option<(usize, usize)>, String> {
        self.space();
        let start = self.at;
        while let Some(b) = self.next() {
            match b {
                b';' => return Ok(Some((start, self.at - 1))),
                b'\'' | b'"' => self.quoted(b),
                b'/' if self.peek() == Some(b'*') => self.comment(),
                _ => {}
            }
        }
        Ok(None)
    }

    fn take(&mut self, accept: impl Fn(u8) -> bool) -> &'a [u8] {
        let rest = &self.bytes[self.at..];
        let len = rest.iter().take_while(|b| accept(**b)).count();
        self.at += len;
        &rest[..len]
    }

    fn digits(&mut self) -> &'a [u8] {
        self.take(|b| b.is_ascii_digit())
    }

    fn word(&mut self) -> &'a str {
        let word = self.take(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'!');
        std::str::from_utf8(word).unwrap_or_default()
    }

    /// A type with its parameters.
    fn record(&mut self) -> Option<(&'a str, Vec<Param<'a>>)> {
        let kind = self.word();
        self.space();
        if kind.is_empty() || self.next()? != b'(' {
            return None;
        }
        Some((kind, self.params(0)?))
    }

    /// Parameters up to the closing parenthesis; the opening one was read.
    fn params(&mut self, depth: usize) -> Option<Vec<Param<'a>>> {
        let mut out = Vec::new();
        if depth > MAX_DEPTH {
            return None;
        }
        self.space();
        if self.peek()? == b')' {
            self.at += 1;
            return Some(out);
        }
        loop {
            self.space();
            out.push(self.param(depth)?);
            self.space();
            match self.next()? {
                b',' => {}
                b')' => return Some(out),
                _ => return None,
            }
        }
    }

    fn param(&mut self, depth: usize) -> Option<Param<'a>> {
        let start = self.at;
        Some(match self.next()? {
            b'$' | b'*' => Param::Unset,
            b'#' => Param::Ref(number(self.digits())?),
            b'(' => Param::List(self.params(depth + 1)?),
            b'\'' => {
                loop {
                    self.quoted(b'\'');
                    if self.peek() != Some(b'\'') {
                        break;
                    }
                    self.at += 1;
                }
                let raw = &self.bytes[start + 1..self.at];
                Param::Text(raw.strip_suffix(b"'")?)
            }
            b'"' => {
                self.quoted(b'"');
                Param::Binary(self.bytes[start + 1..self.at].strip_suffix(b"\"")?)
            }
            b'.' if self.peek()?.is_ascii_alphabetic() => {
                let name = self.word();
                (self.next()? == b'.').then_some(Param::Enum(name))?
            }
            b if b.is_ascii_digit() || matches!(b, b'-' | b'+' | b'.') => {
                self.take(|b| b.is_ascii_digit() || b"+-.eE".contains(&b));
                let text = std::str::from_utf8(&self.bytes[start..self.at]).ok()?;
                match text.parse::<i64>() {
                    Ok(n) => Param::Int(n),
                    Err(_) => Param::Real(text.parse().ok().filter(|n: &f64| n.is_finite())?),
                }
            }
            b if b.is_ascii_alphabetic() || b == b'!' => {
                self.at = start;
                let kind = self.word();
                self.space();
                if self.next()? != b'(' {
                    return None;
                }
                Param::Typed(kind, self.params(depth + 1)?)
            }
            _ => return None,
        })
    }
}

/// Decodes text: doubled quotes and the escapes for other alphabets.
pub fn text(raw: &[u8]) -> String {
    let mut out = String::new();
    // Files should be ASCII; many programs write UTF-8 all the same.
    let raw = String::from_utf8_lossy(raw);
    let mut rest: &str = &raw;
    while let Some(at) = rest.find(['\\', '\'']) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let wide = |digits: usize| {
            let body = &rest.get(4..)?;
            let end = body.find("\\X0\\")?;
            let hex = body.as_bytes()[..end].chunks(digits);
            let codes = hex.map(|c| u32::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok());
            let codes: Vec<u32> = codes.collect::<Option<_>>()?;
            let text = if digits == 4 {
                let units: Vec<u16> = codes.iter().map(|c| *c as u16).collect();
                String::from_utf16_lossy(&units)
            } else {
                codes.iter().filter_map(|c| char::from_u32(*c)).collect()
            };
            Some((text, 4 + end + 4))
        };
        let decoded = if rest.starts_with("''") {
            Some(("'".into(), 2))
        } else if rest.starts_with("\\\\") {
            Some(("\\".into(), 2))
        } else if rest.starts_with("\\X2\\") {
            wide(4)
        } else if rest.starts_with("\\X4\\") {
            wide(8)
        } else if rest.starts_with("\\X\\") {
            let code = rest.get(3..5).and_then(|h| u8::from_str_radix(h, 16).ok());
            code.map(|c| (char::from(c).to_string(), 5))
        } else if rest.starts_with("\\S\\") {
            let next = rest.as_bytes().get(3).filter(|b| b.is_ascii());
            next.map(|b| (char::from(b | 0x80).to_string(), 4))
        } else {
            None
        };
        let (text, used) = decoded.unwrap_or_else(|| (rest[..1].to_owned(), 1));
        out.push_str(&text);
        rest = &rest[used..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn wrap(data: &str) -> String {
        format!("ISO-10303-21;\nHEADER;\nENDSEC;\nDATA;\n{data}\nENDSEC;\nEND-ISO-10303-21;\n")
    }

    #[test]
    fn reads_every_kind_of_parameter() {
        let file = wrap(
            "#2 = A ( 'it''s; #9', $, *, -1.5E-3, 7, .T., #1, (1., (#1)), \
             LENGTH_MEASURE(2.), \"0F\", () ) ; /* #3=B(); */ #1=(B()C(1));",
        );
        let file = File::read(file.as_bytes()).unwrap();
        assert_eq!(file.ids().collect::<Vec<_>>(), [1, 2]);
        let a = file.get(2).unwrap();
        assert_eq!((a.kind(), file.kind(2)), ("A", "A"));
        assert_eq!(a.get(0).unwrap().text().unwrap(), "it's; #9");
        assert_eq!(a.get(3), Some(&Param::Real(-0.0015)));
        assert_eq!(a.get(4), Some(&Param::Int(7)));
        assert_eq!(a.get(5).unwrap().truth(), Some(true));
        assert_eq!(a.get(8).unwrap().number(), Some(2.0));
        assert_eq!(a.get(10), Some(&Param::List(vec![])));
        let mut refs = vec![];
        file.refs(2, |id| refs.push(id));
        assert_eq!(refs, [1, 1]);
        let complex = file.get(1).unwrap();
        assert_eq!((complex.kind(), file.kind(1)), ("", ""));
        assert_eq!(complex.part("C"), Some(&[Param::Int(1)][..]));
    }

    #[test]
    fn decodes_text() {
        assert_eq!(text(br"\X2\00FC\X0\ber"), "über");
        assert_eq!(text(br"\X\FCber \S\| \\ '' \q"), "über ü \\ ' \\q");
        assert_eq!(text(br"\X4\0001F600\X0\"), "😀");
        assert_eq!(text(br"\X2\00F"), r"\X2\00F");
        assert_eq!(text("ü\\".as_bytes()), "ü\\");
    }

    #[test]
    fn damaged_files_are_errors() {
        let good = wrap("#1=A((1,2),'x');");
        for n in 0..good.trim_end().len() {
            assert!(File::read(&good.as_bytes()[..n]).is_err(), "{n}");
        }
        for bad in [
            "#1=A(;",
            "#1=A(1 2);",
            "#1=();",
            "#1=A('x);",
            "#1=A(1E999);",
        ] {
            let text = wrap(bad);
            let file = File::read(text.as_bytes());
            assert!(file.is_err() || file.unwrap().get(1).is_err(), "{bad}");
        }
        assert!(File::read(wrap("#1=A();#1=B();").as_bytes()).is_err());
        let deep = wrap(&format!(
            "#1=A{}{};",
            "(".repeat(100_000),
            ")".repeat(100_000)
        ));
        assert!(File::read(deep.as_bytes()).unwrap().get(1).is_err());
        assert!(File::read(wrap("").as_bytes()).unwrap().get(1).is_err());
    }
}
