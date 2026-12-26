//! Turn message text and HTML into something safe to display.
//!
//! HTML becomes a flat list of [`Block`]s, which render as Markdown (the app)
//! or plain text (the CLI). Nothing remote is ever referenced from either.
//! [`safe_document`] prepares the original HTML for a browser.

use std::rc::Rc;

use html5ever::tendril::TendrilSink;
use html5ever::{ParseOpts, parse_document};
use markup5ever_rcdom::{Handle, NodeData, RcDom};
use url::Url;

use crate::trackers;

/// Newsletters nest tables dozens deep; hostile mail nests thousands.
const MAX_DEPTH: usize = 300;

#[derive(Debug, Clone, PartialEq)]
struct Run {
    text: String,
    bold: bool,
    italic: bool,
    link: Option<Rc<str>>,
}

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    Para,
    Heading(u8),
    /// Nesting depth and marker (`-` or `3.`).
    Item(u8, String),
    Pre,
    Rule,
}

#[derive(Debug, Clone, PartialEq)]
struct Block {
    kind: Kind,
    quote: u8,
    /// Separated from the previous block by space, not just a line break.
    gap: bool,
    runs: Vec<Run>,
}

/// A message body ready to display.
#[derive(Debug, Clone, Default)]
pub struct Rendered {
    blocks: Vec<Block>,
    /// Images that would have been loaded from the network.
    pub remote_images: usize,
}

pub fn from_html(html: &str) -> Rendered {
    let mut w = Walker::default();
    w.walk(&parse(html).document, &Style::default(), 0);
    w.finish_block();
    Rendered { blocks: w.blocks, remote_images: w.remote_images }
}

/// Plain text: keep line breaks, recognize `>` quoting and bare URLs.
pub fn from_text(text: &str) -> Rendered {
    let mut blocks: Vec<Block> = Vec::new();
    let mut gap = true;
    for line in text.lines() {
        let (mut quote, mut rest) = (0u8, line.trim_end());
        while let Some(r) = rest.strip_prefix('>') {
            quote = quote.saturating_add(1);
            rest = r.strip_prefix(' ').unwrap_or(r);
        }
        if rest.trim().is_empty() {
            gap = true;
            continue;
        }
        // Keep indentation, which Markdown would otherwise interpret or drop.
        let body = rest.trim_start_matches([' ', '\t']);
        let indent = rest[..rest.len() - body.len()].chars().map(|c| if c == '\t' { 4 } else { 1 }).sum::<usize>();
        let line = "\u{a0}".repeat(indent.min(40)) + body;
        blocks.push(Block { kind: Kind::Para, quote, gap, runs: linkify(&line) });
        gap = false;
    }
    Rendered { blocks, remote_images: 0 }
}

/// Only links a mail reader has any business opening.
pub fn safe_link(href: &str) -> Option<String> {
    let url = Url::parse(href.trim()).ok()?;
    matches!(url.scheme(), "http" | "https" | "mailto").then(|| url.into())
}

fn linkify(s: &str) -> Vec<Run> {
    let plain = |t: &str| Run { text: t.into(), bold: false, italic: false, link: None };
    let mut runs = Vec::new();
    let mut rest = s;
    while let Some(at) = ["https://", "http://"].iter().filter_map(|p| rest.find(p)).min() {
        let tail = &rest[at..];
        let end = tail.find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"')).unwrap_or(tail.len());
        // Punctuation after a URL belongs to the sentence.
        let mut url = tail[..end].trim_end_matches(['.', ',', ';', ':', '!', '?', '\'', ']', '*']);
        if url.ends_with(')') && !url.contains('(') {
            url = url.trim_end_matches(')');
        }
        if at > 0 {
            runs.push(plain(&rest[..at]));
        }
        match safe_link(url) {
            Some(link) => runs.push(Run { link: Some(link.into()), ..plain(url) }),
            None => runs.push(plain(url)),
        }
        rest = &tail[url.len()..];
    }
    if !rest.is_empty() {
        runs.push(plain(rest));
    }
    runs
}

fn parse(html: &str) -> RcDom {
    parse_document(RcDom::default(), ParseOpts::default()).one(&html[..sane_len(html)])
}

/// How much of `html` can be parsed in reasonable time. The HTML algorithm is
/// quadratic in nesting depth, so a few hundred KB of `<div><b><div><b>…` would
/// otherwise keep a core busy for minutes.
fn sane_len(html: &str) -> usize {
    const MAX_OPEN: usize = 2_000;
    // Never nested, or closed implicitly by the parser.
    const FLAT: [&str; 21] = [
        "br", "img", "hr", "meta", "input", "link", "col", "area", "wbr", "source", "base", "p", "li", "td", "th", "tr", "tbody", "dt",
        "dd", "option", "o:p",
    ];
    let bytes = html.as_bytes();
    let mut open = 0usize;
    for (at, _) in html.match_indices('<') {
        match bytes.get(at + 1) {
            Some(b'/') => open = open.saturating_sub(1),
            Some(c) if c.is_ascii_alphabetic() => {
                let rest = &bytes[at + 1..];
                let len = rest.iter().take(12).take_while(|c| c.is_ascii_alphanumeric() || **c == b':').count();
                if !FLAT.iter().any(|t| t.as_bytes().eq_ignore_ascii_case(&rest[..len])) {
                    open += 1;
                    if open > MAX_OPEN {
                        return at;
                    }
                }
            }
            _ => {}
        }
    }
    html.len()
}

#[derive(Debug, Clone, Default)]
struct Style {
    bold: bool,
    italic: bool,
    pre: bool,
    link: Option<Rc<str>>,
    quote: u8,
    list_depth: u8,
}

#[derive(Default)]
struct Walker {
    blocks: Vec<Block>,
    runs: Vec<Run>,
    kind: Option<Kind>,
    quote: u8,
    gap: bool,
    /// Next ordered-list number per open list; `None` for bullets.
    lists: Vec<Option<u32>>,
    remote_images: usize,
}

pub(crate) fn attr(node: &Handle, name: &str) -> Option<String> {
    let NodeData::Element { attrs, .. } = &node.data else { return None };
    attrs.borrow().iter().find(|a| &*a.name.local == name).map(|a| a.value.to_string())
}

pub(crate) fn hidden(node: &Handle) -> bool {
    if attr(node, "hidden").is_some() {
        return true;
    }
    let Some(style) = attr(node, "style") else { return false };
    let style: String = style.to_ascii_lowercase().split_whitespace().collect();
    style.split(';').any(|d| {
        matches!(d, "display:none" | "display:none!important" | "visibility:hidden" | "mso-hide:all" | "max-height:0" | "max-height:0px")
    })
}

impl Walker {
    fn walk(&mut self, node: &Handle, style: &Style, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        match &node.data {
            NodeData::Text { contents } => self.text(&contents.borrow(), style),
            NodeData::Element { name, .. } => self.element(&name.local.to_ascii_lowercase(), node, style, depth),
            _ => self.children(node, style, depth),
        }
    }

    fn children(&mut self, node: &Handle, style: &Style, depth: usize) {
        for child in node.children.borrow().iter() {
            self.walk(child, style, depth + 1);
        }
    }

    fn element(&mut self, tag: &str, node: &Handle, style: &Style, depth: usize) {
        if matches!(
            tag,
            "script" | "style" | "head" | "title" | "template" | "svg" | "object" | "iframe" | "noscript" | "select" | "textarea"
        ) || hidden(node)
        {
            return;
        }
        let mut s = style.clone();
        match tag {
            "b" | "strong" | "th" => s.bold = true,
            "i" | "em" | "cite" => s.italic = true,
            "a" => s.link = attr(node, "href").and_then(|h| safe_link(&h)).map(Into::into).or(s.link),
            "pre" => s.pre = true,
            "blockquote" => s.quote = s.quote.saturating_add(1),
            _ => {}
        }
        match tag {
            "br" => self.push("\n", &s),
            "hr" => {
                self.start_block(true, &s);
                self.kind = Some(Kind::Rule);
                self.finish_block();
                self.gap = true;
            }
            "img" => self.image(node, &s),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.start_block(true, &s);
                self.kind = Some(Kind::Heading(tag.as_bytes()[1] - b'0'));
                self.children(node, &s, depth);
                self.start_block(true, style);
            }
            "ul" | "ol" => {
                let start = attr(node, "start").and_then(|v| v.parse().ok()).unwrap_or(1);
                self.start_block(s.list_depth == 0, &s);
                self.lists.push((tag == "ol").then_some(start));
                s.list_depth = s.list_depth.saturating_add(1);
                self.children(node, &s, depth);
                self.lists.pop();
                self.start_block(style.list_depth == 0, style);
            }
            "li" => {
                self.start_block(false, &s);
                let marker = match self.lists.last_mut() {
                    Some(Some(n)) => {
                        let m = format!("{n}.");
                        *n = n.saturating_add(1);
                        m
                    }
                    _ => "-".into(),
                };
                self.kind = Some(Kind::Item(s.list_depth.saturating_sub(1), marker));
                self.children(node, &s, depth);
                self.start_block(false, style);
            }
            "td" | "th" => {
                // Cells of a row share a line unless they contain blocks.
                if self.runs.last().is_some_and(|r| !r.text.ends_with('\n')) {
                    self.push("\u{a0}\u{a0}\u{a0}", &Style { link: None, ..style.clone() });
                }
                self.children(node, &s, depth);
            }
            "p" | "blockquote" | "pre" | "table" | "dl" | "figure" => {
                self.start_block(true, &s);
                if tag == "pre" {
                    self.kind = Some(Kind::Pre);
                }
                self.children(node, &s, depth);
                self.start_block(true, style);
            }
            "div" | "tr" | "section" | "article" | "header" | "footer" | "main" | "address" | "center" | "dt" | "dd" | "caption"
            | "figcaption" | "form" => {
                self.start_block(false, &s);
                self.children(node, &s, depth);
                self.start_block(false, style);
            }
            _ => self.children(node, &s, depth),
        }
    }

    fn image(&mut self, node: &Handle, s: &Style) {
        let src = attr(node, "src").unwrap_or_default();
        if is_remote(&src) {
            self.remote_images += 1;
        }
        let alt = attr(node, "alt").unwrap_or_default();
        if !alt.trim().is_empty() {
            self.text(&alt, &Style { italic: true, pre: false, ..s.clone() });
        }
    }

    fn text(&mut self, raw: &str, s: &Style) {
        if s.pre {
            return self.push(&raw.replace('\r', ""), s);
        }
        // Preheader padding: invisible characters used to fill the inbox preview.
        let invisible = |c: char| {
            c.is_whitespace() || matches!(c, '\u{ad}' | '\u{34f}' | '\u{200b}'..='\u{200d}' | '\u{2007}' | '\u{feff}' | '\u{2060}')
        };
        if raw.chars().count() > 3 && raw.chars().all(invisible) {
            return self.push(" ", s);
        }
        let mut out = String::with_capacity(raw.len());
        for c in raw.chars() {
            match c {
                ' ' | '\t' | '\n' | '\r' | '\x0c' => {
                    if !out.ends_with(' ') {
                        out.push(' ');
                    }
                }
                c if c.is_control() => {}
                c => out.push(c),
            }
        }
        self.push(&out, s);
    }

    /// Append to the current block, collapsing spaces across elements.
    fn push(&mut self, text: &str, s: &Style) {
        let mut text = text;
        if !s.pre {
            let at_start = self.runs.last().is_none_or(|r| r.text.ends_with([' ', '\n']));
            if at_start {
                text = text.trim_start_matches(' ');
            }
        }
        if text.is_empty() {
            return;
        }
        let run = Run { text: text.into(), bold: s.bold, italic: s.italic, link: s.link.clone() };
        match self.runs.last_mut() {
            Some(r) if (r.bold, r.italic, &r.link) == (run.bold, run.italic, &run.link) => r.text.push_str(text),
            _ => self.runs.push(run),
        }
    }

    fn finish_block(&mut self) {
        let mut runs = std::mem::take(&mut self.runs);
        let kind = self.kind.take().unwrap_or(Kind::Para);
        if kind == Kind::Rule {
            runs.clear();
        } else {
            while runs.last().is_some_and(|r| r.text.trim().is_empty()) {
                // `<div><br></div>` is how mail clients write an empty line.
                self.gap |= runs.pop().is_some_and(|r| r.text.contains('\n'));
            }
            while runs.first().is_some_and(|r| r.text.trim().is_empty()) {
                runs.remove(0);
            }
            if runs.is_empty() {
                return;
            }
            if let Some(r) = runs.last_mut() {
                r.text.truncate(r.text.trim_end().len());
            }
        }
        let block = Block { kind, quote: self.quote, gap: self.gap, runs };
        self.gap = false;
        // Long separators of repeated rules add nothing.
        if block.kind == Kind::Rule && self.blocks.last().is_some_and(|b| b.kind == Kind::Rule) {
            return;
        }
        self.blocks.push(block);
    }

    fn start_block(&mut self, gap: bool, s: &Style) {
        // An `<li><p>text` keeps its marker: don't close a block that has none yet.
        let pending = matches!(self.kind, Some(Kind::Item(..))) && self.runs.is_empty();
        if !pending {
            self.finish_block();
            self.gap |= gap;
        }
        self.quote = s.quote;
    }
}

/// Escape text so Markdown shows it literally.
fn escape(s: &str, line_start: bool) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    let mut start = line_start;
    let mut digits = false;
    for c in s.chars() {
        match c {
            '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '&' | '#' | '|' | '~' | '$' | '!' => out.push('\\'),
            '-' | '+' | '=' | ':' if start => out.push('\\'),
            '.' | ')' if digits => out.push('\\'),
            _ => {}
        }
        out.push(c);
        digits = c.is_ascii_digit() && (start || digits);
        start = c == '\n' || (start && c == ' ');
    }
    out
}

impl Run {
    fn markdown(&self, line_start: bool) -> String {
        // Emphasis markers must touch the text, so move spaces outside.
        let core = self.text.trim_matches([' ', '\n']);
        if core.is_empty() {
            return self.text.clone();
        }
        let at = self.text.find(core).unwrap_or(0);
        let (lead, tail) = (&self.text[..at], &self.text[at + core.len()..]);
        let mark = match (self.bold, self.italic) {
            (true, true) => "***",
            (true, false) => "**",
            (false, true) => "*",
            _ => "",
        };
        let mut s = String::new();
        // Markers can't span lines reliably; apply them to each line.
        for (i, line) in core.split('\n').enumerate() {
            if i > 0 {
                s.push('\n');
            }
            let line = line.trim_matches(' ');
            if line.is_empty() {
                continue;
            }
            let text = escape(line, mark.is_empty() && self.link.is_none() && (i > 0 || line_start || lead.ends_with('\n')));
            match &self.link {
                Some(url) => {
                    let url = url.replace('\\', "%5C").replace('<', "%3C").replace('>', "%3E").replace(['\n', '\r', ' '], "%20");
                    s.push_str(&format!("{mark}[{text}](<{url}>){mark}"));
                }
                None => s.push_str(&format!("{mark}{text}{mark}")),
            }
        }
        format!("{lead}{s}{tail}")
    }
}

impl Rendered {
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// Markdown for a renderer that treats single newlines as line breaks.
    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        let mut prev: Option<&Block> = None;
        for b in &self.blocks {
            let mut body = String::new();
            match &b.kind {
                Kind::Rule => body.push_str("---"),
                Kind::Pre => {
                    let text: String = b.runs.iter().map(|r| r.text.as_str()).collect();
                    // A fence longer than any run of backticks inside.
                    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
                    let fence = "`".repeat(longest.max(2) + 1);
                    body = format!("{fence}\n{}\n{fence}", text.trim_matches('\n'));
                }
                kind => {
                    for r in &b.runs {
                        let start = body.is_empty() || body.ends_with('\n');
                        body.push_str(&r.markdown(start));
                    }
                    match kind {
                        Kind::Heading(n) => body = format!("{} {}", "#".repeat(*n as usize), body.replace('\n', " ")),
                        Kind::Item(depth, marker) => {
                            let pad = "    ".repeat(*depth as usize);
                            body = format!("{pad}{marker} {}", body.replace('\n', &format!("\n{pad}    ")));
                        }
                        // More than one blank line would end the paragraph anyway.
                        _ => body = body.split('\n').map(str::trim_end).collect::<Vec<_>>().join("\n"),
                    }
                }
            }
            if let Some(p) = prev {
                let tight = !b.gap
                    && p.quote == b.quote
                    && matches!((&p.kind, &b.kind), (Kind::Para, Kind::Para) | (Kind::Item(..), Kind::Item(..)));
                out.push('\n');
                if !tight {
                    // Within a quote the blank line stays quoted.
                    out.push_str(">".repeat(p.quote.min(b.quote) as usize).as_str());
                    out.push('\n');
                }
            }
            let prefix = "> ".repeat(b.quote as usize);
            for (i, line) in body.split('\n').enumerate() {
                if i > 0 {
                    out.push('\n');
                }
                out.push_str(&prefix);
                out.push_str(line);
            }
            prev = Some(b);
        }
        printable(out)
    }

    /// Plain text with links as numbered footnotes.
    pub fn to_plain(&self) -> String {
        let mut out = String::new();
        let mut links: Vec<Rc<str>> = Vec::new();
        for (i, b) in self.blocks.iter().enumerate() {
            let quote = "> ".repeat(b.quote as usize);
            if i > 0 {
                out.push('\n');
                if b.gap {
                    out.push_str(quote.trim_end());
                    out.push('\n');
                }
            }
            let mut body = String::new();
            for r in &b.runs {
                body.push_str(&r.text);
                if let Some(url) = &r.link
                    && !url.trim_end_matches('/').ends_with(r.text.trim().trim_end_matches('/'))
                {
                    let n = links.iter().position(|l| l == url).unwrap_or_else(|| {
                        links.push(url.clone());
                        links.len() - 1
                    });
                    body.push_str(&format!(" [{}]", n + 1));
                }
            }
            let (first, rest) = match &b.kind {
                Kind::Item(d, m) => {
                    let pad = "  ".repeat(*d as usize);
                    (format!("{pad}{m} "), format!("{pad}{}", " ".repeat(m.len() + 1)))
                }
                Kind::Rule => {
                    body = "-".repeat(40);
                    Default::default()
                }
                _ => Default::default(),
            };
            for (n, line) in body.split('\n').enumerate() {
                if n > 0 {
                    out.push('\n');
                }
                out.push_str(&quote);
                out.push_str(if n == 0 { &first } else { &rest });
                out.push_str(line.trim_end());
            }
        }
        for (i, l) in links.iter().enumerate() {
            out.push_str(&format!("{}[{}] {l}", if i == 0 { "\n\n" } else { "\n" }, i + 1));
        }
        printable(out.replace('\u{a0}', " "))
    }
}

/// Drop control characters: in a terminal they could move the cursor, change
/// the title or write to the clipboard.
fn printable(mut s: String) -> String {
    s.retain(|c| c == '\n' || c == '\t' || !c.is_control());
    s
}

const DROPPED: [&str; 11] = ["script", "meta", "base", "link", "iframe", "frame", "frameset", "object", "embed", "applet", "noscript"];

/// Take out everything that could run, submit, redirect or load a document.
fn sanitize(dom: &RcDom) {
    let mut stack = vec![dom.document.clone()];
    while let Some(node) = stack.pop() {
        // Reversed, so that the next child is the last element.
        let mut rest: Vec<Handle> = node.children.borrow_mut().drain(..).rev().collect();
        let mut kept = Vec::with_capacity(rest.len());
        while let Some(c) = rest.pop() {
            match &c.data {
                NodeData::Element { name, .. } => {
                    let name = name.local.to_ascii_lowercase();
                    if &*name == "form" {
                        // Some newsletters are one big form. Only what is in it counts.
                        rest.extend(c.children.borrow_mut().drain(..).rev());
                    } else if !DROPPED.contains(&&*name) {
                        kept.push(c);
                    }
                }
                NodeData::Comment { .. } | NodeData::ProcessingInstruction { .. } => {}
                _ => kept.push(c),
            }
        }
        *node.children.borrow_mut() = kept;
        if let NodeData::Element { attrs, .. } = &node.data {
            attrs.borrow_mut().retain(|a| {
                let name = a.name.local.to_ascii_lowercase();
                !name.starts_with("on")
                    && &*name != "ping"
                    && (!matches!(&*name, "href" | "action" | "formaction") || safe_link(&a.value).is_some())
            });
        }
        stack.extend(node.children.borrow().iter().cloned());
    }
}

fn serialize(dom: &RcDom) -> String {
    let mut out = Vec::new();
    let opts = html5ever::serialize::SerializeOpts::default();
    html5ever::serialize(&mut out, &markup5ever_rcdom::SerializableHandle::from(dom.document.clone()), opts)
        .expect("writing to memory cannot fail");
    String::from_utf8_lossy(&out).into_owned()
}

/// The first thing in a document, so that it applies to all of it.
fn policy(images: &str, more: &str) -> String {
    format!(
        "<!doctype html><meta charset=\"utf-8\">\
         <meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; img-src {images}; form-action 'none'; base-uri 'none'{more}\">\
         <meta name=\"referrer\" content=\"no-referrer\">"
    )
}

/// The original HTML, made safe to open in a browser: no scripts, no forms, no
/// redirects, no trackers, and no network access unless `remote_images` is set.
pub fn safe_document(html: &str, remote_images: bool) -> String {
    let dom = parse(html);
    sanitize(&dom);
    trackers::strip(&dom.document);
    policy(if remote_images { "data: https: http:" } else { "data:" }, "") + &serialize(&dom)
}

/// CSS colors of the window around a [`WebPage`].
#[derive(Debug, Clone)]
pub struct WebTheme {
    pub dark: bool,
    pub page: String,
    pub text: String,
    pub link: String,
}

/// A message as its sender designed it, for the app's web view.
#[derive(Debug, Clone)]
pub struct WebPage {
    pub document: String,
    /// Show it with a dark appearance.
    pub dark: bool,
    /// Images that load from the network, shown or not.
    pub remote_images: usize,
    /// Whose tracking pixels were taken out, one name for each.
    pub trackers: Vec<String>,
}

/// Like [`safe_document`], with `cid:` images allowed and styled to fit the app.
pub fn web_page(html: &str, remote_images: bool, theme: &WebTheme) -> WebPage {
    let dom = parse(html);
    sanitize(&dom);
    let trackers = trackers::strip(&dom.document);
    let count = count_remote(&dom.document);

    let lower = html.to_ascii_lowercase();
    // Colors only work together. If the sender chose any, leave all of them alone
    // and use a light page, unless the message says it has a dark version.
    let colored = ["color:", "color=", "background:", "background-", "background="].iter().any(|w| lower.contains(w));
    let adapts = lower.contains("prefers-color-scheme") && lower.replace("prefers-color-scheme", "").contains("color-scheme");
    let dark = theme.dark && (!colored || adapts);
    // Newsletters are built from tables and bring their own spacing.
    let laid_out = lower.contains("<table");

    let mut css = format!(
        ":root{{color-scheme:{}}}html{{font:14px -apple-system,system-ui,sans-serif}}body{{overflow-wrap:break-word}}",
        if dark { "dark" } else { "light" }
    );
    if !colored {
        let WebTheme { page, text, link, .. } = theme;
        css += &format!("html{{line-height:1.5}}body{{background:{page};color:{text}}}a{{color:{link}}}");
    }
    if !laid_out {
        css += "body{margin:2px 28px 40px}img{max-width:100%;height:auto}pre{white-space:pre-wrap}";
    }
    // The system doesn't let apps load anything unencrypted anyway.
    let images = if remote_images { "data: cid: https:" } else { "data: cid:" };
    let head = policy(images, "; upgrade-insecure-requests");
    WebPage { document: format!("{head}<style>{css}</style>{}", serialize(&dom)), dark, remote_images: count, trackers }
}

pub(crate) fn is_remote(url: &str) -> bool {
    let url = url.trim_start();
    url.starts_with("//") || url.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("http"))
}

fn count_remote(document: &Handle) -> usize {
    let in_css = |css: &str| css.split("url(").skip(1).filter(|u| is_remote(u.trim_start_matches(['"', '\'', ' ']))).count();
    let mut count = 0;
    let mut stack = vec![document.clone()];
    while let Some(node) = stack.pop() {
        if let NodeData::Element { name, attrs, .. } = &node.data {
            for a in attrs.borrow().iter() {
                match &*a.name.local {
                    "src" | "background" => count += is_remote(&a.value) as usize,
                    "style" => count += in_css(&a.value),
                    _ => {}
                }
            }
            if &*name.local == "style" {
                for c in node.children.borrow().iter() {
                    if let NodeData::Text { contents } = &c.data {
                        count += in_css(&contents.borrow());
                    }
                }
            }
        }
        stack.extend(node.children.borrow().iter().cloned());
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    fn md(h: &str) -> String {
        from_html(h).to_markdown()
    }

    #[test]
    fn structure() {
        assert_eq!(md("<h1>Hi</h1><p>One <b>two </b>three<br>four</p>"), "# Hi\n\nOne **two** three\nfour");
        assert_eq!(md("<ul><li>a</li><li>b<ol><li>c</li></ol></li></ul><p>d"), "- a\n- b\n    1. c\n\nd");
        assert_eq!(md("<div>a</div><div><br></div><div>b</div><div>c</div>"), "a\n\nb\nc");
        assert_eq!(md("<p>a</p><blockquote><p>b</p><p>c</p></blockquote><p>d</p>"), "a\n\n> b\n>\n> c\n\nd");
    }

    #[test]
    fn tables_read_as_rows() {
        let t = "<table><tr><td>Coffee</td><td>$4</td></tr><tr><td>Total</td><td><b>$4</b></td></tr></table>";
        assert_eq!(from_html(t).to_plain(), "Coffee   $4\nTotal   $4");
    }

    #[test]
    fn hides_what_browsers_hide() {
        let r = from_html(
            "<style>p{}</style><div style='display: none'>pre</div><script>x</script><p>ok&zwnj;&nbsp;&zwnj;</p>\
             <img src='https://t.example/1.gif' width=1><img src='cid:x' alt='Logo'>",
        );
        assert_eq!(r.remote_images, 1);
        let plain = r.to_plain();
        assert!(plain.starts_with("ok") && plain.ends_with("Logo") && !plain.contains("pre"), "{plain:?}");
    }

    #[test]
    fn links_are_restricted() {
        assert_eq!(md("<a href='https://x.example/a b'>go</a>"), "[go](<https://x.example/a%20b>)");
        assert_eq!(md("<a href='javascript:alert(1)'>go</a>"), "go");
        assert_eq!(md("<a href='file:///etc/passwd'>go</a>"), "go");
        assert_eq!(from_html("<a href='https://x.example/'>go</a>").to_plain(), "go [1]\n\n[1] https://x.example/");
    }

    #[test]
    fn text_cannot_become_markup() {
        let r = from_text("# not a heading\n- nor a list\n1. nor this\n[x](file:///y) *z* `q`\n> quoted\n\n    indented");
        let m = r.to_markdown();
        assert!(m.contains("\\# not"), "{m}");
        assert!(m.contains("\\- nor"), "{m}");
        assert!(m.contains("1\\. nor"), "{m}");
        assert!(m.contains("\\[x\\]") && m.contains("\\*z\\*"), "{m}");
        assert!(m.contains("\n> quoted"), "{m}");
        assert!(m.contains("\u{a0}\u{a0}\u{a0}\u{a0}indented"), "{m}");
    }

    #[test]
    fn strips_terminal_escapes() {
        for r in [from_text("a\x1b]0;pwn\x07b\u{9b}2J"), from_html("<pre>a\x1b]0;pwn\x07b</pre>")] {
            for s in [r.to_plain(), r.to_markdown()] {
                assert!(!s.contains(['\x1b', '\x07', '\u{9b}']), "{s:?}");
            }
        }
    }

    #[test]
    fn finds_urls_in_text() {
        let m = from_text("See https://x.example/a_(b), or (http://y.example).").to_markdown();
        assert!(m.contains("(<https://x.example/a_(b)>)"), "{m}");
        assert!(m.contains("(<http://y.example/>)"), "{m}");
    }

    #[test]
    fn safe_document_strips_active_content() {
        let d = safe_document(
            "<meta http-equiv=refresh content='0;url=https://evil'><script>1</script><p onclick=x>hi<a href='javascript:1'>l</a><form action=https://e><input></form>",
            false,
        );
        assert!(d.contains("<p>hi") && d.contains("img-src data:;"));
        for bad in ["refresh", "<script", "onclick", "javascript", "<form"] {
            assert!(!d.contains(bad), "{bad} in {d}");
        }
        assert!(safe_document("", true).contains("img-src data: https:"));
    }

    #[test]
    fn forms_leave_their_content() {
        let d = safe_document("<form><p>a</p><form><script>1</script></form><b>b</b></form><p>c</p>", false);
        assert!(d.contains("<p>a</p><b>b</b><p>c</p>"), "{d}");
    }

    #[test]
    fn web_pages_fit_the_app() {
        let theme = WebTheme { dark: true, page: "#111".into(), text: "#eee".into(), link: "red".into() };
        let plain = web_page("<p>hi", false, &theme);
        assert!(plain.dark && plain.document.contains("background:#111") && plain.document.contains("img-src data: cid:;"));

        let html = "<style>.x{background:url('https://t.example/b.png')}</style><table><td background='//t.example/c.png'><img src=cid:a><img src=https://t.example/1.png>";
        let designed = web_page(html, true, &theme);
        assert!(!designed.dark && !designed.document.contains("#111") && designed.document.contains("img-src data: cid: https:;"));
        assert_eq!(designed.remote_images, 3);

        let media = "<style>@media (prefers-color-scheme: dark){p{color:#fff}}</style><p>hi";
        assert!(!web_page(media, false, &theme).dark);
        assert!(web_page(&format!("<meta name='color-scheme' content='light dark'>{media}"), false, &theme).dark);
    }

    #[test]
    fn survives_deep_nesting() {
        // On a small stack, like a runtime worker's.
        std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(|| {
                let html = "<div><b>".repeat(50_000) + "x";
                from_html(&html).to_markdown();
                safe_document(&html, false);
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
