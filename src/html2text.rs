//! HTML to plain text for mail without a text part, keeping where each link
//! is: the text view can then show the link text as a link to its target
//! (mail-parser's converter keeps only the link text).
//!
//! One pass over html5ever's tokens, no tree: whitespace collapses as in a
//! browser, blocks start new lines (paragraphs and headings a blank one),
//! list items get bullets or numbers, table cells are spaced on one line,
//! blockquotes are prefixed with `> `. Hidden elements (`display:none`,
//! newsletter preheaders), styles, scripts and invisible padding characters
//! are dropped.

use std::cell::RefCell;

use html5ever::tendril::StrTendril;
use html5ever::tokenizer::states::RawKind;
use html5ever::tokenizer::{BufferQueue, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer};

/// A link in [`Converted::text`]: `text[start..end]` points to `href`.
#[derive(Debug, PartialEq)]
pub struct Link {
    pub start: usize,
    pub end: usize,
    pub href: String,
}

#[derive(Debug, Default)]
pub struct Converted {
    pub text: String,
    /// In order, never overlapping.
    pub links: Vec<Link>,
}

/// A run of [`Converted`] text, or a link with its text.
#[derive(Debug, PartialEq)]
pub enum Piece<'a> {
    Text(&'a str),
    Link { text: &'a str, href: &'a str },
}

impl Converted {
    /// The text cut at the links. A link that repeats the one before it
    /// (same text and target, only whitespace between: an image link and
    /// the title link under it) is dropped with the whitespace.
    pub fn pieces(&self) -> Vec<Piece<'_>> {
        let mut out = Vec::new();
        let mut at = 0;
        let mut prev: Option<&Link> = None;
        for l in &self.links {
            let between = &self.text[at..l.start];
            let text = &self.text[l.start..l.end];
            if prev.is_some_and(|p| p.href == l.href && self.text[p.start..p.end] == *text)
                && between.trim().is_empty()
            {
                at = l.end;
                continue;
            }
            if !between.is_empty() {
                out.push(Piece::Text(between));
            }
            out.push(Piece::Link {
                text,
                href: &l.href,
            });
            prev = Some(l);
            at = l.end;
        }
        if at < self.text.len() {
            out.push(Piece::Text(&self.text[at..]));
        }
        out
    }

    /// Plain text with each link's target after its text: `text [url]`
    /// (reply quotes).
    #[allow(dead_code)]
    pub fn with_urls(&self) -> String {
        let mut out = String::with_capacity(self.text.len() + self.links.len() * 48);
        for p in self.pieces() {
            match p {
                Piece::Text(t) => out.push_str(t),
                Piece::Link { text, href } if shows_target(text, href) => out.push_str(text),
                Piece::Link { text, href } => {
                    out.push_str(text);
                    out.push_str(" [");
                    out.push_str(href.strip_prefix("mailto:").unwrap_or(href));
                    out.push(']');
                }
            }
        }
        out
    }
}

/// The link text already is the target (`https://x.org`, `x.org`, an address).
pub fn shows_target(text: &str, href: &str) -> bool {
    let bare = |s: &str| {
        let s = s.trim().to_lowercase();
        let s = s.strip_prefix("mailto:").unwrap_or(&s);
        let s = s
            .strip_prefix("https://")
            .or_else(|| s.strip_prefix("http://"))
            .unwrap_or(s);
        s.strip_prefix("www.")
            .unwrap_or(s)
            .trim_end_matches('/')
            .to_string()
    };
    bare(text) == bare(href)
}

/// A target to show in brackets: no scheme, no trailing slash, long ones
/// cut (the full one is the link's tooltip).
pub fn short_target(href: &str) -> String {
    const MAX: usize = 60;
    let s = href.strip_prefix("mailto:").unwrap_or(href);
    let s = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
        .unwrap_or(s);
    let s = s.trim_end_matches('/');
    if s.chars().count() <= MAX {
        return s.to_string();
    }
    let cut: String = s.chars().take(MAX - 1).collect();
    format!("{cut}…")
}

/// Collects the tokens; switches the tokenizer to raw text inside
/// style/script/title (a tokenizer alone doesn't know those elements).
struct Sink(RefCell<Vec<Token>>);

impl TokenSink for Sink {
    type Handle = ();
    fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
        let raw = match &token {
            Token::TagToken(t) if t.kind == TagKind::StartTag && !t.self_closing => {
                match &*t.name {
                    "style" | "script" | "xmp" | "iframe" | "noembed" | "noframes" => {
                        Some(RawKind::Rawtext)
                    }
                    "title" | "textarea" => Some(RawKind::Rcdata),
                    _ => None,
                }
            }
            _ => None,
        };
        self.0.borrow_mut().push(token);
        raw.map_or(TokenSinkResult::Continue, TokenSinkResult::RawData)
    }
}

const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track",
    "wbr",
];
/// Their text is never shown.
const SKIPPED: &[&str] = &[
    "style", "script", "title", "template", "head", "xmp", "iframe", "noembed", "noframes",
    "textarea",
];

pub fn convert(html: &str) -> Converted {
    let input = BufferQueue::default();
    input.push_back(StrTendril::from_slice(html));
    let tok = Tokenizer::new(Sink(RefCell::new(Vec::new())), Default::default());
    let _ = tok.feed(&input);
    tok.end();
    let tokens = std::mem::take(&mut *tok.sink.0.borrow_mut());

    let mut w = Writer::default();
    for token in tokens {
        match token {
            Token::CharacterTokens(s) => w.text(&s),
            Token::TagToken(t) => {
                let name: &str = &t.name;
                let attr = |n: &str| {
                    t.attrs
                        .iter()
                        .find(|a| &*a.name.local == n)
                        .map(|a| a.value.to_string())
                };
                match t.kind {
                    TagKind::StartTag => {
                        let hidden =
                            attr("style").is_some_and(|s| hides(&s)) || attr("hidden").is_some();
                        if VOID.contains(&name) {
                            // <img style="display:none"> (tracking pixels) too.
                            if !hidden && !w.hidden() {
                                w.start(name, &attr);
                            }
                            continue;
                        }
                        // `<pre/>` opens a <pre> in HTML (the slash only
                        // counts on void elements), so it is pushed as well.
                        let hide = hidden || SKIPPED.contains(&name);
                        let started = !hide && !w.hidden();
                        w.open.push(Open {
                            name: name.to_string(),
                            hidden: hide,
                            started,
                        });
                        if started {
                            w.start(name, &attr);
                        }
                    }
                    TagKind::EndTag => {
                        // Close up to the matching element, ending the ones
                        // left open inside it too (innermost first): an
                        // unclosed <pre>, <blockquote> or <a> in a <div> must
                        // not carry on after it.
                        if let Some(i) = w.open.iter().rposition(|o| o.name == name) {
                            for o in w.open.split_off(i).into_iter().rev() {
                                if o.started {
                                    w.end(&o.name);
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    w.finish()
}

/// `display:none`, `visibility:hidden`, or squeezed to nothing (preheaders:
/// `max-height:0; overflow:hidden`, `font-size:0`, `opacity:0`).
fn hides(style: &str) -> bool {
    let s: String = style
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    s.contains("display:none")
        || s.contains("visibility:hidden")
        || s.contains("opacity:0;")
        || s.ends_with("opacity:0")
        || ((s.contains("max-height:0;")
            || s.ends_with("max-height:0")
            || s.contains("max-height:0px"))
            && s.contains("overflow:hidden"))
}

fn link_target(href: &str) -> Option<String> {
    let h = href.trim();
    let lower = h.get(..8).unwrap_or(h).to_ascii_lowercase();
    (lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("mailto:"))
        .then(|| h.to_string())
}

/// Shown as nothing: zero-width and padding characters (preheader filler).
fn invisible(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{34f}' | '\u{200b}'..='\u{200f}' | '\u{2060}'..='\u{2064}' | '\u{feff}')
}

/// An open element.
struct Open {
    name: String,
    /// Its text is not shown (and so not that of anything inside it).
    hidden: bool,
    /// `start` ran for it, so `end` must too.
    started: bool,
}

#[derive(Default)]
struct Writer {
    out: String,
    links: Vec<Link>,
    /// Open elements, innermost last.
    open: Vec<Open>,
    /// Line breaks owed before the next text (1: new line, 2: blank line).
    pending_nl: usize,
    /// Collapsed whitespace owed before the next text on this line.
    pending_space: bool,
    /// List item marker owed at the start of the next text.
    pending_marker: Option<String>,
    /// A link waiting for its first text, then the open link.
    pending_link: Option<String>,
    link: Option<(usize, String)>,
    /// Whether the open link has any text yet (else an image's alt is used).
    link_has_text: bool,
    pre: usize,
    quote: usize,
    /// Quote depth of the last line written.
    line_quote: usize,
    /// One entry per open list: next number (ol) or None (ul).
    lists: Vec<Option<u32>>,
}

impl Writer {
    fn hidden(&self) -> bool {
        self.open.iter().any(|o| o.hidden)
    }

    fn block(&mut self, lines: usize) {
        self.pending_nl = self.pending_nl.max(lines);
        self.pending_space = false;
    }

    fn trailing_newlines(&self) -> usize {
        self.out.bytes().rev().take_while(|&b| b == b'\n').count()
    }

    /// Before visible text: owed line breaks, the quote prefix, a list
    /// marker or a space; starts a waiting link.
    fn flush(&mut self) {
        if !self.out.is_empty() && self.pending_nl > 0 {
            let have = self.trailing_newlines();
            for i in have..self.pending_nl {
                if i > 0 {
                    // a blank line inside a quote stays quoted
                    self.out
                        .push_str(&">".repeat(self.quote.min(self.line_quote)));
                }
                self.out.push('\n');
            }
            self.pending_space = false;
        }
        self.pending_nl = 0;
        let at_line_start = self.out.is_empty() || self.out.ends_with('\n');
        if at_line_start {
            self.line_quote = self.quote;
            for _ in 0..self.quote {
                self.out.push_str("> ");
            }
            if let Some(m) = self.pending_marker.take() {
                self.out.push_str(&m);
            }
        } else if self.pending_space {
            self.out.push(' ');
        }
        self.pending_space = false;
        if let Some(href) = self.pending_link.take() {
            self.link = Some((self.out.len(), href));
        }
    }

    fn push_char(&mut self, c: char) {
        self.flush();
        self.out.push(c);
        if self.link.is_some() {
            self.link_has_text = true;
        }
    }

    fn text(&mut self, s: &str) {
        if self.hidden() {
            return;
        }
        for c in s.chars() {
            if invisible(c) {
                continue;
            }
            if self.pre > 0 {
                if c == '\n' {
                    self.pending_nl += 1;
                    self.flush_pre_newline();
                } else if c != '\r' {
                    self.push_char(c);
                }
            } else if c.is_whitespace() {
                // \u{a0} too: padding, not layout, in mail
                self.pending_space = !(self.out.is_empty() || self.out.ends_with('\n'));
            } else {
                self.push_char(c);
            }
        }
    }

    /// A newline inside <pre>: written now (blank lines too).
    fn flush_pre_newline(&mut self) {
        if !self.out.is_empty() {
            for _ in 0..self.pending_nl {
                self.out.push('\n');
            }
        }
        self.pending_nl = 0;
    }

    fn start(&mut self, name: &str, attr: &dyn Fn(&str) -> Option<String>) {
        match name {
            "br" => {
                if self.pre > 0 {
                    self.pending_nl += 1;
                    self.flush_pre_newline();
                } else {
                    let base = if self.out.is_empty() || self.pending_nl > 0 {
                        self.pending_nl
                    } else {
                        0
                    };
                    self.pending_nl = (base + 1).min(2);
                    self.pending_space = false;
                }
            }
            "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "table" | "dl" | "figure" => {
                self.block(2)
            }
            "pre" => {
                self.block(2);
                self.pre += 1;
            }
            "blockquote" => {
                self.block(2);
                self.quote += 1;
            }
            "ul" | "ol" => {
                self.block(if self.lists.is_empty() { 2 } else { 1 });
                self.lists.push((name == "ol").then(|| {
                    attr("start")
                        .and_then(|s| s.trim().parse().ok())
                        .unwrap_or(1)
                }));
            }
            "li" => {
                self.block(1);
                let indent = "  ".repeat(self.lists.len().saturating_sub(1));
                let marker = match self.lists.last_mut() {
                    Some(Some(n)) => {
                        let shown = *n;
                        *n = n.saturating_add(1); // start="4294967295"
                        format!("{indent}{shown}. ")
                    }
                    _ => format!("{indent}• "),
                };
                self.pending_marker = Some(marker);
            }
            "hr" => {
                self.block(1);
                self.flush();
                self.out.push_str("────────────────────");
                self.block(1);
            }
            "td" | "th" => self.pending_space = !(self.out.is_empty() || self.out.ends_with('\n')),
            "div" | "tr" | "dt" | "dd" | "section" | "article" | "header" | "footer"
            | "address" | "center" | "form" | "main" | "nav" | "aside" | "caption"
            | "figcaption" | "tbody" | "thead" | "tfoot" => self.block(1),
            "a" => {
                self.end_link();
                self.pending_link = attr("href").and_then(|h| link_target(&h));
                self.link_has_text = false;
            }
            "img" => {
                // An image-only link: its alt text becomes the link text.
                if (self.pending_link.is_some() || (self.link.is_some() && !self.link_has_text))
                    && let Some(alt) = attr("alt")
                        .map(|a| a.trim().to_string())
                        .filter(|a| !a.is_empty())
                {
                    self.text(&alt);
                }
            }
            _ => {}
        }
    }

    fn end(&mut self, name: &str) {
        match name {
            "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "table" | "dl" | "figure" => {
                self.block(2)
            }
            "pre" => {
                self.pre = self.pre.saturating_sub(1);
                self.block(2);
            }
            "blockquote" => {
                self.quote = self.quote.saturating_sub(1);
                self.block(2);
            }
            "ul" | "ol" => {
                self.lists.pop();
                self.block(if self.lists.is_empty() { 2 } else { 1 });
            }
            "li" | "div" | "tr" | "dt" | "dd" | "section" | "article" | "header" | "footer"
            | "address" | "center" | "form" | "main" | "nav" | "aside" | "caption"
            | "figcaption" => self.block(1),
            "a" => self.end_link(),
            _ => {}
        }
    }

    fn end_link(&mut self) {
        self.pending_link = None;
        if let Some((start, href)) = self.link.take() {
            let end = self.out.trim_end().len().max(start);
            if end > start {
                self.links.push(Link { start, end, href });
            }
        }
    }

    fn finish(mut self) -> Converted {
        self.end_link();
        let len = self.out.trim_end().len();
        self.out.truncate(len);
        for l in &mut self.links {
            l.end = l.end.min(len);
        }
        self.links.retain(|l| l.end > l.start);
        Converted {
            text: self.out,
            links: self.links,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(html: &str) -> String {
        convert(html).text
    }

    #[test]
    fn unclosed_inner_elements_end_with_their_parent() {
        // <pre> left open inside a <div>: what follows is not preformatted.
        let t = text("<div><pre>code   here</div><p>after   text</p>");
        assert!(t.contains("after text"), "{t}");
        // An unclosed <blockquote>: the next paragraph isn't quoted.
        let t = text("<div><blockquote>quoted</div><p>mine</p>");
        assert!(t.contains("\nmine") && !t.contains("> mine"), "{t}");
        // An unclosed link ends with its parent.
        let c = convert("<div><a href=\"https://x.org/\">link</div><p>plain</p>");
        assert_eq!(c.links.len(), 1);
        assert_eq!(&c.text[c.links[0].start..c.links[0].end], "link");
    }

    #[test]
    fn self_closing_and_hidden_void_elements() {
        // `<pre/>` opens a pre (HTML ignores the slash) and closes with </pre>.
        let t = text("<pre/>a   b</pre><p>c   d</p>");
        assert!(t.contains("c d"), "{t}");
        // A hidden image's alt text is not shown (alt is used for image links).
        let t = text(
            "<p>hi <a href=\"https://t.example/\"><img alt=\"PIXEL\" style=\"display:none\"></a></p>",
        );
        assert!(!t.contains("PIXEL"), "{t}");
    }

    #[test]
    fn huge_list_start_does_not_overflow() {
        let t = text("<ol start=\"4294967295\"><li>a</li><li>b</li></ol>");
        assert!(t.contains("4294967295. a"), "{t}");
    }

    fn links(html: &str) -> Vec<(String, String)> {
        let c = convert(html);
        c.links
            .iter()
            .map(|l| (c.text[l.start..l.end].to_string(), l.href.clone()))
            .collect()
    }

    #[test]
    fn paragraphs_breaks_and_whitespace() {
        assert_eq!(
            text("<p>Hello\n   <b>there</b></p><p>Second</p>"),
            "Hello there\n\nSecond"
        );
        assert_eq!(text("a<br>b<br><br>c"), "a\nb\n\nc");
        assert_eq!(text("<div>one</div><div>two</div>"), "one\ntwo");
        assert_eq!(text("  <p>  lead  </p>  "), "lead");
        assert_eq!(text("x&nbsp;&amp;&lt;y&gt; &#233;"), "x &<y> é");
    }

    #[test]
    fn skips_styles_scripts_and_hidden() {
        assert_eq!(
            text("<head><title>T</title><style>p{a:b} <x></style></head><p>Body</p>"),
            "Body"
        );
        assert_eq!(text("<script>if (a < b) x()</script>ok"), "ok");
        assert_eq!(
            text("<div style=\"display: none; max-height:0\">preheader</div><p>Real</p>"),
            "Real"
        );
        assert_eq!(
            text("<span style=\"max-height:0;overflow:hidden\">pre</span>Real"),
            "Real"
        );
        assert_eq!(text("a\u{200c}\u{34f} b"), "a b");
    }

    #[test]
    fn lists_tables_quotes_pre() {
        assert_eq!(
            text("<p>Items:</p><ul><li>one</li><li>two<ol><li>a</li><li>b</li></ol></li></ul>end"),
            "Items:\n\n• one\n• two\n  1. a\n  2. b\n\nend"
        );
        assert_eq!(
            text("<table><tr><td>a</td><td>b</td></tr><tr><td>c</td><td>d</td></tr></table>"),
            "a b\nc d"
        );
        assert_eq!(
            text("<p>said:</p><blockquote><p>one</p><p>two</p></blockquote>me"),
            "said:\n\n> one\n>\n> two\n\nme"
        );
        assert_eq!(text("<pre>a  b\n\n  c</pre>after"), "a  b\n\n  c\n\nafter");
    }

    #[test]
    fn pieces_and_urls() {
        let c = convert(
            "<a href=\"https://x.org/p\"><img alt=\"Corne\"></a><p><a href=\"https://x.org/p\">Corne</a></p>\
            <p>Buy <a href=\"https://x.org/p\">now</a>, see <a href=\"https://y.org/\">y.org</a></p>",
        );
        assert_eq!(
            c.with_urls(),
            "Corne [https://x.org/p]\n\nBuy now [https://x.org/p], see y.org"
        );
        assert!(shows_target("WWW.Y.org", "https://y.org/"));
        assert!(shows_target("a@b.c", "mailto:a@b.c"));
        assert_eq!(short_target("mailto:a@b.c"), "a@b.c");
        let long = format!("https://t.example.com/{}", "x".repeat(80));
        assert_eq!(short_target(&long).chars().count(), 60);
        assert!(short_target(&long).ends_with('…'));
    }

    #[test]
    fn keeps_links() {
        assert_eq!(
            links("Read <a href=\"https://x.org/a?b=1&amp;c=2\">the <b>post</b></a> now"),
            vec![("the post".into(), "https://x.org/a?b=1&c=2".into())]
        );
        assert_eq!(
            text("Read <a href=\"https://x.org\">the post</a> now"),
            "Read the post now"
        );
        assert_eq!(
            links("<a href=\"mailto:a@b.c\">mail me</a>"),
            vec![("mail me".into(), "mailto:a@b.c".into())]
        );
        // image-only link: alt text; no alt: no link
        assert_eq!(
            links("<a href=\"https://x.org\"><img alt=\"Logo\" src=\"l.png\"></a>"),
            vec![("Logo".into(), "https://x.org".into())]
        );
        assert_eq!(
            links("<a href=\"https://x.org\"><img src=\"l.png\"></a>"),
            vec![]
        );
        // other schemes and relative targets are not links
        assert_eq!(
            links("<a href=\"javascript:x()\">x</a> <a href=\"/rel\">y</a>"),
            vec![]
        );
        // link text that ends with whitespace stops at the text
        assert_eq!(
            links("<p><a href=\"https://x.org\">go </a></p>next"),
            vec![("go".into(), "https://x.org".into())]
        );
    }
}
