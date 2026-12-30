//! A plain-text body as Markdown for `TextView`, which can highlight and
//! scroll to ranges of Markdown only. It must show exactly what the message
//! says: any mark that means something in Markdown is escaped.

use super::rich_text::{Document, MANY_PARAGRAPHS, PARAGRAPHS_PER_BLOCK, Run};
use crate::mail::html2text;

/// Ends each paragraph but the last. It never shows, but tells the end of a
/// paragraph from that of a line in copied text, where `TextView` puts one
/// line break after either.
pub const PARAGRAPH_END: char = '\u{200b}';

/// Builds the Markdown line by line. Lines of a paragraph end in a hard break
/// (`\`), and each has the `>`s of all quotes around it.
#[derive(Default)]
pub(super) struct Markdown {
    out: String,
    level: usize,
    last: Last,
    gap: bool,
    /// The gaps between paragraphs of the same quote: where one `\` instead of
    /// the `PARAGRAPH_END`, and another, would make each a blank line in one
    /// paragraph.
    gaps: Vec<[usize; 2]>,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Last {
    #[default]
    Nothing,
    Line,
    Rule,
}

impl Markdown {
    fn quote_marks(&mut self, level: usize) {
        self.out.extend(std::iter::repeat_n("> ", level));
    }

    /// End what comes before with a line that is blank but for the `>`s of
    /// the quotes that go on: without it, text would continue the quote above.
    fn new_block(&mut self, level: usize) {
        if self.last == Last::Line {
            self.out.push(PARAGRAPH_END);
        }
        if self.last != Last::Nothing {
            self.out.push('\n');
            self.quote_marks(level.min(self.level));
            self.out.push('\n');
        }
        self.level = level;
        self.gap = false;
    }
}

impl Document for Markdown {
    fn blank_line(&mut self) {
        self.gap = true;
    }

    fn line(&mut self, level: usize, runs: &[Run]) {
        if self.last == Last::Line && self.level == level {
            if self.gap {
                let end = self.out.len();
                self.new_block(level);
                self.gaps.push([end, self.out.len() - 1]);
            } else {
                self.out.push_str("\\\n");
            }
        } else {
            self.new_block(level);
        }
        self.last = Last::Line;
        self.quote_marks(level);
        write_line(runs, &mut self.out);
    }

    /// A table, as in HTML: the view styles it as a line.
    fn rule(&mut self, level: usize) {
        self.new_block(level);
        self.last = Last::Rule;
        for row in [html2text::RULE, "-"] {
            self.quote_marks(level);
            self.out.push_str("| ");
            self.out.push_str(row);
            self.out.push_str(" |\n");
        }
        self.out.pop();
    }

    /// Joins the paragraphs of a very long text, see `group_paragraphs`.
    fn finish(self) -> String {
        if self.gaps.len() <= MANY_PARAGRAPHS {
            return self.out;
        }
        let mut out = String::with_capacity(self.out.len() + 2 * self.gaps.len());
        let mut done = 0;
        for (ix, gap) in self.gaps.iter().enumerate() {
            if (ix + 1) % PARAGRAPHS_PER_BLOCK == 0 {
                continue;
            }
            let [end, next] = *gap;
            out.push_str(&self.out[done..end]);
            out.push('\\');
            out.push_str(&self.out[end + PARAGRAPH_END.len_utf8()..next]);
            out.push('\\');
            done = next;
        }
        out.push_str(&self.out[done..]);
        out
    }
}

fn write_line(runs: &[Run], out: &mut String) {
    let mut start = LineStart::Blank;
    for link in Run::by_link(runs) {
        let target = link[0].link.as_ref();
        if target.is_some() {
            out.push('[');
        }
        for run in link {
            // Tags, as `**` only works next to certain characters.
            out.push_str(if run.bold { "<b>" } else { "" });
            out.push_str(if run.italic { "<i>" } else { "" });
            escape(&run.text, &mut start, out);
            out.push_str(if run.italic { "</i>" } else { "" });
            out.push_str(if run.bold { "</b>" } else { "" });
        }
        if let Some(target) = target {
            out.push_str("](<");
            for c in target.chars().filter(|c| !matches!(c, '\r' | '\n')) {
                if c.is_ascii_punctuation() {
                    out.push('\\');
                }
                out.push(c);
            }
            out.push_str(">)");
        }
    }
}

/// What a line has so far, for the marks that only mean something there.
#[derive(Clone, Copy, PartialEq)]
enum LineStart {
    Blank,
    /// A number, which `.` or `)` would make a list item.
    Digits,
    Past,
}

/// Append `text` so that it shows as it is.
fn escape(text: &str, start: &mut LineStart, out: &mut String) {
    let bytes = text.as_bytes();
    for (ix, c) in text.char_indices() {
        // Ordinary spaces that start a line would make it code, and never
        // show: indents are no-break ones (`keep_spaces`). At the start of the
        // text, Markdown drops a byte order mark.
        let dropped = matches!(c, ' ' | '\t' | '\r' | '\n') || c == '\u{feff}' && out.is_empty();
        if *start == LineStart::Blank && dropped {
            continue;
        }
        let special = match c {
            // Escapes, code, emphasis, links, tags, entities, math, tables;
            // `:` and `@` for the addresses Markdown makes links itself.
            '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '&' | '~' | '$' | '|' | '!' | ':'
            | '@' => true,
            // Headings, lists and lines under a heading.
            '#' | '+' | '-' | '=' => *start == LineStart::Blank,
            ')' => *start == LineStart::Digits,
            '.' => {
                *start == LineStart::Digits
                    || ix >= 3 && bytes[ix - 3..ix].eq_ignore_ascii_case(b"www")
            }
            _ => false,
        };
        if special {
            out.push('\\');
        }
        out.push(if matches!(c, '\r' | '\n') { ' ' } else { c });
        *start = match start {
            LineStart::Blank | LineStart::Digits if c.is_ascii_digit() => LineStart::Digits,
            _ => LineStart::Past,
        };
    }
}
