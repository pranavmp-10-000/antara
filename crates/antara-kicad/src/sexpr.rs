//! S-expressions as KiCad writes them.
//!
//! The tree keeps only positions in the source, so parsing copies nothing and
//! every token, known or not, can be written back exactly.

use std::borrow::Cow;
use std::hash::{DefaultHasher, Hash, Hasher};

use antara_core::{Error, Result};

/// Nesting limit. KiCad's own files stay below 20.
const MAX_DEPTH: usize = 256;

#[derive(Debug)]
struct Raw {
    start: u32,
    end: u32,
    /// `None` for an atom.
    items: Option<Box<[Raw]>>,
}

/// A parsed file.
#[derive(Debug)]
pub struct Document<'a> {
    src: &'a str,
    top: Box<[Raw]>,
}

/// A list or an atom inside a document.
#[derive(Debug, Clone, Copy)]
pub struct Node<'a> {
    src: &'a str,
    raw: &'a Raw,
}

struct Parser<'a> {
    src: &'a [u8],
    pos: usize,
}

fn error(what: &str, pos: usize) -> Error {
    Error::Corrupt(format!("S-expression: {what} at byte {pos}"))
}

impl Parser<'_> {
    /// Skips white space and comment lines, which start with `#`.
    fn skip(&mut self) {
        while let Some(&b) = self.src.get(self.pos) {
            let line_start = || {
                let before = self.src[..self.pos].iter().rev();
                before
                    .take_while(|b| **b != b'\n')
                    .all(u8::is_ascii_whitespace)
            };
            if b == b'#' && line_start() {
                let rest = self.src[self.pos..].iter();
                self.pos += rest.take_while(|b| **b != b'\n').count();
            } else if b.is_ascii_whitespace() {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    /// Reads items up to a closing parenthesis or the end of the file.
    fn items(&mut self, depth: usize) -> Result<Box<[Raw]>> {
        if depth > MAX_DEPTH {
            return Err(error("nested too deeply", self.pos));
        }
        let mut items = Vec::new();
        loop {
            self.skip();
            let start = self.pos;
            let list = match self.src.get(self.pos) {
                None | Some(b')') => return Ok(items.into_boxed_slice()),
                Some(b'(') => {
                    self.pos += 1;
                    let list = self.items(depth + 1)?;
                    if self.src.get(self.pos) != Some(&b')') {
                        return Err(error("unclosed list", start));
                    }
                    self.pos += 1;
                    Some(list)
                }
                Some(b'"') => {
                    self.string(start)?;
                    None
                }
                Some(_) => {
                    let end = |b: &u8| b.is_ascii_whitespace() || matches!(b, b'(' | b')');
                    let rest = &self.src[self.pos..];
                    self.pos += rest.iter().position(end).unwrap_or(rest.len());
                    None
                }
            };
            items.push(Raw {
                start: start as u32,
                end: self.pos as u32,
                items: list,
            });
        }
    }

    fn string(&mut self, start: usize) -> Result<()> {
        self.pos += 1;
        loop {
            match self.src.get(self.pos) {
                None => return Err(error("unclosed string", start)),
                Some(b'"') => break,
                Some(b'\\') => self.pos += 2,
                Some(_) => self.pos += 1,
            }
        }
        self.pos += 1;
        Ok(())
    }
}

impl<'a> Document<'a> {
    /// Parses a whole file.
    pub fn parse(src: &'a str) -> Result<Document<'a>> {
        if u32::try_from(src.len()).is_err() {
            return Err(Error::Invalid("files over 4 GB are not supported".into()));
        }
        let mut parser = Parser {
            src: src.as_bytes(),
            pos: 0,
        };
        let top = parser.items(0)?;
        if parser.pos != src.len() {
            return Err(error("unexpected `)`", parser.pos));
        }
        Ok(Document { src, top })
    }

    /// Parses a file that must hold one list called `name`.
    pub fn root(&self, name: &str) -> Result<Node<'_>> {
        match self.items().next() {
            Some(node) if self.top.len() == 1 && node.is(name) => Ok(node),
            _ => Err(Error::Corrupt(format!("not a ({name} ...) file"))),
        }
    }

    /// The top-level items.
    pub fn items(&self) -> impl Iterator<Item = Node<'_>> {
        self.top.iter().map(|raw| Node { src: self.src, raw })
    }

    /// A number that is the same for two files with the same words in any
    /// order, apart from the lists in `skip`.
    pub fn fingerprint(&self, skip: &[&str]) -> u64 {
        fn add(node: Node, skip: &[&str], sum: &mut u64) {
            if !node.is_list() {
                let mut hasher = DefaultHasher::new();
                node.text().hash(&mut hasher);
                *sum = sum.wrapping_add(hasher.finish());
            } else if !skip.contains(&node.name()) {
                node.items().for_each(|n| add(n, skip, sum));
            }
        }
        let mut sum = 0;
        self.items().for_each(|n| add(n, skip, &mut sum));
        sum
    }

    /// Writes the document from its tree. Fails if anything but white space
    /// and comments lies between the items, which would mean that the tree is
    /// incomplete.
    pub fn write(&self) -> Result<String> {
        let mut out = String::with_capacity(self.src.len());
        self.write_items(&self.top, 0, self.src.len(), &mut out)?;
        Ok(out)
    }

    fn write_items(&self, items: &[Raw], from: usize, to: usize, out: &mut String) -> Result<()> {
        let mut at = from;
        for item in items {
            let (start, end) = (item.start as usize, item.end as usize);
            self.write_gap(at, start, out)?;
            match &item.items {
                None => out.push_str(&self.src[start..end]),
                Some(list) => {
                    out.push('(');
                    self.write_items(list, start + 1, end - 1, out)?;
                    out.push(')');
                }
            }
            at = end;
        }
        self.write_gap(at, to, out)
    }

    fn write_gap(&self, from: usize, to: usize, out: &mut String) -> Result<()> {
        let gap = &self.src[from..to];
        let blank = |line: &str| line.trim().is_empty() || line.trim_start().starts_with('#');
        if !gap.lines().all(blank) {
            return Err(error("text was not parsed", from));
        }
        out.push_str(gap);
        Ok(())
    }
}

impl<'a> Node<'a> {
    /// The source text of the node.
    pub fn source(self) -> &'a str {
        &self.src[self.raw.start as usize..self.raw.end as usize]
    }

    /// The items of a list; an atom has none.
    pub fn items(self) -> impl DoubleEndedIterator<Item = Node<'a>> {
        let items = self.raw.items.as_deref().unwrap_or_default();
        items.iter().map(move |raw| Node { src: self.src, raw })
    }

    /// Whether the node is a list.
    pub fn is_list(self) -> bool {
        self.raw.items.is_some()
    }

    /// The first word of a list, such as `symbol`; empty if there is none.
    pub fn name(self) -> &'a str {
        self.items()
            .next()
            .filter(|n| !n.is_list())
            .map_or("", Node::source)
    }

    /// Whether the node is a list that starts with `name`.
    pub fn is(self, name: &str) -> bool {
        self.name() == name
    }

    /// The first list inside this one that starts with `name`.
    pub fn get(self, name: &str) -> Option<Node<'a>> {
        self.items().find(|n| n.is(name))
    }

    /// Every list inside this one that starts with `name`.
    pub fn all(self, name: &str) -> impl Iterator<Item = Node<'a>> {
        self.items().filter(move |n| n.is(name))
    }

    /// The value of an atom without its quotes and escapes.
    pub fn text(self) -> Cow<'a, str> {
        let src = self.source();
        let Some(inner) = src.strip_prefix('"').and_then(|s| s.strip_suffix('"')) else {
            return Cow::Borrowed(src);
        };
        if !inner.contains('\\') {
            return Cow::Borrowed(inner);
        }
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            out.push(match c {
                '\\' => match chars.next() {
                    Some('n') => '\n',
                    Some('r') => '\r',
                    Some('t') => '\t',
                    Some(other) => other,
                    None => break,
                },
                c => c,
            });
        }
        Cow::Owned(out)
    }

    /// The text of item `n`, counting the name as 0; empty if missing.
    pub fn arg(self, n: usize) -> Cow<'a, str> {
        self.items().nth(n).map_or(Cow::Borrowed(""), Node::text)
    }

    /// The first argument of the list `name` inside this one.
    pub fn value(self, name: &str) -> Option<Cow<'a, str>> {
        self.get(name).map(|n| n.arg(1))
    }

    /// Item `n` as a length in nanometres; 0 if missing.
    pub fn nm(self, n: usize) -> i64 {
        self.items().nth(n).map_or(0, |n| parse_nm(n.source()))
    }

    /// Whether the list contains the bare word `name`, or `(name yes)`.
    pub fn flag(self, name: &str) -> bool {
        self.items().skip(1).any(|n| {
            (!n.is_list() && n.source() == name)
                || (n.is(name) && !matches!(&*n.arg(1), "no" | "none" | "false"))
        })
    }
}

/// Reads a decimal number of millimetres as whole nanometres, without the
/// rounding errors of floating point.
pub fn parse_nm(text: &str) -> i64 {
    let (sign, digits) = match text.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, text),
    };
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    let plain = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if !plain(whole) || !plain(fraction) || whole.len() > 9 {
        let mm = text.parse::<f64>().unwrap_or(0.0);
        return (mm * 1e6).round() as i64;
    }
    let mut nm = whole.parse::<i64>().unwrap_or(0) * 1_000_000;
    let mut unit = 100_000;
    for digit in fraction.bytes().take(6) {
        nm += i64::from(digit - b'0') * unit;
        unit /= 10;
    }
    nm += i64::from(fraction.as_bytes().get(6).is_some_and(|d| *d >= b'5'));
    sign * nm
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_every_byte() {
        let src = "# note\n(a (b \"x\\\"(\" 1.0 )\r\n\t(new-token |ab+/=| (c)) )\n\n# end\n";
        let doc = Document::parse(src).unwrap();
        assert_eq!(doc.write().unwrap(), src);
        let root = doc.root("a").unwrap();
        assert_eq!(root.value("b").unwrap(), "x\"(");
        assert_eq!(root.get("new-token").unwrap().arg(1), "|ab+/=|");
        assert!(root.get("missing").is_none());
    }

    #[test]
    fn decodes_escapes() {
        let doc = Document::parse(r#"(t "a\nb\\n\"")"#).unwrap();
        assert_eq!(doc.root("t").unwrap().arg(1), "a\nb\\n\"");
    }

    #[test]
    fn rejects_damage() {
        let deep = "(".repeat(100_000) + &")".repeat(100_000);
        for bad in ["(a", "(a))", ")", "(a \"b)", "\"\\", "(a \"b\\", &deep] {
            assert!(Document::parse(bad).is_err());
        }
        assert!(Document::parse("(b)").unwrap().root("a").is_err());
        assert!(Document::parse("(a) (a)").unwrap().root("a").is_err());
    }

    #[test]
    fn reads_lengths_exactly() {
        let all = [
            "1.27",
            "-0.000001",
            "2",
            "1e-05",
            "0.1234565",
            "-1.5",
            "x",
            "-",
            "",
        ];
        let nm = [1_270_000, -1, 2_000_000, 10, 123_457, -1_500_000, 0, 0, 0];
        assert_eq!(all.map(parse_nm), nm);
    }
}
