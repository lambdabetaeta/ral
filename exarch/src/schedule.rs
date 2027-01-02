//! The terms of a wakeup: a five-field cron grammar, a one-shot relative `after <dur>`, and
//! durations. A booking lives in the log alone, and its agent's own loop fires it.
//!
//! The grammar is parsed here rather than taken from a `chrono`-based crate
//! that would drag a second datetime tree in beside `jiff`.

use crate::failure::{
    CronCause, CronFailure, CronField, CronFieldCause, DecodeRefusal, DurationCause,
    DurationFailure,
};
use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan, Zoned};
use ral_core::data::FOValue;
use ral_core::data::datum::{Datum, UnsignedInt};
use ral_core::fact::{DecodeCause, DecodeFailure, NumberFault};
use ral_core::ty::Typed;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// The longest a loop sleeps toward a wall-clock instant: its clock stops while the machine
/// sleeps, so after a wake a parked loop fires at most this late.
pub(crate) const WALL_CHECK: Duration = Duration::from_mins(1);

pub(crate) const RESUME_LABEL: &str = "provider-reset";

const MONTHS: &[(&str, u8)] = &[
    ("jan", 1),
    ("feb", 2),
    ("mar", 3),
    ("apr", 4),
    ("may", 5),
    ("jun", 6),
    ("jul", 7),
    ("aug", 8),
    ("sep", 9),
    ("oct", 10),
    ("nov", 11),
    ("dec", 12),
];

/// Cron numbering, which `date_matches` meets with `to_sunday_zero_offset`.
const WEEKDAYS: &[(&str, u8)] = &[
    ("sun", 0),
    ("mon", 1),
    ("tue", 2),
    ("wed", 3),
    ("thu", 4),
    ("fri", 5),
    ("sat", 6),
];

/// Cap on the next-occurrence search: a century of whole-day skips plus one
/// day of minutes.  Every valid cron fires well inside that, and a
/// parseable-but-impossible one (Feb 30) reaches `None` quickly.
const MAX_STEPS: usize = 366 * 100 + 1_440;

/// A parsed five-field cron, written as its text: one allowed-value bitmask per field, plus
/// whether a day field began with `*`, which selects the day-matching rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct Cron {
    text: String,
    minute: u64, // 0..=59
    hour: u64,   // 0..=23
    dom: u64,    // 1..=31
    month: u64,  // 1..=12
    dow: u64,    // 0..=6 (Sun = 0)
    day_star: bool,
}

impl TryFrom<String> for Cron {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        Self::parse(&text).map_err(|why| why.to_string())
    }
}

impl From<Cron> for String {
    fn from(cron: Cron) -> Self {
        cron.text
    }
}

impl Cron {
    /// Parse `minute hour dom month dow`, each field a comma list of `*`,
    /// `N`, `a-b`, `*/step`, `a-b/step`, or `N/step` (N to the field max).
    /// Month and day-of-week also accept three-letter names; day-of-week
    /// accepts `7` for Sunday.
    ///
    /// # Errors
    /// Wrong field count, or a malformed field.
    pub(crate) fn parse(expr: &str) -> Result<Self, CronFailure> {
        let fields: Vec<&str> = expr.split_whitespace().collect();
        if fields.len() != 5 {
            return Err(CronFailure {
                expression: expr.into(),
                cause: CronCause::FieldCount(fields.len().into()),
            });
        }
        let parse = |index: usize, field: CronField, min: u8, max: u8, names: &[(&str, u8)]| {
            parse_field(fields[index], min, max, names).map_err(|cause| CronFailure {
                expression: expr.into(),
                cause: CronCause::Field {
                    field,
                    specification: fields[index].into(),
                    cause,
                },
            })
        };
        let minute = parse(0, CronField::Minute, 0, 59, &[])?;
        let hour = parse(1, CronField::Hour, 0, 23, &[])?;
        let dom = parse(2, CronField::DayOfMonth, 1, 31, &[])?;
        let month = parse(3, CronField::Month, 1, 12, MONTHS)?;
        // Sunday accepts 7, then folds onto 0.
        let mut dow = parse(4, CronField::DayOfWeek, 0, 7, WEEKDAYS)?;
        if dow & (1 << 7) != 0 {
            dow = (dow & !(1 << 7)) | 1;
        }
        Ok(Self {
            text: expr.into(),
            minute,
            hour,
            dom,
            month,
            dow,
            day_star: fields[2].starts_with('*') || fields[4].starts_with('*'),
        })
    }

    /// `daily 09:00`, `weekdays 09:00` or `Mondays 09:00`, where it is one time on such days.
    pub(crate) fn in_words(&self) -> Option<String> {
        const EVERY_DAY_OF_MONTH: u64 = 0xFFFF_FFFE;
        const EVERY_MONTH: u64 = 0x1FFE;
        const WEEK: [&str; 7] = [
            "Sundays",
            "Mondays",
            "Tuesdays",
            "Wednesdays",
            "Thursdays",
            "Fridays",
            "Saturdays",
        ];
        let only = |mask: u64| mask.is_power_of_two().then(|| mask.trailing_zeros());
        let (hour, minute) = (only(self.hour)?, only(self.minute)?);
        // Without a `*` either day field matching is enough, and the words would mislead.
        if !self.day_star || self.dom != EVERY_DAY_OF_MONTH || self.month != EVERY_MONTH {
            return None;
        }
        let days = match self.dow {
            0b111_1111 => "daily",
            0b011_1110 => "weekdays",
            one => WEEK[only(one)? as usize],
        };
        Some(format!("{days} {hour:02}:{minute:02}"))
    }

    /// [`Self::next_after`] on the host's clock, in Unix milliseconds.
    pub(crate) fn next_unix_ms(&self, after: u64) -> Option<u64> {
        let after = Timestamp::from_millisecond(i64::try_from(after).ok()?).ok()?;
        let next = self.next_after(&after.to_zoned(TimeZone::system()))?;
        Some(unix_ms(next.timestamp()))
    }

    /// The first instant strictly after `from` whose reading on `from`'s clock
    /// matches, or `None` if the expression never fires within the search
    /// horizon. Instants are stepped, so a repeated hour fires both times and a
    /// skipped one not at all.
    pub fn next_after(&self, from: &Zoned) -> Option<Zoned> {
        let minute = from.timestamp().as_second() / 60 + 1;
        let mut cand = Timestamp::from_second(minute * 60)
            .ok()?
            .to_zoned(from.time_zone().clone());
        for _ in 0..MAX_STEPS {
            let reading = cand.datetime();
            let minute = cand.checked_add(1.minute()).ok()?;
            cand = if !self.date_matches(&reading) {
                // Skip the day, which `MAX_STEPS` counts on. The date is advanced, not the
                // instant, whose reading tomorrow may not exist. A clock set back over
                // midnight has already begun tomorrow once, so never go back.
                let tz = cand.time_zone().clone();
                (reading.date().tomorrow().ok()?.to_zoned(tz).ok()?).max(minute)
            } else if self.time_matches(&reading) {
                return Some(cand);
            } else {
                minute
            };
        }
        None
    }

    fn time_matches(&self, dt: &DateTime) -> bool {
        bit(self.minute, dt.minute()) && bit(self.hour, dt.hour())
    }

    fn date_matches(&self, dt: &DateTime) -> bool {
        if !bit(self.month, dt.month()) {
            return false;
        }
        let dom_ok = bit(self.dom, dt.day());
        let dow_ok = bit(self.dow, dt.weekday().to_sunday_zero_offset());
        // Vixie cron: a day field beginning with `*` narrows the other; else
        // either one matching is enough.
        if self.day_star {
            dom_ok && dow_ok
        } else {
            dom_ok || dow_ok
        }
    }
}

/// Whether bit `v` is set in `mask`; `v` is a `jiff` field, hence the guard.
fn bit(mask: u64, v: i8) -> bool {
    (0i8..64).contains(&v) && (mask >> v) & 1 == 1
}

/// Parse one cron field into an allowed-value bitmask over `[min, max]`.
fn parse_field(spec: &str, min: u8, max: u8, names: &[(&str, u8)]) -> Result<u64, CronFieldCause> {
    let mut mask = 0u64;
    for part in spec.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((r, s)) => {
                let step: u8 = s.parse().map_err(|error| CronFieldCause::InvalidStep {
                    text: s.into(),
                    fault: number_fault(&error),
                })?;
                if step == 0 {
                    return Err(CronFieldCause::ZeroStep);
                }
                (r, step)
            }
            None => (part, 1),
        };
        let (lo, hi) = if range == "*" {
            (min, max)
        } else if let Some((a, b)) = range.split_once('-') {
            (resolve(a, min, max, names)?, resolve(b, min, max, names)?)
        } else {
            let v = resolve(range, min, max, names)?;
            // `N/step` means N to the field max; a bare `N` is just N.
            if part.contains('/') { (v, max) } else { (v, v) }
        };
        if lo > hi {
            return Err(CronFieldCause::DescendingRange {
                range: range.into(),
                from: lo,
                to: hi,
            });
        }
        let mut v = lo;
        loop {
            mask |= 1 << v;
            match v.checked_add(step) {
                Some(next) if next <= hi => v = next,
                _ => break,
            }
        }
    }
    Ok(mask)
}

/// Resolve one cron atom — a number or a name — to a value in `[min, max]`.
fn resolve(tok: &str, min: u8, max: u8, names: &[(&str, u8)]) -> Result<u8, CronFieldCause> {
    let v = if let Ok(n) = tok.parse::<u8>() {
        n
    } else {
        let lower = tok.to_ascii_lowercase();
        names
            .iter()
            .find(|(name, _)| *name == lower)
            .map(|(_, n)| *n)
            .ok_or_else(|| CronFieldCause::UnknownValue {
                token: tok.into(),
                offered: names.iter().map(|(name, _)| (*name).into()).collect(),
            })?
    };
    if v < min || v > max {
        return Err(CronFieldCause::OutOfRange {
            token: tok.into(),
            minimum: min,
            maximum: max,
        });
    }
    Ok(v)
}

/// A wakeup uses a recurring cron or a one-shot delay from booking time.
#[derive(Debug, Clone)]
pub enum Trigger {
    Cron(Cron),
    After(Duration),
}

impl Trigger {
    /// The instant of the next fire after `now`; `None` past a cron's search horizon.
    pub fn next_after(&self, now: Timestamp) -> Option<Timestamp> {
        match self {
            Self::Cron(cron) => Some(
                cron.next_after(&now.to_zoned(TimeZone::system()))?
                    .timestamp(),
            ),
            Self::After(d) => now.checked_add(*d).ok(),
        }
    }

    /// The recurring trigger's cron.
    pub fn cron(&self) -> Option<&Cron> {
        match self {
            Self::Cron(cron) => Some(cron),
            Self::After(_) => None,
        }
    }

    /// The trigger as text, for the `exarch-schedules` listing and the wakeup.
    pub fn describe(&self) -> String {
        match self {
            Self::Cron(cron) => cron.text.clone(),
            Self::After(d) => format!("after {}", fmt_duration(*d)),
        }
    }
}

/// Parse a relative delay for `after`: an integer and one of `s`, `m`, `h`,
/// `d` (e.g. `30m`, `2h`).
///
/// # Errors
/// A missing or unknown unit, a non-numeric count, or a zero duration.
pub fn parse_duration(s: &str) -> Result<Duration, DurationFailure> {
    let failure = |cause| DurationFailure {
        text: s.into(),
        cause,
    };
    let s = s.trim();
    let (num, unit) = s.split_at(
        s.find(|c: char| !c.is_ascii_digit())
            .ok_or_else(|| failure(DurationCause::MissingUnit))?,
    );
    let n: u64 = num.parse().map_err(|error| {
        failure(DurationCause::InvalidCount {
            text: num.into(),
            fault: number_fault(&error),
        })
    })?;
    let mult: u64 = match unit.trim() {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86_400,
        other => {
            return Err(failure(DurationCause::UnknownUnit(other.into())));
        }
    };
    let secs = n
        .checked_mul(mult)
        .ok_or_else(|| failure(DurationCause::Overflow))?;
    if secs == 0 {
        return Err(failure(DurationCause::Zero));
    }
    Ok(Duration::from_secs(secs))
}

fn number_fault(error: &std::num::ParseIntError) -> NumberFault {
    match error.kind() {
        std::num::IntErrorKind::PosOverflow | std::num::IntErrorKind::NegOverflow => {
            NumberFault::OutOfRange
        }
        _ => NumberFault::Syntax,
    }
}

/// How long something is kept with nothing to do: written `5m`, `48h`, `7d` or `never`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum IdleLimit {
    After(Duration),
    Never,
}

impl Datum for IdleLimit {
    fn encode(self) -> FOValue {
        self.to_string().encode()
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        (String::decode(v)?.parse())
            .map_err(|why| DecodeFailure::new(DecodeCause::host(&DecodeRefusal::IdleLimit(why))))
    }
}

impl std::str::FromStr for IdleLimit {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        if text.trim() == "never" {
            return Ok(Self::Never);
        }
        let refused = |why: DurationFailure| format!("{why}; or `never`");
        parse_duration(text).map(Self::After).map_err(refused)
    }
}

impl std::fmt::Display for IdleLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::After(limit) => f.write_str(&fmt_duration(*limit)),
            Self::Never => f.write_str("never"),
        }
    }
}

/// The inverse of [`parse_duration`], in the coarsest unit that divides.
pub(crate) fn fmt_duration(d: Duration) -> String {
    let s = d.as_secs();
    if s.is_multiple_of(86_400) {
        format!("{}d", s / 86_400)
    } else if s.is_multiple_of(3600) {
        format!("{}h", s / 3600)
    } else if s.is_multiple_of(60) {
        format!("{}m", s / 60)
    } else {
        format!("{s}s")
    }
}

/// A snapshot row for the `exarch-schedules` listing.
#[derive(Datum, Typed)]
pub struct ScheduleInfo {
    pub label: String,
    pub trigger: String,
    /// Seconds until the next fire; zero once overdue.
    pub next_s: UnsignedInt<u64>,
    pub fires: UnsignedInt<u64>,
}

pub(crate) fn unix_ms(at: Timestamp) -> u64 {
    u64::try_from(at.as_millisecond()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::failure::ScheduleFailure;

    use crate::agent::testkit::{
        drain_one, here, host, ral_call, rows, scripted, set_provider, take_job, take_task, trunk,
        until_lines,
    };
    use crate::exarchate::{AgentIdentity, AgentLog, AgentMailbox, Next, PostDetail, ReportsTo};
    use crate::provider::scripted::{Reply, Script};
    use crate::record::ViewEvent;
    use crate::record::{
        AgentId, AgentState, Commit, Control, Cursor, Forensic, JobId, Post, Record,
        ScheduleOrigin, SeedKind, Sender, Status, Transcript, Voice,
    };
    use jiff::civil::date;
    use ral_core::process::SessionScope;

    fn mailbox() -> (AgentMailbox, AgentLog) {
        let id = AgentId::new(0);
        let log = AgentLog::for_test(id, "test-model").unwrap();
        let journal = log.emitter().clone();
        let reports_to = ReportsTo::Human { returns: false };
        let who = AgentIdentity::new(id, "test".into(), 0, &SessionScope::default(), reports_to);
        let mailbox = AgentMailbox::new(who, journal.exarchate().clone());
        // The mailbox replaces the fixture's live agent state.
        journal.attach().unwrap();
        (mailbox, log)
    }

    fn book_as(
        mailbox: &AgentMailbox,
        trigger: &Trigger,
        prompt: &str,
        label: &str,
        origin: ScheduleOrigin,
    ) {
        crate::agent::testkit::book(mailbox, trigger, prompt.into(), label, origin).unwrap();
    }

    fn book(mailbox: &AgentMailbox, trigger: &Trigger, label: &str) {
        let prompt = format!("wake for {label}");
        book_as(mailbox, trigger, &prompt, label, ScheduleOrigin::Agent);
    }

    const SOON: Duration = Duration::from_hours(2);

    fn cron(expr: &str) -> Trigger {
        Trigger::Cron(sched(expr))
    }

    fn listed(mailbox: &AgentMailbox) -> Vec<(String, u64)> {
        let rows = mailbox.address().inspect(|view| {
            let rows = view.schedules().iter();
            rows.map(|(label, schedule)| (label.to_owned(), schedule.fires))
                .collect()
        });
        rows.unwrap()
    }

    /// The one queued input, a wakeup's.
    fn take_wakeup(mailbox: &mut AgentMailbox) -> String {
        match drain_one(mailbox).0 {
            Post {
                sender: Sender::Wakeup { .. },
                text,
                ..
            } => text,
            other => panic!("expected a wakeup, got {other:?}"),
        }
    }

    fn remove(mailbox: &AgentMailbox, label: &str) -> bool {
        mailbox.unschedule(label, Vec::new()).unwrap()
    }

    fn fire(mailbox: &AgentMailbox, now: Timestamp) {
        mailbox.fire_at(now).unwrap();
    }

    /// The booking each queued wakeup names.
    fn queued_bookings(mailbox: &AgentMailbox) -> Vec<u64> {
        let address = mailbox.address();
        let posts = address.queued_posts();
        address
            .inspect(|view| {
                posts
                    .iter()
                    .filter_map(|&id| match view.mail().post(id)?.sender {
                        Sender::Wakeup { booking, .. } => Some(booking),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap()
    }

    fn sched(expr: &str) -> Cron {
        Cron::parse(expr).unwrap()
    }

    /// What `expr` matches, however it spells it.
    fn fields(expr: &str) -> Cron {
        Cron {
            text: String::new(),
            ..sched(expr)
        }
    }

    #[test]
    fn parses_stars_lists_ranges_steps_and_names() {
        let s = sched("* * * * *");
        assert!(s.day_star);
        assert_eq!(fields("0 9 * * 1-5"), fields("0 9 * * mon-fri"));
        let half = sched("*/30 * * * *");
        assert!(bit(half.minute, 0) && bit(half.minute, 30) && !bit(half.minute, 15));
        let list = sched("0 0,12 * * *");
        assert!(bit(list.hour, 0) && bit(list.hour, 12) && !bit(list.hour, 6));
        assert_eq!(fields("0 0 1 jan *"), fields("0 0 1 1 *"));
        assert_eq!(fields("0 0 * * 7"), fields("0 0 * * 0"));
    }

    #[test]
    fn rejects_a_wrong_field_count_a_range_out_of_bounds_and_a_zero_step() {
        for expr in [
            "* * * *",
            "0 9 * * 1-5 extra",
            "60 * * * *",
            "* 24 * * *",
            "* * 32 * *",
            "* * * 13 *",
            "*/0 * * * *",
            "5-1 * * * *",
        ] {
            assert!(Cron::parse(expr).is_err(), "{expr}");
        }
        // A step wider than the field stops at its low bound.
        let wide = sched("59/200 */200 * * *");
        assert_eq!((wide.minute, wide.hour), (1 << 59, 1));
    }

    fn utc(y: i16, mo: i8, d: i8, h: i8, mi: i8) -> Zoned {
        date(y, mo, d)
            .at(h, mi, 0, 0)
            .to_zoned(jiff::tz::TimeZone::UTC)
            .unwrap()
    }

    /// `(expr, from, next)`: each next is strictly after its `from`.
    #[test]
    fn next_after_finds_the_first_occurrence_strictly_after() {
        let june = |d, h, mi| utc(2026, 6, d, h, mi);
        for (expr, from, want) in [
            // Daily; a Saturday skips to Monday; within the hour.
            ("0 3 * * *", june(20, 10, 0), june(21, 3, 0)),
            ("0 9 * * 1-5", june(20, 10, 0), june(22, 9, 0)),
            ("*/30 * * * *", june(20, 10, 5), june(20, 10, 30)),
            // A `from` on a matching minute does not match itself.
            ("0 3 * * *", june(20, 3, 0), june(21, 3, 0)),
            ("0 3 * * *", june(20, 2, 59), june(20, 3, 0)),
            // Month, year and leap-day rollover.
            ("0 0 1 * *", june(20, 0, 0), utc(2026, 7, 1, 0, 0)),
            (
                "0 0 1 1 *",
                utc(2026, 12, 31, 23, 59),
                utc(2027, 1, 1, 0, 0),
            ),
            ("0 0 29 2 *", utc(2026, 3, 1, 0, 0), utc(2028, 2, 29, 0, 0)),
            // `N/step` and `a-b/step` over names: Jan, May, Sep; Mon, Wed, Fri.
            (
                "0 0 1 jan/4 *",
                utc(2026, 2, 1, 0, 0),
                utc(2026, 5, 1, 0, 0),
            ),
            ("0 0 * * mon-fri/2", june(22, 0, 0), june(24, 0, 0)),
            // Two restricted day fields fire on either; a starred one defers.
            ("0 0 13 * fri", june(5, 0, 0), june(12, 0, 0)),
            ("0 0 13 * fri", june(12, 0, 0), june(13, 0, 0)),
            ("0 0 13 * *", june(14, 0, 0), utc(2026, 7, 13, 0, 0)),
            ("0 0 * * fri", june(14, 0, 0), june(19, 0, 0)),
            ("0 9 */1 * mon", june(20, 10, 0), june(22, 9, 0)),
            ("0 9 */2 * mon", june(20, 10, 0), june(29, 9, 0)),
        ] {
            let got = sched(expr).next_after(&from).unwrap();
            assert_eq!(got.datetime(), want.datetime(), "`{expr}` after {from}");
        }
        let never = sched("0 0 30 2 *").next_after(&june(1, 0, 0));
        assert!(never.is_none(), "no date bears Feb 30");
    }

    #[test]
    fn an_occurrence_under_a_second_away_is_not_skipped() {
        let due = utc(2026, 6, 20, 9, 0);
        let just_before = due
            .checked_sub(jiff::SignedDuration::from_millis(500))
            .unwrap();
        assert_eq!(sched("0 9 * * *").next_after(&just_before), Some(due));
    }

    /// New York repeats 01:00-02:00 on 1 November 2026 and skips 02:00-03:00
    /// on 8 March.
    #[test]
    fn a_repeated_hour_fires_twice_and_a_skipped_one_not_at_all() {
        let tz = jiff::tz::TimeZone::get("America/New_York").unwrap();
        let at = |text: &str| text.parse::<Timestamp>().unwrap().to_zoned(tz.clone());
        for (expr, from, want) in [
            ("* * * * *", "2026-11-01T05:59:00Z", "2026-11-01T06:00:00Z"),
            ("30 1 * * *", "2026-11-01T05:30:00Z", "2026-11-01T06:30:00Z"),
            ("30 2 * * *", "2026-03-08T06:00:00Z", "2026-03-09T06:30:00Z"),
            ("* * * * *", "2026-03-08T06:59:00Z", "2026-03-08T07:00:00Z"),
        ] {
            assert_eq!(sched(expr).next_after(&at(from)), Some(at(want)), "{expr}");
        }
        // Nuuk skips Saturday's 23:00: a day skip from Friday 23:15 must not pass it.
        let nuuk = jiff::tz::TimeZone::get("America/Nuuk").unwrap();
        let friday = date(2026, 3, 27).at(23, 15, 0, 0).to_zoned(nuuk).unwrap();
        let next = sched("0 9 * * sat").next_after(&friday).unwrap();
        assert_eq!(next.datetime(), date(2026, 3, 28).at(9, 0, 0, 0));
        // St John's went back from 00:01 on Sunday to 23:01 on Saturday.
        let st_johns = jiff::tz::TimeZone::get("America/St_Johns").unwrap();
        let sunday = date(2009, 11, 1).at(0, 0, 0, 0).to_zoned(st_johns).unwrap();
        let next = sched("15 0 1 * *").next_after(&sunday).unwrap();
        assert_eq!(next.datetime(), date(2009, 11, 1).at(0, 15, 0, 0));
    }

    /// `fmt_duration` inverts `parse_duration`.
    #[test]
    fn durations_round_trip_through_their_text() {
        for text in ["45s", "90s", "30m", "90m", "2h", "26h", "1d", "3d"] {
            let d = parse_duration(text).unwrap();
            assert_eq!(parse_duration(&fmt_duration(d)).unwrap(), d, "{text}");
        }
    }

    #[test]
    fn a_label_is_booked_once_and_nothing_fires_before_its_instant() {
        let (mut mailbox, _log) = mailbox();
        let soon = Trigger::After(SOON);
        book(&mailbox, &soon, "later");
        let origin = ScheduleOrigin::Agent;
        let twice = crate::agent::testkit::book(&mailbox, &soon, "again".into(), "later", origin);
        assert_eq!(
            twice,
            Err(ScheduleFailure::DuplicateLiveLabel("later".into()))
        );
        fire(&mailbox, Timestamp::now());
        assert!(mailbox.drain().unwrap().front().is_none());
        assert_eq!(listed(&mailbox), [("later".into(), 0)]);
        assert!(!remove(&mailbox, "no-such-label"));
        assert!(remove(&mailbox, "later"));
        assert_eq!(listed(&mailbox), []);
    }

    fn open_job(mailbox: &mut AgentMailbox) {
        mailbox.address().say("start").unwrap();
        assert!(take_job(mailbox).is_some());
    }

    #[derive(Clone, Copy)]
    enum Terminal {
        After,
        ExhaustedCron,
    }

    /// One booking and the instant whose fire is its last.
    fn terminal(family: Terminal) -> (AgentMailbox, AgentLog, Timestamp) {
        let (mailbox, log) = mailbox();
        let trigger = match family {
            Terminal::After => Trigger::After(SOON),
            Terminal::ExhaustedCron => cron("* * * * *"),
        };
        book(&mailbox, &trigger, "last");
        let now = match family {
            Terminal::ExhaustedCron => Timestamp::MAX,
            Terminal::After => next_fire(&mailbox),
        };
        (mailbox, log, now)
    }

    fn next_fire(mailbox: &AgentMailbox) -> Timestamp {
        let next = mailbox
            .address()
            .inspect(|view| view.schedules().get("last").unwrap().next_unix_ms)
            .unwrap();
        Timestamp::from_millisecond(i64::try_from(next).unwrap()).unwrap()
    }

    #[test]
    fn every_terminal_family_queues_its_wakeup_before_the_job_can_settle() {
        for family in [Terminal::After, Terminal::ExhaustedCron] {
            let (mut mailbox, _log, now) = terminal(family);
            open_job(&mut mailbox);
            fire(&mailbox, now);
            assert!(!remove(&mailbox, "last"));
            let ((post, _), _) = take_job(&mut mailbox).expect("the wakeup is queued");
            assert!(matches!(post.sender, Sender::Wakeup { .. }));
            assert!(
                post.text.starts_with("[scheduled 'last'") && post.text.ends_with("wake for last")
            );
            assert!(matches!(mailbox.next(), Next::Settled));
        }
    }

    /// A due fire whose wakeup is still queued is counted, not posted, its last
    /// one included.
    #[test]
    fn recurring_publication_stays_booked_and_skips_queued_overlap() {
        let (mut mailbox, _log, last) = terminal(Terminal::ExhaustedCron);
        let fire_at = |mailbox: &AgentMailbox, now| {
            fire(mailbox, now);
            !listed(mailbox).is_empty()
        };
        for fires in [1, 2] {
            let due = next_fire(&mailbox);
            assert!(fire_at(&mailbox, due));
            assert_eq!(listed(&mailbox)[0].1, fires);
        }
        take_wakeup(&mut mailbox);
        let due = next_fire(&mailbox);
        assert!(fire_at(&mailbox, due));
        assert!(!fire_at(&mailbox, last));
        take_wakeup(&mut mailbox);
    }

    /// What the root records past `since`, until a job of its settles.
    fn job_records(host: &crate::host::Host, since: Cursor) -> Vec<Record> {
        let settled = |r: &Record| matches!(r, Record::Control(Control::JobSettled { .. }));
        let root = AgentId::new(0);
        let exarchate = &host.fleet().exarchate;
        rows(until_lines(exarchate, since, |commits, agents| {
            let stands = agents.death(root).is_none()
                && agents.seen(root).is_none_or(|(_, v)| v.fault.is_none());
            assert!(stands, "the root must stay live until its job settles");
            rows(commits.to_vec()).iter().any(settled)
        }))
    }

    fn settled_job(records: &[Record]) -> JobId {
        assert_eq!(
            records
                .iter()
                .filter(|record| { matches!(record, Record::Control(Control::JobOpened)) })
                .count(),
            1
        );
        records
            .iter()
            .find_map(|record| match record {
                Record::Control(Control::JobSettled { job, .. }) => Some(*job),
                _ => None,
            })
            .expect("a settled job")
    }

    #[test]
    fn a_conversing_roots_schedule_survives_settlement_and_opens_a_job_once_quiesced() {
        let mut agent = trunk(false);
        // `now` is due before the owner starts; the other stays booked.
        for (label, after) in [("now", Duration::ZERO), ("kept", SOON)] {
            book(&agent.mailbox, &Trigger::After(after), label);
        }
        let script = Script::new().then(Reply::text("awake"));
        set_provider(&mut agent, scripted("test-model", script));
        let address = agent.address().clone();
        let host = host(agent);
        let since = host.fleet().exarchate.live().begun();
        let records = job_records(&host, since);
        assert!(records.iter().any(|record| matches!(record,
            Record::Transcript(Transcript::UserPrompt { voice: Voice::Wakeup, text, .. })
                if text.contains("wake for now")
        )));
        let left = address.inspect(|view| {
            let labels = view.schedules().iter().map(|(label, _)| label.to_string());
            (labels.collect::<Vec<_>>(), view.mail().job())
        });
        assert_eq!(left.unwrap(), (vec!["kept".to_string()], None));
        assert_eq!(host.end(), [] as [String; 0]);
    }

    fn wait_for_scheduled_quiescence(host: &crate::host::Host) -> JobId {
        let root = AgentId::new(0);
        let exarchate = &host.fleet().exarchate;
        let since = exarchate.live().begun();
        let answered =
            |r: &Record| matches!(r, Record::Transcript(Transcript::AssistantMessage { .. }));
        let commits = until_lines(exarchate, since, |commits, agents| {
            let records = rows(commits.to_vec());
            assert!(
                !records.iter().any(|record| matches!(
                    record,
                    Record::Forensic(Forensic::Error { .. } | Forensic::Nudge { .. })
                        | Record::Control(Control::JobSettled { .. } | Control::Status { .. })
                )),
                "an armed schedule keeps the job open, without errors or nudges"
            );
            let (_, vitals) = agents.seen(root).expect("a born root");
            assert!(
                agents.death(root).is_none() && vitals.fault.is_none(),
                "the scheduled root must stay live"
            );
            records.iter().any(answered) && vitals.state == AgentState::Ready
        });
        let opened: Vec<_> = (commits.iter())
            .flat_map(Commit::records)
            .filter(|r| matches!(r.value(), Record::Control(Control::JobOpened)))
            .collect();
        let [opened] = opened.as_slice() else {
            panic!("the human prompt opened one job: {opened:?}");
        };
        JobId::from(opened.locus().seq().commit())
    }

    #[test]
    fn a_returning_roots_schedule_holds_its_job_but_a_root_reply_preserves_bookings() {
        let mut agent = trunk(true);
        for label in ["armed", "still armed"] {
            book(&agent.mailbox, &Trigger::After(SOON), label);
        }
        let script = Script::new()
            .then(Reply::text("waiting"))
            .then(Reply::tool_calls(vec![ral_call(
                "reply",
                "exarch-agents `reply 'awake'",
            )]))
            .then(Reply::tool_calls(vec![ral_call(
                "fresh",
                "exarch-agents `reply 'fresh'",
            )]));
        set_provider(&mut agent, scripted("test-model", script));
        agent
            .address()
            .stage_for_test(SeedKind::Prompt, "start".into())
            .unwrap();
        let host = host(agent);
        let address = host
            .fleet()
            .exarchate
            .address(host.children()[0])
            .expect("a live root");
        let first_job = wait_for_scheduled_quiescence(&host);
        address
            .inspect(|view| {
                assert_eq!(view.mail().job(), Some(first_job));
                assert_eq!(view.schedules().iter().count(), 2);
            })
            .unwrap();
        // A due booking would race the rest; the human's post is the next input.
        let since = here(&host.fleet().exarchate);
        host.fleet()
            .exarchate
            .address(host.children()[0])
            .unwrap()
            .say("reply now")
            .unwrap();
        let records = job_records(&host, since);
        assert!(
            !records
                .iter()
                .any(|record| matches!(record, Record::Control(Control::JobOpened)))
        );
        assert!(records.iter().any(|record| matches!(record,
            Record::Control(Control::JobSettled { job, .. }) if *job == first_job
        )));
        assert!(records.iter().any(|record| matches!(record,
            Record::Control(Control::Status { status: Status::Replied(value) })
                if value == &ral_core::data::FOValue::String { value: "awake".into() }
        )));
        assert_eq!(
            address
                .inspect(|view| view.schedules().iter().count())
                .unwrap(),
            2
        );
        let since = here(&host.fleet().exarchate);
        address
            .stage_for_test(SeedKind::Prompt, "fresh prompt".into())
            .unwrap();
        let fresh = job_records(&host, since);
        assert_ne!(settled_job(&fresh), first_job);
        assert!(fresh.iter().any(|record| matches!(record,
            Record::Control(Control::Status { status: Status::Replied(value) })
                if value == &ral_core::data::FOValue::String { value: "fresh".into() }
        )));
        assert_eq!(host.end(), [] as [String; 0]);
    }

    /// Physical lines: a line may show its agent no rows.
    fn commit_count(log: &AgentLog) -> u64 {
        log.emitter().exarchate().written().unwrap().commit
    }

    #[test]
    fn reset_overwrite_keeps_the_booking_and_coalesces_a_due_wakeup() {
        let (mut mailbox, _log) = mailbox();
        let address = mailbox.address();
        let current = || {
            let booked = address.inspect(|view| {
                let schedules = view.schedules();
                let schedule = schedules.get(RESUME_LABEL).unwrap();
                let booking = schedules.booked(RESUME_LABEL).unwrap();
                (booking, schedule.next_unix_ms, schedule.fires)
            });
            booked.unwrap()
        };
        let reset_at = |trigger: &Trigger, prompt: &str| {
            let origin = ScheduleOrigin::ProviderReset;
            book_as(&mailbox, trigger, prompt, RESUME_LABEL, origin);
        };
        let now = Timestamp::now();
        // A recurring fixture, months off, leaves the fired booking live for the overwrite.
        let recurring = [cron("0 0 1 jan *"), cron("0 0 1 jul *")];
        let recurring = recurring
            .into_iter()
            .max_by_key(|trigger| trigger.next_after(now))
            .unwrap();
        reset_at(&recurring, "original reset");
        let (booking, next, _) = current();
        let due = Timestamp::from_millisecond(i64::try_from(next).unwrap()).unwrap();
        fire(&mailbox, due);
        assert_eq!((current().0, current().2), (booking, 1));
        let queued = address.queued_posts();
        assert_eq!(queued.len(), 1);

        reset_at(&Trigger::After(SOON), "replacement reset");
        let (same, reset, fires) = current();
        assert_eq!((same, fires), (booking, 1));
        fire(
            &mailbox,
            Timestamp::from_millisecond(i64::try_from(reset).unwrap()).unwrap(),
        );
        assert_eq!(listed(&mailbox), []);
        assert_eq!(address.queued_posts(), queued);
        assert_eq!(queued_bookings(&mailbox), [booking]);
        assert!(take_wakeup(&mut mailbox).ends_with("original reset"));
    }

    #[test]
    fn report_withdraws_a_queued_recurring_or_already_retired_one_shot_wakeup() {
        for trigger in [Trigger::After(SOON), cron("* * * * *")] {
            let mut parent = trunk(false);
            let mut helper = parent.fresh_child_named("scheduled-helper").unwrap();
            let mailbox = &mut helper.mailbox;
            take_task(mailbox);
            book(mailbox, &trigger, "last");
            fire(mailbox, next_fire(mailbox));
            assert_eq!(mailbox.address().queued_posts().len(), 1);
            let before = commit_count(&helper.body.log);
            let reply = Status::Replied(ral_core::data::FOValue::Unit);
            mailbox.deliver_report(reply).unwrap();
            assert_eq!(commit_count(&helper.body.log), before + 1);
            assert!(
                matches!(drain_one(&mut parent.mailbox), (_, Some(PostDetail::Ended(ViewEvent::SubagentDone { outcome, .. }))) if outcome == Status::Replied(()))
            );
            assert_eq!(mailbox.address().queued_posts(), []);
            assert_eq!(listed(mailbox), []);
            open_job(mailbox);
            assert!(matches!(mailbox.next(), Next::Settled));
        }
    }

    #[test]
    fn duration_keeps_original_text_numeric_fault_and_validation_precedence() {
        for (text, cause) in [
            ("20", DurationCause::MissingUnit),
            (
                "h",
                DurationCause::InvalidCount {
                    text: String::new(),
                    fault: NumberFault::Syntax,
                },
            ),
            (
                "18446744073709551616s",
                DurationCause::InvalidCount {
                    text: "18446744073709551616".into(),
                    fault: NumberFault::OutOfRange,
                },
            ),
            ("2x", DurationCause::UnknownUnit("x".into())),
            ("0s", DurationCause::Zero),
            ("18446744073709551615d", DurationCause::Overflow),
        ] {
            assert_eq!(
                parse_duration(text).unwrap_err(),
                DurationFailure {
                    text: text.into(),
                    cause
                }
            );
        }
        assert_eq!(parse_duration(" 2h ").unwrap(), Duration::from_hours(2));
    }
}
