//! Plain text with its structure: paragraphs, links, quotes that nest and
//! fold, and text converted from HTML. Written as Markdown (`markdown.rs`) or
//! HTML for `TextView`.

use super::markdown::Markdown;
use super::text_links::{continues_address, continues_link, linkify};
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
    /// Blank lines come before it.
    pub(super) after_gap: bool,
    /// Quote level.
    level: usize,
    /// About how many rows it takes.
    rows: usize,
    /// The header field it starts with, if it may be of a quoted header.
    field: Option<Field>,
    /// `None`: a rule across the text.
    runs: Option<Vec<Run>>,
}

impl RichLine {
    /// Its text; `None` for a rule.
    fn text(&self) -> Option<String> {
        let runs = self.runs.as_ref()?;
        Some(runs.iter().map(|run| run.text.as_str()).collect())
    }
}

/// A piece of a line, all in one style.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Run {
    pub(super) text: String,
    /// The target of the link it is in.
    pub(super) link: Option<String>,
    pub(super) bold: bool,
    pub(super) italic: bool,
}

impl Run {
    /// `runs` with those of the same link together.
    pub(super) fn by_link(runs: &[Run]) -> impl Iterator<Item = &[Run]> {
        runs.chunk_by(|a, b| a.link.is_some() && a.link == b.link)
    }
}

/// What find searches in a body: its lines as they show, with no quote folded
/// and with ordinary spaces.
pub struct SearchText {
    pub text: String,
    /// Where each line starts.
    starts: Vec<usize>,
}

impl SearchText {
    fn line(&self, ix: usize) -> Range<usize> {
        let next = self.starts.get(ix + 1);
        self.starts[ix]..next.map_or(self.text.len(), |next| next - 1)
    }
}

/// A line of a body as it shows.
enum Shown<'a> {
    Line(usize, &'a RichLine),
    /// The link that folds or unfolds a quote, at the quote level given.
    FoldLink(usize, Run),
}

/// Writes a body line by line. Blank lines, and quote lines with nothing but
/// `>`, only separate paragraphs, however many there are, and don't end a
/// quote.
pub(super) trait Document: Default {
    fn blank_line(&mut self);
    fn line(&mut self, level: usize, runs: &[Run]);
    /// A line across the text.
    fn rule(&mut self, level: usize);
    fn finish(self) -> String;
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
}

/// Quotes longer than this many rows can be folded...
const LONG_QUOTE_ROWS: usize = 20;
/// ...to about this many.
const FOLDED_ROWS: usize = 5;
/// About how many characters fit on a row.
const ROW_CHARS: usize = 100;

/// Above this many bytes of text, a body is long: `TextView` takes seconds to
/// parse as much Markdown.
const MAX_MARKDOWN: usize = 500_000;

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
                        folds.push(Fold {
                            level: 1,
                            lines: first..end,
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
            l.text()
                .is_none_or(|text| text.starts_with("--") || text.starts_with("__"))
        };
        let above = &self.lines[..start];
        let forwarded = above.last().and_then(RichLine::text).is_some_and(|text| {
            let line = text.to_lowercase();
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
            lines: hidden,
        });
        self
    }

    /// How many quotes can be folded.
    pub fn folds(&self) -> usize {
        self.folds.len()
    }

    /// The fold that hides byte `at` of the text find searches.
    pub fn fold_at(&self, search: &SearchText, at: usize) -> Option<usize> {
        let line = search.starts.partition_point(|&start| start <= at) - 1;
        self.folds.iter().position(|f| f.lines.contains(&line))
    }

    /// Whether the text is so long that it should first show as HTML.
    pub fn is_long(&self) -> bool {
        let runs = self.lines.iter().filter_map(|l| l.runs.as_ref()).flatten();
        runs.map(|run| run.text.len()).sum::<usize>() > MAX_MARKDOWN
    }

    /// The body for `TextView`, as Markdown. With `open`, its long quotes are
    /// folded, except the ones in there, and each has a link that folds or
    /// unfolds it.
    pub fn markdown(&self, open: Option<&HashSet<usize>>) -> String {
        self.write::<Markdown>(open)
    }

    /// The same as HTML, which `TextView` can't highlight parts of.
    pub fn html(&self, open: Option<&HashSet<usize>>) -> String {
        self.write::<RichText>(open)
    }

    fn write<D: Document>(&self, open: Option<&HashSet<usize>>) -> String {
        let mut doc = D::default();
        if self.lines.is_empty() {
            let empty = Run {
                text: "(Empty email body)".into(),
                italic: true,
                ..Run::default()
            };
            doc.line(0, &[empty]);
            return doc.finish();
        }
        self.each_shown(open, |shown| match shown {
            Shown::FoldLink(level, link) => {
                doc.blank_line();
                doc.line(level, &[link]);
                doc.blank_line();
            }
            Shown::Line(_, line) => {
                if line.after_gap {
                    doc.blank_line();
                }
                match &line.runs {
                    Some(runs) => doc.line(line.level, runs),
                    None => doc.rule(line.level),
                }
            }
        });
        doc.finish()
    }

    fn each_shown<'a>(&'a self, open: Option<&HashSet<usize>>, mut show: impl FnMut(Shown<'a>)) {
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
                let text = format!(
                    "{} {} {}",
                    if is_open { "▾ Hide" } else { "▸ Show" },
                    fold.lines.len(),
                    match (fold.lines.len(), is_open) {
                        (1, true) => "line",
                        (1, false) => "more line",
                        (_, true) => "lines",
                        (_, false) => "more lines",
                    },
                );
                let link = Run {
                    text,
                    link: Some(format!("{FOLD_SCHEME}{n}")),
                    italic: true,
                    ..Run::default()
                };
                show(Shown::FoldLink(fold.level, link));
                if !is_open {
                    ix = fold.lines.end;
                    continue;
                }
            }
            show(Shown::Line(ix, line));
            ix += 1;
        }
    }

    /// What find searches. It has no text for a rule.
    pub fn search_text(&self) -> SearchText {
        let mut search = SearchText {
            text: String::new(),
            starts: Vec::with_capacity(self.lines.len()),
        };
        for line in &self.lines {
            if !search.starts.is_empty() {
                search.text.push('\n');
            }
            search.starts.push(search.text.len());
            for run in line.runs.iter().flatten() {
                let ordinary = |c| {
                    if matches!(c, NBSP | '\r' | '\n') {
                        ' '
                    } else {
                        c
                    }
                };
                search.text.extend(run.text.chars().map(ordinary));
            }
        }
        search
    }

    /// Where `found`, ranges of the text find searches in order, are in
    /// `rendered`, the text `TextView` made of the body with `open` quotes.
    /// `None` for those in a folded quote.
    pub fn rendered_ranges(
        &self,
        search: &SearchText,
        found: &[Range<usize>],
        open: &HashSet<usize>,
        rendered: &str,
    ) -> Vec<Option<Range<usize>>> {
        let mut out = vec![None; found.len()];
        let mut rendered = Rendered {
            text: rendered,
            at: 0,
        };
        self.each_shown(Some(open), |shown| {
            let ix = match shown {
                Shown::FoldLink(_, link) => return rendered.skip(&link.text),
                Shown::Line(_, RichLine { runs: None, .. }) => {
                    return rendered.skip(html2text::RULE);
                }
                Shown::Line(ix, _) => ix,
            };
            rendered.skip_breaks();
            let line = search.line(ix);
            let first = found.partition_point(|range| range.start < line.start);
            let mut wanted = (first..found.len()).take_while(|&n| found[n].start < line.end);
            let mut next = wanted.next();
            for (at, c) in search.text[line.clone()].char_indices() {
                let at = line.start + at;
                let place = rendered.find(c);
                while next.is_some_and(|n| found[n].end <= at) {
                    next = wanted.next();
                }
                if let (Some(n), Some(place)) = (next, place)
                    && found[n].contains(&at)
                {
                    let range = out[n].get_or_insert(place.clone());
                    range.end = place.end;
                }
            }
        });
        out
    }
}

/// Follows the text `TextView` renders, which has the body's characters in
/// their order, but breaks between blocks of its own and maybe other spaces.
struct Rendered<'a> {
    text: &'a str,
    at: usize,
}

impl Rendered<'_> {
    /// Where the next character is, if it shows.
    fn find(&mut self, c: char) -> Option<Range<usize>> {
        let blank =
            |c: char| c.is_whitespace() || c.is_control() || matches!(c, '\u{200b}' | '\u{feff}');
        while let Some(next) = self.text[self.at..].chars().next() {
            let place = self.at..self.at + next.len_utf8();
            if next == c || matches!((next, c), (NBSP, ' ')) {
                self.at = place.end;
                return Some(place);
            }
            // The parser writes U+FFFD for a NUL.
            if !blank(next) && next != char::REPLACEMENT_CHARACTER || blank(c) && next == '\n' {
                return None;
            }
            self.at = place.end;
        }
        None
    }

    /// Go to the start of the next line, which may be a space.
    fn skip_breaks(&mut self) {
        let mut rest = &self.text[self.at..];
        while let Some(after) = rest
            .strip_prefix('\n')
            .or_else(|| rest.strip_prefix("\u{200b}\n"))
        {
            rest = after;
        }
        self.at = self.text.len() - rest.len();
    }

    fn skip(&mut self, text: &str) {
        for c in text.chars() {
            self.find(c);
        }
    }
}

/// Builds the HTML of a plain-text body for `TextView`, line by line:
/// paragraphs, and reply quotes as a `<blockquote>` per level.
#[derive(Default)]
pub(super) struct RichText {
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

    /// A line's quote level and what follows its `>`s (`>> a`, `> > a`).
    fn split_quote(line: &str) -> (usize, &str) {
        let (mut level, mut rest) = (0, line);
        while let Some(quoted) = rest.strip_prefix('>') {
            level += 1;
            rest = quoted.strip_prefix(' ').unwrap_or(quoted);
        }
        (level.min(MAX_QUOTE_LEVEL), rest)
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
}

impl Document for RichText {
    fn blank_line(&mut self) {
        self.gap = true;
    }

    fn line(&mut self, level: usize, runs: &[Run]) {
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
        write_html(runs, &mut self.out);
    }

    /// `TextView` draws nothing for an `<hr>`, so it is a table, which nothing
    /// else here is, and the view styles it as a line.
    fn rule(&mut self, level: usize) {
        self.go_to_level(level);
        self.out.push_str("<table><tr><td>");
        self.out.push_str(html2text::RULE);
        self.out.push_str("</td></tr></table>");
        self.gap = false;
    }

    fn finish(mut self) -> String {
        self.go_to_level(0);
        group_paragraphs(self.out)
    }
}

pub(super) fn write_html(runs: &[Run], out: &mut String) {
    for link in Run::by_link(runs) {
        let target = link[0].link.as_ref();
        if let Some(target) = target {
            out.push_str("<a href=\"");
            out.push_str(&escape_html(target));
            out.push_str("\">");
        }
        for run in link {
            out.push_str(if run.bold { "<b>" } else { "" });
            out.push_str(if run.italic { "<i>" } else { "" });
            out.push_str(&escape_html(&run.text));
            out.push_str(if run.italic { "</i>" } else { "" });
            out.push_str(if run.bold { "</b>" } else { "" });
        }
        if target.is_some() {
            out.push_str("</a>");
        }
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

/// Format plain text into clean semantic HTML: preserves line breaks, renders `>` reply quotes as `<blockquote>`, and
/// auto-links web and email addresses.
pub(crate) fn plain_text_to_rich_html(text: &str) -> String {
    RichBody::from_plain(text).html(None)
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
        after_gap: bool,
        level: usize,
        /// Where `content` starts in the line, after the quote marks.
        column: usize,
        content: Cow<'a, str>,
    }

    let mut lines: Vec<Line<'_>> = Vec::new();
    let mut after_gap = false;
    for line in text.split_inclusive('\n') {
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
            let mut runs = Vec::new();
            let text = keep_spaces(&line.content, line.column);
            linkify(&text, &Run::default(), &mut runs);
            RichLine {
                after_gap: line.after_gap,
                level: line.level,
                rows: line.content.chars().count() / ROW_CHARS + 1,
                field: Field::of(&line.content),
                runs: Some(runs),
            }
        })
        .collect()
}

/// The lines of an `html2text::Converted` document, with bold, italic,
/// links and rules, keeping link targets visible
/// (`text [short-target]`) just like `notmuch-tauri`.
pub(super) fn converted_lines(converted: &Converted) -> Vec<RichLine> {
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
                after_gap,
                level,
                rows: 1,
                field: None,
                runs: None,
            });
            continue;
        }

        let chars: usize = line.iter().map(|p| p.text.chars().count()).sum();
        let field = line.first().and_then(|p| Field::of(p.text));
        let mut out = Vec::new();
        for piece in line {
            let runs = converted
                .runs(piece.start..piece.start + piece.text.len())
                .map(|(text, bold, italic)| Run {
                    text: text.to_string(),
                    link: None,
                    bold,
                    italic,
                });
            let Some(href) = piece.href else {
                for run in runs {
                    linkify(&run.text, &run, &mut out);
                }
                continue;
            };
            let link = Some(href.to_string());
            if html2text::shows_target(piece.text, href) {
                out.extend(runs.map(|run| Run {
                    link: link.clone(),
                    ..run
                }));
            } else {
                out.extend(runs);
                out.push(Run {
                    text: " ".into(),
                    ..Run::default()
                });
                out.push(Run {
                    text: format!("[{}]", html2text::short_target(href)),
                    link,
                    ..Run::default()
                });
            }
        }
        rich.push(RichLine {
            after_gap,
            level,
            rows: chars / ROW_CHARS + 1,
            field,
            runs: Some(out),
        });
    }
    rich
}
