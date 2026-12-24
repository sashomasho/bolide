//! Calendar invites (iCalendar, RFC 5545; also vCalendar 1.0) shown as event
//! cards: `text/calendar`, `application/ics` and `*.ics` / `*.vcs` parts. A
//! small reader of our own rather than a crate: we need line unfolding,
//! properties with parameters and a handful of fields, and the zone handling
//! goes through jiff (already a dependency).
//!
//! Cases handled (see the tests): folds splitting a UTF-8 character (unfolded
//! as bytes), any line ends, a BOM; vCalendar 1.0 quoted-printable with soft
//! breaks; quoted parameter values holding `;:,`, value lists, RFC 6868 `^`
//! escapes, group prefixes; TEXT escapes; nested components (a VALARM's
//! DESCRIPTION is not the event's); zones by IANA name, Windows name,
//! X-LIC-LOCATION, the calendar's own VTIMEZONE rules, "(UTC+02:00) ..." names;
//! UTC, floating and all-day times, exclusive all-day ends, DURATION; methods
//! and status; mailto in any case, EMAIL, SENT-BY, rooms, optional
//! attendees; RRULE in words; meeting links; the same event in two parts.

use std::collections::HashMap;

use jiff::civil::{Date, DateTime, Weekday};
use jiff::tz::{Offset, TimeZone};
use jiff::{SignedDuration, Span, Timestamp};
use mail_parser::{MessagePart, PartKind};

/// When an event starts or ends.
#[derive(Debug, Clone, PartialEq)]
pub enum EventTime {
    /// A moment (UTC or a known zone): shown in local time, and in the
    /// event's zone when that differs (`zone`).
    Instant {
        at: Timestamp,
        zone: Option<EventZone>,
    },
    /// A whole day; an end is the last day (inclusive).
    Date { date: Date },
    /// Wall-clock time as written: floating (the reader's local time), or in
    /// a zone we could not work out (`zone`).
    Floating {
        time: DateTime,
        zone: Option<String>,
    },
}

/// The zone an event was written in, at one moment.
#[derive(Debug, Clone, PartialEq)]
pub struct EventZone {
    /// "America/New_York", or a TZID short enough to show; None = show the offset.
    pub label: Option<String>,
    /// Its UTC offset then, in seconds.
    pub offset: i32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Person {
    pub name: Option<String>,
    pub email: Option<String>,
    /// accepted, declined, tentative, delegated, needs-action (lowercase), if given.
    pub status: Option<String>,
    pub optional: bool,
    /// A room or resource (CUTYPE), not a person.
    pub room: bool,
    /// Who sent it for the organizer (SENT-BY).
    pub sent_by: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CalendarEvent {
    /// The calendar's METHOD (REQUEST, CANCEL, REPLY, PUBLISH, ...), uppercase.
    pub method: Option<String>,
    /// STATUS, lowercase (confirmed, tentative, cancelled).
    pub status: Option<String>,
    pub summary: String,
    pub start: Option<EventTime>,
    pub end: Option<EventTime>,
    /// One changed occurrence of a series (RECURRENCE-ID).
    pub occurrence: bool,
    /// The RRULE in words.
    pub repeats: Option<String>,
    pub location: Option<String>,
    pub organizer: Option<Person>,
    pub attendees: Vec<Person>,
    pub description: Option<String>,
    /// An http(s) meeting link (Teams, Meet, Zoom, ...).
    pub join_url: Option<String>,
    /// Phone dial-in lines from the meeting block ("(US) +1 555-010-0000 PIN: 123456789#").
    pub dial_in: Vec<String>,
    /// Meeting ID and passcode from the meeting block ("111 222 333 · passcode Secret12").
    pub meeting_id: Option<String>,
    /// SEQUENCE: above 0 the event was changed since first sent.
    pub sequence: u32,
}

// ---- reading: lines, properties, components ----

#[derive(Debug, Clone)]
struct Prop {
    name: String,
    /// Values whole: commas kept (unquoted "CN=Doe, Jane" and "TZID=(UTC+02:00)
    /// Helsinki, Kyiv" happen; none of the list parameters are used).
    params: Vec<(String, String)>,
    value: String,
}

impl Prop {
    fn param(&self, k: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.as_str())
    }
    fn text(&self) -> String {
        unescape(&self.value)
    }
}

#[derive(Debug, Default)]
struct Comp {
    name: String,
    props: Vec<Prop>,
    children: Vec<Comp>,
}

impl Comp {
    fn prop(&self, n: &str) -> Option<&Prop> {
        self.props.iter().find(|p| p.name == n)
    }
    fn all<'a>(&'a self, n: &'a str) -> impl Iterator<Item = &'a Prop> + 'a {
        self.props.iter().filter(move |p| p.name == n)
    }
    fn text(&self, n: &str) -> Option<String> {
        self.prop(n)
            .map(Prop::text)
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
    }
    /// Components named `n`, at any depth.
    fn find<'a>(&'a self, n: &str, out: &mut Vec<&'a Comp>) {
        for c in &self.children {
            if c.name == n {
                out.push(c);
            }
            c.find(n, out);
        }
    }
}

/// Content lines: folds joined as bytes (a fold may split a UTF-8
/// character), vCalendar 1.0 quoted-printable soft breaks joined too.
fn unfold(raw: &[u8]) -> Vec<String> {
    let raw = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(raw);
    let mut lines: Vec<Vec<u8>> = Vec::new();
    let mut soft_break = false;
    // CRLF gives an empty piece between CR and LF: skipped (also blank lines).
    for line in raw
        .split(|&b| b == b'\n')
        .flat_map(|l| l.split(|&b| b == b'\r'))
        .filter(|l| !l.is_empty())
    {
        if let (Some(last), Some(b' ' | b'\t')) = (lines.last_mut(), line.first()) {
            last.extend_from_slice(&line[1..]);
        } else if soft_break && let Some(last) = lines.last_mut() {
            last.pop(); // the '='
            last.extend_from_slice(line);
        } else {
            lines.push(line.to_vec());
        }
        let last = lines.last().expect("pushed or extended");
        soft_break = last.ends_with(b"=") && is_qp(last);
    }
    lines
        .into_iter()
        .map(|l| String::from_utf8_lossy(&l).into_owned())
        .collect()
}

/// Whether a raw line's name part says ENCODING=QUOTED-PRINTABLE.
fn is_qp(line: &[u8]) -> bool {
    let head = line.split(|&b| b == b':').next().unwrap_or(line);
    String::from_utf8_lossy(head)
        .to_ascii_uppercase()
        .contains("QUOTED-PRINTABLE")
}

/// Splits `s` at `sep` outside double quotes.
fn split_unquoted(s: &str, sep: char) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut start, mut quoted) = (0, false);
    for (i, c) in s.char_indices() {
        if c == '"' {
            quoted = !quoted;
        } else if c == sep && !quoted {
            out.push(&s[start..i]);
            start = i + 1;
        }
    }
    out.push(&s[start..]);
    out
}

/// `NAME;P=V;P="V,W":value`. None for a line without a colon. Colons in
/// quotes or parentheses don't end the name part (Outlook writes
/// `TZID=(UTC+02:00) Helsinki, Kyiv` unquoted).
fn parse_line(line: &str) -> Option<Prop> {
    let (mut quoted, mut depth) = (false, 0u32);
    let colon = line.char_indices().find(|&(_, c)| {
        match c {
            '"' => quoted = !quoted,
            '(' if !quoted => depth += 1,
            ')' if !quoted => depth = depth.saturating_sub(1),
            _ => {}
        }
        c == ':' && !quoted && depth == 0
    })?;
    let (head, value) = (&line[..colon.0], &line[colon.0 + 1..]);
    let mut parts = split_unquoted(head, ';').into_iter();
    let name = parts.next()?.trim();
    // "item1.SUMMARY": the group is not part of the name.
    let name = name.rsplit('.').next().unwrap_or(name).to_ascii_uppercase();
    let params: Vec<(String, String)> = parts
        .filter_map(|p| {
            let (k, v) = p.split_once('=')?;
            Some((
                k.trim().to_ascii_uppercase(),
                caret_unescape(v.replace('"', "").trim()),
            ))
        })
        .collect();
    let mut prop = Prop {
        name,
        params,
        value: value.to_string(),
    };
    if prop
        .param("ENCODING")
        .is_some_and(|e| e.eq_ignore_ascii_case("QUOTED-PRINTABLE"))
    {
        prop.value = String::from_utf8_lossy(&qp_decode(&prop.value)).into_owned();
    }
    Some(prop)
}

/// RFC 6868 parameter escapes: ^n newline, ^' double quote, ^^ caret.
fn caret_unescape(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut it = v.chars().peekable();
    while let Some(c) = it.next() {
        match (c, it.peek()) {
            ('^', Some('n' | 'N')) => {
                it.next();
                out.push('\n');
            }
            ('^', Some('\'')) => {
                it.next();
                out.push('"');
            }
            ('^', Some('^')) => {
                it.next();
                out.push('^');
            }
            _ => out.push(c),
        }
    }
    out
}

fn qp_decode(v: &str) -> Vec<u8> {
    let b = v.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'='
            && i + 2 < b.len()
            && let Ok(x) =
                u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz"), 16)
        {
            out.push(x);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

/// TEXT escapes: \n \N \, \; \\ (others kept as written).
fn unescape(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut it = v.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.peek().copied() {
            Some('n' | 'N') => {
                it.next();
                out.push('\n');
            }
            Some(e @ (',' | ';' | '\\')) => {
                it.next();
                out.push(e);
            }
            _ => out.push('\\'),
        }
    }
    out
}

/// The top-level components (VCALENDARs). Unbalanced ENDs are ignored and
/// unclosed components closed at the end; lines that don't parse are skipped.
fn parse(raw: &[u8]) -> Vec<Comp> {
    let mut stack: Vec<Comp> = vec![Comp::default()]; // a root holding the top level
    for line in unfold(raw) {
        let Some(p) = parse_line(&line) else { continue };
        match p.name.as_str() {
            "BEGIN" => stack.push(Comp {
                name: p.value.trim().to_ascii_uppercase(),
                ..Default::default()
            }),
            "END" => {
                let name = p.value.trim().to_ascii_uppercase();
                // Close up to the matching BEGIN (tolerates a missing END inside).
                if let Some(at) = stack
                    .iter()
                    .rposition(|c| c.name == name)
                    .filter(|&i| i > 0)
                {
                    while stack.len() > at {
                        let c = stack.pop().expect("len > at >= 1");
                        stack.last_mut().expect("root").children.push(c);
                    }
                }
            }
            _ => stack.last_mut().expect("root").props.push(p),
        }
    }
    while stack.len() > 1 {
        let c = stack.pop().expect("len > 1");
        stack.last_mut().expect("root").children.push(c);
    }
    stack.pop().map(|r| r.children).unwrap_or_default()
}

// ---- times ----

/// A DATE or DATE-TIME as read, before working out its zone.
enum Raw {
    Date(Date),
    Utc(DateTime),
    Local(DateTime, Option<String>),
}

fn parse_raw(p: &Prop) -> Option<Raw> {
    let v = p.value.trim();
    let num = |r: std::ops::Range<usize>| v.get(r).and_then(|s| s.parse::<i16>().ok());
    let date = Date::new(num(0..4)?, num(4..6)? as i8, num(6..8)? as i8).ok()?;
    if v.len() == 8
        || p.param("VALUE")
            .is_some_and(|t| t.eq_ignore_ascii_case("DATE"))
    {
        return Some(Raw::Date(date));
    }
    if v.as_bytes().get(8) != Some(&b'T') {
        return None;
    }
    // A leap second (60) as :59.
    let dt = DateTime::new(
        date.year(),
        date.month(),
        date.day(),
        num(9..11)? as i8,
        num(11..13)? as i8,
        (num(13..15)?.min(59)) as i8,
        0,
    )
    .ok()?;
    if v[15..].eq_ignore_ascii_case("Z") {
        Some(Raw::Utc(dt))
    } else {
        Some(Raw::Local(dt, p.param("TZID").map(str::to_string)))
    }
}

/// Outlook / Exchange use Windows zone names as TZID (CLDR windowsZones, the
/// common ones).
const WINDOWS_ZONES: &[(&str, &str)] = &[
    ("UTC", "UTC"),
    ("GMT Standard Time", "Europe/London"),
    ("Greenwich Standard Time", "Atlantic/Reykjavik"),
    ("W. Europe Standard Time", "Europe/Berlin"),
    ("Central Europe Standard Time", "Europe/Budapest"),
    ("Central European Standard Time", "Europe/Warsaw"),
    ("Romance Standard Time", "Europe/Paris"),
    ("FLE Standard Time", "Europe/Helsinki"),
    ("GTB Standard Time", "Europe/Bucharest"),
    ("E. Europe Standard Time", "Europe/Chisinau"),
    ("Turkey Standard Time", "Europe/Istanbul"),
    ("Russian Standard Time", "Europe/Moscow"),
    ("Israel Standard Time", "Asia/Jerusalem"),
    ("Arabian Standard Time", "Asia/Dubai"),
    ("India Standard Time", "Asia/Kolkata"),
    ("China Standard Time", "Asia/Shanghai"),
    ("Singapore Standard Time", "Asia/Singapore"),
    ("Tokyo Standard Time", "Asia/Tokyo"),
    ("AUS Eastern Standard Time", "Australia/Sydney"),
    ("Eastern Standard Time", "America/New_York"),
    ("Central Standard Time", "America/Chicago"),
    ("Mountain Standard Time", "America/Denver"),
    ("US Mountain Standard Time", "America/Phoenix"),
    ("Pacific Standard Time", "America/Los_Angeles"),
    ("Atlantic Standard Time", "America/Halifax"),
    ("E. South America Standard Time", "America/Sao_Paulo"),
];

/// One STANDARD / DAYLIGHT part of a VTIMEZONE: from its onset each year
/// (or once, without a rule) the offset is `to`.
struct Observance {
    /// Local onset as written (only month/day/time matter with a rule).
    start: DateTime,
    to: i32,
    /// FREQ=YEARLY;BYMONTH=m with BYDAY=nDD or BYMONTHDAY=d.
    month: Option<i8>,
    nth_weekday: Option<(i8, Weekday)>,
    month_day: Option<i8>,
}

impl Observance {
    /// Its onset in `year`, if it has one then.
    fn onset(&self, year: i16) -> Option<DateTime> {
        let Some(month) = self.month else {
            return (self.start.year() == year).then_some(self.start);
        };
        if year < self.start.year() {
            return None;
        }
        let date = match (self.nth_weekday, self.month_day) {
            (Some((n, wd)), _) => Date::new(year, month, 1)
                .ok()?
                .nth_weekday_of_month(n, wd)
                .ok()?,
            (None, Some(d)) => Date::new(year, month, d).ok()?,
            (None, None) => Date::new(year, month, self.start.day()).ok()?,
        };
        Some(date.to_datetime(self.start.time()))
    }
}

/// How to turn a local time into an instant.
enum Zone {
    Tz(TimeZone),
    Rules(Vec<Observance>),
}

impl Zone {
    /// The moment and the zone's UTC offset then.
    /// What to call it: the IANA name, else the TZID when it is short and
    /// not an "(UTC+02:00) ..." list of cities.
    fn label(&self, tzid: &str) -> Option<String> {
        match self {
            Zone::Tz(tz) if tz.iana_name().is_some_and(|n| n != "UTC") => {
                tz.iana_name().map(str::to_string)
            }
            _ => Some(tzid.trim())
                .filter(|t| t.len() <= 32 && !t.starts_with('('))
                .map(str::to_string),
        }
    }

    fn instant(&self, dt: DateTime) -> Option<(Timestamp, i32)> {
        match self {
            Zone::Tz(tz) => tz
                .to_zoned_datetime(dt)
                .ok()
                .map(|z| (z.timestamp(), z.offset().seconds())),
            Zone::Rules(obs) => {
                // The observance whose latest onset is at or before `dt`.
                let to = obs
                    .iter()
                    .flat_map(|o| {
                        [dt.year() - 1, dt.year()]
                            .into_iter()
                            .filter_map(|y| o.onset(y))
                            .map(move |at| (at, o.to))
                    })
                    .filter(|(at, _)| *at <= dt)
                    .max_by_key(|(at, _)| *at)
                    .map(|(_, to)| to)
                    .or_else(|| obs.first().map(|o| o.to))?;
                let tz = TimeZone::fixed(Offset::from_seconds(to).ok()?);
                tz.to_zoned_datetime(dt).ok().map(|z| (z.timestamp(), to))
            }
        }
    }
}

fn utc_offset(v: &str) -> Option<i32> {
    let v = v.trim();
    let (sign, rest) = match v.as_bytes().first()? {
        b'+' => (1, &v[1..]),
        b'-' => (-1, &v[1..]),
        _ => (1, v),
    };
    let n = |r: std::ops::Range<usize>| rest.get(r).and_then(|s| s.parse::<i32>().ok());
    Some(sign * (n(0..2)? * 3600 + n(2..4)? * 60 + n(4..6).unwrap_or(0)))
}

fn weekday(code: &str) -> Option<Weekday> {
    Some(match code {
        "MO" => Weekday::Monday,
        "TU" => Weekday::Tuesday,
        "WE" => Weekday::Wednesday,
        "TH" => Weekday::Thursday,
        "FR" => Weekday::Friday,
        "SA" => Weekday::Saturday,
        "SU" => Weekday::Sunday,
        _ => return None,
    })
}

/// "1SU" / "-1SU" / "SU" -> (n, weekday) (no n = 1).
fn nth_day(v: &str) -> Option<(i8, Weekday)> {
    let v = v.trim();
    let split = v.len().checked_sub(2)?;
    let n = if split == 0 {
        1
    } else {
        v.get(..split)?.parse::<i8>().ok()?
    };
    Some((n, weekday(&v.get(split..)?.to_ascii_uppercase())?))
}

fn rrule(v: &str) -> HashMap<String, String> {
    v.split(';')
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| (k.trim().to_ascii_uppercase(), v.trim().to_string()))
        .collect()
}

fn observances(vtz: &Comp) -> Vec<Observance> {
    vtz.children
        .iter()
        .filter(|c| c.name == "STANDARD" || c.name == "DAYLIGHT")
        .filter_map(|c| {
            let start = match parse_raw(c.prop("DTSTART")?)? {
                Raw::Local(dt, _) | Raw::Utc(dt) => dt,
                Raw::Date(d) => d.to_datetime(jiff::civil::Time::midnight()),
            };
            let to = utc_offset(&c.prop("TZOFFSETTO")?.value)?;
            let rule = c.prop("RRULE").map(|p| rrule(&p.value)).unwrap_or_default();
            let month = rule
                .get("BYMONTH")
                .and_then(|m| m.split(',').next()?.parse::<i8>().ok());
            let month = month.or_else(|| rule.contains_key("FREQ").then_some(start.month()));
            Some(Observance {
                start,
                to,
                month,
                nth_weekday: rule
                    .get("BYDAY")
                    .and_then(|d| nth_day(d.split(',').next()?)),
                month_day: rule
                    .get("BYMONTHDAY")
                    .and_then(|d| d.split(',').next()?.parse().ok()),
            })
        })
        .collect()
}

/// The zone a TZID names: IANA (also "/Europe/Sofia"), Windows, the
/// VTIMEZONE's X-LIC-LOCATION, its rules, or a "(UTC+02:00) ..." offset.
fn zone(tzid: &str, vtimezones: &[&Comp]) -> Option<Zone> {
    let tzid = tzid.trim();
    let windows = WINDOWS_ZONES
        .iter()
        .find(|(w, _)| w.eq_ignore_ascii_case(tzid))
        .map(|(_, i)| *i);
    for name in [Some(tzid), Some(tzid.trim_start_matches('/')), windows]
        .into_iter()
        .flatten()
    {
        if let Ok(tz) = TimeZone::get(name) {
            return Some(Zone::Tz(tz));
        }
    }
    let vtz = vtimezones
        .iter()
        .find(|c| c.prop("TZID").is_some_and(|p| p.value.trim() == tzid));
    if let Some(vtz) = vtz {
        if let Some(tz) = vtz
            .prop("X-LIC-LOCATION")
            .and_then(|p| TimeZone::get(p.value.trim()).ok())
        {
            return Some(Zone::Tz(tz));
        }
        let obs = observances(vtz);
        if !obs.is_empty() {
            return Some(Zone::Rules(obs));
        }
    }
    // "(UTC+02:00) Helsinki, Kyiv, ...": a fixed offset (no DST, but close).
    let rest = tzid
        .strip_prefix("(UTC")
        .or_else(|| tzid.strip_prefix("(GMT"))?;
    let off = rest.split(')').next()?.replace(':', "");
    let secs = if off.is_empty() { 0 } else { utc_offset(&off)? };
    Some(Zone::Tz(TimeZone::fixed(Offset::from_seconds(secs).ok()?)))
}

/// A resolved time, for arithmetic before it is shown.
#[derive(Clone)]
enum When {
    At(Timestamp, Option<EventZone>),
    Day(Date),
    Wall(DateTime, Option<String>),
}

fn resolve(p: &Prop, vtimezones: &[&Comp]) -> Option<When> {
    Some(match parse_raw(p)? {
        Raw::Date(d) => When::Day(d),
        Raw::Utc(dt) => When::At(TimeZone::UTC.to_zoned_datetime(dt).ok()?.timestamp(), None),
        Raw::Local(dt, None) => When::Wall(dt, None),
        Raw::Local(dt, Some(tzid)) => {
            let z = zone(&tzid, vtimezones);
            match z.as_ref().and_then(|z| z.instant(dt)) {
                Some((ts, offset)) => When::At(
                    ts,
                    Some(EventZone {
                        label: z.and_then(|z| z.label(&tzid)),
                        offset,
                    }),
                ),
                None => When::Wall(dt, Some(tzid)),
            }
        }
    })
}

/// "P1W", "PT1H30M", "-P2D", "P1DT12H" -> seconds.
fn duration(v: &str) -> Option<i64> {
    let v = v.trim().to_ascii_uppercase();
    let (sign, v) = match v.strip_prefix('-') {
        Some(r) => (-1, r.to_string()),
        None => (1, v.trim_start_matches('+').to_string()),
    };
    let v = v.strip_prefix('P')?;
    let (mut secs, mut num, mut in_time) = (0i64, String::new(), false);
    for c in v.chars() {
        match c {
            '0'..='9' => num.push(c),
            'T' => in_time = true,
            _ => {
                let n: i64 = num.parse().ok()?;
                num.clear();
                let unit = match (c, in_time) {
                    ('W', false) => 7 * 86400,
                    ('D', false) => 86400,
                    ('H', true) => 3600,
                    ('M', true) => 60,
                    ('S', true) => 1,
                    _ => return None,
                };
                // A huge count is no duration (not an overflow).
                secs = secs.checked_add(n.checked_mul(unit)?)?;
            }
        }
    }
    num.is_empty().then_some(sign * secs)
}

fn add(w: &When, secs: i64) -> Option<When> {
    Some(match w {
        // The zone's offset as at the start (a DST change mid-event is rare).
        When::At(t, z) => When::At(
            t.checked_add(SignedDuration::from_secs(secs)).ok()?,
            z.clone(),
        ),
        When::Day(d) => When::Day(
            d.checked_add(Span::new().days(secs.div_euclid(86400)))
                .ok()?,
        ),
        When::Wall(dt, z) => When::Wall(
            dt.checked_add(SignedDuration::from_secs(secs)).ok()?,
            z.clone(),
        ),
    })
}

fn shown(w: &When) -> EventTime {
    match w {
        When::At(t, zone) => EventTime::Instant {
            at: *t,
            zone: zone.clone(),
        },
        When::Day(d) => EventTime::Date { date: *d },
        When::Wall(dt, zone) => EventTime::Floating {
            time: *dt,
            zone: zone.clone(),
        },
    }
}

// ---- events ----

fn person(p: &Prop) -> Person {
    let value = p.value.trim();
    let mailto = |v: &str| {
        v.get(..7)
            .filter(|s| s.eq_ignore_ascii_case("mailto:"))
            .map(|_| v[7..].trim().to_string())
    };
    let email = mailto(value)
        .or_else(|| p.param("EMAIL").map(str::to_string))
        .filter(|e| !e.is_empty());
    let name = p
        .param("CN")
        .map(str::trim)
        .filter(|n| !n.is_empty() && Some(*n) != email.as_deref())
        .map(str::to_string);
    Person {
        name,
        email,
        status: p.param("PARTSTAT").map(str::to_ascii_lowercase),
        optional: p
            .param("ROLE")
            .is_some_and(|r| r.eq_ignore_ascii_case("OPT-PARTICIPANT")),
        room: p
            .param("CUTYPE")
            .is_some_and(|c| c.eq_ignore_ascii_case("ROOM") || c.eq_ignore_ascii_case("RESOURCE")),
        sent_by: p
            .param("SENT-BY")
            .map(|s| mailto(s).unwrap_or_else(|| s.to_string())),
    }
}

/// Attendees once each: some calendars list a person twice (required and
/// optional, e.g. added singly and through a group). Matched by address
/// (else name); required anywhere is required, an answer beats none.
fn merge_attendees(all: impl Iterator<Item = Person>) -> Vec<Person> {
    let mut out: Vec<Person> = Vec::new();
    let key = |p: &Person| {
        p.email
            .as_ref()
            .or(p.name.as_ref())
            .map(|k| k.to_lowercase())
    };
    for p in all {
        let existing = key(&p).and_then(|k| out.iter_mut().find(|o| key(o).as_ref() == Some(&k)));
        let Some(o) = existing else {
            out.push(p);
            continue;
        };
        o.optional &= p.optional;
        o.room |= p.room;
        if o.name.is_none() {
            o.name = p.name;
        }
        if o.status.as_deref().is_none_or(|s| s == "needs-action") && p.status.is_some() {
            o.status = p.status;
        }
    }
    out
}

/// An RRULE in words: "every 2 weeks on Mon, Wed, until 2027-03-01".
fn repeats(v: &str) -> Option<String> {
    let r = rrule(v);
    let n: u32 = r
        .get("INTERVAL")
        .and_then(|i| i.parse().ok())
        .filter(|&i| i > 0)
        .unwrap_or(1);
    let (one, many) = match r.get("FREQ")?.to_ascii_uppercase().as_str() {
        "DAILY" => ("daily", "days"),
        "WEEKLY" => ("weekly", "weeks"),
        "MONTHLY" => ("monthly", "months"),
        "YEARLY" => ("yearly", "years"),
        "HOURLY" => ("hourly", "hours"),
        "MINUTELY" => ("every minute", "minutes"),
        _ => return None,
    };
    let mut out = if n == 1 {
        one.to_string()
    } else {
        format!("every {n} {many}")
    };
    if let Some(days) = r.get("BYDAY") {
        let ord = |n: i8| match n {
            -1 => "last".to_string(),
            1 => "first".into(),
            2 => "second".into(),
            3 => "third".into(),
            4 => "fourth".into(),
            n => format!("{n}."),
        };
        let has_n = days.split(',').any(|d| d.trim().len() > 2);
        let names: Vec<String> = days
            .split(',')
            .filter_map(|d| {
                let (k, wd) = nth_day(d)?;
                let name = &format!("{wd:?}")[..3];
                Some(if has_n {
                    format!("the {} {name}", ord(k))
                } else {
                    name.to_string()
                })
            })
            .collect();
        if !names.is_empty() {
            out += &format!(" on {}", names.join(", "));
        }
    } else if let Some(d) = r.get("BYMONTHDAY") {
        out += &format!(" on day {}", d.replace(',', ", "));
    }
    if let Some(c) = r.get("COUNT") {
        out += &format!(", {c} times");
    } else if let Some(u) = r.get("UNTIL").filter(|u| {
        u.get(..8)
            .is_some_and(|d| d.bytes().all(|b| b.is_ascii_digit()))
    }) {
        out += &format!(", until {}-{}-{}", &u[..4], &u[4..6], &u[6..8]);
    }
    Some(out)
}

const MEETING_HOSTS: &[&str] = &[
    "teams.microsoft.com",
    "teams.live.com",
    "meet.google.com",
    "zoom.us",
    "webex.com",
    "whereby.com",
    "meet.jit.si",
    "gotomeeting.com",
];

fn http_url(v: &str) -> Option<String> {
    let v = v.trim();
    let lower = v.to_ascii_lowercase();
    (lower.starts_with("https://") || lower.starts_with("http://")).then(|| v.to_string())
}

/// Google Calendar puts the editor's HTML in DESCRIPTION (RFC 5545 has it
/// TEXT; HTML belongs in X-ALT-DESC): converted like HTML-only mail, links
/// kept as `text <url>`. Real tags only: "a < b" or "<https://...>" stay.
fn plain_description(d: &str) -> String {
    const TAGS: &[&str] = &[
        "<br", "<p>", "<p ", "</p>", "<b>", "</b>", "<i>", "<u>", "<ul>", "<ol>", "<li>",
        "<a href", "<div", "<span", "<html", "<strong>", "<em>",
    ];
    let lower = d.to_ascii_lowercase();
    if !TAGS.iter().any(|t| lower.contains(t)) {
        return d.to_string();
    }
    crate::mail::html2text::convert(d)
        .with_urls()
        .trim()
        .to_string()
}

/// What a meeting block (Google's `-::~:~::~` lines, Teams' underscores)
/// holds besides the link: dial-in lines and the meeting ID / passcode.
#[derive(Debug, Default, PartialEq)]
struct Meeting {
    dial_in: Vec<String>,
    meeting_id: Option<String>,
}

/// The description without the meeting block the service appended (its
/// link is the Join button), and what the block held.
fn split_meeting(d: &str) -> (String, Meeting) {
    let lines: Vec<&str> = d.lines().collect();
    let google = |l: &str| l.trim().trim_start_matches('-').starts_with("::~:~::~");
    let rule = |l: &str| l.trim().len() >= 30 && l.trim().chars().all(|c| c == '_');
    let block = if let Some(a) = lines.iter().position(|l| google(l)) {
        let b = lines[a + 1..]
            .iter()
            .position(|l| google(l))
            .map_or(lines.len() - 1, |i| a + 1 + i);
        Some((a, b))
    } else if let Some(a) = lines.iter().position(|l| rule(l))
        && lines[a..]
            .iter()
            .take(4)
            .any(|l| l.contains("Microsoft Teams"))
    {
        let b = lines
            .iter()
            .rposition(|l| rule(l))
            .filter(|&b| b > a)
            .unwrap_or(lines.len() - 1);
        Some((a, b))
    } else {
        None
    };
    let Some((a, b)) = block else {
        return (d.to_string(), Meeting::default());
    };
    let mut m = Meeting::default();
    let (mut id, mut pass) = (None, None);
    // "Need help?<https://...>": the links in angle brackets go.
    let strip_refs = |l: &str| {
        let mut out = String::new();
        let mut rest = l;
        while let Some(i) = rest.find("<http") {
            out.push_str(&rest[..i]);
            rest = rest[i..].find('>').map_or("", |j| &rest[i + j + 1..]);
        }
        out.push_str(rest);
        out.trim().to_string()
    };
    for l in &lines[a + 1..b.max(a + 1)] {
        let l = strip_refs(l);
        let lower = l.to_lowercase();
        if let Some(v) = l
            .strip_prefix("Or dial:")
            .or_else(|| l.strip_prefix("Dial-in:"))
        {
            m.dial_in.push(v.trim().to_string());
        } else if lower.starts_with("view more phone numbers")
            || lower.starts_with("phone conference id")
            || (l.starts_with('+') && l.chars().filter(char::is_ascii_digit).count() >= 7)
        {
            m.dial_in.push(l.clone());
        } else if let Some(v) = l.strip_prefix("Meeting ID:") {
            id = Some(v.trim().to_string());
        } else if let Some(v) = l.strip_prefix("Passcode:") {
            pass = Some(v.trim().to_string());
        }
    }
    m.meeting_id = match (id, pass) {
        (Some(i), Some(p)) => Some(format!("{i} · passcode {p}")),
        (i, _) => i,
    };
    let mut kept: Vec<&str> = lines[..a].to_vec();
    kept.extend(&lines[(b + 1).min(lines.len())..]);
    (kept.join("\n").trim().to_string(), m)
}

/// The meeting link: Teams' / Google's own properties, CONFERENCE, or the
/// first meeting-service link in the location or description.
fn join_url(e: &Comp) -> Option<String> {
    for n in [
        "X-MICROSOFT-SKYPETEAMSMEETINGURL",
        "X-GOOGLE-CONFERENCE",
        "CONFERENCE",
    ] {
        if let Some(u) = e.all(n).find_map(|p| http_url(&p.value)) {
            return Some(u);
        }
    }
    let text = [e.text("LOCATION"), e.text("DESCRIPTION")]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n");
    let mut rest = text.as_str();
    while let Some(at) = rest.find("http") {
        let tail = &rest[at..];
        let end = tail
            .find(|c: char| c.is_whitespace() || "<>\"'".contains(c))
            .unwrap_or(tail.len());
        let url = tail[..end].trim_end_matches(['.', ',', ';', ')', ']']);
        if let Some(u) = http_url(url) {
            let host = u.split('/').nth(2).unwrap_or("").to_ascii_lowercase();
            if MEETING_HOSTS
                .iter()
                .any(|h| host == *h || host.ends_with(&format!(".{h}")))
            {
                return Some(u);
            }
        }
        rest = &tail[end.max(4)..];
    }
    None
}

fn event(e: &Comp, method: Option<&str>, vtimezones: &[&Comp]) -> CalendarEvent {
    let start = e.prop("DTSTART").and_then(|p| resolve(p, vtimezones));
    let end = match e.prop("DTEND").and_then(|p| resolve(p, vtimezones)) {
        Some(w) => Some(w),
        None => match (&start, e.prop("DURATION").and_then(|p| duration(&p.value))) {
            (Some(s), Some(secs)) => add(s, secs),
            // An all-day event without an end lasts the day.
            (Some(When::Day(d)), None) => Some(When::Day(*d)),
            _ => None,
        },
    };
    // All-day ends are exclusive: shown as the last day.
    let end = match (&start, end) {
        (Some(When::Day(s)), Some(When::Day(e))) => Some(When::Day(if e > *s {
            e.yesterday().unwrap_or(e)
        } else {
            *s
        })),
        (_, e) => e,
    };
    let organizer = e.prop("ORGANIZER").map(person);
    let (description, meeting) = match e.text("DESCRIPTION").map(|d| plain_description(&d)) {
        Some(d) => split_meeting(&d),
        None => (String::new(), Meeting::default()),
    };
    CalendarEvent {
        method: method.map(str::to_ascii_uppercase),
        status: e
            .prop("STATUS")
            .map(|p| p.value.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty()),
        summary: e.text("SUMMARY").unwrap_or_default(),
        start: start.as_ref().map(shown),
        end: end.as_ref().map(shown),
        occurrence: e.prop("RECURRENCE-ID").is_some(),
        repeats: e.prop("RRULE").and_then(|p| repeats(&p.value)),
        location: e.text("LOCATION"),
        organizer,
        attendees: merge_attendees(e.all("ATTENDEE").map(person)),
        description: Some(description).filter(|d| !d.is_empty()),
        join_url: join_url(e),
        dial_in: meeting.dial_in,
        meeting_id: meeting.meeting_id,
        sequence: e
            .prop("SEQUENCE")
            .and_then(|p| p.value.trim().parse().ok())
            .unwrap_or(0),
    }
}

/// The events (VEVENTs) of an iCalendar / vCalendar text, appended to `out`
/// unless `seen` has them (same UID, occurrence, sequence, start, summary).
fn collect(
    raw: &[u8],
    seen: &mut std::collections::HashSet<[String; 5]>,
    out: &mut Vec<CalendarEvent>,
) {
    for cal in parse(raw) {
        let method = cal
            .prop("METHOD")
            .map(|p| p.value.trim().to_string())
            .filter(|m| !m.is_empty());
        let mut vtz = Vec::new();
        cal.find("VTIMEZONE", &mut vtz);
        // VEVENTs of the calendar itself (not inside other components).
        // Exchange adds a VEVENT holding only the UID to some messages (cancellations).
        for e in cal.children.iter().filter(|c| {
            c.name == "VEVENT" && (c.prop("DTSTART").is_some() || c.prop("SUMMARY").is_some())
        }) {
            let v = |n: &str| {
                e.prop(n)
                    .map(|p| p.value.trim().to_string())
                    .unwrap_or_default()
            };
            if seen.insert([
                v("UID"),
                v("RECURRENCE-ID"),
                v("SEQUENCE"),
                v("DTSTART"),
                v("SUMMARY"),
            ]) {
                out.push(event(e, method.as_deref(), &vtz));
            }
        }
    }
}

/// The events of an iCalendar / vCalendar text.
#[cfg(test)]
pub fn events(raw: &[u8]) -> Vec<CalendarEvent> {
    let mut out = Vec::new();
    collect(raw, &mut Default::default(), &mut out);
    out
}

/// Whether a part is a calendar: by type, or by name for the
/// `application/octet-stream` kind.
pub fn is_calendar(mime: &str, name: Option<&str>) -> bool {
    let mime = mime.to_ascii_lowercase();
    matches!(
        mime.as_str(),
        "text/calendar" | "application/ics" | "text/x-vcalendar" | "application/x-ics"
    ) || name.is_some_and(|n| {
        let n = n.to_ascii_lowercase();
        n.ends_with(".ics")
            || n.ends_with(".vcs")
            || n.ends_with(".ical")
            || n.ends_with(".icalendar")
    })
}

/// The calendar parts' events, once each (an invite comes as the
/// `text/calendar` alternative and again as `invite.ics`).
pub fn events_of(msg: &mail_parser::Message) -> Vec<CalendarEvent> {
    let parts: Vec<MessagePart> = msg
        .parts()
        .filter(|p| !matches!(p.kind(), PartKind::Multipart | PartKind::Message(_)))
        .filter(|p| !crate::mail::crypto::inside_encrypted(p))
        .filter(|p| is_calendar(&crate::mail::message::part_mime(p), p.attachment_name()))
        // A `[[part-filter]]` matching the part shows it instead of the card.
        .filter(|p| {
            !crate::mail::filters::claims(&crate::mail::message::part_mime(p), p.attachment_name())
        })
        .collect();
    if parts.is_empty() {
        return Vec::new();
    }
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for p in parts {
        // Raw bytes (folds may split UTF-8), unless the charset says otherwise.
        let charset = p
            .content_type()
            .and_then(|ct| ct.attribute("charset"))
            .map(str::to_ascii_lowercase);
        let bytes = match (&charset, p.kind()) {
            (Some(c), PartKind::Text) if !matches!(c.as_str(), "utf-8" | "utf8" | "us-ascii") => p
                .text()
                .map(|t| t.into_owned().into_bytes())
                .unwrap_or_default(),
            _ => p.decoded().into_owned(),
        };
        collect(&bytes, &mut seen, &mut out);
    }
    name_organizers(msg, &mut out);
    out
}

/// An organizer without a name (Google's group calendars) gets the
/// message's From name, when the From is the organizer, or Google Calendar
/// sent it on their behalf (Sender: calendar-notification@google.com). Not
/// from someone who merely forwarded the invite.
fn name_organizers(msg: &mail_parser::Message, events: &mut [CalendarEvent]) {
    fn first<'m>(
        a: Option<mail_parser::AddressList<'m>>,
    ) -> Option<(Option<&'m str>, Option<String>)> {
        let m = a?.first()?;
        Some((
            m.name().map(str::trim),
            m.address().map(str::to_ascii_lowercase),
        ))
    }
    let Some((Some(name), from)) =
        first(msg.from()).filter(|(n, _)| n.is_some_and(|n| !n.is_empty()))
    else {
        return;
    };
    let via_google = first(msg.sender())
        .and_then(|(_, a)| a)
        .is_some_and(|a| a == "calendar-notification@google.com");
    for e in events {
        if let Some(o) = e.organizer.as_mut().filter(|o| o.name.is_none()) {
            let same = o.email.as_ref().map(|e| e.to_ascii_lowercase()) == from && from.is_some();
            if same || via_google {
                o.name = Some(name.to_string());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(ics: &str) -> CalendarEvent {
        let mut ev = events(ics.as_bytes());
        assert_eq!(ev.len(), 1, "{ev:?}");
        ev.remove(0)
    }
    fn instant(s: &str) -> Timestamp {
        s.parse::<Timestamp>().unwrap()
    }
    /// An instant (the zone checked separately).
    fn ms(t: Option<EventTime>) -> Option<Timestamp> {
        match t? {
            EventTime::Instant { at, .. } => Some(at),
            _ => None,
        }
    }

    /// Outlook: Windows zone name, its VTIMEZONE (1601 dates), a VALARM
    /// whose DESCRIPTION must not leak, attendees, Teams link.
    const OUTLOOK: &str = "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nPRODID:Microsoft Exchange Server 2010\r\nVERSION:2.0\r\n\
BEGIN:VTIMEZONE\r\nTZID:FLE Standard Time\r\nBEGIN:STANDARD\r\nDTSTART:16010101T040000\r\nTZOFFSETFROM:+0300\r\nTZOFFSETTO:+0200\r\n\
RRULE:FREQ=YEARLY;INTERVAL=1;BYDAY=-1SU;BYMONTH=10\r\nEND:STANDARD\r\nBEGIN:DAYLIGHT\r\nDTSTART:16010101T030000\r\n\
TZOFFSETFROM:+0200\r\nTZOFFSETTO:+0300\r\nRRULE:FREQ=YEARLY;INTERVAL=1;BYDAY=-1SU;BYMONTH=3\r\nEND:DAYLIGHT\r\nEND:VTIMEZONE\r\n\
BEGIN:VEVENT\r\nORGANIZER;CN=Ann Org:mailto:ann@example.com\r\n\
ATTENDEE;ROLE=REQ-PARTICIPANT;PARTSTAT=NEEDS-ACTION;RSVP=TRUE;CN=Bob B:MAILTO:bob@example.com\r\n\
ATTENDEE;ROLE=OPT-PARTICIPANT;PARTSTAT=ACCEPTED;CN=\"Doe, Jane\":mailto:jane@example.com\r\n\
ATTENDEE;CUTYPE=ROOM;CN=Room 1:mailto:room1@example.com\r\n\
DESCRIPTION;LANGUAGE=en-US:Agenda\\, notes\\nJoin: https://teams.microsoft.com/l/meetup-join/abc?x=1 \\n\r\n\
SUMMARY;LANGUAGE=en-US:Team sync\r\nDTSTART;TZID=FLE Standard Time:20261209T153000\r\n\
DTEND;TZID=FLE Standard Time:20261209T160000\r\nUID:040000008200E00074C5B7101A82E008\r\nSEQUENCE:1\r\n\
LOCATION;LANGUAGE=en-US:Microsoft Teams Meeting\r\n\
BEGIN:VALARM\r\nDESCRIPTION:REMINDER\r\nTRIGGER;RELATED=START:-PT15M\r\nACTION:DISPLAY\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    #[test]
    fn outlook_invite() {
        let e = one(OUTLOOK);
        assert_eq!(e.method.as_deref(), Some("REQUEST"));
        assert_eq!(e.summary, "Team sync");
        assert_eq!(ms(e.start), Some(instant("2026-12-09T13:30:00Z")));
        assert_eq!(ms(e.end), Some(instant("2026-12-09T14:00:00Z")));
        assert_eq!(
            e.description.as_deref(),
            Some("Agenda, notes\nJoin: https://teams.microsoft.com/l/meetup-join/abc?x=1")
        );
        assert_eq!(
            e.join_url.as_deref(),
            Some("https://teams.microsoft.com/l/meetup-join/abc?x=1")
        );
        let org = e.organizer.unwrap();
        assert_eq!(
            (org.name.as_deref(), org.email.as_deref()),
            (Some("Ann Org"), Some("ann@example.com"))
        );
        assert_eq!(e.attendees.len(), 3);
        assert_eq!(
            e.attendees[0].email.as_deref(),
            Some("bob@example.com"),
            "MAILTO in caps"
        );
        assert_eq!(e.attendees[0].status.as_deref(), Some("needs-action"));
        assert_eq!(
            e.attendees[1].name.as_deref(),
            Some("Doe, Jane"),
            "quoted CN with a comma"
        );
        assert!(e.attendees[1].optional && !e.attendees[0].optional);
        assert!(e.attendees[2].room);
    }

    #[test]
    fn vtimezone_rules_when_the_name_is_unknown() {
        // Same rules, a TZID no database knows: summer and winter offsets.
        let ics = OUTLOOK.replace("FLE Standard Time", "Customized Time Zone");
        assert_eq!(
            ms(one(&ics).start),
            Some(instant("2026-12-09T13:30:00Z")),
            "winter: +02"
        );
        let summer = ics.replace("20261209T153000", "20260709T153000");
        assert_eq!(
            ms(one(&summer).start),
            Some(instant("2026-07-09T12:30:00Z")),
            "summer: +03"
        );
        // Without the VTIMEZONE: the "(UTC+02:00)" in the name (unquoted commas too).
        let bare = "BEGIN:VCALENDAR\nBEGIN:VEVENT\nDTSTART;TZID=(UTC+02:00) Helsinki, Kyiv:20261209T153000\nEND:VEVENT\nEND:VCALENDAR\n";
        assert_eq!(ms(one(bare).start), Some(instant("2026-12-09T13:30:00Z")));
        // Unknown and no rules: as written, with the zone's name.
        let unknown = "BEGIN:VCALENDAR\nBEGIN:VEVENT\nDTSTART;TZID=Mars/Olympus:20261209T153000\nEND:VEVENT\nEND:VCALENDAR\n";
        assert_eq!(
            one(unknown).start,
            Some(EventTime::Floating {
                time: "2026-12-09T15:30".parse().unwrap(),
                zone: Some("Mars/Olympus".into())
            })
        );
    }

    #[test]
    fn zones_by_name_utc_and_floating() {
        let ev = |dt: &str| {
            one(&format!(
                "BEGIN:VCALENDAR\nBEGIN:VEVENT\n{dt}\nEND:VEVENT\nEND:VCALENDAR\n"
            ))
            .start
        };
        assert_eq!(
            ms(ev("DTSTART;TZID=Europe/Sofia:20260709T100000")),
            Some(instant("2026-07-09T07:00:00Z"))
        );
        assert_eq!(
            ms(ev("DTSTART;TZID=/Europe/Sofia:20260709T100000")),
            Some(instant("2026-07-09T07:00:00Z"))
        );
        assert_eq!(
            ms(ev("DTSTART;TZID=\"Pacific Standard Time\":20260109T100000")),
            Some(instant("2026-01-09T18:00:00Z"))
        );
        assert_eq!(
            ms(ev("DTSTART:20260709T100000Z")),
            Some(instant("2026-07-09T10:00:00Z"))
        );
        assert_eq!(
            ms(ev("DTSTART:20260709T100060Z")),
            Some(instant("2026-07-09T10:00:59Z")),
            "leap second"
        );
        assert_eq!(
            ev("DTSTART:20260709T100000"),
            Some(EventTime::Floating {
                time: "2026-07-09T10:00".parse().unwrap(),
                zone: None
            })
        );
        assert_eq!(ev("DTSTART:garbage"), None);
    }

    #[test]
    fn all_day_and_durations() {
        let ev = |props: &str| {
            one(&format!(
                "BEGIN:VCALENDAR\nBEGIN:VEVENT\n{props}\nEND:VEVENT\nEND:VCALENDAR\n"
            ))
        };
        let d = |s: &str| {
            Some(EventTime::Date {
                date: s.parse().unwrap(),
            })
        };
        let e = ev("DTSTART;VALUE=DATE:20261224\nDTEND;VALUE=DATE:20261227");
        assert_eq!(
            (e.start, e.end),
            (d("2026-12-24"), d("2026-12-26")),
            "exclusive end"
        );
        let e = ev("DTSTART;VALUE=DATE:20261224");
        assert_eq!(e.end, d("2026-12-24"), "one day");
        let e = ev("DTSTART:20261224\nDURATION:P2D");
        assert_eq!(e.end, d("2026-12-25"));
        let e = ev("DTSTART:20261224T100000Z\nDURATION:PT1H30M");
        assert_eq!(ms(e.end), Some(instant("2026-12-24T11:30:00Z")));
        let e = ev("DTSTART:20261224T100000Z\nDURATION:P1W");
        assert_eq!(ms(e.end), Some(instant("2026-12-31T10:00:00Z")));
        assert_eq!(duration("-P1DT2H"), Some(-(86400 + 7200)));
        assert_eq!(duration("PT"), Some(0));
        assert_eq!(duration("P1X"), None);
    }

    #[test]
    fn folding_escapes_and_line_ends() {
        // A fold splitting "ü" (C3 BC), bare LF and CR, a BOM, a group prefix.
        let mut raw = b"\xef\xbb\xbfBEGIN:VCALENDAR\rBEGIN:VEVENT\nSUMMARY:Gr\xc3".to_vec();
        raw.extend_from_slice(
            b"\r\n \xbcn \\; done\\\\ \\x\nitem1.LOCATION:Room\n\tA\r\nEND:VEVENT\nEND:VCALENDAR",
        );
        let e = events(&raw).remove(0);
        assert_eq!(e.summary, "Grün ; done\\ \\x");
        assert_eq!(e.location.as_deref(), Some("RoomA"));
        // RFC 6868 caret escapes in parameters.
        let e = one(
            "BEGIN:VCALENDAR\nBEGIN:VEVENT\nSUMMARY:x\nORGANIZER;CN=\"Ann ^'The Boss^' ^^\":mailto:a@b\nEND:VEVENT\nEND:VCALENDAR",
        );
        assert_eq!(
            e.organizer.unwrap().name.as_deref(),
            Some("Ann \"The Boss\" ^")
        );
    }

    #[test]
    fn vcalendar_1_quoted_printable() {
        let raw = "BEGIN:VCALENDAR\r\nVERSION:1.0\r\nBEGIN:VEVENT\r\n\
SUMMARY;ENCODING=QUOTED-PRINTABLE;CHARSET=UTF-8:Caf=C3=A9 =\r\nmeeting\r\nDTSTART:20261209T100000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        assert_eq!(one(raw).summary, "Café meeting");
    }

    #[test]
    fn google_reply_cancel_and_occurrence() {
        let e = one(
            "BEGIN:VCALENDAR\nMETHOD:REPLY\nBEGIN:VEVENT\nATTENDEE;PARTSTAT=DECLINED;CN=bob@x.org;EMAIL=bob@x.org:urn:uuid:123\nSUMMARY:Sync\nEND:VEVENT\nEND:VCALENDAR",
        );
        assert_eq!(e.method.as_deref(), Some("REPLY"));
        let a = &e.attendees[0];
        assert_eq!(
            (a.email.as_deref(), a.name.as_deref(), a.status.as_deref()),
            (Some("bob@x.org"), None, Some("declined"))
        );
        let e = one(
            "BEGIN:VCALENDAR\nMETHOD:CANCEL\nBEGIN:VEVENT\nSUMMARY:x\nSTATUS:CANCELLED\nRECURRENCE-ID:20261210T090000Z\nORGANIZER;SENT-BY=\"mailto:asst@x.org\":mailto:boss@x.org\nX-GOOGLE-CONFERENCE:https://meet.google.com/abc-defg-hij\nEND:VEVENT\nEND:VCALENDAR",
        );
        assert_eq!(
            (e.method.as_deref(), e.status.as_deref(), e.occurrence),
            (Some("CANCEL"), Some("cancelled"), true)
        );
        assert_eq!(e.organizer.unwrap().sent_by.as_deref(), Some("asst@x.org"));
        assert_eq!(
            e.join_url.as_deref(),
            Some("https://meet.google.com/abc-defg-hij")
        );
    }

    #[test]
    fn people_listed_twice_merge() {
        let e = one("BEGIN:VCALENDAR\nBEGIN:VEVENT\nSUMMARY:x\n\
ATTENDEE;ROLE=REQ-PARTICIPANT;PARTSTAT=NEEDS-ACTION;CN=Kiril K:mailto:kiril@x.org\n\
ATTENDEE;ROLE=OPT-PARTICIPANT;PARTSTAT=ACCEPTED;CN=Kiril K:mailto:Kiril@X.org\n\
ATTENDEE;ROLE=OPT-PARTICIPANT;CN=Ralitsa N:mailto:ralitsa@x.org\n\
ATTENDEE;ROLE=OPT-PARTICIPANT;CN=Ralitsa N:mailto:ralitsa@x.org\n\
END:VEVENT\nEND:VCALENDAR");
        let a = &e.attendees;
        assert_eq!(a.len(), 2, "{a:?}");
        assert_eq!(
            (a[0].optional, a[0].status.as_deref()),
            (false, Some("accepted"))
        );
        assert!(a[1].optional, "optional in both");
    }

    #[test]
    fn rrules_in_words() {
        assert_eq!(
            repeats("FREQ=WEEKLY;BYDAY=MO,WE").as_deref(),
            Some("weekly on Mon, Wed")
        );
        assert_eq!(
            repeats("FREQ=WEEKLY;INTERVAL=2;BYDAY=TU;UNTIL=20270301T215959Z").as_deref(),
            Some("every 2 weeks on Tue, until 2027-03-01")
        );
        assert_eq!(
            repeats("FREQ=MONTHLY;BYDAY=-1FR;COUNT=6").as_deref(),
            Some("monthly on the last Fri, 6 times")
        );
        assert_eq!(
            repeats("FREQ=MONTHLY;BYMONTHDAY=15").as_deref(),
            Some("monthly on day 15")
        );
        assert_eq!(
            repeats("FREQ=DAILY;INTERVAL=3").as_deref(),
            Some("every 3 days")
        );
        assert_eq!(repeats("BYDAY=MO"), None);
        // Junk from a broken invite is left out, not a panic.
        assert_eq!(repeats("FREQ=WEEKLY;BYDAY=1€").as_deref(), Some("weekly"));
        assert_eq!(
            repeats("FREQ=DAILY;UNTIL=202€0301").as_deref(),
            Some("daily")
        );
        assert_eq!(nth_day("1€"), None);
    }

    #[test]
    fn huge_durations_are_none() {
        assert_eq!(duration("PT1H30M"), Some(5400));
        assert_eq!(duration("P99999999999999W"), None);
        assert_eq!(duration("P9000000000000000000DT9000000000000000000H"), None);
    }

    #[test]
    fn tolerates_broken_input() {
        // No END lines, junk lines, an END without BEGIN: still the event.
        let e = one(
            "END:VEVENT\njunk without colon\nBEGIN:VCALENDAR\nBEGIN:VEVENT\nSUMMARY:Open\nDTSTART:2026",
        );
        assert_eq!((e.summary.as_str(), e.start.clone()), ("Open", None));
        assert!(events(b"").is_empty());
        assert!(
            events(b"BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:x\nEND:VEVENT\nEND:VCALENDAR").is_empty(),
            "Exchange's UID-only VEVENT"
        );
        assert!(events(b"\xff\xfe garbage").is_empty());
        // Two calendars, a meeting link only in the location.
        let ev = events(b"BEGIN:VCALENDAR\nBEGIN:VEVENT\nSUMMARY:A\nLOCATION:https://us02web.zoom.us/j/123?pwd=x.\nEND:VEVENT\nEND:VCALENDAR\nBEGIN:VCALENDAR\nBEGIN:VEVENT\nSUMMARY:B\nLOCATION:http://example.com/not-a-meeting\nEND:VEVENT\nEND:VCALENDAR");
        assert_eq!(ev.len(), 2);
        assert_eq!(
            ev[0].join_url.as_deref(),
            Some("https://us02web.zoom.us/j/123?pwd=x")
        );
        assert_eq!(ev[1].join_url, None);
    }

    #[test]
    fn html_descriptions_from_google() {
        let e = one(
            "BEGIN:VCALENDAR\nBEGIN:VEVENT\nSUMMARY:x\nDESCRIPTION:<br><b>Уважаеми колеги\\,</b><p>Каним ви на среща</p><ul><li><p><b>Кога:</b> 20.05.2026</p></li></ul><p>See <a href=\"https://ex.org/a\">the plan</a></p>\nEND:VEVENT\nEND:VCALENDAR",
        );
        let d = e.description.unwrap();
        assert!(!d.contains('<'), "{d}");
        assert!(d.starts_with("Уважаеми колеги,"), "{d}");
        assert!(
            d.contains("Каним ви на среща") && d.contains("Кога: 20.05.2026"),
            "{d}"
        );
        assert!(d.contains("https://ex.org/a"), "link kept: {d}");
        // Plain text with angle brackets stays as written.
        assert_eq!(
            plain_description("a < b, see <https://x.org>"),
            "a < b, see <https://x.org>"
        );
    }

    #[test]
    fn the_events_own_zone_comes_along() {
        let ev = |dt: &str| {
            one(&format!(
                "BEGIN:VCALENDAR\nBEGIN:VEVENT\n{dt}\nSEQUENCE:2\nEND:VEVENT\nEND:VCALENDAR\n"
            ))
        };
        let zone = |e: CalendarEvent| match e.start {
            Some(EventTime::Instant { zone, .. }) => zone,
            other => panic!("{other:?}"),
        };
        let z = zone(ev("DTSTART;TZID=Eastern Standard Time:20260109T100000")).unwrap();
        assert_eq!(
            (z.label.as_deref(), z.offset),
            (Some("America/New_York"), -5 * 3600)
        );
        let z = zone(ev("DTSTART;TZID=Europe/Sofia:20260709T100000")).unwrap();
        assert_eq!(
            (z.label.as_deref(), z.offset),
            (Some("Europe/Sofia"), 3 * 3600),
            "summer offset"
        );
        assert_eq!(
            zone(ev("DTSTART:20260709T100000Z")),
            None,
            "UTC: no zone of its own"
        );
        // VTIMEZONE rules: the TZID as label; an "(UTC+02:00) ..." one is not shown.
        let e = one(&OUTLOOK.replace("FLE Standard Time", "Customized Time Zone"));
        assert_eq!(
            zone(e).map(|z| (z.label, z.offset)),
            Some((Some("Customized Time Zone".into()), 2 * 3600))
        );
        let bare = "BEGIN:VCALENDAR\nBEGIN:VEVENT\nDTSTART;TZID=(UTC+02:00) Helsinki, Kyiv:20261209T153000\nEND:VEVENT\nEND:VCALENDAR\n";
        assert_eq!(
            zone(one(bare)).map(|z| (z.label, z.offset)),
            Some((None, 2 * 3600))
        );
        assert_eq!(ev("DTSTART:20260709T100000Z").sequence, 2);
        assert_eq!(one(OUTLOOK).sequence, 1);
    }

    #[test]
    fn meeting_blocks_leave_the_description() {
        let google = "Кафе с колегите, заповядайте!\n\n-::~:~::~:~:~:~:~:~:~:~:~::~:~::-\nJoin with Google Meet: https://meet.google.com/aaa-bbbb-ccc\nOr dial: (US) +1 555-010-0000 PIN: 123456789#\n\nLearn more about Meet at: https://support.google.com/a/users/answer/9282720\n\nPlease do not edit this section.\n-::~:~::~:~:~:~:~:~:~:~:~::~:~::-";
        let (d, m) = split_meeting(google);
        assert_eq!(d, "Кафе с колегите, заповядайте!");
        assert_eq!(m.dial_in, ["(US) +1 555-010-0000 PIN: 123456789#"]);
        let bar = "_".repeat(80);
        let teams = format!(
            "Sprint review\n\n{bar}\nMicrosoft Teams meeting\nJoin: https://teams.microsoft.com/meet/111?p=x\nMeeting ID: 111 222 333 444 555\nPasscode: Secret12\n{}\nDial in by phone\n+44 20 0000 0000,,111222333# United Kingdom, London\nFind a local number<https://dialin.teams.microsoft.com/x>\nPhone conference ID: 111 222 333#\nNeed help?<https://aka.ms/JoinTeamsMeeting> | System reference<https://teams.microsoft.com/l/x>\n{bar}\n",
            "_".repeat(32)
        );
        let (d, m) = split_meeting(&teams);
        assert_eq!(d, "Sprint review");
        assert_eq!(
            m.meeting_id.as_deref(),
            Some("111 222 333 444 555 · passcode Secret12")
        );
        assert_eq!(
            m.dial_in,
            [
                "+44 20 0000 0000,,111222333# United Kingdom, London",
                "Phone conference ID: 111 222 333#"
            ]
        );
        // No block: as it was (underscores alone are not Teams').
        let plain = format!("Notes\n{bar}\nsigned");
        assert_eq!(split_meeting(&plain).0, plain);
        assert_eq!(split_meeting(&plain).1, Meeting::default());
    }

    #[test]
    fn nameless_organizers_get_the_senders_name() {
        let ics = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nSUMMARY:x\r\nORGANIZER:mailto:group_x@group.calendar.google.com\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let mail = |headers: &str| format!("{headers}\r\nContent-Type: text/calendar\r\n\r\n{ics}");
        let org = |raw: String| {
            let msg = mail_parser::MessageParser::new()
                .parse(raw.as_bytes())
                .unwrap();
            events_of(&msg).remove(0).organizer.unwrap().name
        };
        let club = "From: Club <club@example.org>\r\nSender: Google Calendar <calendar-notification@google.com>";
        assert_eq!(
            org(mail(club)).as_deref(),
            Some("Club"),
            "sent by Google for them"
        );
        assert_eq!(
            org(mail("From: Fwd Person <fwd@y.org>")),
            None,
            "a forward: not the organizer"
        );
        let own = "From: Group Cal <group_x@group.calendar.google.com>";
        assert_eq!(
            org(mail(own)).as_deref(),
            Some("Group Cal"),
            "From is the organizer"
        );
    }

    #[test]
    fn calendar_parts_by_type_or_name() {
        assert!(is_calendar("Text/Calendar", None));
        assert!(is_calendar("application/octet-stream", Some("Invite.ICS")));
        assert!(!is_calendar("text/plain", Some("notes.txt")));
    }
}
