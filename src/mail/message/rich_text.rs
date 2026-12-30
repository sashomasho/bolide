//! Plain text as formatted HTML: paragraphs, quotes that nest and fold, and
//! text converted from HTML.

use super::text_links::{continues_address, continues_link, linkify_and_escape};
use crate::mail::html2text::{self, Converted, Piece};
use std::borrow::Cow;
use std::collections::HashSet;
use std::ops::Range;

pub(super) fn escape_html(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// A plain-text body, formatted line by line, and its long quotes, which can
/// be folded.
#[derive(Clone, Debug, Default)]
pub struct RichBody {
    pub(super) lines: Vec<RichLine>,
    folds: Vec<Fold>,
}

#[derive(Clone, Debug)]
pub(super) struct RichLine {
    /// Where the line starts in the message's plain text.
    pub(super) at: usize,
    /// Blank lines come before it.
    pub(super) after_gap: bool,
    /// Quote level.
    level: usize,
    /// About how many rows it takes.
    rows: usize,
    /// The header field it starts with, if it may be of a quoted header.
    field: Option<Field>,
    /// `None`: a rule across the text.
    html: Option<String>,
}

/// A field of the header Outlook puts above the message replied to.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Field {
    From,
    Sent,
    Other,
}

impl Field {
    /// The field `line` starts with, in English or Bulgarian: `From: Ann`,
    /// `*Изпратено:* ...`.
    fn of(line: &str) -> Option<Self> {
        let (label, _) = line.split_once(':')?;
        let label = label.trim_matches(|c: char| c.is_whitespace() || matches!(c, '*' | '_'));
        match label.to_lowercase().as_str() {
            "from" | "от" => Some(Self::From),
            "sent" | "date" | "изпратено" | "дата" => Some(Self::Sent),
            "to" | "cc" | "subject" | "до" | "копие" | "як" | "тема" | "относно" => {
                Some(Self::Other)
            }
            _ => None,
        }
    }
}

/// Whether a subject is that of a forwarded message.
pub(super) fn is_forward(subject: &str) -> bool {
    let subject = subject.trim_start().to_lowercase();
    ["fw:", "fwd:", "препр:", "пр:"]
        .iter()
        .any(|prefix| subject.starts_with(prefix))
}

/// The part of a long quote, or of the conversation below a reply, hidden
/// while it is folded.
#[derive(Clone, Debug)]
struct Fold {
    /// Quote level of its link.
    level: usize,
    lines: Range<usize>,
    /// The same in the message's plain text.
    text: Range<usize>,
}

/// Quotes longer than this many rows can be folded...
const LONG_QUOTE_ROWS: usize = 20;
/// ...to about this many.
const FOLDED_ROWS: usize = 5;
/// About how many characters fit on a row.
const ROW_CHARS: usize = 100;

/// The target of the link that folds or unfolds a quote, before its number.
/// Links in mail only get http(s) and `mailto:` targets.
pub const FOLD_SCHEME: &str = "bolide-quote:";

impl RichBody {
    pub fn from_plain(text: &str) -> Self {
        Self::new(plain_text_lines(text))
    }

    pub(super) fn new(lines: Vec<RichLine>) -> Self {
        let mut folds = Vec::new();
        // A message that is all quote stays open.
        if lines.iter().any(|l| l.level == 0) {
            let mut start = 0;
            for quote in lines.chunk_by(|a, b| (a.level > 0) == (b.level > 0)) {
                let end = start + quote.len();
                let rows: usize = quote.iter().map(|l| l.rows).sum();
                if quote[0].level > 0 && rows > LONG_QUOTE_ROWS {
                    let mut shown = 0;
                    let first_hidden = quote.iter().position(|l| {
                        let hide = shown >= FOLDED_ROWS;
                        shown += l.rows;
                        hide
                    });
                    if let Some(first) = first_hidden.map(|ix| start + ix) {
                        let text_end = lines.get(end).map_or(usize::MAX, |l| l.at);
                        folds.push(Fold {
                            level: 1,
                            lines: first..end,
                            text: lines[first].at..text_end,
                        });
                    }
                }
                start = end;
            }
        }
        Self { lines, folds }
    }

    /// Also fold the earlier conversation that Outlook leaves unquoted below
    /// a reply, under the header of the message replied to.
    pub(super) fn fold_history(mut self) -> Self {
        // Its header has these fields within a few lines (a long `To` wraps).
        const HEADER_LINES: usize = 8;
        let is_header = |ix: usize| {
            let header = &self.lines[ix..self.lines.len().min(ix + HEADER_LINES)];
            let has = |field| {
                header
                    .iter()
                    .any(|l| l.level == 0 && l.field == Some(field))
            };
            header[0].level == 0
                && header[0].field == Some(Field::From)
                && has(Field::Sent)
                && has(Field::Other)
        };
        let Some(start) = (0..self.lines.len()).find(|&ix| is_header(ix)) else {
            return self;
        };
        // What is above: the reply, then maybe a rule or a line such as
        // `-----Original Message-----`.
        let is_separator = |l: &RichLine| {
            l.html
                .as_ref()
                .is_none_or(|html| html.starts_with("--") || html.starts_with("__"))
        };
        let above = &self.lines[..start];
        let forwarded = above.last().and_then(|l| l.html.as_ref()).is_some_and(|l| {
            let line = l.to_lowercase();
            line.starts_with("--") && (line.contains("forward") || line.contains("препрат"))
        });
        if forwarded || above.iter().all(is_separator) {
            return self;
        }
        let rest = &self.lines[start..];
        let header_len = rest
            .iter()
            .take(HEADER_LINES)
            .rposition(|l| l.level == 0 && l.field.is_some())
            .map_or(0, |last| last + 1);
        let hidden = start + header_len..self.lines.len();
        if hidden.is_empty() || rest.iter().map(|l| l.rows).sum::<usize>() <= LONG_QUOTE_ROWS {
            return self;
        }
        // Quotes below are hidden with the rest.
        self.folds.retain(|f| f.lines.end <= start);
        self.folds.push(Fold {
            level: 0,
            text: self.lines[hidden.start].at..usize::MAX,
            lines: hidden,
        });
        self
    }

    /// How many quotes can be folded.
    pub fn folds(&self) -> usize {
        self.folds.len()
    }

    /// The fold that hides byte `at` of the message's plain text.
    pub fn fold_at(&self, at: usize) -> Option<usize> {
        self.folds.iter().position(|f| f.text.contains(&at))
    }

    /// Semantic HTML for `TextView`, all of it.
    pub fn html(&self) -> String {
        self.build(None)
    }

    /// The same with the long quotes folded, except the ones in `open`. Each
    /// has a link that folds or unfolds it.
    pub fn folded_html(&self, open: &HashSet<usize>) -> String {
        self.build(Some(open))
    }

    fn build(&self, open: Option<&HashSet<usize>>) -> String {
        if self.lines.is_empty() {
            return "<p><em>(Empty email body)</em></p>".to_string();
        }
        let mut rich = RichText::default();
        let mut folds = self
            .folds
            .iter()
            .enumerate()
            .filter(|_| open.is_some())
            .peekable();
        let mut ix = 0;
        while let Some(line) = self.lines.get(ix) {
            if let Some((n, fold)) = folds.next_if(|(_, f)| f.lines.start == ix) {
                let is_open = open.is_some_and(|open| open.contains(&n));
                rich.blank_line();
                rich.start_line(fold.level);
                rich.out.push_str(&format!(
                    "<a href=\"{FOLD_SCHEME}{n}\"><i>{} {} {}</i></a>",
                    if is_open { "▾ Hide" } else { "▸ Show" },
                    fold.lines.len(),
                    match (fold.lines.len(), is_open) {
                        (1, true) => "line",
                        (1, false) => "more line",
                        (_, true) => "lines",
                        (_, false) => "more lines",
                    },
                ));
                rich.blank_line();
                if !is_open {
                    ix = fold.lines.end;
                    continue;
                }
            }
            if line.after_gap {
                rich.blank_line();
            }
            match &line.html {
                Some(html) => {
                    rich.start_line(line.level);
                    rich.out.push_str(html);
                }
                None => rich.rule(line.level),
            }
            ix += 1;
        }
        rich.finish()
    }
}

/// Builds the HTML of a plain-text body for `TextView`, line by line:
/// paragraphs, and reply quotes as a `<blockquote>` per level.
///
/// Blank lines, and quote lines with nothing but `>`, only separate
/// paragraphs, however many there are, and don't end a quote.
#[derive(Default)]
struct RichText {
    out: String,
    /// How many `<blockquote>`s are open.
    level: usize,
    /// Whether a `<p>` is open.
    paragraph: bool,
    gap: bool,
}

/// Deeper quotes are shown at this level: each one narrows the text.
pub(super) const MAX_QUOTE_LEVEL: usize = 8;

impl RichText {
    fn is_blank(line: &str) -> bool {
        line.chars().all(|c| c == '>' || c.is_whitespace())
    }

    fn blank_line(&mut self) {
        self.gap = true;
    }

    /// A line's quote level and what follows its `>`s (`>> a`, `> > a`).
    fn split_quote(line: &str) -> (usize, &str) {
        let (mut level, mut rest) = (0, line);
        while let Some(quoted) = rest.strip_prefix('>') {
            level += 1;
            rest = quoted.strip_prefix(' ').unwrap_or(quoted);
        }
        (level.min(MAX_QUOTE_LEVEL), rest)
    }

    /// Start a line; its content then goes to `out`.
    fn start_line(&mut self, level: usize) {
        if self.paragraph && self.level == level {
            self.out
                .push_str(if self.gap { PARAGRAPH_BREAK } else { "<br>" });
        } else {
            self.go_to_level(level);
            // The lines go in a `<p>` in quotes too: straight in the
            // `<blockquote>`, each line and each `<br>` becomes a block.
            self.out.push_str("<p>");
            self.paragraph = true;
        }
        self.gap = false;
    }

    /// A line across the text. `TextView` draws nothing for an `<hr>`, so it
    /// is a table, which nothing else here is, and the view styles it as a line.
    fn rule(&mut self, level: usize) {
        self.go_to_level(level);
        self.out.push_str("<table><tr><td>");
        self.out.push_str(html2text::RULE);
        self.out.push_str("</td></tr></table>");
        self.gap = false;
    }

    /// End the open paragraph, then open or close quotes up to `level`,
    /// leaving the ones around both open.
    fn go_to_level(&mut self, level: usize) {
        if std::mem::take(&mut self.paragraph) {
            self.out.push_str("</p>");
        }
        for _ in level..self.level {
            self.out.push_str("</blockquote>");
        }
        for _ in self.level..level {
            self.out.push_str("<blockquote>");
        }
        self.level = level;
    }

    fn finish(mut self) -> String {
        self.go_to_level(0);
        group_paragraphs(self.out)
    }
}

/// `RichText` escapes the message's own `<`, so this is always its own.
const PARAGRAPH_BREAK: &str = "</p><p>";

/// Above this many paragraph breaks, `group_paragraphs` joins paragraphs.
pub(super) const MANY_PARAGRAPHS: usize = 500;
/// How many paragraphs it puts in one block.
pub(super) const PARAGRAPHS_PER_BLOCK: usize = 10;

/// Join the paragraphs of a very long text into larger blocks, a blank line
/// between them. `TextView` lays out every block on each frame, on screen or
/// not, so a thousand short paragraphs take most of a 120 Hz frame.
fn group_paragraphs(html: String) -> String {
    if html.matches(PARAGRAPH_BREAK).count() <= MANY_PARAGRAPHS {
        return html;
    }
    let mut out = String::with_capacity(html.len());
    for (ix, paragraph) in html.split(PARAGRAPH_BREAK).enumerate() {
        if ix > 0 {
            out.push_str(if ix % PARAGRAPHS_PER_BLOCK == 0 {
                PARAGRAPH_BREAK
            } else {
                "<br><br>"
            });
        }
        out.push_str(paragraph);
    }
    out
}

/// Format a plain-text email into clean semantic HTML for native GPUI `TextView`:
/// preserves line breaks, renders `>` reply quotes as `<blockquote>`, and
/// auto-links web and email addresses.
pub(crate) fn plain_text_to_rich_html(text: &str) -> String {
    RichBody::from_plain(text).html()
}

const NBSP: char = '\u{a0}';

/// `line` with the spaces that HTML would drop kept, for tables, patches and
/// drawings: indents, and runs of spaces, whose last one stays an ordinary
/// space for the line to wrap at. Tabs go to the next multiple of 8 columns;
/// the line starts at `column`, after its quote marks.
pub(super) fn keep_spaces(line: &str, column: usize) -> Cow<'_, str> {
    let is_space = |c: char| matches!(c, ' ' | '\t' | NBSP);
    let line = line.trim_end_matches(is_space);
    if !line.starts_with(is_space) && !line.contains('\t') && !line.contains("  ") {
        return line.into();
    }
    let mut out = String::with_capacity(line.len() + 16);
    let mut at = column;
    let mut rest = line;
    while !rest.is_empty() {
        let text = rest.trim_start_matches(is_space);
        let start = at;
        for c in rest[..rest.len() - text.len()].chars() {
            at = if c == '\t' { (at / 8 + 1) * 8 } else { at + 1 };
        }
        let spaces = at - start;
        if spaces > 0 {
            let indent = out.is_empty();
            out.extend(std::iter::repeat_n(NBSP, spaces - usize::from(!indent)));
            if !indent {
                out.push(' ');
            }
        }
        let end = text.find(is_space).unwrap_or(text.len());
        out.push_str(&text[..end]);
        at += text[..end].chars().count();
        rest = &text[end..];
    }
    out.into()
}

pub(super) fn plain_text_lines(text: &str) -> Vec<RichLine> {
    struct Line<'a> {
        at: usize,
        after_gap: bool,
        level: usize,
        /// Where `content` starts in the line, after the quote marks.
        column: usize,
        content: Cow<'a, str>,
    }

    let mut lines: Vec<Line<'_>> = Vec::new();
    let mut after_gap = false;
    let mut next = 0;
    for line in text.split_inclusive('\n') {
        let at = next;
        next += line.len();
        if RichText::is_blank(line) {
            after_gap = true;
            continue;
        }
        let line = line.trim_end_matches(['\r', '\n']);
        let (level, content) = RichText::split_quote(line);
        match lines.last_mut() {
            Some(last) if continues_address(&last.content, content) => {
                let joined = format!("{}{}", last.content.trim_end(), content.trim_start());
                last.content = joined.into();
            }
            Some(last)
                if last.level == level && !after_gap && continues_link(&last.content, content) =>
            {
                let joined = format!("{} {}", last.content.trim_end(), content.trim_start());
                last.content = joined.into();
            }
            _ => lines.push(Line {
                at,
                after_gap,
                level,
                column: line.len() - content.len(),
                content: content.into(),
            }),
        }
        after_gap = false;
    }

    lines
        .into_iter()
        .map(|line| {
            let mut html = String::new();
            linkify_and_escape(&keep_spaces(&line.content, line.column), &mut html);
            RichLine {
                at: line.at,
                after_gap: line.after_gap,
                level: line.level,
                rows: line.content.chars().count() / ROW_CHARS + 1,
                field: Field::of(&line.content),
                html: Some(html),
            }
        })
        .collect()
}

/// The lines of an `html2text::Converted` document, with `<b>`, `<i>`,
/// clickable `<a>` and rules, keeping link targets visible
/// (`text [short-target]`) just like `notmuch-tauri`. Its text starts at
/// `base` in the message's plain text.
pub(super) fn converted_lines(converted: &Converted, base: usize) -> Vec<RichLine> {
    // First split the piece stream into logical lines, preserving links inline.
    let mut lines: Vec<Vec<Piece<'_>>> = vec![Vec::new()];
    for piece in converted.pieces() {
        if piece.href.is_some() {
            lines.last_mut().unwrap().push(piece);
            continue;
        }
        let mut start = piece.start;
        for (ix, text) in piece.text.split('\n').enumerate() {
            if ix > 0 {
                lines.push(Vec::new());
            }
            if !text.is_empty() {
                let href = None;
                lines.last_mut().unwrap().push(Piece { start, text, href });
            }
            start += text.len() + 1;
        }
    }

    let mut rich = Vec::new();
    let mut after_gap = false;
    for mut line in lines {
        let is_blank = line.iter().all(|piece| match piece.href {
            None => RichText::is_blank(piece.text),
            Some(_) => piece.text.trim().is_empty(),
        });
        if is_blank {
            after_gap = true;
            continue;
        }

        let at = base + line[0].start;
        let after_gap = std::mem::take(&mut after_gap);
        let mut level = 0;
        if let Some(first) = line.first_mut().filter(|first| first.href.is_none()) {
            let (quotes, rest) = RichText::split_quote(first.text);
            level = quotes;
            first.start += first.text.len() - rest.len();
            first.text = rest;
        }
        if matches!(
            line[..],
            [Piece {
                text: html2text::RULE,
                ..
            }]
        ) {
            rich.push(RichLine {
                at,
                after_gap,
                level,
                rows: 1,
                field: None,
                html: None,
            });
            continue;
        }

        let chars: usize = line.iter().map(|p| p.text.chars().count()).sum();
        let field = line.first().and_then(|p| Field::of(p.text));
        let mut html = String::new();
        let out = &mut html;
        for piece in line {
            let runs = converted.runs(piece.start..piece.start + piece.text.len());
            let Some(href) = piece.href else {
                push_runs(runs, linkify_and_escape, out);
                continue;
            };
            let escape = |text: &str, out: &mut String| out.push_str(&escape_html(text));
            if html2text::shows_target(piece.text, href) {
                out.push_str("<a href=\"");
                out.push_str(&escape_html(href));
                out.push_str("\">");
                push_runs(runs, escape, out);
                out.push_str("</a>");
            } else {
                push_runs(runs, escape, out);
                out.push_str(" <a href=\"");
                out.push_str(&escape_html(href));
                out.push_str("\">[");
                out.push_str(&escape_html(&html2text::short_target(href)));
                out.push_str("]</a>");
            }
        }
        rich.push(RichLine {
            at,
            after_gap,
            level,
            rows: chars / ROW_CHARS + 1,
            field,
            html: Some(html),
        });
    }
    rich
}

/// Append `(text, bold, italic)` runs, each written by `push`.
fn push_runs<'a>(
    runs: impl Iterator<Item = (&'a str, bool, bool)>,
    push: impl Fn(&str, &mut String),
    out: &mut String,
) {
    for (text, bold, italic) in runs {
        let tags = [(bold, "<b>", "</b>"), (italic, "<i>", "</i>")];
        for (_, open, _) in tags.iter().filter(|(on, ..)| *on) {
            out.push_str(open);
        }
        push(text, out);
        for (_, _, close) in tags.iter().rev().filter(|(on, ..)| *on) {
            out.push_str(close);
        }
    }
}
