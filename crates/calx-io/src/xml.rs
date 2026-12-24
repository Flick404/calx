//! Small XML helpers: decoding, a tree for the small parts, and escaping.

use quick_xml::events::{BytesRef, BytesStart, Event};
use quick_xml::{Reader, XmlVersion};

use crate::Error;

/// Elements nested deeper than this are ignored, so that a hostile file
/// cannot exhaust the stack.
const MAX_DEPTH: usize = 64;

/// Bytes of an XML part as text. Handles UTF-8 and UTF-16 with a byte order mark.
pub fn decode(bytes: &[u8]) -> String {
    match bytes {
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        [0xFF, 0xFE, rest @ ..] => decode_utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => decode_utf16(rest, u16::from_be_bytes),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

fn decode_utf16(bytes: &[u8], unit: fn([u8; 2]) -> u16) -> String {
    let units = bytes.as_chunks::<2>().0.iter().map(|&b| unit(b));
    char::decode_utf16(units)
        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

/// A reader that reports `<a/>` as a start and an end.
pub fn reader(text: &str) -> Reader<&[u8]> {
    let mut r = Reader::from_str(text);
    r.config_mut().expand_empty_elements = true;
    r.config_mut().allow_dangling_amp = true;
    r
}

pub fn error(part: &str, e: quick_xml::Error) -> Error {
    Error::Xml(format!("{part}: {e}"))
}

/// The value of an attribute, looked up by its name without a prefix.
pub fn attr(e: &BytesStart<'_>, name: &str) -> Option<String> {
    let mut attrs = e.attributes();
    attrs.with_checks(false);
    let found = attrs
        .filter_map(Result::ok)
        .find(|a| a.key.local_name().as_ref() == name)?;
    Some(match found.normalized_value(XmlVersion::Implicit1_0) {
        Ok(v) => v.into_owned(),
        // An unknown entity: better the raw text than nothing.
        Err(_) => found.value.to_string(),
    })
}

/// Appends what an entity such as `&amp;` or `&#10;` stands for.
pub fn push_entity(r: &BytesRef<'_>, out: &mut String) {
    if let Ok(Some(c)) = r.resolve_char_ref() {
        out.push(c);
        return;
    }
    let name: &str = r;
    match name {
        "lt" => out.push('<'),
        "gt" => out.push('>'),
        "amp" => out.push('&'),
        "quot" => out.push('"'),
        "apos" => out.push('\''),
        other => {
            out.push('&');
            out.push_str(other);
            out.push(';');
        }
    }
}

/// An element with everything below it.
#[derive(Default, Debug)]
pub struct Node {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Node>,
    pub text: String,
}

impl Node {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    pub fn num<T: std::str::FromStr>(&self, name: &str) -> Option<T> {
        self.attr(name)?.trim().parse().ok()
    }

    pub fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.name == name)
    }

    pub fn children<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> {
        self.children.iter().filter(move |c| c.name == name)
    }

    /// The items of a list element: `list("fonts", "font")`.
    pub fn list<'a>(&'a self, list: &str, item: &'a str) -> impl Iterator<Item = &'a Node> {
        self.child(list)
            .into_iter()
            .flat_map(move |l| l.children(item))
    }

    /// The first element of this name at any depth.
    pub fn find(&self, name: &str) -> Option<&Node> {
        if self.name == name {
            return Some(self);
        }
        self.children.iter().find_map(|c| c.find(name))
    }
}

/// Reads a whole part into a tree. Names lose their namespace prefix.
pub fn parse_tree(text: &str, part: &str) -> Result<Node, Error> {
    let mut r = reader(text);
    let mut stack = vec![Node::default()];
    let mut skipped = 0usize;
    loop {
        match r.read_event().map_err(|e| error(part, e))? {
            Event::Start(e) => {
                if stack.len() > MAX_DEPTH {
                    skipped += 1;
                    continue;
                }
                let mut attrs = e.attributes();
                attrs.with_checks(false);
                let attrs = attrs
                    .filter_map(Result::ok)
                    .map(|a| {
                        let value = match a.normalized_value(XmlVersion::Implicit1_0) {
                            Ok(v) => v.into_owned(),
                            Err(_) => a.value.to_string(),
                        };
                        (a.key.local_name().as_ref().to_string(), value)
                    })
                    .collect();
                let name = e.local_name().as_ref().to_string();
                stack.push(Node {
                    name,
                    attrs,
                    ..Node::default()
                });
            }
            Event::End(_) => {
                if skipped > 0 {
                    skipped -= 1;
                } else if stack.len() > 1 {
                    if let (Some(done), Some(parent)) = (stack.pop(), stack.last_mut()) {
                        parent.children.push(done);
                    }
                }
            }
            Event::Text(t) => {
                if let (0, Some(n)) = (skipped, stack.last_mut()) {
                    n.text.push_str(&t.xml10_content());
                }
            }
            Event::CData(t) => {
                if let (0, Some(n)) = (skipped, stack.last_mut()) {
                    n.text.push_str(&t.xml10_content());
                }
            }
            Event::GeneralRef(t) => {
                if let (0, Some(n)) = (skipped, stack.last_mut()) {
                    push_entity(&t, &mut n.text);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if stack.len() > 1 {
        return Err(Error::Xml(format!("{part}: the part ends too early")));
    }
    let mut root = stack.pop().unwrap_or_default();
    if root.children.is_empty() {
        return Err(Error::Xml(format!("{part}: the part is empty")));
    }
    Ok(root.children.swap_remove(0))
}

/// The code unit at the start of `s` if it reads `_xHHHH_`.
fn escape_at(s: &str) -> Option<u16> {
    let b = s.as_bytes();
    if b.len() < 7 || b[0] != b'_' || b[1] != b'x' || b[6] != b'_' {
        return None;
    }
    let mut v = 0u16;
    for &h in &b[2..6] {
        v = v * 16 + (h as char).to_digit(16)? as u16;
    }
    Some(v)
}

/// Resolves the `_xHHHH_` escapes spreadsheets use for characters XML cannot hold.
pub fn unescape(s: &str) -> String {
    if !s.contains("_x") {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(p) = rest.find("_x") {
        out.push_str(&rest[..p]);
        rest = &rest[p..];
        let Some(unit) = escape_at(rest) else {
            out.push_str("_x");
            rest = &rest[2..];
            continue;
        };
        if let Some(c) = char::from_u32(unit as u32) {
            out.push(c);
            rest = &rest[7..];
            continue;
        }
        // Half of a surrogate pair: only meaningful together with the other half.
        match rest
            .get(7..)
            .and_then(escape_at)
            .map(|low| char::decode_utf16([unit, low]).next())
        {
            Some(Some(Ok(c))) => {
                out.push(c);
                rest = &rest[14..];
            }
            _ => {
                out.push_str(&rest[..7]);
                rest = &rest[7..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn escape_into(s: &str, attribute: bool, out: &mut String) {
    for (i, c) in s.char_indices() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attribute => out.push_str("&quot;"),
            '\n' if attribute => out.push_str("&#10;"),
            '\t' if attribute => out.push_str("&#9;"),
            '\n' | '\t' => out.push(c),
            '\0'..='\x1F' | '\u{FFFE}' | '\u{FFFF}' => {
                out.push_str(&format!("_x{:04X}_", c as u32))
            }
            // Text that happens to look like an escape has its underscore escaped.
            '_' if escape_at(&s[i..]).is_some() => out.push_str("_x005F_"),
            _ => out.push(c),
        }
    }
}

/// Text for the inside of an element.
pub fn text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    escape_into(s, false, &mut out);
    out
}

/// Text for a double-quoted attribute.
pub fn attribute(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    escape_into(s, true, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_round_trip() {
        for s in [
            "plain",
            "a\u{1}b",
            "_x0041_",
            "__x0041_",
            "_x",
            "_xZZZZ_",
            "tab\tnl\ncr\r",
            "é_x00é",
        ] {
            assert_eq!(unescape(&text(s)), s, "{s:?}");
        }
        assert_eq!(unescape("_xD83D__xDE00_"), "\u{1F600}");
        assert_eq!(unescape("_xD83D_x"), "_xD83D_x");
        assert_eq!(text("a\rb"), "a_x000D_b");
        assert_eq!(attribute("\"a\"\n<&"), "&quot;a&quot;&#10;&lt;&amp;");
    }

    #[test]
    fn tree() {
        let t = parse_tree("<x:a b='1&amp;2'><c/>t&lt;<![CDATA[<u>]]></x:a>", "p").unwrap();
        assert_eq!(
            (t.name.as_str(), t.attr("b"), t.text.as_str()),
            ("a", Some("1&2"), "t<<u>")
        );
        assert!(t.child("c").is_some());
        assert!(parse_tree("<a><b>", "p").is_err());
        assert!(parse_tree("", "p").is_err());
        let deep = "<a>".repeat(50_000) + &"</a>".repeat(50_000);
        assert!(parse_tree(&deep, "p").is_ok());
    }

    #[test]
    fn utf16_parts() {
        let bytes: Vec<u8> = [0xFFu8, 0xFE]
            .into_iter()
            .chain("<é/>".encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        assert_eq!(decode(&bytes), "<é/>");
    }
}
