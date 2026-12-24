//! Calendar invite cards (events from `calendar.rs`) at the top of an expanded
//! message, ported from notmuch-tauri's EventCard: what, when (local time, the
//! organizer's own time when their zone differs, how soon), where, who, with a
//! Join button for meeting links.

use crate::dates::{TimeFormat, time_of_day};
use crate::icons::lucide_icon;
use crate::mail::calendar::{CalendarEvent, EventTime, Person};
use crate::mail::html2text::short_target;
use gpui_kit::component::{
    ActiveTheme,
    text::{TextView, TextViewState},
    tooltip::Tooltip,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use jiff::ZonedDateTime;
use jiff::civil::{DateTime, Time};
use jiff::tz::{Offset, TimeZone};

/// An event and the state of its card.
pub struct EventEntry {
    pub event: CalendarEvent,
    /// The attendee list is open.
    pub show_people: bool,
    /// The description is open.
    pub show_description: bool,
    /// Selectable description with clickable links.
    pub description: Option<Entity<TextViewState>>,
}

/// What a click on a card's toggles does (built by the thread view).
pub struct CardActions {
    pub toggle_people: Box<dyn Fn(&MouseDownEvent, &mut Window, &mut App)>,
    pub toggle_description: Box<dyn Fn(&MouseDownEvent, &mut Window, &mut App)>,
}

fn is_cancelled(e: &CalendarEvent) -> bool {
    e.method.as_deref() == Some("CANCEL") || e.status.as_deref() == Some("cancelled")
}

/// "Invitation", "Updated invitation (one occurrence)", "Cancelled", "Reply", ...
pub fn kind(e: &CalendarEvent) -> String {
    if is_cancelled(e) {
        return "Cancelled".into();
    }
    let one = if e.occurrence {
        " (one occurrence)"
    } else {
        ""
    };
    let tentative = if e.status.as_deref() == Some("tentative") {
        " (tentative)"
    } else {
        ""
    };
    match e.method.as_deref() {
        Some("REQUEST") => {
            let what = if e.sequence > 0 {
                "Updated invitation"
            } else {
                "Invitation"
            };
            format!("{what}{one}{tentative}")
        }
        Some("REPLY") => "Reply".into(),
        Some("COUNTER") => "New time proposed".into(),
        Some("DECLINECOUNTER") => "Proposal declined".into(),
        Some("REFRESH") => "Update request".into(),
        Some("ADD") => "Added occurrences".into(),
        _ => format!("Event{one}{tentative}"),
    }
}

/// "· 3 accepted, 1 declined" over the attendees (empty when no one answered).
pub fn responses(people: &[&Person]) -> String {
    let parts: Vec<String> = ["accepted", "tentative", "declined"]
        .iter()
        .filter_map(|s| {
            let n = people
                .iter()
                .filter(|a| a.status.as_deref() == Some(*s))
                .count();
            (n > 0).then(|| format!("{n} {s}"))
        })
        .collect();
    if parts.is_empty() {
        String::new()
    } else {
        format!("· {}", parts.join(", "))
    }
}

/// An event time on the local clock: all-day and wall times as written,
/// with the zone we could not work out, if any.
struct Local {
    dt: DateTime,
    all_day: bool,
    zone: Option<String>,
}

fn to_local(t: &EventTime, tz: &TimeZone) -> Local {
    match t {
        EventTime::Instant { at, .. } => Local {
            dt: at.to_zoned_datetime(tz.clone()).datetime(),
            all_day: false,
            zone: None,
        },
        EventTime::Date { date } => Local {
            dt: date.to_datetime(Time::midnight()),
            all_day: true,
            zone: None,
        },
        EventTime::Floating { time, zone } => Local {
            dt: *time,
            all_day: false,
            zone: zone.clone(),
        },
    }
}

/// "Wed, 9 Dec 2026".
fn week_day(dt: DateTime) -> String {
    dt.strftime("%a, %-d %b %Y").to_string()
}

/// "Wed, 9 Dec 2026, 15:30–16:00", "Thu, 24 Dec 2026 – Sat, 26 Dec 2026 (all day)", ...
pub fn span(start: &EventTime, end: Option<&EventTime>, tz: &TimeZone, tf: TimeFormat) -> String {
    let s = to_local(start, tz);
    let e = end.map(|e| to_local(e, tz));
    let zone = s
        .zone
        .as_ref()
        .map(|z| format!(" ({z})"))
        .unwrap_or_default();
    if s.all_day {
        let last = match &e {
            Some(e) if e.dt.date() != s.dt.date() => format!(" – {}", week_day(e.dt)),
            _ => String::new(),
        };
        return format!("{}{last} (all day)", week_day(s.dt));
    }
    let from = format!("{}, {}", week_day(s.dt), time_of_day(s.dt, tf));
    match e {
        None => from + &zone,
        Some(e) if e.dt.date() == s.dt.date() => format!("{from}–{}{zone}", time_of_day(e.dt, tf)),
        Some(e) => format!(
            "{from} – {}, {}{zone}",
            week_day(e.dt),
            time_of_day(e.dt, tf)
        ),
    }
}

/// "08:30–09:00 New York" when the event was set in a zone other than ours:
/// its wall time there, by the zone's offset.
pub fn zone_note(
    start: &EventTime,
    end: Option<&EventTime>,
    tz: &TimeZone,
    tf: TimeFormat,
) -> Option<String> {
    let EventTime::Instant {
        at,
        zone: Some(zone),
    } = start
    else {
        return None;
    };
    let local = at.to_zoned_datetime(tz.clone());
    if local.offset().seconds() == zone.offset {
        return None;
    }
    let there = TimeZone::fixed(Offset::from_seconds(zone.offset).ok()?);
    let s = at.to_zoned_datetime(there.clone());
    let e = match end {
        Some(EventTime::Instant { at, .. }) => Some(at.to_zoned_datetime(there)),
        _ => None,
    };
    let hm = |z: &ZonedDateTime| time_of_day(z.datetime(), tf);
    // Another day there than here: say which.
    let day_note = if s.date() != local.date() {
        format!("{} ", s.strftime("%a"))
    } else {
        String::new()
    };
    let range = match e {
        Some(e) if e.date() == s.date() => format!("{}–{}", hm(&s), hm(&e)),
        Some(e) => format!("{}–{} {}", hm(&s), e.strftime("%a"), hm(&e)),
        None => hm(&s),
    };
    Some(format!(
        "{day_note}{range} {}",
        zone_label(zone.label.as_deref(), zone.offset)
    ))
}

/// "New York" from "America/New_York"; else the label, or "UTC−05:00".
fn zone_label(label: Option<&str>, offset: i32) -> String {
    match label {
        Some(l) if l.contains('/') => l.rsplit('/').next().unwrap_or(l).replace('_', " "),
        Some(l) => l.to_string(),
        None => {
            let sign = if offset < 0 { '−' } else { '+' };
            let a = offset.abs();
            format!("UTC{sign}{:02}:{:02}", a / 3600, (a % 3600) / 60)
        }
    }
}

/// "in 2 days", "tomorrow", "in 3 hours", "now", "past" (relative to the start).
pub fn relative(start: &EventTime, end: Option<&EventTime>, now: &ZonedDateTime) -> Option<String> {
    let tz = now.time_zone();
    let s = to_local(start, tz);
    let e = end.map(|e| to_local(e, tz));
    let secs = |l: &Local| tz.to_timestamp(l.dt).ok().map(|t| t.as_second());
    let start_s = secs(&s)?;
    // All-day: the end is the last day, so it runs until that day is over.
    let end_s = match &e {
        Some(e) => secs(e)? + if e.all_day { 86_400 } else { 0 },
        None => start_s + if s.all_day { 86_400 } else { 0 },
    };
    let now_s = now.timestamp().as_second();
    if end_s < now_s {
        return Some("past".into());
    }
    if start_s <= now_s {
        return Some("now".into());
    }
    let mins = (start_s - now_s) as f64 / 60.0;
    let unit = |n: i64, one: &str, many: &str, zero: &str, next: Option<&str>| match (n, next) {
        (0, _) => zero.to_string(),
        (1, Some(next)) => next.to_string(),
        (1, None) => format!("in 1 {one}"),
        (n, _) => format!("in {n} {many}"),
    };
    let hours = || {
        unit(
            (mins / 60.0).round() as i64,
            "hour",
            "hours",
            "this hour",
            None,
        )
    };
    if mins < 60.0 {
        return Some(unit(
            mins.round() as i64,
            "minute",
            "minutes",
            "this minute",
            None,
        ));
    }
    if mins < 24.0 * 60.0 {
        return Some(hours());
    }
    if s.all_day || mins >= 2.0 * 24.0 * 60.0 {
        // Calendar days, not 24-hour steps.
        let days = now.date().until(s.dt.date()).ok()?.get_days() as i64;
        return Some(unit(days, "day", "days", "today", Some("tomorrow")));
    }
    Some(hours())
}

/// A piece of text with its links (and, in dial-in lines, phone numbers).
#[derive(Debug, PartialEq)]
enum Piece<'a> {
    Text(&'a str),
    Link { url: String, shown: &'a str },
}

/// Splits `text` at http(s) and mailto links (trailing punctuation stays
/// text) and, with `phones`, phone numbers ("+1 555-010-0000", opened as tel:).
fn link_pieces(text: &str, phones: bool) -> Vec<Piece<'_>> {
    let lower = text.to_ascii_lowercase();
    let b = text.as_bytes();
    let mut out = Vec::new();
    let (mut at, mut i) = (0, 0);
    while i < b.len() {
        // Links and numbers start at ASCII: skip the rest of a wider character
        // (slicing inside one panics).
        if !text.is_char_boundary(i) {
            i += 1;
            continue;
        }
        let word_start = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        let rest = &lower[i..];
        if word_start
            && ["http://", "https://", "mailto:"]
                .iter()
                .any(|p| rest.starts_with(p))
        {
            let len = text[i..]
                .find(|c: char| c.is_whitespace() || "<>\"'".contains(c))
                .unwrap_or(text.len() - i);
            let shown = text[i..i + len].trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']']);
            out.push(Piece::Text(&text[at..i]));
            out.push(Piece::Link {
                url: shown.to_string(),
                shown,
            });
            i += shown.len().max(1);
            at = i;
            continue;
        }
        if phones && b[i] == b'+' && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
            let (mut j, mut last_digit) = (i + 1, i + 1);
            while j < b.len() && (b[j].is_ascii_digit() || b" ().-\t".contains(&b[j])) {
                if b[j].is_ascii_digit() {
                    last_digit = j;
                }
                j += 1;
            }
            // `+`, a digit, at least 5 more characters, a digit.
            if last_digit - i >= 7 {
                let shown = &text[i..=last_digit];
                let digits: String = shown.chars().filter(char::is_ascii_digit).collect();
                out.push(Piece::Text(&text[at..i]));
                out.push(Piece::Link {
                    url: format!("tel:+{digits}"),
                    shown,
                });
                i = last_digit + 1;
                at = i;
                continue;
            }
        }
        i += 1;
    }
    out.push(Piece::Text(&text[at..]));
    out.retain(|p| !matches!(p, Piece::Text("")));
    out
}

fn eid(key: usize, part: impl std::fmt::Display) -> ElementId {
    ElementId::Name(format!("event-{key}-{part}").into())
}

/// `text` with its links clickable (opened by the system, the full target
/// as tooltip), shortened like links in converted mail.
fn linked(text: &str, phones: bool, key: usize, part: &str, cx: &App) -> Div {
    let link = cx.theme().link;
    let mut row = div().flex().flex_row().flex_wrap().min_w_0();
    for (n, piece) in link_pieces(text, phones).into_iter().enumerate() {
        row = row.child(match piece {
            Piece::Text(t) => div().child(t.to_string()).into_any_element(),
            Piece::Link { url, shown } => {
                let phone = url.starts_with("tel:");
                let (label, copied, copy_tip) = if phone {
                    (shown.to_string(), shown.to_string(), "Copy number")
                } else {
                    let copied = url.strip_prefix("mailto:").unwrap_or(&url).to_string();
                    (short_target(&url), copied, "Copy link")
                };
                let tip = url.clone();
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_0p5()
                    .child(
                        div()
                            .id(eid(key, format!("{part}-link-{n}")))
                            .text_color(link)
                            .cursor_pointer()
                            .hover(|s| s.underline())
                            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                cx.stop_propagation();
                                cx.open_url(&url);
                            })
                            .child(label),
                    )
                    .child(copy_button(
                        eid(key, format!("{part}-copy-{n}")),
                        copied,
                        copy_tip,
                        cx,
                    ))
                    .into_any_element()
            }
        });
    }
    row
}

/// A small copy icon putting `text` on the clipboard.
fn copy_button(id: ElementId, text: String, tip: &'static str, cx: &App) -> Stateful<Div> {
    let theme = cx.theme();
    div()
        .id(id)
        .flex_shrink_0()
        .p_0p5()
        .rounded_sm()
        .cursor_pointer()
        .hover(|s| s.bg(theme.list_hover))
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            cx.stop_propagation();
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        })
        .child(
            lucide_icon("copy")
                .size_3()
                .text_color(theme.muted_foreground),
        )
}

/// A person's name (the address as tooltip), or the address.
fn person_name(p: &Person, id: ElementId) -> Stateful<Div> {
    let shown = p
        .name
        .clone()
        .or_else(|| p.email.clone())
        .unwrap_or_else(|| "(unknown)".into());
    let tip = p.name.as_ref().and(p.email.clone());
    div().id(id).child(shown).when_some(tip, |el, tip| {
        el.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
    })
}

/// One "Label   value" row of the card.
fn row(label: &str, value: impl IntoElement, cx: &App) -> Div {
    div()
        .flex()
        .flex_row()
        .items_baseline()
        .gap_3()
        .child(
            div()
                .w(rems(5.5))
                .flex_shrink_0()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(label.to_string()),
        )
        .child(div().flex_1().min_w_0().child(value))
}

/// The card for `entry`. `key` tells the cards of a thread apart (element ids).
pub fn render(
    entry: &EventEntry,
    key: usize,
    actions: CardActions,
    now: &ZonedDateTime,
    tf: TimeFormat,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let e = &entry.event;
    let tz = now.time_zone();
    let cancelled = is_cancelled(e);
    let replier = (e.method.as_deref() == Some("REPLY"))
        .then(|| e.attendees.first())
        .flatten();
    let people: Vec<&Person> = e.attendees.iter().filter(|a| !a.room).collect();
    let rooms: Vec<&Person> = e.attendees.iter().filter(|a| a.room).collect();
    let accent = if cancelled {
        theme.danger
    } else {
        theme.primary
    };
    let muted = theme.muted_foreground;
    let icon = if cancelled {
        "calendar-x"
    } else if replier.is_some() {
        "calendar-check"
    } else {
        "calendar"
    };

    let head = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .child(lucide_icon(icon).size_4().text_color(accent))
        .child(
            div()
                .flex_shrink_0()
                .text_xs()
                .text_color(muted)
                .child(kind(e)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .font_weight(FontWeight::SEMIBOLD)
                .when(cancelled, |el| el.line_through())
                .child(if e.summary.is_empty() {
                    "(no title)".to_string()
                } else {
                    e.summary.clone()
                }),
        )
        .when_some(e.join_url.clone().filter(|_| !cancelled), |el, url| {
            let tip = url.clone();
            let copied = url.clone();
            el.child(
                div()
                    .id(eid(key, "join"))
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py_0p5()
                    .rounded_sm()
                    .text_xs()
                    .bg(theme.primary)
                    .text_color(theme.primary_foreground)
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.85))
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        cx.stop_propagation();
                        cx.open_url(&url);
                    })
                    .child(
                        lucide_icon("video")
                            .size_3p5()
                            .text_color(theme.primary_foreground),
                    )
                    .child("Join"),
            )
            .child(copy_button(
                eid(key, "copy-join"),
                copied,
                "Copy meeting link",
                cx,
            ))
        });

    let mut rows = div().flex().flex_col().gap_1().text_sm();
    if let Some(r) = replier {
        rows = rows.child(row(
            "Response",
            div()
                .flex()
                .flex_row()
                .gap_1()
                .child(person_name(r, eid(key, "replier")))
                .child(r.status.clone().unwrap_or_else(|| "answered".into())),
            cx,
        ));
    }
    if let Some(start) = &e.start {
        let notes: Vec<String> = [
            zone_note(start, e.end.as_ref(), tz, tf),
            relative(start, e.end.as_ref(), now),
        ]
        .into_iter()
        .flatten()
        .collect();
        rows = rows.child(row(
            "When",
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .child(span(start, e.end.as_ref(), tz, tf))
                .children(
                    notes
                        .into_iter()
                        .map(|n| div().text_color(muted).child(format!("\u{a0}· {n}"))),
                ),
            cx,
        ));
    }
    if let Some(r) = &e.repeats {
        rows = rows.child(row("Repeats", r.clone(), cx));
    }
    if let Some(l) = &e.location {
        rows = rows.child(row("Where", linked(l, false, key, "where", cx), cx));
    }
    if !e.dial_in.is_empty() {
        let lines = e
            .dial_in
            .iter()
            .enumerate()
            .map(|(n, l)| linked(l, true, key, &format!("dial-{n}"), cx));
        rows = rows.child(row("Dial-in", div().flex().flex_col().children(lines), cx));
    }
    if let Some(id) = &e.meeting_id {
        rows = rows.child(row(
            "Meeting ID",
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .child(id.clone())
                .child(copy_button(eid(key, "copy-id"), id.clone(), "Copy", cx)),
            cx,
        ));
    }
    if !rooms.is_empty() {
        let label = if rooms.len() > 1 { "Rooms" } else { "Room" };
        let names = rooms.iter().enumerate().map(|(n, r)| {
            person_name(r, eid(key, format!("room-{n}")))
                .when(n + 1 < rooms.len(), |el| el.child(",\u{a0}"))
        });
        rows = rows.child(row(
            label,
            div().flex().flex_row().flex_wrap().children(names),
            cx,
        ));
    }
    if let Some(o) = &e.organizer {
        rows = rows.child(row(
            "Organizer",
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .child(person_name(o, eid(key, "organizer")))
                .when_some(o.sent_by.clone(), |el, by| {
                    el.child(
                        div()
                            .text_color(muted)
                            .child(format!("\u{a0}(sent by {by})")),
                    )
                }),
            cx,
        ));
    }
    if replier.is_none() && !people.is_empty() {
        let toggle = actions.toggle_people;
        let summary = div()
            .id(eid(key, "people"))
            .flex()
            .flex_row()
            .items_center()
            .gap_0p5()
            .cursor_pointer()
            .hover(|s| s.text_color(theme.foreground))
            .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                cx.stop_propagation();
                toggle(ev, window, cx);
            })
            .child(format!("{} {}", people.len(), responses(&people)))
            .child(
                lucide_icon(if entry.show_people {
                    "chevron-up"
                } else {
                    "chevron-down"
                })
                .size_3p5()
                .text_color(muted),
            );
        let list = entry.show_people.then(|| {
            div()
                .flex()
                .flex_col()
                .mt_0p5()
                .children(people.iter().enumerate().map(|(n, a)| {
                    let status = a.status.clone().filter(|s| s != "needs-action");
                    let status_color = match status.as_deref() {
                        Some("accepted") => theme.success,
                        Some("declined") => theme.danger,
                        _ => muted,
                    };
                    div()
                        .flex()
                        .flex_row()
                        .items_baseline()
                        .gap_1()
                        .child(person_name(a, eid(key, format!("person-{n}"))))
                        .when_some(status, |el, s| {
                            el.child(div().text_xs().text_color(status_color).child(s))
                        })
                        .when(a.optional, |el| {
                            el.child(div().text_xs().text_color(muted).child("optional"))
                        })
                }))
        });
        rows = rows.child(row(
            "Attendees",
            div().flex().flex_col().child(summary).children(list),
            cx,
        ));
    }

    let description = entry.description.clone().map(|state| {
        let toggle = actions.toggle_description;
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .id(eid(key, "description"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_0p5()
                    .text_xs()
                    .text_color(muted)
                    .cursor_pointer()
                    .hover(|s| s.text_color(theme.foreground))
                    .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                        cx.stop_propagation();
                        toggle(ev, window, cx);
                    })
                    .child(
                        lucide_icon(if entry.show_description {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        })
                        .size_3p5(),
                    )
                    .child("Description"),
            )
            .when(entry.show_description, |el| {
                el.child(
                    div().w_full().text_xs().child(
                        TextView::new(&state)
                            .scrollable(false)
                            .selectable(true)
                            .on_link_click(|url, _event, _window, cx| {
                                if url.starts_with("http://")
                                    || url.starts_with("https://")
                                    || url.starts_with("mailto:")
                                {
                                    cx.open_url(url);
                                }
                            })
                            .link_tooltip(|url, window, cx| {
                                Tooltip::new(url.clone()).build(window, cx)
                            }),
                    ),
                )
            })
    });

    div()
        .mx_3()
        .my_2()
        .flex()
        .flex_row()
        .rounded_md()
        .overflow_hidden()
        .border_1()
        .border_color(theme.border)
        .bg(theme.secondary)
        .text_color(theme.foreground)
        // The accent strip (GPUI has one border colour per element).
        .child(div().w(px(3.0)).flex_shrink_0().bg(accent))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .px_3()
                .py_2()
                .flex()
                .flex_col()
                .gap_1p5()
                .child(head)
                .child(rows)
                .children(description),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's `test` attribute would shadow the built-in one.
    use super::{
        Piece, TimeFormat, kind, link_pieces, relative, responses, span, zone_label, zone_note,
    };
    use crate::mail::calendar::{EventTime, EventZone, Person};
    use jiff::tz::TimeZone;
    use jiff::{Timestamp, ZonedDateTime};

    fn utc(s: &str) -> ZonedDateTime {
        s.parse::<Timestamp>()
            .unwrap()
            .to_zoned_datetime(TimeZone::UTC)
    }
    fn at(s: &str) -> EventTime {
        EventTime::Instant {
            at: s.parse().unwrap(),
            zone: None,
        }
    }
    fn day(s: &str) -> EventTime {
        EventTime::Date {
            date: s.parse().unwrap(),
        }
    }

    #[test]
    fn spans() {
        let tz = TimeZone::UTC;
        let s = at("2026-12-09T15:30:00Z");
        assert_eq!(
            span(&s, Some(&at("2026-12-09T16:00:00Z")), &tz, TimeFormat::H24),
            "Wed, 9 Dec 2026, 15:30–16:00"
        );
        assert_eq!(
            span(&s, Some(&at("2026-12-10T09:00:00Z")), &tz, TimeFormat::H24),
            "Wed, 9 Dec 2026, 15:30 – Thu, 10 Dec 2026, 09:00"
        );
        assert_eq!(
            span(
                &day("2026-12-24"),
                Some(&day("2026-12-26")),
                &tz,
                TimeFormat::H24
            ),
            "Thu, 24 Dec 2026 – Sat, 26 Dec 2026 (all day)"
        );
        assert_eq!(
            span(
                &day("2026-12-24"),
                Some(&day("2026-12-24")),
                &tz,
                TimeFormat::H24
            ),
            "Thu, 24 Dec 2026 (all day)"
        );
        let floating = EventTime::Floating {
            time: "2026-12-09T15:30".parse().unwrap(),
            zone: Some("Mars/Olympus".into()),
        };
        assert_eq!(
            span(&floating, None, &tz, TimeFormat::H12),
            "Wed, 9 Dec 2026, 03:30 PM (Mars/Olympus)"
        );
    }

    #[test]
    fn zone_notes() {
        let tz = TimeZone::get("Europe/Sofia").unwrap();
        let ny = |s: &str| EventTime::Instant {
            at: s.parse().unwrap(),
            zone: Some(EventZone {
                label: Some("America/New_York".into()),
                offset: -5 * 3600,
            }),
        };
        let start = ny("2026-12-09T13:30:00Z");
        assert_eq!(
            zone_note(
                &start,
                Some(&ny("2026-12-09T14:00:00Z")),
                &tz,
                TimeFormat::H24
            )
            .as_deref(),
            Some("08:30–09:00 New York")
        );
        // Another day there.
        assert_eq!(
            zone_note(&ny("2026-12-09T03:00:00Z"), None, &tz, TimeFormat::H24).as_deref(),
            Some("Tue 22:00 New York")
        );
        // Same offset as ours: nothing.
        let sofia = EventTime::Instant {
            at: "2026-12-09T13:30:00Z".parse().unwrap(),
            zone: Some(EventZone {
                label: Some("Europe/Sofia".into()),
                offset: 2 * 3600,
            }),
        };
        assert_eq!(zone_note(&sofia, None, &tz, TimeFormat::H24), None);
        assert_eq!(zone_label(None, -5 * 3600 - 1800), "UTC−05:30");
    }

    #[test]
    fn relative_times() {
        let now = utc("2026-12-09T10:00:00Z");
        let rel = |s: EventTime, e: Option<EventTime>| relative(&s, e.as_ref(), &now).unwrap();
        assert_eq!(
            rel(at("2026-12-09T09:00:00Z"), Some(at("2026-12-09T09:30:00Z"))),
            "past"
        );
        assert_eq!(
            rel(at("2026-12-09T09:00:00Z"), Some(at("2026-12-09T11:00:00Z"))),
            "now"
        );
        assert_eq!(rel(at("2026-12-09T10:20:00Z"), None), "in 20 minutes");
        assert_eq!(rel(at("2026-12-09T13:00:00Z"), None), "in 3 hours");
        assert_eq!(rel(at("2026-12-10T08:00:00Z"), None), "in 22 hours");
        assert_eq!(rel(at("2026-12-11T08:00:00Z"), None), "in 46 hours");
        assert_eq!(rel(at("2026-12-12T08:00:00Z"), None), "in 3 days");
        assert_eq!(rel(day("2026-12-10"), None), "in 14 hours");
        assert_eq!(rel(day("2026-12-11"), None), "in 2 days");
        assert_eq!(rel(day("2026-12-09"), None), "now");
        assert_eq!(rel(day("2026-12-08"), None), "past");
    }

    #[test]
    fn kinds_and_responses() {
        let mut e = crate::mail::calendar::events(
            b"BEGIN:VCALENDAR\nMETHOD:REQUEST\nBEGIN:VEVENT\nSUMMARY:x\nSEQUENCE:1\nRECURRENCE-ID:20261210T090000Z\nEND:VEVENT\nEND:VCALENDAR",
        )
        .remove(0);
        assert_eq!(kind(&e), "Updated invitation (one occurrence)");
        e.status = Some("cancelled".into());
        assert_eq!(kind(&e), "Cancelled");
        let p = |s: Option<&str>| Person {
            name: None,
            email: None,
            status: s.map(str::to_string),
            optional: false,
            room: false,
            sent_by: None,
        };
        let people = [
            p(Some("accepted")),
            p(Some("accepted")),
            p(Some("declined")),
            p(None),
        ];
        let refs: Vec<&Person> = people.iter().collect();
        assert_eq!(responses(&refs), "· 2 accepted, 1 declined");
        assert_eq!(responses(&[]), "");
    }

    #[test]
    fn links_and_phones() {
        assert_eq!(
            link_pieces("Room 5, see https://x.org/a.", false),
            [
                Piece::Text("Room 5, see "),
                Piece::Link {
                    url: "https://x.org/a".into(),
                    shown: "https://x.org/a"
                },
                Piece::Text("."),
            ]
        );
        assert_eq!(
            link_pieces("(US) +1 555-010-0000 PIN: 123#", true),
            [
                Piece::Text("(US) "),
                Piece::Link {
                    url: "tel:+15550100000".into(),
                    shown: "+1 555-010-0000"
                },
                Piece::Text(" PIN: 123#"),
            ]
        );
        assert_eq!(link_pieces("call +1 23", true), [Piece::Text("call +1 23")]);
        assert_eq!(
            link_pieces("xhttps://no", false),
            [Piece::Text("xhttps://no")]
        );
    }

    #[test]
    fn links_among_wider_characters() {
        assert_eq!(
            link_pieces("Зала 5 – https://x.org/ä, тел. +359 2 123 4567 ☎", true),
            [
                Piece::Text("Зала 5 – "),
                Piece::Link {
                    url: "https://x.org/ä".into(),
                    shown: "https://x.org/ä"
                },
                Piece::Text(", тел. "),
                Piece::Link {
                    url: "tel:+35921234567".into(),
                    shown: "+359 2 123 4567"
                },
                Piece::Text(" ☎"),
            ]
        );
    }
}
