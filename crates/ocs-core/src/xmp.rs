//! A small XMP (RDF/XML) tree: enough to read and write OpenCoolScan's properties while
//! keeping whatever other programs wrote in the same packet.
//!
//! Element and attribute names are kept as `prefix:local`. On reading, the prefixes of
//! the namespaces OpenCoolScan uses are renamed to their usual prefix (whatever prefix
//! the file declared), so the rest of the code can compare plain names.

use std::collections::HashMap;

use crate::error::{Error, Result};

pub const NS_X: &str = "adobe:ns:meta/";
pub const NS_RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
pub const NS_OCS: &str = "https://github.com/jeromeboivin/opencoolscan/ns/1.0/";
pub const NS_DC: &str = "http://purl.org/dc/elements/1.1/";
pub const NS_XMP: &str = "http://ns.adobe.com/xap/1.0/";
pub const NS_XMP_MM: &str = "http://ns.adobe.com/xap/1.0/mm/";
pub const NS_ST_REF: &str = "http://ns.adobe.com/xap/1.0/sType/ResourceRef#";

/// Usual prefix of each namespace OpenCoolScan reads or writes.
const KNOWN: [(&str, &str); 7] = [
    ("x", NS_X),
    ("rdf", NS_RDF),
    ("ocs", NS_OCS),
    ("dc", NS_DC),
    ("xmp", NS_XMP),
    ("xmpMM", NS_XMP_MM),
    ("stRef", NS_ST_REF),
];

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    El(Element),
    Text(String),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Element {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Node>,
}

impl Element {
    pub fn new(name: &str) -> Element {
        Element {
            name: name.into(),
            ..Default::default()
        }
    }

    /// An element holding a text value.
    pub fn text_el(name: &str, text: impl Into<String>) -> Element {
        let mut e = Element::new(name);
        e.children.push(Node::Text(text.into()));
        e
    }

    pub fn with_attr(mut self, name: &str, value: impl Into<String>) -> Element {
        self.set_attr(name, value);
        self
    }

    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    pub fn set_attr(&mut self, name: &str, value: impl Into<String>) {
        let value = value.into();
        match self.attrs.iter_mut().find(|(n, _)| n == name) {
            Some(a) => a.1 = value,
            None => self.attrs.push((name.into(), value)),
        }
    }

    pub fn push(&mut self, e: Element) {
        self.children.push(Node::El(e));
    }

    pub fn elements(&self) -> impl Iterator<Item = &Element> {
        self.children.iter().filter_map(|n| match n {
            Node::El(e) => Some(e),
            Node::Text(_) => None,
        })
    }

    pub fn child(&self, name: &str) -> Option<&Element> {
        self.elements().find(|e| e.name == name)
    }

    /// The text content (concatenated text children).
    pub fn text(&self) -> String {
        self.children
            .iter()
            .filter_map(|n| match n {
                Node::Text(t) => Some(t.as_str()),
                Node::El(_) => None,
            })
            .collect::<String>()
            .trim()
            .to_string()
    }

    /// The fields of a struct property: the element itself (`rdf:parseType="Resource"`
    /// or attributes), or the `rdf:Description` it wraps.
    pub fn as_struct(&self) -> &Element {
        self.child("rdf:Description").unwrap_or(self)
    }

    /// A simple field of a struct (or of an `rdf:Description`): an attribute or a child
    /// element's text.
    pub fn field(&self, name: &str) -> Option<String> {
        let s = self.as_struct();
        s.attr(name)
            .map(str::to_string)
            .or_else(|| s.child(name).map(|e| e.text()))
    }

    /// The items of an array property (`rdf:Seq`, `rdf:Bag` or `rdf:Alt`).
    pub fn items(&self) -> Vec<&Element> {
        self.elements()
            .filter(|e| matches!(e.name.as_str(), "rdf:Seq" | "rdf:Bag" | "rdf:Alt"))
            .flat_map(|a| a.elements().filter(|e| e.name == "rdf:li"))
            .collect()
    }

    fn find_mut(&mut self, name: &str) -> Option<&mut Element> {
        if self.name == name {
            return Some(self);
        }
        self.children.iter_mut().find_map(|n| match n {
            Node::El(e) => e.find_mut(name),
            Node::Text(_) => None,
        })
    }

    fn find(&self, name: &str) -> Option<&Element> {
        if self.name == name {
            return Some(self);
        }
        self.elements().find_map(|e| e.find(name))
    }
}

/// An array property: `<name><rdf:Seq><rdf:li>…</rdf:li>…</rdf:Seq></name>`.
pub fn array(name: &str, kind: &str, items: Vec<Element>) -> Element {
    let mut a = Element::new(kind);
    for i in items {
        a.push(i);
    }
    let mut e = Element::new(name);
    e.push(a);
    e
}

/// A struct property (`rdf:parseType="Resource"`).
pub fn structure(name: &str) -> Element {
    Element::new(name).with_attr("rdf:parseType", "Resource")
}

/// A packet: `x:xmpmeta` / `rdf:RDF` with one empty `rdf:Description`.
pub fn empty_packet() -> Element {
    let mut d = Element::new("rdf:Description");
    d.set_attr("rdf:about", "");
    let mut rdf = Element::new("rdf:RDF");
    rdf.set_attr("xmlns:rdf", NS_RDF);
    rdf.push(d);
    let mut x = Element::new("x:xmpmeta");
    x.set_attr("xmlns:x", NS_X);
    x.set_attr("x:xmptk", "OpenCoolScan");
    x.push(rdf);
    x
}

impl Element {
    /// The top-level `rdf:Description` elements of a packet.
    pub fn descriptions(&self) -> Vec<&Element> {
        match self.find("rdf:RDF") {
            Some(rdf) => rdf
                .elements()
                .filter(|e| e.name == "rdf:Description")
                .collect(),
            None => vec![],
        }
    }

    /// The first top-level `rdf:Description` of a packet (created if missing).
    pub fn description_mut(&mut self) -> &mut Element {
        if self.find("rdf:RDF").is_none() {
            *self = empty_packet();
        }
        let rdf = self.find_mut("rdf:RDF").unwrap();
        if !rdf.elements().any(|e| e.name == "rdf:Description") {
            rdf.push(Element::new("rdf:Description").with_attr("rdf:about", ""));
        }
        rdf.children
            .iter_mut()
            .find_map(|n| match n {
                Node::El(e) if e.name == "rdf:Description" => Some(e),
                _ => None,
            })
            .unwrap()
    }

    /// Remove, from every top-level description, the properties `owned` says are ours.
    pub fn remove_properties(&mut self, owned: &dyn Fn(&str) -> bool) {
        if let Some(rdf) = self.find_mut("rdf:RDF") {
            for n in rdf.children.iter_mut() {
                if let Node::El(d) = n {
                    if d.name == "rdf:Description" {
                        d.attrs.retain(|(k, _)| !owned(k));
                        d.children.retain(|c| match c {
                            Node::El(e) => !owned(&e.name),
                            Node::Text(_) => true,
                        });
                    }
                }
            }
        }
    }

    /// A property of the packet, looked up in every top-level description: an element,
    /// or an attribute (returned as a text element).
    pub fn property(&self, name: &str) -> Option<Element> {
        for d in self.descriptions() {
            if let Some(e) = d.child(name) {
                return Some(e.clone());
            }
            if let Some(v) = d.attr(name) {
                return Some(Element::text_el(name, v));
            }
        }
        None
    }
}

fn err(m: impl std::fmt::Display) -> Error {
    Error::Image(format!("XMP: {m}"))
}

/// Parse an XMP packet (with or without the `<?xpacket?>` wrapper). Returns the outer
/// element (`x:xmpmeta`, or `rdf:RDF` when there is no `x:xmpmeta`).
pub fn parse(text: &str) -> Result<Element> {
    use quick_xml::events::Event;
    let mut r = quick_xml::Reader::from_str(text);
    // namespace scopes: prefix → uri
    let mut scopes: Vec<HashMap<String, String>> = vec![HashMap::new()];
    let mut stack: Vec<Element> = vec![Element::new("#root")];

    fn resolve(scopes: &[HashMap<String, String>], qname: &str) -> String {
        let (p, local) = match qname.split_once(':') {
            Some((p, l)) => (p, l),
            None => return qname.to_string(),
        };
        if p == "xmlns" || p == "xml" {
            return qname.to_string();
        }
        let uri = scopes.iter().rev().find_map(|s| s.get(p));
        match uri.and_then(|u| KNOWN.iter().find(|(_, k)| k == u)) {
            Some((canon, _)) => format!("{canon}:{local}"),
            None => qname.to_string(),
        }
    }

    let open = |scopes: &mut Vec<HashMap<String, String>>,
                b: &quick_xml::events::BytesStart|
     -> Result<Element> {
        let mut decl = HashMap::new();
        let mut raw = vec![];
        for a in b.attributes() {
            let a = a.map_err(err)?;
            let k = String::from_utf8_lossy(a.key.as_ref().as_bytes()).into_owned();
            #[allow(deprecated)]
            let v = a.unescape_value().map_err(err)?.into_owned();
            if let Some(p) = k.strip_prefix("xmlns:") {
                decl.insert(p.to_string(), v.clone());
            }
            raw.push((k, v));
        }
        scopes.push(decl);
        let name = resolve(
            scopes,
            &String::from_utf8_lossy(b.name().as_ref().as_bytes()),
        );
        let mut e = Element::new(&name);
        for (k, v) in raw {
            if let Some(p) = k.strip_prefix("xmlns:") {
                // our namespaces are declared again on output under their usual prefix
                if KNOWN.iter().any(|(_, u)| *u == v) || p == "rdf" {
                    continue;
                }
            }
            e.attrs.push((resolve(scopes, &k), v));
        }
        Ok(e)
    };

    loop {
        match r.read_event().map_err(err)? {
            Event::Start(b) => {
                let e = open(&mut scopes, &b)?;
                stack.push(e);
            }
            Event::Empty(b) => {
                let e = open(&mut scopes, &b)?;
                scopes.pop();
                stack.last_mut().unwrap().push(e);
            }
            Event::End(_) => {
                let e = stack.pop().ok_or_else(|| err("unbalanced tags"))?;
                scopes.pop();
                stack
                    .last_mut()
                    .ok_or_else(|| err("unbalanced tags"))?
                    .push(e);
            }
            Event::Text(t) => {
                let s = t.xml10_content().into_owned();
                push_text(stack.last_mut().unwrap(), &s);
            }
            Event::CData(t) => {
                let s = t.into_inner().into_owned();
                push_text(stack.last_mut().unwrap(), &s);
            }
            Event::GeneralRef(g) => {
                let s = if g.is_char_ref() {
                    g.resolve_char_ref()
                        .map_err(err)?
                        .map(String::from)
                        .unwrap_or_default()
                } else {
                    let name: String = (*g).to_string();
                    quick_xml::escape::unescape(&format!("&{name};"))
                        .map_err(err)?
                        .into_owned()
                };
                push_text(stack.last_mut().unwrap(), &s);
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if stack.len() != 1 {
        return Err(err("unclosed tags"));
    }
    let root = stack.pop().unwrap();
    let found = root
        .elements()
        .find(|e| e.name == "x:xmpmeta" || e.name == "rdf:RDF")
        .cloned();
    found.ok_or_else(|| err("no x:xmpmeta or rdf:RDF element"))
}

fn push_text(e: &mut Element, s: &str) {
    if let Some(Node::Text(t)) = e.children.last_mut() {
        t.push_str(s);
    } else {
        e.children.push(Node::Text(s.to_string()));
    }
}

/// Serialise a packet, with the `<?xpacket?>` wrapper. The namespaces OpenCoolScan uses
/// are declared on `x:xmpmeta` / `rdf:RDF`; other declarations stay where they were.
pub fn write(root: &Element) -> String {
    let mut root = root.clone();
    if root.name == "rdf:RDF" {
        let mut x = Element::new("x:xmpmeta");
        x.push(root);
        root = x;
    }
    root.set_attr("xmlns:x", NS_X);
    if let Some(rdf) = root.find_mut("rdf:RDF") {
        for (p, u) in KNOWN.iter().skip(1) {
            rdf.set_attr(&format!("xmlns:{p}"), *u);
        }
    }
    let mut s = String::from("<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n");
    write_el(&root, 0, &mut s);
    s.push_str("<?xpacket end=\"w\"?>\n");
    s
}

fn esc(s: &str) -> String {
    quick_xml::escape::escape(s).into_owned()
}

fn write_el(e: &Element, depth: usize, out: &mut String) {
    let ind = " ".repeat(depth);
    out.push_str(&ind);
    out.push('<');
    out.push_str(&e.name);
    for (k, v) in &e.attrs {
        out.push_str(&format!("\n{ind}    {k}=\"{}\"", esc(v)));
    }
    let only_text = e.children.iter().all(|n| matches!(n, Node::Text(_)));
    if e.children.is_empty() {
        out.push_str("/>\n");
    } else if only_text {
        out.push('>');
        out.push_str(&esc(&e.text_raw()));
        out.push_str(&format!("</{}>\n", e.name));
    } else {
        out.push_str(">\n");
        for c in &e.children {
            match c {
                Node::El(c) => write_el(c, depth + 1, out),
                Node::Text(t) if !t.trim().is_empty() => {
                    out.push_str(&esc(t));
                    out.push('\n');
                }
                Node::Text(_) => {}
            }
        }
        out.push_str(&format!("{ind}</{}>\n", e.name));
    }
}

impl Element {
    fn text_raw(&self) -> String {
        self.children
            .iter()
            .filter_map(|n| match n {
                Node::Text(t) => Some(t.as_str()),
                Node::El(_) => None,
            })
            .collect()
    }
}
