use std::fmt::Write;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Element {
    name: String,
    attrs: Vec<(String, String)>,
    text: Option<String>,
    children: Vec<Element>,
}

impl Element {
    pub fn new(name: &str) -> Element {
        return Element {
            name: name.to_owned(),
            attrs: Vec::new(),
            text: None,
            children: Vec::new(),
        };
    }

    pub fn leaf(name: &str, text: &str) -> Element {
        let mut element = Element::new(name);
        element.text = Some(text.to_owned());
        return element;
    }

    pub fn attr(mut self, key: &str, value: &str) -> Element {
        self.attrs.push((key.to_owned(), value.to_owned()));
        return self;
    }

    pub fn child(mut self, child: Element) -> Element {
        self.children.push(child);
        return self;
    }

    pub fn push(&mut self, child: Element) {
        self.children.push(child);
        return;
    }
}

pub fn document(root: &Element) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "<?xml version=\"1.0\" encoding=\"utf-8\"?>");
    write_element(&mut out, root, 0);
    return out;
}

fn write_element(out: &mut String, element: &Element, depth: usize) {
    let pad = "  ".repeat(depth);
    let attrs = render_attrs(element);
    if !element.children.is_empty() {
        let _ = writeln!(out, "{pad}<{}{attrs}>", element.name);
        for child in &element.children {
            write_element(out, child, depth + 1);
        }
        let _ = writeln!(out, "{pad}</{}>", element.name);
        return;
    }
    match &element.text {
        Some(text) => {
            let _ = writeln!(
                out,
                "{pad}<{}{attrs}>{}</{}>",
                element.name,
                escape(text),
                element.name
            );
        }
        None => {
            let _ = writeln!(out, "{pad}<{}{attrs} />", element.name);
        }
    }
    return;
}

fn render_attrs(element: &Element) -> String {
    let mut out = String::new();
    for (key, value) in &element.attrs {
        let _ = write!(out, " {key}=\"{}\"", escape(value));
    }
    return out;
}

pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    return out;
}
