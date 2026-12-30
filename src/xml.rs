//! Reading the XML that cameras (ONVIF) and Windows' event log answer with: elements by their own name, whatever prefix
//! the sender puts before it ("tt:Width" is "Width"). Not for everything XML can be: these answers are small and regular,
//! and a mistake a camera makes in one part mustn't keep the rest from being read.
//!
//! What is read comes out as it was meant ("&amp;" is "&"); `escape` is for what goes into a message.

use std::collections::BTreeMap;

/// "a&b" → "a&amp;b".
pub fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

/// "a&amp;b" → "a&b".
pub fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&#38;", "&").replace("&amp;", "&")
}

/// Every tag: (what is between its < and >, its name without a prefix, where what follows it starts).
fn tags(xml: &str) -> impl Iterator<Item = (&str, &str, usize)> {
    let mut pos = 0;
    std::iter::from_fn(move || {
        let start = pos + xml[pos..].find('<')? + 1;
        let end = start + xml[start..].find('>')?;
        pos = end + 1;
        let tag = &xml[start..end];
        Some((tag, full_name(tag).rsplit(':').next().unwrap_or(""), pos))
    })
}

/// The name in a tag, with its prefix.
fn full_name(tag: &str) -> &str {
    tag.split_whitespace().next().unwrap_or("")
}

/// Where the text of the first element `name` that isn't empty starts.
fn inside(xml: &str, name: &str) -> Option<usize> {
    tags(xml).find(|(tag, own, _)| *own == name && !tag.starts_with('/') && !tag.ends_with('/')).map(|(_, _, at)| at)
}

/// Every element `name`: (its opening tag, what is in it). Those inside another of the same name aren't listed.
pub fn elements<'a>(xml: &'a str, name: &str) -> Vec<(&'a str, &'a str)> {
    let mut out = Vec::new();
    let mut done = 0;
    for (tag, own, at) in tags(xml) {
        if own != name || at <= done || tag.starts_with(['/', '?']) {
            continue;
        }
        if tag.ends_with('/') {
            out.push((tag, ""));
        } else if let Some((inner, _)) = xml[at..].split_once(&format!("</{}>", full_name(tag))) {
            out.push((tag, inner));
            done = at + inner.len();
        }
    }
    out
}

/// The text of the first element `name`.
pub fn tag_text(xml: &str, name: &str) -> Option<String> {
    let (text, _) = xml[inside(xml, name)?..].split_once("</")?;
    Some(unescape(text.trim()))
}

/// The same, or nothing.
pub fn text(xml: &str, name: &str) -> String {
    tag_text(xml, name).unwrap_or_default()
}

/// The number in the first element `name`.
pub fn num(xml: &str, name: &str) -> Option<f64> {
    tag_text(xml, name)?.parse().ok()
}

/// An attribute in an opening tag, in either kind of quotes.
pub fn attr(tag: &str, name: &str) -> Option<String> {
    let starts = |(i, _): &(usize, &str)| tag[..*i].ends_with(|c: char| c.is_whitespace() || c == ':') && tag[i + name.len()..].starts_with('=');
    let (at, _) = tag.match_indices(name).find(starts)?;
    let value = &tag[at + name.len() + 1..];
    let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    Some(unescape(value[1..].split_once(quote)?.0))
}

/// The attribute `attr` of every element `name`.
pub fn attr_values(xml: &str, name: &str, attr: &str) -> Vec<String> {
    tags(xml).filter(|(_, own, _)| *own == name).filter_map(|(tag, ..)| self::attr(tag, attr)).collect()
}

/// `xml` with another text in its first element `name`.
pub fn set_text(xml: &str, name: &str, value: &str) -> String {
    match inside(xml, name).and_then(|at| Some((at, at + xml[at..].find("</")?))) {
        Some((from, to)) => format!("{}{}{}", &xml[..from], escape(value), &xml[to..]),
        None => xml.to_string(),
    }
}

/// The prefixes an answer uses, so that a piece of it can be sent back.
pub fn namespaces(xml: &str) -> String {
    let mut seen = BTreeMap::new();
    let mut rest = xml;
    while let Some((_, r)) = rest.split_once("xmlns:") {
        if let Some((prefix, v)) = r.split_once("=\"")
            && let Some((uri, _)) = v.split_once('"')
            && !prefix.contains(|c: char| c.is_whitespace() || c == '>')
        {
            seen.entry(prefix).or_insert(uri);
        }
        rest = r;
    }
    seen.iter().map(|(p, u)| format!(r#" xmlns:{p}="{u}""#)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPLY: &str = r#"<?xml version="1.0"?><env:Envelope xmlns:env="e" xmlns:tt="http://www.onvif.org/ver10/schema"><tds:NetworkInterfaces token="eth0"><tt:IPv4><tt:Config><tt:Manual><tt:Address>192.168.1.64</tt:Address><tt:PrefixLength> 24 </tt:PrefixLength></tt:Manual><tt:DHCP>false</tt:DHCP></tt:Config></tt:IPv4></tds:NetworkInterfaces></env:Envelope>"#;

    #[test]
    fn elements_texts_and_numbers() {
        let e = elements(REPLY, "NetworkInterfaces");
        assert_eq!(e.len(), 1);
        assert_eq!(attr(e[0].0, "token").as_deref(), Some("eth0"));
        let m = elements(e[0].1, "Manual");
        assert_eq!((text(m[0].1, "Address").as_str(), num(m[0].1, "PrefixLength")), ("192.168.1.64", Some(24.0)));
        assert_eq!((tag_text(REPLY, "Gateway"), text(REPLY, "Gateway")), (None, String::new()));
        assert!(namespaces(REPLY).contains(r#"xmlns:tt="http://www.onvif.org/ver10/schema""#));
        // Empty ones, ones inside another, and an answer that was cut off.
        let x = r#"<a:P token="1"/><a:P token="2"><b:P token="3">x</b:P></a:P><a:P token="4"><c>"#;
        assert_eq!(elements(x, "P"), [(r#"a:P token="1"/"#, ""), (r#"a:P token="2""#, r#"<b:P token="3">x</b:P>"#)]);
        assert_eq!(attr_values(x, "P", "token"), ["1", "2", "3", "4"]);
        assert_eq!((tag_text("<a", "a"), tag_text("<a>b", "a"), elements("", "a").len()), (None, None, 0));
    }

    #[test]
    fn attributes_and_signs() {
        assert_eq!(attr("P Profiletoken=\"no\" token='a &amp; \"b\"'", "token").as_deref(), Some("a & \"b\""));
        assert_eq!(attr("P\ttoken=\"\u{e9}\u{1f600}\"", "token").as_deref(), Some("\u{e9}\u{1f600}"));
        assert_eq!((attr("P token=", "token"), attr("P token=\"a", "token"), attr("token", "token")), (None, None, None));
        assert_eq!(tag_text("<Uri>rtsp://a/?x=1&amp;y=2</Uri>", "Uri").as_deref(), Some("rtsp://a/?x=1&y=2"));
        for s in ["a&b<c>\"d\"'e'", "&lt;", "plain"] {
            assert_eq!(unescape(&escape(s)), s);
        }
    }

    #[test]
    fn another_text() {
        assert_eq!(set_text("<a><tt:Width>640</tt:Width><Width>1</Width></a>", "Width", "1280"), "<a><tt:Width>1280</tt:Width><Width>1</Width></a>");
        assert_eq!(set_text("<Name>x</Name>", "Name", "a & b"), "<Name>a &amp; b</Name>");
        assert_eq!(set_text("<Name/>", "Name", "x"), "<Name/>", "nothing to put it in");
    }
}
