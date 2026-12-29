//! Scheduled wakeups: a five-field cron grammar, a one-shot relative
//! `after <dur>`, and the harness's own one-shot `At`, a wall-clock instant.
//!
//! The grammar is parsed here rather than taken from a `chrono`-based crate
//! that would drag a second datetime tree in beside `jiff`.
//!
//! Every occurrence is a wall-clock instant — a cron's next in the host
//! timezone, an `after`'s counted from when it was armed, an `At` as given.
//! The reaper's clock is monotonic and stops while the machine sleeps, so each
//! entry is armed toward its instant at most [`WALL_CHECK`] at a time, and
//! every wake re-reads the wall clock: after a suspend a fire is at most that
//! late, and a clock step moves it with the clock.

use crate::bus::{AgentAddress, AgentMailbox, IdleLimit, ScheduleBookError, ScheduleId};
use crate::clock;
use crate::failure::{
    CronCause, CronFailure, CronField, CronFieldCause, DecodeRefusal, DurationCause,
    DurationFailure, ScheduleFailure,
};
use crate::record::{
    Listening, Schedule, ScheduleOrigin, SideRow, Unavailable, escape_line_breaks, wakeup_text,
};
use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan, Zoned};
use ral_core::data::datum::{Datum, UnsignedInt};
use ral_core::fact::{HostCause, NumberFault};
use ral_core::process::{Deadline, Scope, arm_callback};
use ral_core::ty::Typed;
use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::time::Duration;

/// The longest the reaper sleeps toward a wall-clock instant. Its clock
/// stops while the machine sleeps, so after a wake a fire is late by at most
/// this.
const WALL_CHECK: Duration = Duration::from_mins(1);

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

/// A parsed five-field cron: one allowed-value bitmask per field, plus
/// whether a day field began with `*`, which selects the day-matching rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronSchedule {
    minute: u64, // 0..=59
    hour: u64,   // 0..=23
    dom: u64,    // 1..=31
    month: u64,  // 1..=12
    dow: u64,    // 0..=6 (Sun = 0)
    day_star: bool,
}

impl CronSchedule {
    /// Parse `minute hour dom month dow`, each field a comma list of `*`,
    /// `N`, `a-b`, `*/step`, `a-b/step`, or `N/step` (N to the field max).
    /// Month and day-of-week also accept three-letter names; day-of-week
    /// accepts `7` for Sunday.
    ///
    /// # Errors
    /// Wrong field count, or a malformed field.
    pub fn parse(expr: &str) -> Result<Self, CronFailure> {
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
            minute,
            hour,
            dom,
            month,
            dow,
            day_star: fields[2].starts_with('*') || fields[4].starts_with('*'),
        })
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
    let spec = spec.trim();
    if spec.is_empty() {
        return Err(CronFieldCause::Empty);
    }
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
    let tok = tok.trim();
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

/// A wakeup uses a recurring cron or a one-shot delay from arming time.
/// `expr` keeps the cron source text for display.
#[derive(Debug, Clone)]
pub enum Trigger {
    Cron {
        schedule: CronSchedule,
        expr: String,
    },
    After(Duration),
    /// One-shot at a wall-clock instant: armed by the harness, never asked for.
    At(Timestamp),
    /// As events come: asked for as `` `listen ``, and rung by no timer.
    Event(Box<Listening>),
}

/// A trigger the model may ask for over `exarch-schedules`: [`Trigger`]
/// without the harness's `At`, which therefore has no protocol spelling.
#[derive(Debug, Clone)]
pub enum RequestedTrigger {
    Cron {
        schedule: CronSchedule,
        expr: String,
    },
    After(Duration),
}

impl From<RequestedTrigger> for Trigger {
    fn from(asked: RequestedTrigger) -> Self {
        match asked {
            RequestedTrigger::Cron { schedule, expr } => Self::Cron { schedule, expr },
            RequestedTrigger::After(delay) => Self::After(delay),
        }
    }
}

impl Trigger {
    /// The instant of the next fire after `now`; `None` past a cron's search horizon.
    pub fn next_after(&self, now: Timestamp) -> Option<Timestamp> {
        match self {
            Self::Cron { schedule, .. } => Some(
                schedule
                    .next_after(&now.to_zoned(TimeZone::system()))?
                    .timestamp(),
            ),
            Self::After(d) => now.checked_add(*d).ok(),
            Self::At(t) => Some(*t),
            Self::Event(_) => now.checked_add(Duration::from_mins(1)).ok(),
        }
    }

    /// The source expression of a recurring trigger.
    pub fn cron(&self) -> Option<&str> {
        match self {
            Self::Cron { expr, .. } => Some(expr),
            Self::After(_) | Self::At(_) | Self::Event(_) => None,
        }
    }

    /// The trigger as text, for the `exarch-schedules` listing and the wakeup.
    pub fn describe(&self) -> String {
        match self {
            Self::Cron { expr, .. } => expr.clone(),
            Self::After(d) => format!("after {}", fmt_duration(*d)),
            Self::At(t) => format!("at {}", clock::local(*t)),
            Self::Event(on) => {
                format!("event '{}' at {}", escape_line_breaks(&on.event), on.server)
            }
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

impl std::str::FromStr for IdleLimit {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        if text.trim() == "never" {
            return Ok(Self::Never);
        }
        let refused = |why: DurationFailure| format!("{}; or `never`", why.describe());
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

impl ScheduleInfo {
    pub(crate) fn of(label: &str, schedule: &Schedule, now: Timestamp) -> Self {
        Self {
            label: label.to_string(),
            trigger: schedule.trigger.clone(),
            next_s: UnsignedInt(
                Duration::from_millis(schedule.next_unix_ms.saturating_sub(unix_ms(now))).as_secs(),
            ),
            fires: UnsignedInt(schedule.fires),
        }
    }
}

fn unix_ms(at: Timestamp) -> u64 {
    u64::try_from(at.as_millisecond()).unwrap_or_default()
}

/// The owner's timers, one per booked label: a resource made from `Schedules`.
pub struct ScheduleRegistry {
    next_id: u64,
    by_label: HashMap<String, Timer>,
}

/// Replacing a timer drops and disarms its deadline.
struct Timer {
    id: ScheduleId,
    booking: u64,
    cron: Option<CronSchedule>,
    deadline: Deadline,
}

impl Default for ScheduleRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ScheduleRegistry {
    pub fn new() -> Self {
        Self {
            next_id: 0,
            by_label: HashMap::new(),
        }
    }

    /// Commit the booking while `within` stands, and return it, before arming its timer. A
    /// provider reset can replace another.
    ///
    /// # Errors
    /// No next occurrence, an incompatible live booking, `within` over, or a recording failure.
    pub(crate) fn schedule(
        &mut self,
        (owner, within): (&AgentMailbox, &Scope),
        trigger: Trigger,
        prompt: String,
        label: String,
        origin: ScheduleOrigin,
        tail: Vec<SideRow>,
    ) -> Result<u64, ScheduleFailure> {
        let described = trigger.describe();
        let next = trigger
            .next_after(Timestamp::now())
            .ok_or_else(|| ScheduleFailure::NoFutureOccurrence(described.clone()))?;
        let next_unix_ms = unix_ms(next);
        let event = match &trigger {
            Trigger::Event(event) => Some(event.clone()),
            Trigger::Cron { .. } | Trigger::After(_) | Trigger::At(_) => None,
        };
        let schedule = Schedule {
            prompt,
            trigger: described.clone(),
            cron: trigger.cron().map(str::to_string),
            next_unix_ms,
            fires: 0,
            origin,
            event,
        };
        let booking = owner
            .schedule(&label, schedule, tail, within)
            .map_err(|why| match why {
                ScheduleBookError::Duplicate => ScheduleFailure::DuplicateLiveLabel(label.clone()),
                ScheduleBookError::Over(over) => ScheduleFailure::NotBooked(over.cause),
                ScheduleBookError::Unavailable(why) => ScheduleFailure::Recording {
                    label: Some(label.clone()),
                    trigger: Some(described.clone()),
                    cause: why.failure(),
                },
            })?;
        let cron = match trigger {
            Trigger::Cron { schedule, .. } => Some(schedule),
            Trigger::After(_) | Trigger::At(_) => None,
            Trigger::Event(_) => return Ok(booking),
        };
        self.arm(owner.address(), label, booking, cron, next_unix_ms);
        Ok(booking)
    }

    /// An absent label is a successful no-op; dropping its timer disarms it.
    pub(crate) fn unschedule(
        &mut self,
        owner: &AgentMailbox,
        label: &str,
        tail: Vec<SideRow>,
    ) -> Result<bool, Unavailable> {
        let removed = owner.unschedule(label, tail)?;
        drop(self.by_label.remove(label));
        Ok(removed)
    }

    pub(crate) fn restore(&mut self, address: &AgentAddress) -> io::Result<()> {
        let bookings = address.inspect(|view| {
            view.schedules()
                .bookings()
                .filter(|(_, _, schedule)| schedule.event.is_none())
                .map(|(label, booking, schedule)| {
                    (
                        label.to_owned(),
                        booking,
                        schedule.cron.clone(),
                        schedule.next_unix_ms,
                    )
                })
                .collect::<Vec<_>>()
        })?;
        let prepared = bookings
            .into_iter()
            .map(|(label, booking, cron, at)| {
                let cron = cron
                    .as_deref()
                    .map(CronSchedule::parse)
                    .transpose()
                    .map_err(|why| {
                        io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!(
                                "schedule {label:?} has invalid recorded cron: {}",
                                DecodeRefusal::Cron(why).describe(),
                            ),
                        )
                    })?;
                Ok((label, booking, cron, at))
            })
            .collect::<io::Result<Vec<_>>>()?;
        self.clear();
        for (label, booking, cron, at) in prepared {
            let current = address.inspect(|view| {
                view.is_live()
                    && view.schedules().booked(&label) == Some(booking)
                    && view
                        .schedules()
                        .get(&label)
                        .is_some_and(|schedule| schedule.next_unix_ms == at)
            })?;
            if current {
                self.arm(address, label, booking, cron, at);
            }
        }
        Ok(())
    }

    /// The timer rings only; the owner computes and commits its successor.
    pub(crate) fn fire(&mut self, owner: &AgentMailbox, now: Timestamp) -> Result<(), Unavailable> {
        let address = owner.address();
        let fired = owner.take_fired()?;
        let stamp = unix_ms(now);
        for (label, id) in fired {
            let Some(timer) = self.by_label.get_mut(&label).filter(|timer| timer.id == id) else {
                continue;
            };
            let booking = timer.booking;
            let schedule = address.inspect(|view| {
                let schedules = view.schedules();
                schedules.booking(&label, booking).cloned()
            })?;
            let Some(schedule) = schedule else {
                drop(self.by_label.remove(&label));
                continue;
            };
            let next = if stamp < schedule.next_unix_ms {
                Some(schedule.next_unix_ms)
            } else {
                let next = timer
                    .cron
                    .as_ref()
                    .and_then(|cron| cron.next_after(&now.to_zoned(TimeZone::system())))
                    .map(|next| unix_ms(next.timestamp()));
                let text = wakeup_text(&label, &schedule.trigger, &schedule.prompt);
                if !owner.fire_schedule(&label, booking, stamp, next, Some(text))? {
                    drop(self.by_label.remove(&label));
                    continue;
                }
                crate::crash::hit(crate::crash::Point::FireCommitted);
                next
            };
            if let Some(next) = next {
                timer.deadline = Self::arm_deadline(address, label, id, next);
            } else {
                drop(self.by_label.remove(&label));
            }
        }
        Ok(())
    }

    fn arm(
        &mut self,
        address: &AgentAddress,
        label: String,
        booking: u64,
        cron: Option<CronSchedule>,
        at: u64,
    ) {
        let id = ScheduleId::new(self.next_id);
        self.next_id = self
            .next_id
            .checked_add(1)
            .expect("runtime timer IDs exhausted");
        let deadline = Self::arm_deadline(address, label.clone(), id, at);
        drop(self.by_label.insert(
            label,
            Timer {
                id,
                booking,
                cron,
                deadline,
            },
        ));
    }

    /// A commit already retired these schedules, or the agent is ending.
    pub fn clear(&mut self) {
        self.by_label.clear();
    }

    fn arm_deadline(
        address: &AgentAddress,
        label: String,
        id: ScheduleId,
        next_unix_ms: u64,
    ) -> Deadline {
        let delay = Duration::from_millis(next_unix_ms.saturating_sub(unix_ms(Timestamp::now())))
            .min(WALL_CHECK);
        // A timer must not keep the run alive.
        let (who, run) = (Arc::clone(address.who()), Arc::downgrade(address.run()));
        arm_callback(delay, move || {
            if let Some(run) = run.upgrade() {
                AgentAddress::new(who, run).ring(label, id);
            }
        })
    }

    /// Ring the label's timer as its deadline would. A ring is not a fire: the
    /// owner fires once `now` reaches the fold's instant.
    #[cfg(test)]
    pub(crate) fn ring(&self, label: &str, address: &AgentAddress) {
        if let Some(timer) = self.by_label.get(label) {
            address.ring(label.to_string(), timer.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::UserAction;

    use crate::agent::testkit::{
        drain_one, here, host, ral_call, rows, scripted, set_provider, take_job, take_task, trunk,
        until_lines,
    };
    use crate::bus::{
        AgentIdentity, AgentLog, AgentMailbox, Command, ContextRewrite, Next, PostDetail, ReportsTo,
    };
    use crate::provider::scripted::{Reply, Script};
    use crate::record::{
        AgentId, AgentState, Cause, Commit, Control, Cursor, Forensic, JobId, Post, Record,
        SeedKind, Sender, Status, Transcript, Voice,
    };
    use jiff::civil::date;
    use ral_core::process::SessionScope;

    fn mailbox() -> (AgentMailbox, AgentLog) {
        let id = AgentId::new(0);
        let log = AgentLog::for_test(id, "test-model").unwrap();
        let journal = log.emitter().clone();
        let reports_to = ReportsTo::Human { returns: false };
        let who = AgentIdentity::new(id, "test".into(), 0, &SessionScope::default(), reports_to);
        let mailbox = AgentMailbox::new(who, journal.run().clone());
        // The mailbox replaces the fixture's live agent state.
        journal.attach().unwrap();
        (mailbox, log)
    }

    fn book(
        registry: &mut ScheduleRegistry,
        mailbox: &AgentMailbox,
        trigger: Trigger,
        label: &str,
    ) -> Result<u64, ScheduleFailure> {
        registry.schedule(
            (mailbox, &SessionScope::default()),
            trigger,
            format!("wake for {label}"),
            label.into(),
            ScheduleOrigin::Agent,
            Vec::new(),
        )
    }

    const SOON: Duration = Duration::from_hours(2);

    fn cron(expr: &str) -> Trigger {
        Trigger::Cron {
            schedule: sched(expr),
            expr: expr.into(),
        }
    }

    fn listed(mailbox: &AgentMailbox) -> Vec<ScheduleInfo> {
        let rows = mailbox.address().inspect(|view| {
            let now = Timestamp::now();
            let rows = view.schedules().iter();
            rows.map(|(label, schedule)| ScheduleInfo::of(label, schedule, now))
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
            } => text,
            other => panic!("expected a wakeup, got {other:?}"),
        }
    }

    fn remove(registry: &mut ScheduleRegistry, mailbox: &AgentMailbox, label: &str) -> bool {
        registry.unschedule(mailbox, label, Vec::new()).unwrap()
    }

    fn fire(registry: &mut ScheduleRegistry, mailbox: &AgentMailbox, now: Timestamp) {
        registry.fire(mailbox, now).unwrap();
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

    fn sched(expr: &str) -> CronSchedule {
        CronSchedule::parse(expr).unwrap()
    }

    #[test]
    fn parses_stars_lists_ranges_steps_and_names() {
        let s = sched("* * * * *");
        assert!(s.day_star);
        assert_eq!(sched("0 9 * * 1-5"), sched("0 9 * * mon-fri"));
        let half = sched("*/30 * * * *");
        assert!(bit(half.minute, 0) && bit(half.minute, 30) && !bit(half.minute, 15));
        let list = sched("0 0,12 * * *");
        assert!(bit(list.hour, 0) && bit(list.hour, 12) && !bit(list.hour, 6));
        assert_eq!(sched("0 0 1 jan *"), sched("0 0 1 1 *"));
        assert_eq!(sched("0 0 * * 7"), sched("0 0 * * 0"));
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
            assert!(CronSchedule::parse(expr).is_err(), "{expr}");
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
    fn a_label_is_booked_once_and_a_fire_before_its_instant_only_rearms() {
        let (mut mailbox, _log) = mailbox();
        let mut registry = ScheduleRegistry::new();
        let at = Trigger::At(Timestamp::now().checked_add(SOON).unwrap());
        book(&mut registry, &mailbox, at.clone(), "later").unwrap();
        let twice = book(&mut registry, &mailbox, at, "later").unwrap_err();
        assert_eq!(twice, ScheduleFailure::DuplicateLiveLabel("later".into()));
        registry.ring("later", mailbox.address());
        fire(&mut registry, &mailbox, Timestamp::now());
        assert!(mailbox.drain().front().is_none());
        let [later] = listed(&mailbox).try_into().ok().expect("one booking");
        assert_eq!(later.fires.0, 0);
        assert!(registry.by_label.contains_key("later"));
        assert!(!remove(&mut registry, &mailbox, "no-such-label"));
        assert!(remove(&mut registry, &mailbox, "later"));
        assert!(listed(&mailbox).is_empty() && registry.by_label.is_empty());
    }

    const SYNC_TIMEOUT: Duration = Duration::from_secs(5);

    fn open_job(mailbox: &mut AgentMailbox) {
        mailbox.address().say("start").unwrap();
        assert!(take_job(mailbox).is_some());
    }

    #[derive(Clone, Copy)]
    enum Terminal {
        After,
        At,
        ExhaustedCron,
    }

    /// One booking and the instant whose fire is its last.
    fn terminal(family: Terminal) -> (ScheduleRegistry, AgentMailbox, AgentLog, Timestamp) {
        let mut registry = ScheduleRegistry::new();
        let (mailbox, log) = mailbox();
        let trigger = match family {
            Terminal::After => Trigger::After(SOON),
            Terminal::At => Trigger::At(Timestamp::now().checked_add(SOON).unwrap()),
            Terminal::ExhaustedCron => cron("* * * * *"),
        };
        book(&mut registry, &mailbox, trigger, "last").unwrap();
        let now = match family {
            Terminal::ExhaustedCron => Timestamp::MAX,
            _ => next_fire(&mailbox),
        };
        (registry, mailbox, log, now)
    }

    fn next_fire(mailbox: &AgentMailbox) -> Timestamp {
        let next = mailbox
            .address()
            .inspect(|view| view.schedules().get("last").unwrap().next_unix_ms)
            .unwrap();
        Timestamp::from_millisecond(i64::try_from(next).unwrap()).unwrap()
    }

    /// Repeated rings are one fire, and the wakeup outlives its booking.
    #[test]
    fn every_terminal_family_queues_its_wakeup_before_the_job_can_settle() {
        for family in [Terminal::After, Terminal::At, Terminal::ExhaustedCron] {
            let (mut registry, mut mailbox, _log, now) = terminal(family);
            open_job(&mut mailbox);
            registry.ring("last", mailbox.address());
            registry.ring("last", mailbox.address());
            assert!(matches!(mailbox.next(), Next::Fired(_)));
            fire(&mut registry, &mailbox, now);
            assert!(registry.by_label.is_empty());
            assert!(!remove(&mut registry, &mailbox, "last"));
            let ((post, _), _) = take_job(&mut mailbox).expect("the wakeup is queued");
            assert!(matches!(post.sender, Sender::Wakeup { .. }));
            assert!(
                post.text.starts_with("[scheduled 'last'") && post.text.ends_with("wake for last")
            );
            assert!(matches!(mailbox.next(), Next::Settled { .. }));
        }
    }

    /// A ring answered after its booking went, by `/clear` or by its label's
    /// removal, writes nothing, and nor does it spend the label's next booking.
    #[test]
    fn a_stale_ring_writes_nothing_and_spares_the_labels_next_booking() {
        for clear in [false, true] {
            let (mut registry, mut mailbox, mut log, now) = terminal(Terminal::After);
            let address = mailbox.address().clone();
            if clear {
                let post = address
                    .act(UserAction::Command(Command::ContextRewrite(
                        ContextRewrite::Clear,
                    )))
                    .unwrap();
                let Next::Command { mut offered, .. } = mailbox.next() else {
                    panic!("expected the clear command")
                };
                registry.ring("last", &address);
                let cleared = offered
                    .take_by(|owner, _| owner.clear(post, &mut log, &SessionScope::default()));
                assert!(cleared.unwrap().is_some());
                drop(offered);
            } else {
                registry.ring("last", &address);
                assert!(remove(&mut registry, &mailbox, "last"));
            }
            let before = commit_count(&log);
            fire(&mut registry, &mailbox, now);
            assert!(registry.by_label.is_empty(), "the retired timer is dropped");
            assert_eq!(commit_count(&log), before);

            book(&mut registry, &mailbox, Trigger::After(SOON), "last").unwrap();
            let booked = commit_count(&log);
            address.ring("last".into(), ScheduleId::new(0));
            fire(&mut registry, &mailbox, next_fire(&mailbox));
            assert_eq!(commit_count(&log), booked);
            assert_eq!(listed(&mailbox)[0].fires.0, 0);
            registry.ring("last", &address);
            fire(&mut registry, &mailbox, next_fire(&mailbox));
            assert!(take_wakeup(&mut mailbox).contains("wake for last"));
        }
    }

    /// A due fire whose wakeup is still queued is counted, not posted, its last
    /// one included.
    #[test]
    fn recurring_publication_stays_armed_and_skips_queued_overlap() {
        let (mut registry, mut mailbox, _log, last) = terminal(Terminal::ExhaustedCron);
        let mut fire_at = |mailbox: &AgentMailbox, now| {
            registry.ring("last", mailbox.address());
            fire(&mut registry, mailbox, now);
            registry.by_label.contains_key("last")
        };
        for fires in [1, 2] {
            let due = next_fire(&mailbox);
            assert!(fire_at(&mailbox, due));
            assert_eq!(listed(&mailbox)[0].fires.0, fires);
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
        let log = &host.fleet().log;
        rows(until_lines(log, since, |commits, agents| {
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
    fn a_conversing_roots_schedule_survives_settlement_and_opens_a_job_at_rest() {
        let mut agent = trunk(false);
        // `now` rings before the owner starts; the other stays booked.
        for (label, trigger) in [
            ("now", Trigger::At(Timestamp::now())),
            ("kept", Trigger::After(SOON)),
        ] {
            book(&mut agent.body.schedules, &agent.mailbox, trigger, label).unwrap();
        }
        let script = Script::new().then(Reply::text("awake"));
        set_provider(&mut agent, scripted("test-model", script));
        let address = agent.address().clone();
        let host = host(agent);
        let since = host.fleet().log.live().begun();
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

    fn wait_for_scheduled_rest(host: &crate::host::Host) -> JobId {
        let root = AgentId::new(0);
        let log = &host.fleet().log;
        let since = log.live().begun();
        let answered =
            |r: &Record| matches!(r, Record::Transcript(Transcript::AssistantMessage { .. }));
        let commits = until_lines(log, since, |commits, agents| {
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
            let after = Trigger::After(SOON);
            book(&mut agent.body.schedules, &agent.mailbox, after, label).unwrap();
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
            .log
            .address(host.children()[0])
            .expect("a live root");
        let first_job = wait_for_scheduled_rest(&host);
        address
            .inspect(|view| {
                assert_eq!(view.mail().job(), Some(first_job));
                assert_eq!(view.schedules().iter().count(), 2);
            })
            .unwrap();
        // A due timer would race the rest; the human's post is the next input.
        let since = here(&host.fleet().log);
        host.fleet()
            .log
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
        let since = here(&host.fleet().log);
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
        log.emitter().run().written().unwrap().commit
    }

    #[test]
    fn restore_uses_fresh_runtime_ids_without_rebooking() {
        let (mut registry, mut mailbox, log, now) = terminal(Terminal::After);
        let old = registry.by_label["last"].id;
        let booking = registry.by_label["last"].booking;
        let before = commit_count(&log);
        registry.restore(mailbox.address()).unwrap();
        assert_ne!(registry.by_label["last"].id, old);
        assert_eq!(registry.by_label["last"].booking, booking);
        mailbox.address().ring("last".into(), old);
        fire(&mut registry, &mailbox, now);
        assert_eq!(commit_count(&log), before);
        registry.ring("last", mailbox.address());
        fire(&mut registry, &mailbox, now);
        assert_eq!(queued_bookings(&mailbox), [booking]);
        take_wakeup(&mut mailbox);
    }

    #[test]
    fn reset_overwrite_keeps_the_booking_not_its_timer_and_coalesces_a_due_wakeup() {
        let (mut mailbox, log) = mailbox();
        let mut registry = ScheduleRegistry::new();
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
        let reset_at = |registry: &mut ScheduleRegistry, trigger, prompt: &str| {
            let (prompt, label) = (prompt.into(), RESUME_LABEL.into());
            let origin = ScheduleOrigin::ProviderReset;
            let booked = registry.schedule(
                (&mailbox, &SessionScope::default()),
                trigger,
                prompt,
                label,
                origin,
                vec![],
            );
            booked.unwrap();
        };
        let now = Timestamp::now();
        // A recurring fixture, months off, leaves the fired booking live for the overwrite.
        let recurring = [cron("0 0 1 jan *"), cron("0 0 1 jul *")];
        let recurring = recurring
            .into_iter()
            .max_by_key(|trigger| trigger.next_after(now))
            .unwrap();
        reset_at(&mut registry, recurring, "original reset");
        let (booking, next, _) = current();
        let old_timer = registry.by_label[RESUME_LABEL].id;
        registry.ring(RESUME_LABEL, address);
        let due = Timestamp::from_millisecond(i64::try_from(next).unwrap()).unwrap();
        fire(&mut registry, &mailbox, due);
        assert_eq!((current().0, current().2), (booking, 1));
        let queued = address.queued_posts();
        assert_eq!(queued.len(), 1);

        let reset = now.checked_add(SOON).unwrap();
        reset_at(&mut registry, Trigger::At(reset), "replacement reset");
        assert_eq!(current(), (booking, unix_ms(reset), 1));
        let written = commit_count(&log);
        address.ring(RESUME_LABEL.into(), old_timer);
        fire(&mut registry, &mailbox, reset);
        assert_eq!(commit_count(&log), written, "the stale ring writes nothing");

        registry.ring(RESUME_LABEL, address);
        fire(&mut registry, &mailbox, reset);
        assert!(registry.by_label.is_empty() && listed(&mailbox).is_empty());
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
            let registry = &mut helper.body.schedules;
            book(registry, mailbox, trigger, "last").unwrap();
            registry.ring("last", mailbox.address());
            fire(registry, mailbox, next_fire(mailbox));
            assert_eq!(mailbox.address().queued_posts().len(), 1);
            let before = commit_count(&helper.body.log);
            let reply = Status::Replied(ral_core::data::FOValue::Unit);
            mailbox.deliver_report(reply.clone()).unwrap();
            assert_eq!(commit_count(&helper.body.log), before + 1);
            assert!(
                matches!(drain_one(&mut parent.mailbox), (_, Some(PostDetail::Ended { outcome, .. })) if outcome == reply)
            );
            assert_eq!(mailbox.address().queued_posts(), []);
            assert!(listed(mailbox).is_empty());
            open_job(mailbox);
            assert!(matches!(
                mailbox.next(),
                Next::Settled { stopped: false, .. }
            ));
        }
    }

    #[test]
    fn the_real_deadline_callback_only_rings_without_committing_or_posting() {
        let (mut mailbox, log) = mailbox();
        let mut registry = ScheduleRegistry::new();
        let soon = Trigger::After(Duration::from_millis(10));
        book(&mut registry, &mailbox, soon, "callback").unwrap();
        let before = commit_count(&log);
        let address = mailbox.address().clone();
        let _bound = arm_callback(SYNC_TIMEOUT, {
            let address = address.clone();
            move || drop(address.as_owner().close(Cause::Ended, None))
        });
        assert!(matches!(mailbox.next(), Next::Fired(_)));
        assert_eq!(commit_count(&log), before);
        assert_eq!(address.queued_posts(), []);
        fire(&mut registry, &mailbox, Timestamp::now());
        assert_eq!(commit_count(&log), before + 1);
        assert_eq!(address.queued_posts().len(), 1);
    }

    /// A deadline's ring waits for the run lock, writes nothing under it or
    /// after it, and is not lost.
    #[test]
    fn a_ring_blocked_by_the_run_lock_records_nothing_and_reaches_the_owner() {
        let (mut registry, mut mailbox, log, now) = terminal(Terminal::After);
        let address = mailbox.address().clone();
        let before = commit_count(&log);
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let (registry, ringing) = (&registry, &address);
            let held = address.inspect(|_| {
                scope.spawn(move || {
                    tell.send("ringing").unwrap();
                    registry.ring("last", ringing);
                    tell.send("rung").unwrap();
                });
                assert_eq!(told.recv_timeout(SYNC_TIMEOUT), Ok("ringing"));
                told.recv_timeout(Duration::from_millis(20)).is_err()
            });
            assert!(held.unwrap(), "the ring waits for the lock");
            assert_eq!(told.recv_timeout(SYNC_TIMEOUT), Ok("rung"));
        });
        assert_eq!(commit_count(&log), before);
        assert_eq!(address.queued_posts(), []);
        let _bound = arm_callback(SYNC_TIMEOUT, move || {
            drop(address.as_owner().close(Cause::Ended, None));
        });
        assert!(matches!(mailbox.next(), Next::Fired(_)));
        fire(&mut registry, &mailbox, now);
        assert_eq!(commit_count(&log), before + 1);
        take_wakeup(&mut mailbox);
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

    #[test]
    fn no_future_occurrence_keeps_the_trigger_without_committing() {
        let (mailbox, log) = mailbox();
        let mut registry = ScheduleRegistry::new();
        let before = commit_count(&log);
        let never = Trigger::After(Duration::MAX);
        let described = never.describe();
        let error = book(&mut registry, &mailbox, never, "never").unwrap_err();
        assert_eq!(error, ScheduleFailure::NoFutureOccurrence(described));
        assert!(registry.by_label.is_empty());
        assert_eq!(commit_count(&log), before);
    }
}
