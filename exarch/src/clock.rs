//! Time as exarch writes it for people.

use jiff::fmt::friendly::{Designator, Spacing, SpanPrinter};
use jiff::{Timestamp, tz::TimeZone};
use std::time::Duration;

/// A span in its two coarsest units: `3d 04h`, `2h 05m`, `41m 09s`, `12s`.
pub fn hms(secs: u64) -> String {
    if secs >= 86400 {
        format!("{}d {:02}h", secs / 86400, (secs % 86400) / 3600)
    } else if secs >= 3600 {
        format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60)
    } else if secs >= 60 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

/// How long something took, in prose: `47 secs`, `1 min 12 secs`, `1 hr 3 mins`.
/// Whole seconds, balanced up to hours.
pub fn took(elapsed: Duration) -> String {
    static PRINTER: SpanPrinter = SpanPrinter::new()
        .designator(Designator::Short)
        .spacing(Spacing::BetweenUnitsAndDesignators);
    PRINTER.unsigned_duration_to_string(&Duration::from_secs(elapsed.as_secs()))
}

/// About how long, in one unit: minutes, at least one, below 90, hours below 36, then days.
pub fn about(span: Duration) -> String {
    let secs = span.as_secs();
    let nearest = |unit: u64| (secs + unit / 2) / unit;
    if secs < 90 * 60 {
        format!("{} min", nearest(60).max(1))
    } else if secs < 36 * 3600 {
        format!("{} h", nearest(3600))
    } else {
        format!("{} days", nearest(86400))
    }
}

/// A size in bytes, in the largest unit of 1024 that it fills; a tenth is said of under 10 GB.
pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    let power = bytes.checked_ilog(1024).unwrap_or(0).min(4);
    let Some(unit) = power.checked_sub(1) else {
        return format!("{bytes} B");
    };
    #[expect(clippy::cast_precision_loss, reason = "three figures are shown")]
    let value = bytes as f64 / (1u64 << (10 * power)) as f64;
    let digits = usize::from(unit >= 2 && value < 9.95);
    format!("{value:.digits$} {}", UNITS[unit as usize])
}

/// `14:05` on the day of `now`, else [`local`].
pub fn time_of(t: Timestamp, now: Timestamp) -> String {
    let [then, today] = [t, now].map(|at| at.to_zoned(TimeZone::system()));
    if then.date() == today.date() {
        then.strftime("%H:%M").to_string()
    } else {
        local(t)
    }
}

/// An instant in the system time zone, as `Mon 14:05`.
pub fn local(t: Timestamp) -> String {
    t.to_zoned(TimeZone::system())
        .strftime("%a %H:%M")
        .to_string()
}

/// `2026-12-26 14:05–15:20 UTC`: to the minute, each day said once.
pub fn range(from: Timestamp, to: Timestamp) -> String {
    let [from, to] = [from, to].map(|t| t.to_zoned(TimeZone::UTC));
    let [start, end] = [&from, &to].map(|t| t.strftime("%Y-%m-%d %H:%M").to_string());
    if start == end {
        format!("{end} UTC")
    } else if from.date() == to.date() {
        format!("{start}–{} UTC", to.strftime("%H:%M"))
    } else {
        format!("{start} – {end} UTC")
    }
}

/// The wait from `now` until `t`; zero once `t` has passed.
pub fn until(t: Timestamp, now: Timestamp) -> Duration {
    Duration::try_from(t.duration_since(now)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_range_says_each_day_once() {
        let range = |from, to| {
            let at = |s| Timestamp::from_second(s).unwrap();
            range(at(from), at(to))
        };
        assert_eq!(range(0, 59), "1970-01-01 00:00 UTC");
        assert_eq!(range(0, 4500), "1970-01-01 00:00–01:15 UTC");
        assert_eq!(
            range(86_340, 86_400),
            "1970-01-01 23:59 – 1970-01-02 00:00 UTC"
        );
    }
}
