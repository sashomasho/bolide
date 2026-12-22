//! Compact message/thread dates, Astroid-style (same rules as notmuch-tauri):
//!
//! - "now" / "5m ago" / "3h ago" within `[display] relative-hours` (default 12,
//!   0 = off), but only on the same calendar day (or within the last hour);
//! - otherwise today: the time, per `[display] time-format`;
//! - "Yesterday", then the weekday ("Friday") for the rest of the last week;
//! - "Dec 3" this year, else "Dec 3, 2025".
//!
//! Labels are formatted at render time; views call [`spawn_minute_tick`] so
//! relative labels stay fresh.

use gpui_kit::{Context, Task};
use jiff::civil::DateTime;
use jiff::{Timestamp, ZonedDateTime};
use std::time::Duration;

/// Default `[display] relative-hours`.
pub const DEFAULT_RELATIVE_HOURS: u32 = 12;

/// `[display] time-format`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TimeFormat {
    /// 12h or 24h from the locale (`LC_ALL`, `LC_TIME`, `LANG`).
    #[default]
    Locale,
    H24,
    H12,
}

impl TimeFormat {
    fn is_12h(self) -> bool {
        match self {
            TimeFormat::H24 => false,
            TimeFormat::H12 => true,
            TimeFormat::Locale => locale_uses_12h(),
        }
    }
}

/// Whether the time locale writes times on a 12-hour clock. Only the common
/// 12-hour English locales are known; everything else (and `C`/`POSIX`) is 24h.
fn locale_uses_12h() -> bool {
    static CACHED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CACHED.get_or_init(|| {
        let locale = ["LC_ALL", "LC_TIME", "LANG"]
            .iter()
            .filter_map(|k| std::env::var(k).ok())
            .find(|v| !v.is_empty())
            .unwrap_or_default();
        ["en_US", "en_CA", "en_AU", "en_NZ", "en_PH", "en_IN"]
            .iter()
            .any(|p| locale.starts_with(p))
    })
}

/// Compact label for `unix_secs` as seen at `now` (see the module docs).
pub fn format_compact(
    unix_secs: i64,
    now: &ZonedDateTime,
    relative_hours: u32,
    time_format: TimeFormat,
) -> String {
    let Ok(ts) = Timestamp::from_second(unix_secs) else {
        return String::new();
    };
    let zdt = ts.to_zoned_datetime(now.time_zone().clone());
    let age = now.timestamp().as_second() - unix_secs;
    let same_day = zdt.date() == now.date();
    if age >= 0 && age < i64::from(relative_hours) * 3600 && (same_day || age < 3600) {
        return match age {
            0..60 => "now".to_string(),
            60..3600 => format!("{}m ago", age / 60),
            _ => format!("{}h ago", age / 3600),
        };
    }
    if same_day {
        return time_of_day(zdt.datetime(), time_format);
    }
    let days = zdt
        .date()
        .until(now.date())
        .map(|span| span.get_days())
        .unwrap_or(0);
    if days == 1 {
        "Yesterday".to_string()
    } else if (2..7).contains(&days) {
        zdt.strftime("%A").to_string()
    } else if zdt.year() == now.year() {
        zdt.strftime("%b %-d").to_string()
    } else {
        zdt.strftime("%b %-d, %Y").to_string()
    }
}

/// Exact label for `unix_secs` in `tz`, for message headers: weekday, date
/// with the year, and the time per `[display] time-format`
/// ("Thu, Dec 11 2025, 15:30").
pub fn format_exact(unix_secs: i64, tz: &jiff::tz::TimeZone, time_format: TimeFormat) -> String {
    let Ok(ts) = Timestamp::from_second(unix_secs) else {
        return String::new();
    };
    let zdt = ts.to_zoned_datetime(tz.clone());
    format!(
        "{}, {}",
        zdt.strftime("%a, %b %-d %Y"),
        time_of_day(zdt.datetime(), time_format)
    )
}

/// A time of day ("15:30" / "03:30 PM"), per `[display] time-format`.
pub fn time_of_day(dt: DateTime, time_format: TimeFormat) -> String {
    let fmt = if time_format.is_12h() {
        "%I:%M %p"
    } else {
        "%H:%M"
    };
    dt.strftime(fmt).to_string()
}

/// Re-render the view at the start of every minute while it lives.
pub fn spawn_minute_tick<V: 'static>(cx: &mut Context<V>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        loop {
            let into_minute = Timestamp::now().as_second().rem_euclid(60) as u64;
            cx.background_executor()
                .timer(Duration::from_secs(60 - into_minute))
                .await;
            if this.update(cx, |_, cx| cx.notify()).is_err() {
                break;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::tz::TimeZone;

    fn at(now_secs: i64) -> ZonedDateTime {
        Timestamp::from_second(now_secs)
            .unwrap()
            .to_zoned_datetime(TimeZone::UTC)
    }

    // 2025-12-11 (Thursday) 10:00:00 UTC
    const NOW: i64 = 1_765_447_200;

    fn f(secs: i64, rel: u32, tf: TimeFormat) -> String {
        format_compact(secs, &at(NOW), rel, tf)
    }

    #[test]
    fn exact_labels_always_have_the_date_and_time() {
        let tz = TimeZone::UTC;
        assert_eq!(
            format_exact(NOW - 30, &tz, TimeFormat::H24),
            "Thu, Dec 11 2025, 09:59"
        );
        assert_eq!(
            format_exact(NOW + 5 * 3600, &tz, TimeFormat::H12),
            "Thu, Dec 11 2025, 03:00 PM"
        );
        assert_eq!(
            format_exact(NOW - 400 * 86400, &tz, TimeFormat::H24),
            "Wed, Nov 6 2024, 10:00"
        );
    }

    #[test]
    fn relative_within_the_window_on_the_same_day() {
        assert_eq!(f(NOW - 30, 12, TimeFormat::H24), "now");
        assert_eq!(f(NOW - 5 * 60, 12, TimeFormat::H24), "5m ago");
        assert_eq!(f(NOW - 3 * 3600 - 59, 12, TimeFormat::H24), "3h ago");
        // Outside the window: the time.
        assert_eq!(f(NOW - 3 * 3600, 2, TimeFormat::H24), "07:00");
        // 0 disables.
        assert_eq!(f(NOW - 5 * 60, 0, TimeFormat::H24), "09:55");
        // Future dates (clock skew) are never relative.
        assert_eq!(f(NOW + 120, 12, TimeFormat::H24), "10:02");
    }

    #[test]
    fn relative_crosses_midnight_only_within_the_hour() {
        let now = at(NOW - 10 * 3600 + 20 * 60); // 00:20
        assert_eq!(
            format_compact(NOW - 10 * 3600 - 30 * 60, &now, 12, TimeFormat::H24),
            "50m ago"
        );
        assert_eq!(
            format_compact(NOW - 12 * 3600, &now, 12, TimeFormat::H24),
            "Yesterday"
        );
    }

    #[test]
    fn time_format() {
        assert_eq!(f(NOW - 3600 * 9 + 300, 0, TimeFormat::H12), "01:05 AM");
        assert_eq!(f(NOW - 3600 * 9 + 300, 0, TimeFormat::H24), "01:05");
    }

    #[test]
    fn older_dates() {
        assert_eq!(f(NOW - 86_400, 12, TimeFormat::H24), "Yesterday");
        assert_eq!(f(NOW - 3 * 86_400, 12, TimeFormat::H24), "Monday");
        assert_eq!(f(NOW - 7 * 86_400, 12, TimeFormat::H24), "Dec 4");
        assert_eq!(f(1_762_000_000, 12, TimeFormat::H24), "Nov 1");
        assert_eq!(f(1_700_000_000, 12, TimeFormat::H24), "Nov 14, 2023");
    }
}
