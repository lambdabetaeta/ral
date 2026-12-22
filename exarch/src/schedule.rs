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

use crate::bus::{AgentAddress, ScheduleId, WeakAgentAddress};
use crate::clock;
use crate::failure::{
    CronCause, CronFailure, CronField, CronFieldCause, DecodeRefusal, DurationCause,
    DurationFailure, ScheduleFailure,
};
use crate::record::{LocalControl, NonEmpty, Presentation, Schedule, ScheduleOrigin, Unavailable};
use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan, Zoned};
use ral_core::fact::{HostCause, NumberFault};
use ral_core::process::{Deadline, arm_callback};
use std::collections::HashMap;
use std::io;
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
/// whether each day field was `*`, which selects the day-matching rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronSchedule {
    minute: u64, // 0..=59
    hour: u64,   // 0..=23
    dom: u64,    // 1..=31
    month: u64,  // 1..=12
    dow: u64,    // 0..=6 (Sun = 0)
    dom_star: bool,
    dow_star: bool,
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
            dom_star: fields[2].trim() == "*",
            dow_star: fields[4].trim() == "*",
        })
    }

    /// The next firing instant strictly after `from`, in `from`'s timezone,
    /// or `None` if the expression never fires within the search horizon.
    pub fn next_after(&self, from: &Zoned) -> Option<Zoned> {
        let tz = from.time_zone().clone();
        // Cron fires on minute boundaries; the current partial minute is past.
        let mut cand = from
            .datetime()
            .with()
            .second(0)
            .subsec_nanosecond(0)
            .build()
            .ok()?
            .checked_add(1.minute())
            .ok()?;
        for _ in 0..MAX_STEPS {
            if !self.date_matches(&cand) {
                // No time on a non-matching date can fire, so skip the day
                // rather than its 1,440 minutes — the skip `MAX_STEPS` counts on.
                cand = cand
                    .with()
                    .hour(0)
                    .minute(0)
                    .second(0)
                    .subsec_nanosecond(0)
                    .build()
                    .ok()?
                    .checked_add(1.day())
                    .ok()?;
                continue;
            }
            if self.time_matches(&cand)
                && let Ok(z) = cand.to_zoned(tz.clone())
                && z.timestamp().duration_since(from.timestamp()).as_secs() > 0
            {
                return Some(z);
            }
            cand = cand.checked_add(1.minute()).ok()?;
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
        // Vixie-cron OR semantics: with both day fields restricted, either
        // one matching is enough.
        match (self.dom_star, self.dow_star) {
            (true, true) => true,
            (false, true) => dom_ok,
            (true, false) => dow_ok,
            (false, false) => dom_ok || dow_ok,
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

/// What makes a wakeup fire: a recurring cron, or a one-shot delay from
/// arming time.  `expr` is the cron source text, kept for display.
#[derive(Debug, Clone)]
pub enum Trigger {
    Cron {
        schedule: CronSchedule,
        expr: String,
    },
    After(Duration),
    /// One-shot at a wall-clock instant: armed by the harness, never asked for.
    At(Timestamp),
}

/// A trigger the model may ask for over `exarch-schedules`: [`Trigger`]
/// without the harness's `At`, which therefore has no wire spelling.
#[derive(Debug, Clone)]
pub enum Asked {
    Cron {
        schedule: CronSchedule,
        expr: String,
    },
    After(Duration),
}

impl From<Asked> for Trigger {
    fn from(asked: Asked) -> Self {
        match asked {
            Asked::Cron { schedule, expr } => Self::Cron { schedule, expr },
            Asked::After(delay) => Self::After(delay),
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
        }
    }

    /// The source expression of a recurring trigger.
    pub fn cron(&self) -> Option<&str> {
        match self {
            Self::Cron { expr, .. } => Some(expr),
            Self::After(_) | Self::At(_) => None,
        }
    }

    /// The trigger as text, for the `exarch-schedules` listing and the wakeup.
    pub fn describe(&self) -> String {
        match self {
            Self::Cron { expr, .. } => expr.clone(),
            Self::After(d) => format!("after {}", fmt_duration(*d)),
            Self::At(t) => format!("at {}", clock::local(*t)),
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
pub struct ScheduleInfo {
    pub label: String,
    pub trigger: String,
    /// Seconds until the next fire; zero once overdue.
    pub next_s: u64,
    pub fires: u64,
}

impl ScheduleInfo {
    pub(crate) fn of(label: &str, schedule: &Schedule, now: Timestamp) -> Self {
        Self {
            label: label.to_string(),
            trigger: schedule.trigger.clone(),
            next_s: Duration::from_millis(schedule.next_unix_ms.saturating_sub(unix_ms(now)))
                .as_secs(),
            fires: schedule.fires,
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

    /// Commit the booking before arming its timer. A provider reset can replace another.
    ///
    /// # Errors
    /// No next occurrence, an incompatible live booking, or a recording failure.
    pub(crate) fn schedule(
        &mut self,
        address: &AgentAddress,
        trigger: Trigger,
        prompt: String,
        label: String,
        origin: ScheduleOrigin,
        tail: Vec<Presentation>,
    ) -> Result<(), ScheduleFailure> {
        let described = trigger.describe();
        let next = trigger
            .next_after(Timestamp::now())
            .ok_or_else(|| ScheduleFailure::NoFutureOccurrence(described.clone()))?;
        let next_unix_ms = unix_ms(next);
        let recording = |why: Unavailable| ScheduleFailure::Recording {
            label: Some(label.clone()),
            trigger: Some(described.clone()),
            cause: why.failure(),
        };
        let booking = address
            .transact(|txn| {
                let fires = match txn.schedules().get(&label) {
                    None => 0,
                    Some(current)
                        if current.origin == ScheduleOrigin::ProviderReset
                            && origin == ScheduleOrigin::ProviderReset =>
                    {
                        current.fires
                    }
                    Some(_) => return Err(ScheduleFailure::DuplicateLiveLabel(label.clone())),
                };
                let schedule = Schedule {
                    prompt,
                    trigger: described.clone(),
                    cron: trigger.cron().map(str::to_string),
                    next_unix_ms,
                    fires,
                    origin,
                };
                drop(
                    txn.commit(
                        NonEmpty::one(LocalControl::Scheduled {
                            label: label.clone(),
                            schedule,
                        }),
                        tail,
                    )
                    .map_err(recording)?,
                );
                Ok(txn
                    .schedules()
                    .booked(&label)
                    .expect("the committed schedule has a booking"))
            })
            .map_err(recording)??;
        let cron = match trigger {
            Trigger::Cron { schedule, .. } => Some(schedule),
            Trigger::After(_) | Trigger::At(_) => None,
        };
        self.arm(address, label, booking, cron, next_unix_ms);
        Ok(())
    }

    /// An absent label is a successful no-op; dropping its timer disarms it.
    pub(crate) fn unschedule(
        &mut self,
        address: &AgentAddress,
        label: &str,
        tail: Vec<Presentation>,
    ) -> Result<bool, Unavailable> {
        let removed = address.try_transact(|txn| {
            if txn.schedules().get(label).is_none() {
                return Ok(false);
            }
            drop(txn.commit(
                NonEmpty::one(LocalControl::Unscheduled {
                    label: label.to_string(),
                }),
                tail,
            )?);
            Ok(true)
        })?;
        drop(self.by_label.remove(label));
        Ok(removed)
    }

    pub(crate) fn restore(&mut self, address: &AgentAddress) -> io::Result<()> {
        let bookings = address.inspect(|view| {
            view.schedules()
                .bookings()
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
    pub(crate) fn fire(
        &mut self,
        address: &AgentAddress,
        now: Timestamp,
    ) -> Result<(), Unavailable> {
        #[allow(
            clippy::redundant_closure_for_method_calls,
            reason = "Txn is borrowed for the cell transaction"
        )]
        let rings = address.transact(|txn| txn.rung())?;
        let stamp = unix_ms(now);
        for (label, id) in rings {
            let Some(timer) = self.by_label.get_mut(&label).filter(|timer| timer.id == id) else {
                continue;
            };
            let booking = timer.booking;
            let schedule = address.inspect(|view| {
                view.schedules()
                    .get(&label)
                    .filter(|_| view.schedules().booked(&label) == Some(booking))
                    .cloned()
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
                let text = format!(
                    "[scheduled '{label}' · {}] {}",
                    schedule.trigger, schedule.prompt
                );
                if !address.try_transact(|txn| txn.fire(&label, booking, stamp, next, text))? {
                    drop(self.by_label.remove(&label));
                    continue;
                }
                #[cfg(any(test, feature = "test-util"))]
                crate::crash::hit(crate::crash::Point::FireCommitted);
                next
            };
            if let Some(next) = next {
                timer.deadline = Self::arm_deadline(address.weak(), label, id, next);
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
        let deadline = Self::arm_deadline(address.weak(), label.clone(), id, at);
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
        address: WeakAgentAddress,
        label: String,
        id: ScheduleId,
        next_unix_ms: u64,
    ) -> Deadline {
        let delay = Duration::from_millis(next_unix_ms.saturating_sub(unix_ms(Timestamp::now())))
            .min(WALL_CHECK);
        arm_callback(delay, move || {
            if let Some(address) = address.upgrade() {
                address.ring(label, id);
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

    use crate::agent::testkit::{
        drain_one, host, ral_call, scripted, set_provider, take_job, take_task, trunk,
    };
    use crate::bus::{
        Admission, AgentIdentity, AgentLog, AgentMailbox, Command, Input, Next, Rewrite, Signal,
        Unit, commits, stage,
    };
    use crate::provider::scripted::{Reply, Script};
    use crate::record::{
        AgentId, AgentState, Cause, Commit, Control, Forensic, JobId, Record, SeedKind, Sender,
        Status, Transcript, Transient, Voice,
    };
    use jiff::civil::date;
    use ral_core::process::SessionScope;
    use std::sync::Arc;
    use std::time::Instant;

    fn mailbox() -> (AgentMailbox, AgentLog) {
        let id = AgentId::new(0);
        let (log, control) = AgentLog::for_test(id, "test-model").unwrap();
        let home = SessionScope::default().child();
        let journal = log.seam().clone();
        (
            AgentMailbox::new(
                AgentIdentity {
                    id,
                    name: "test".into(),
                    started: Instant::now(),
                    parent: None,
                    fuel: 0,
                    home,
                    admission: Admission::Free,
                    returns: false,
                    journal,
                    barrier: Arc::default(),
                },
                control,
                None,
            ),
            log,
        )
    }

    fn book(
        registry: &mut ScheduleRegistry,
        mailbox: &AgentMailbox,
        trigger: Trigger,
        prompt: &str,
        label: &str,
        origin: ScheduleOrigin,
    ) -> Result<(), ScheduleFailure> {
        registry.schedule(
            mailbox.address(),
            trigger,
            prompt.into(),
            label.into(),
            origin,
            Vec::new(),
        )
    }

    fn listed(mailbox: &AgentMailbox) -> Vec<ScheduleInfo> {
        mailbox
            .address()
            .inspect(|view| {
                let now = Timestamp::now();
                view.schedules()
                    .iter()
                    .map(|(label, schedule)| ScheduleInfo::of(label, schedule, now))
                    .collect()
            })
            .unwrap()
    }

    fn remove(registry: &mut ScheduleRegistry, mailbox: &AgentMailbox, label: &str) -> bool {
        registry
            .unschedule(mailbox.address(), label, Vec::new())
            .unwrap()
    }

    fn fire(registry: &mut ScheduleRegistry, mailbox: &AgentMailbox, now: Timestamp) {
        registry.fire(mailbox.address(), now).unwrap();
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
    fn rejects_wrong_field_count() {
        assert!(CronSchedule::parse("* * * *").is_err());
        assert!(CronSchedule::parse("0 9 * * 1-5 extra").is_err());
    }

    #[test]
    fn parses_stars_lists_ranges_steps_and_names() {
        let s = sched("* * * * *");
        assert!(s.dom_star && s.dow_star);
        assert_eq!(sched("0 9 * * 1-5"), sched("0 9 * * mon-fri"));
        let half = sched("*/30 * * * *");
        assert!(bit(half.minute, 0) && bit(half.minute, 30) && !bit(half.minute, 15));
        let list = sched("0 0,12 * * *");
        assert!(bit(list.hour, 0) && bit(list.hour, 12) && !bit(list.hour, 6));
        assert_eq!(sched("0 0 1 jan *"), sched("0 0 1 1 *"));
        assert_eq!(sched("0 0 * * 7"), sched("0 0 * * 0"));
    }

    #[test]
    fn rejects_out_of_range_and_bad_steps() {
        assert!(CronSchedule::parse("60 * * * *").is_err());
        assert!(CronSchedule::parse("* 24 * * *").is_err());
        assert!(CronSchedule::parse("* * 32 * *").is_err());
        assert!(CronSchedule::parse("* * * 13 *").is_err());
        assert!(CronSchedule::parse("*/0 * * * *").is_err());
        assert!(CronSchedule::parse("5-1 * * * *").is_err());
    }

    #[test]
    fn oversized_step_does_not_overflow() {
        // A step wider than the field must not overflow the u8 increment:
        // the walk sets the low bound, then stops.
        let s = sched("59/200 * * * *");
        assert!(bit(s.minute, 59) && !bit(s.minute, 0));
        let s = sched("*/200 * * * *");
        assert!(bit(s.minute, 0) && !bit(s.minute, 59));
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
        let table = [
            // Daily; Saturday 2026-06-20 skips to Monday; within the hour.
            ("0 3 * * *", utc(2026, 6, 20, 10, 0), utc(2026, 6, 21, 3, 0)),
            (
                "0 9 * * 1-5",
                utc(2026, 6, 20, 10, 0),
                utc(2026, 6, 22, 9, 0),
            ),
            (
                "*/30 * * * *",
                utc(2026, 6, 20, 10, 5),
                utc(2026, 6, 20, 10, 30),
            ),
            // Strictly after: a `from` on a matching minute does not match itself.
            ("0 3 * * *", utc(2026, 6, 20, 3, 0), utc(2026, 6, 21, 3, 0)),
            ("0 3 * * *", utc(2026, 6, 20, 2, 59), utc(2026, 6, 20, 3, 0)),
            // Month, year and leap-day rollover.
            ("0 0 1 * *", utc(2026, 6, 20, 0, 0), utc(2026, 7, 1, 0, 0)),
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
            (
                "0 0 * * mon-fri/2",
                utc(2026, 6, 22, 0, 0),
                utc(2026, 6, 24, 0, 0),
            ),
        ];
        for (expr, from, want) in table {
            let got = sched(expr).next_after(&from).unwrap();
            assert_eq!(got.datetime(), want.datetime(), "`{expr}` after {from}");
        }
    }

    /// With both day fields restricted a day matches on either; the 13th
    /// and every Friday.
    #[test]
    fn restricted_day_fields_fire_on_either() {
        let mut at = utc(2026, 6, 1, 0, 0);
        let mut days = Vec::new();
        for _ in 0..4 {
            at = sched("0 0 13 * fri").next_after(&at).unwrap();
            days.push(at.day());
        }
        assert_eq!(days, [5, 12, 13, 19]);
    }

    /// A lone restricted day field is not widened by the starred one.
    #[test]
    fn a_starred_day_field_defers_to_the_restricted_one() {
        let at = utc(2026, 6, 14, 0, 0);
        assert_eq!(sched("0 0 13 * *").next_after(&at).unwrap().month(), 7);
        assert_eq!(sched("0 0 * * fri").next_after(&at).unwrap().day(), 19);
    }

    #[test]
    fn impossible_cron_returns_none() {
        // Feb 30 parses, but no date bears it.
        let from = date(2026, 1, 1)
            .at(0, 0, 0, 0)
            .to_zoned(jiff::tz::TimeZone::UTC)
            .unwrap();
        assert!(sched("0 0 30 2 *").next_after(&from).is_none());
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
    fn schedule_rejects_a_label_already_borne_by_a_live_schedule() {
        let mut reg = ScheduleRegistry::new();
        let (mailbox, _log) = mailbox();
        book(
            &mut reg,
            &mailbox,
            Trigger::After(Duration::from_mins(1)),
            "x",
            "nightly",
            ScheduleOrigin::Agent,
        )
        .unwrap();
        let err = book(
            &mut reg,
            &mailbox,
            Trigger::After(Duration::from_mins(1)),
            "y",
            "nightly",
            ScheduleOrigin::Agent,
        )
        .expect_err("a duplicate label must be refused");
        assert_eq!(err, ScheduleFailure::DuplicateLiveLabel("nightly".into()));
        assert_eq!(listed(&mailbox).len(), 1);
    }

    #[test]
    fn unschedule_by_label_removes_the_match_and_is_a_noop_otherwise() {
        let mut reg = ScheduleRegistry::new();
        let (mailbox, _log) = mailbox();
        book(
            &mut reg,
            &mailbox,
            Trigger::After(Duration::from_mins(1)),
            "x",
            "nightly",
            ScheduleOrigin::Agent,
        )
        .unwrap();
        assert!(!remove(&mut reg, &mailbox, "no-such-label"));
        assert!(remove(&mut reg, &mailbox, "nightly"));
        assert!(listed(&mailbox).is_empty());
        assert!(!remove(&mut reg, &mailbox, "nightly"));
    }

    #[test]
    fn after_fires_once_then_is_removed() {
        let mut reg = ScheduleRegistry::new();
        let (mut mailbox, _log) = mailbox();
        book(
            &mut reg,
            &mailbox,
            Trigger::After(Duration::from_millis(10)),
            "ping",
            "ping",
            ScheduleOrigin::Agent,
        )
        .unwrap();
        assert!(matches!(mailbox.next_with(QUIET, |_| None), Next::Rung));
        fire(&mut reg, &mailbox, Timestamp::now());
        let Input::Wakeup { text, .. } = drain_one(&mut mailbox) else {
            panic!("exactly one tagged wakeup must be delivered");
        };
        assert!(text.contains("ping"), "delivered the prompt: {text}");
        assert!(text.starts_with("[scheduled"), "marked wakeup: {text}");
        assert!(listed(&mailbox).is_empty());
        assert!(reg.by_label.is_empty());
    }

    #[test]
    fn a_fire_before_its_instant_rearms_and_posts_nothing() {
        let mut reg = ScheduleRegistry::new();
        let (mut mailbox, _log) = mailbox();
        let at = Timestamp::now()
            .checked_add(Duration::from_hours(1))
            .unwrap();
        book(
            &mut reg,
            &mailbox,
            Trigger::At(at),
            "later",
            "later",
            ScheduleOrigin::Agent,
        )
        .unwrap();
        reg.ring("later", mailbox.address());
        fire(&mut reg, &mailbox, Timestamp::now());
        assert!(mailbox.drain().front().is_none());
        let live = listed(&mailbox);
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].fires, 0);
    }

    #[test]
    fn list_reports_the_time_remaining() {
        let mut reg = ScheduleRegistry::new();
        let (mailbox, _log) = mailbox();
        book(
            &mut reg,
            &mailbox,
            Trigger::After(Duration::from_hours(2)),
            "x",
            "x",
            ScheduleOrigin::Agent,
        )
        .unwrap();
        let next_in = Duration::from_secs(listed(&mailbox)[0].next_s);
        assert!(
            next_in > Duration::from_mins(119) && next_in <= Duration::from_hours(2),
            "got {next_in:?}"
        );
    }

    const SYNC_TIMEOUT: Duration = Duration::from_secs(5);
    const QUIET: bool = false;

    fn close(mailbox: &AgentMailbox) {
        mailbox
            .address()
            .close(Cause::Ended, None, |_| None)
            .unwrap();
    }

    fn clear_with_ring(
        mailbox: &mut AgentMailbox,
        log: &mut AgentLog,
        registry: &ScheduleRegistry,
    ) {
        let address = mailbox.address().clone();
        let post = address.command(Command::Rewrite(Rewrite::Clear)).unwrap();
        let Next::Hand(hand) = mailbox.next_with(QUIET, |_| None) else {
            panic!("expected clear command")
        };
        assert!(matches!(hand.front(), Some(Unit::Command(id, _)) if *id == post));
        registry.ring("last", &address);
        assert!(address.clear(post, |_| None, log).unwrap().is_some());
    }

    fn open_job(mailbox: &mut AgentMailbox) {
        mailbox.address().steer("start".into(), None).unwrap();
        assert!(matches!(
            take_job(mailbox, QUIET),
            Some((Input::Human { .. }, _))
        ));
    }

    #[derive(Clone, Copy)]
    enum Terminal {
        After,
        At,
        ExhaustedCron,
    }

    fn terminal(family: Terminal) -> (ScheduleRegistry, AgentMailbox, AgentLog, Timestamp) {
        let mut registry = ScheduleRegistry::new();
        let (mailbox, log) = mailbox();
        let future = Timestamp::now()
            .checked_add(Duration::from_hours(2))
            .unwrap();
        let trigger = match family {
            Terminal::After => Trigger::After(Duration::from_hours(2)),
            Terminal::At => Trigger::At(future),
            Terminal::ExhaustedCron => Trigger::Cron {
                schedule: sched("* * * * *"),
                expr: "* * * * *".into(),
            },
        };
        book(
            &mut registry,
            &mailbox,
            trigger,
            "last wakeup",
            "last",
            ScheduleOrigin::Agent,
        )
        .unwrap();
        let now = if matches!(family, Terminal::ExhaustedCron) {
            Timestamp::MAX
        } else {
            next_fire(&mailbox)
        };
        if matches!(family, Terminal::ExhaustedCron) {
            assert!(
                registry.by_label["last"]
                    .cron
                    .as_ref()
                    .unwrap()
                    .next_after(&now.to_zoned(TimeZone::system()))
                    .is_none()
            );
        }
        (registry, mailbox, log, now)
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
        for family in [Terminal::After, Terminal::At, Terminal::ExhaustedCron] {
            let (mut registry, mut mailbox, _log, now) = terminal(family);
            open_job(&mut mailbox);
            registry.ring("last", mailbox.address());
            assert!(matches!(mailbox.next_with(QUIET, |_| None), Next::Rung));
            fire(&mut registry, &mailbox, now);
            assert!(matches!(take_job(&mut mailbox, QUIET),
                Some((Input::Wakeup { text, .. }, _)) if text.contains("last wakeup")
            ));
            assert!(registry.by_label.is_empty());
            assert!(matches!(
                mailbox.next_with(QUIET, |_| None),
                Next::Settled { .. }
            ));
        }
    }

    #[test]
    fn clear_before_answering_a_ring_suppresses_the_old_id_and_keeps_the_new_one() {
        let (mut registry, mut mailbox, mut log, now) = terminal(Terminal::After);
        clear_with_ring(&mut mailbox, &mut log, &registry);
        registry.clear();
        book(
            &mut registry,
            &mailbox,
            Trigger::After(Duration::from_hours(2)),
            "new task",
            "last",
            ScheduleOrigin::Agent,
        )
        .unwrap();
        fire(&mut registry, &mailbox, now);
        assert!(mailbox.drain().front().is_none());
        assert_eq!(registry.by_label.len(), 1);
        assert_eq!(registry.by_label["last"].id, ScheduleId::new(1));
        assert_eq!(listed(&mailbox).len(), 1);
    }

    #[test]
    fn unschedule_before_answering_a_ring_suppresses_publication() {
        let (mut registry, mut mailbox, _log, now) = terminal(Terminal::After);
        registry.ring("last", mailbox.address());
        assert!(remove(&mut registry, &mailbox, "last"));
        fire(&mut registry, &mailbox, now);
        assert!(mailbox.drain().front().is_none());
        assert!(registry.by_label.is_empty());
    }

    #[test]
    fn unschedule_after_publication_does_not_recall_the_queued_wakeup() {
        let (mut registry, mut mailbox, _log, now) = terminal(Terminal::After);
        registry.ring("last", mailbox.address());
        fire(&mut registry, &mailbox, now);
        assert!(!remove(&mut registry, &mailbox, "last"));
        assert!(matches!(drain_one(&mut mailbox),
            Input::Wakeup { text, .. } if text.contains("last wakeup")
        ));
    }

    #[test]
    fn a_terminal_overlap_retires_without_posting_a_second_wakeup() {
        let (mut registry, mut mailbox, _log, terminal) = terminal(Terminal::ExhaustedCron);
        registry.ring("last", mailbox.address());
        fire(&mut registry, &mailbox, next_fire(&mailbox));
        let queued = mailbox.address().queued_posts();
        registry.ring("last", mailbox.address());
        fire(&mut registry, &mailbox, terminal);
        assert!(registry.by_label.is_empty());
        assert_eq!(mailbox.address().queued_posts(), queued);
        assert!(matches!(drain_one(&mut mailbox), Input::Wakeup { .. }));
    }

    #[test]
    fn repeated_terminal_rings_publish_only_one_wakeup() {
        let (mut registry, mut mailbox, _log, now) = terminal(Terminal::After);
        registry.ring("last", mailbox.address());
        registry.ring("last", mailbox.address());
        fire(&mut registry, &mailbox, now);
        assert!(registry.by_label.is_empty());
        assert!(matches!(drain_one(&mut mailbox), Input::Wakeup { .. }));
    }

    #[test]
    fn recurring_publication_stays_armed_and_skips_queued_overlap() {
        let (mut registry, mut mailbox, _log, _) = terminal(Terminal::ExhaustedCron);
        let now = next_fire(&mailbox);
        registry.ring("last", mailbox.address());
        fire(&mut registry, &mailbox, now);
        assert!(!registry.by_label.is_empty());
        let next = next_fire(&mailbox);
        registry.ring("last", mailbox.address());
        fire(&mut registry, &mailbox, next);
        assert_eq!(listed(&mailbox)[0].fires, 2);
        assert!(matches!(drain_one(&mut mailbox), Input::Wakeup { .. }));
        assert!(!registry.by_label.is_empty());
        let next = next_fire(&mailbox);
        registry.ring("last", mailbox.address());
        fire(&mut registry, &mailbox, next);
        assert_eq!(listed(&mailbox)[0].fires, 3);
        assert!(matches!(drain_one(&mut mailbox), Input::Wakeup { .. }));
    }

    #[test]
    fn a_recurring_ring_for_an_ended_life_posts_nothing_and_the_owner_drops_its_timer() {
        let (mut registry, mut mailbox, _log, now) = terminal(Terminal::ExhaustedCron);
        close(&mailbox);
        registry.ring("last", mailbox.address());
        fire(&mut registry, &mailbox, now);
        assert!(mailbox.drain().front().is_none());
        registry.clear();
        assert!(registry.by_label.is_empty());
    }

    #[test]
    fn a_root_seal_refuses_a_due_ring_before_cancelling_its_scope() {
        let (mut registry, mailbox, log, now) = terminal(Terminal::After);
        let address = mailbox.address();
        let seam = log.seam();
        let run = seam.run();
        let written = run.written().unwrap();
        registry.ring("last", address);
        run.seal_root(address.id(), Cause::Cancelled);
        assert!(!address.home().is_cancelled());
        assert!(matches!(
            registry.fire(address, now),
            Err(Unavailable::Ended)
        ));
        assert_eq!(run.written().unwrap(), written);
        assert_eq!(address.queued_posts(), [] as [crate::record::PostId; 0]);
        assert_eq!(
            listed(&mailbox).len(),
            1,
            "a cut does not retire bookings on disk"
        );
    }

    #[test]
    fn a_scheduled_job_can_end_before_the_owner_answers_its_ring() {
        let (mut registry, mut mailbox, _log, now) = terminal(Terminal::After);
        open_job(&mut mailbox);
        registry.ring("last", mailbox.address());
        close(&mailbox);
        assert!(matches!(mailbox.next_with(QUIET, |_| None), Next::Ended));
        registry.clear();
        fire(&mut registry, &mailbox, now);
        assert!(mailbox.drain().front().is_none());
        assert!(registry.by_label.is_empty());
    }

    fn job_records(host: &crate::host::Host) -> Vec<Record> {
        let mut records = Vec::new();
        loop {
            match host
                .feed()
                .recv_timeout(SYNC_TIMEOUT)
                .expect("the job must settle")
            {
                Signal::Commit(line) => {
                    records.extend(
                        line.into_iter()
                            .flat_map(Commit::into_records)
                            .map(crate::record::Recorded::into_value),
                    );
                    if records
                        .iter()
                        .any(|row| matches!(row, Record::Control(Control::JobSettled { .. })))
                    {
                        return records;
                    }
                }
                Signal::Transient(_, Transient::Died { .. } | Transient::Fault { .. }) => {
                    panic!("the root must stay live until its job settles");
                }
                _ => {}
            }
        }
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
            ("kept", Trigger::After(Duration::from_hours(2))),
        ] {
            book(
                &mut agent.body.schedules,
                &agent.mailbox,
                trigger,
                "wake from rest",
                label,
                ScheduleOrigin::Agent,
            )
            .unwrap();
        }
        set_provider(
            &mut agent,
            scripted("test-model", Script::new().then(Reply::text("awake"))),
        );
        let host = host(agent);
        let address = host
            .fleet()
            .registry
            .get(host.children()[0])
            .expect("a live root");
        let records = job_records(&host);
        assert!(records.iter().any(|record| matches!(record,
            Record::Transcript(Transcript::UserPrompt { voice: Voice::Wakeup, text, .. })
                if text.contains("wake from rest")
        )));
        assert_eq!(
            address
                .inspect(|view| view
                    .schedules()
                    .iter()
                    .map(|(label, _)| label.to_string())
                    .collect::<Vec<_>>())
                .unwrap(),
            ["kept"],
            "conversation schedules outlive their job"
        );
        assert!(address.inspect(|view| view.mail().job().is_none()).unwrap());
        assert_eq!(host.end(), [] as [String; 0]);
    }

    fn wait_for_scheduled_rest(host: &crate::host::Host) -> JobId {
        let mut first_job = None;
        loop {
            match host
                .feed()
                .recv_timeout(SYNC_TIMEOUT)
                .expect("the agent must wait for its schedule")
            {
                Signal::Commit(line) => {
                    for recorded in line.iter().flat_map(crate::record::Commit::records) {
                        match recorded.value() {
                            Record::Control(Control::JobOpened) => {
                                assert!(
                                    first_job
                                        .replace(JobId::from(recorded.locus().seq().commit()))
                                        .is_none()
                                );
                            }
                            Record::Forensic(Forensic::Error { .. } | Forensic::Nudge { .. }) => {
                                panic!("an armed schedule must not produce errors or nudges");
                            }
                            Record::Control(
                                Control::JobSettled { .. } | Control::Status { .. },
                            ) => {
                                panic!("an armed schedule must keep the returning job open");
                            }
                            _ => {}
                        }
                    }
                }
                Signal::Transient(_, Transient::State(AgentState::Ready))
                    if first_job.is_some() =>
                {
                    break;
                }
                Signal::Transient(_, Transient::Died { .. } | Transient::Fault { .. }) => {
                    panic!("the scheduled root must stay live")
                }
                _ => {}
            }
        }
        first_job.expect("the human prompt opened a job")
    }

    #[test]
    fn a_returning_roots_schedule_holds_its_job_but_a_root_reply_preserves_bookings() {
        let mut agent = trunk(true);
        for label in ["armed", "still armed"] {
            book(
                &mut agent.body.schedules,
                &agent.mailbox,
                Trigger::After(Duration::from_hours(2)),
                "never due",
                label,
                ScheduleOrigin::Agent,
            )
            .unwrap();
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
        stage(vec![(
            agent.address().clone(),
            SeedKind::Prompt,
            "start".into(),
        )])
        .unwrap();
        let host = host(agent);
        let address = host
            .fleet()
            .registry
            .get(host.children()[0])
            .expect("a live root");
        let first_job = wait_for_scheduled_rest(&host);
        address
            .inspect(|view| {
                assert_eq!(view.mail().job(), Some(first_job));
                assert_eq!(view.schedules().iter().count(), 2);
            })
            .unwrap();
        // A due timer would race the rest; the human's post is the next input.
        host.port()
            .submit(host.children()[0], "reply now".into(), None)
            .unwrap();
        let records = job_records(&host);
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
        stage(vec![(address, SeedKind::Prompt, "fresh prompt".into())]).unwrap();
        let fresh = job_records(&host);
        assert_ne!(settled_job(&fresh), first_job);
        assert!(fresh.iter().any(|record| matches!(record,
            Record::Control(Control::Status { status: Status::Replied(value) })
                if value == &ral_core::data::FOValue::String { value: "fresh".into() }
        )));
        assert_eq!(host.end(), [] as [String; 0]);
    }

    #[test]
    fn a_ring_from_before_clear_posts_nothing_and_opens_no_job() {
        let mut agent = trunk(false);
        let address = agent.address().clone();
        book(
            &mut agent.body.schedules,
            &agent.mailbox,
            Trigger::After(Duration::from_hours(2)),
            "stale wakeup",
            "old",
            ScheduleOrigin::Agent,
        )
        .unwrap();
        let stale = agent.body.schedules.by_label["old"].id;
        agent.clear().expect("a test engine can clear");
        address.ring("old".into(), stale);
        agent
            .body
            .schedules
            .fire(&address, Timestamp::now())
            .unwrap();
        address.steer("fresh prompt".into(), None).unwrap();
        set_provider(
            &mut agent,
            scripted(
                "test-model",
                Script::new().then(Reply::text("fresh answer")),
            ),
        );
        let host = host(agent);
        let records = job_records(&host);
        settled_job(&records);
        let prompts: Vec<_> = records
            .iter()
            .filter_map(|record| match record {
                Record::Transcript(Transcript::UserPrompt { text, voice, .. }) => {
                    Some((text.as_str(), *voice))
                }
                _ => None,
            })
            .collect();
        assert_eq!(prompts, [("fresh prompt", Voice::Human)]);
        assert_eq!(host.end(), [] as [String; 0]);
    }

    /// Physical lines: a line may show its agent no rows.
    fn commit_count(log: &AgentLog) -> u64 {
        log.seam().run().written().unwrap().commit
    }

    #[test]
    fn restore_uses_fresh_runtime_ids_without_rebooking() {
        let (mut registry, mut mailbox, log, now) = terminal(Terminal::After);
        let old = registry.by_label["last"].id;
        let booking = registry.by_label["last"].booking;
        let before = commit_count(&log);
        registry.restore(mailbox.address()).unwrap();
        assert!(registry.by_label["last"].id.get() > old.get());
        assert_eq!(registry.by_label["last"].booking, booking);
        assert_eq!(commit_count(&log), before);
        mailbox.address().ring("last".into(), old);
        fire(&mut registry, &mailbox, now);
        assert_eq!(commit_count(&log), before);
        registry.ring("last", mailbox.address());
        fire(&mut registry, &mailbox, now);
        assert_eq!(queued_bookings(&mailbox), [booking]);
        assert!(matches!(drain_one(&mut mailbox), Input::Wakeup { .. }));
    }

    #[test]
    fn a_removed_then_readded_label_ignores_its_old_ring_without_a_commit() {
        let (mut registry, mut mailbox, log, _) = terminal(Terminal::After);
        registry.ring("last", mailbox.address());
        assert!(remove(&mut registry, &mailbox, "last"));
        book(
            &mut registry,
            &mailbox,
            Trigger::After(Duration::from_hours(2)),
            "replacement",
            "last",
            ScheduleOrigin::Agent,
        )
        .unwrap();
        let before = commit_count(&log);
        fire(&mut registry, &mailbox, next_fire(&mailbox));
        assert_eq!(commit_count(&log), before);
        assert_eq!(
            mailbox.address().queued_posts(),
            Vec::<crate::record::PostId>::new()
        );
        assert_eq!(listed(&mailbox)[0].fires, 0);
        registry.ring("last", mailbox.address());
        fire(&mut registry, &mailbox, next_fire(&mailbox));
        assert!(matches!(drain_one(&mut mailbox),
            Input::Wakeup { text, .. } if text.contains("replacement")
        ));
    }

    #[test]
    fn reset_overwrite_keeps_the_booking_not_its_timer_and_coalesces_a_due_wakeup() {
        let (mut mailbox, log) = mailbox();
        let mut registry = ScheduleRegistry::new();
        let address = mailbox.address();
        let current = || {
            address
                .inspect(|view| {
                    let schedules = view.schedules();
                    let schedule = schedules.get(RESUME_LABEL).unwrap();
                    (
                        schedules.booked(RESUME_LABEL).unwrap(),
                        schedule.next_unix_ms,
                        schedule.fires,
                    )
                })
                .unwrap()
        };
        let now = Timestamp::now();
        // A recurring fixture leaves the fired booking live for the overwrite.
        let recurring = ["0 0 1 jan *", "0 0 1 jul *"]
            .into_iter()
            .map(|expr| Trigger::Cron {
                schedule: sched(expr),
                expr: expr.into(),
            })
            .max_by_key(|trigger| trigger.next_after(now))
            .unwrap();
        let reset_booking = |registry: &mut ScheduleRegistry, trigger, prompt| {
            book(
                registry,
                &mailbox,
                trigger,
                prompt,
                RESUME_LABEL,
                ScheduleOrigin::ProviderReset,
            )
            .unwrap();
        };
        reset_booking(&mut registry, recurring, "original reset");
        let (booking, next, _) = current();
        let old_timer = registry.by_label[RESUME_LABEL].id;
        registry.ring(RESUME_LABEL, address);
        let due = Timestamp::from_millisecond(i64::try_from(next).unwrap()).unwrap();
        fire(&mut registry, &mailbox, due);
        let (rearmed, _, fires) = current();
        assert_eq!((rearmed, fires), (booking, 1));
        let [queued]: [_; 1] = address.queued_posts().try_into().unwrap();

        let reset = now.checked_add(Duration::from_hours(2)).unwrap();
        reset_booking(&mut registry, Trigger::At(reset), "replacement reset");
        assert_eq!(current(), (booking, unix_ms(reset), 1));
        assert_ne!(registry.by_label[RESUME_LABEL].id, old_timer);
        let written = commit_count(&log);
        address.ring(RESUME_LABEL.into(), old_timer);
        fire(&mut registry, &mailbox, reset);
        assert_eq!(commit_count(&log), written, "the stale ring writes nothing");
        assert_eq!(address.queued_posts(), [queued]);

        registry.ring(RESUME_LABEL, address);
        fire(&mut registry, &mailbox, reset);
        assert!(registry.by_label.is_empty());
        assert!(listed(&mailbox).is_empty());
        assert_eq!(address.queued_posts(), [queued]);
        assert_eq!(queued_bookings(&mailbox), [booking]);
        assert!(matches!(drain_one(&mut mailbox), Input::Wakeup { text }
            if text.ends_with("original reset")));
    }

    #[test]
    fn rings_retired_by_clear_are_noops_and_drop_their_timers() {
        let (mut registry, mut mailbox, mut log, now) = terminal(Terminal::After);
        clear_with_ring(&mut mailbox, &mut log, &registry);
        let before = commit_count(&log);
        fire(&mut registry, &mailbox, now);
        assert_eq!(commit_count(&log), before);
        assert_eq!(mailbox.address().queued_posts(), []);
        assert!(registry.by_label.is_empty());
        assert!(listed(&mailbox).is_empty());
    }

    #[test]
    fn report_withdraws_a_queued_recurring_or_already_retired_one_shot_wakeup() {
        for family in [Terminal::After, Terminal::ExhaustedCron] {
            let mut parent = trunk(false);
            let mut helper = parent.fresh_child_named("scheduled-helper").unwrap();
            let address = helper.address().clone();
            let mailbox = &mut helper.mailbox;
            take_task(mailbox);
            let body = &mut helper.body;
            let log = &body.log;
            let registry = &mut body.schedules;
            let trigger = if matches!(family, Terminal::After) {
                Trigger::After(Duration::from_hours(2))
            } else {
                Trigger::Cron {
                    schedule: sched("* * * * *"),
                    expr: "* * * * *".into(),
                }
            };
            book(
                registry,
                mailbox,
                trigger,
                "withdraw on report",
                "last",
                ScheduleOrigin::Agent,
            )
            .unwrap();
            let now = next_fire(mailbox);
            registry.ring("last", mailbox.address());
            fire(registry, mailbox, now);
            let queued = mailbox.address().queued_posts();
            assert_eq!(queued.len(), 1);
            assert_eq!(
                registry.by_label.is_empty(),
                matches!(family, Terminal::After)
            );
            let before = commit_count(log);
            address
                .deliver_report(Status::Replied(ral_core::data::FOValue::Unit))
                .unwrap();
            assert_eq!(commit_count(log), before + 1);
            assert!(matches!(
                drain_one(&mut parent.mailbox),
                Input::Child {
                    status: Status::Replied(ral_core::data::FOValue::Unit),
                    ..
                }
            ));
            let commits = commits(log.seam());
            let last = commits.last().unwrap();
            assert!(matches!(
                last.records().first.value(),
                Record::Control(Control::Status {
                    status: Status::Replied(ral_core::data::FOValue::Unit)
                })
            ));
            assert_eq!(last.records().iter().count(), 1);
            mailbox
                .address()
                .inspect(|view| {
                    assert!(queued.iter().all(|&id| view.mail().post(id).is_none()));
                    assert!(view.schedules().is_empty());
                })
                .unwrap();
            assert_eq!(
                mailbox.address().queued_posts(),
                Vec::<crate::record::PostId>::new()
            );
            registry.clear();
            open_job(mailbox);
            assert!(matches!(
                mailbox.next_with(QUIET, |_| None),
                Next::Settled { stopped: false, .. }
            ));
        }
    }

    #[test]
    fn a_ring_blocked_by_the_cell_records_nothing_and_only_the_owner_fires() {
        let (mut registry, mut mailbox, log, now) = terminal(Terminal::After);
        let address = mailbox.address().clone();
        let before = commit_count(&log);
        let (started, start) = std::sync::mpsc::channel();
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            mailbox
                .transact(|_| {
                    let registry = &registry;
                    let address = &address;
                    scope.spawn(move || {
                        started.send(()).unwrap();
                        registry.ring("last", address);
                        done.send(()).unwrap();
                    });
                    start.recv_timeout(SYNC_TIMEOUT).unwrap();
                    assert!(matches!(
                        finished.recv_timeout(Duration::from_millis(20)),
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                    ));
                    assert_eq!(commit_count(&log), before);
                })
                .unwrap();
            finished.recv_timeout(SYNC_TIMEOUT).unwrap();
        });
        assert_eq!(commit_count(&log), before);
        assert_eq!(address.queued_posts(), Vec::<crate::record::PostId>::new());
        assert!(matches!(mailbox.next_with(QUIET, |_| None), Next::Rung));
        fire(&mut registry, &mailbox, now);
        assert_eq!(commit_count(&log), before + 1);
        assert_eq!(address.queued_posts().len(), 1);
    }

    #[test]
    fn the_real_deadline_callback_only_rings_without_committing_or_posting() {
        let (mut mailbox, log) = mailbox();
        let mut registry = ScheduleRegistry::new();
        book(
            &mut registry,
            &mailbox,
            Trigger::After(Duration::from_millis(10)),
            "callback",
            "callback",
            ScheduleOrigin::Agent,
        )
        .unwrap();
        let before = commit_count(&log);
        let address = mailbox.address().clone();
        let (done, finished) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let rung = matches!(mailbox.next_with(QUIET, |_| None), Next::Rung);
            done.send(rung).unwrap();
            mailbox
        });
        let rung = finished.recv_timeout(SYNC_TIMEOUT);
        if rung.is_err() {
            address.close(Cause::Ended, None, |_| None).unwrap();
        }
        let mailbox = worker.join().unwrap();
        assert!(rung.unwrap(), "the callback hands a ring to the owner");
        assert_eq!(commit_count(&log), before);
        assert_eq!(address.queued_posts(), Vec::<crate::record::PostId>::new());
        assert_eq!(listed(&mailbox)[0].fires, 0);
        fire(&mut registry, &mailbox, Timestamp::now());
        assert_eq!(commit_count(&log), before + 1);
        assert_eq!(address.queued_posts().len(), 1);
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
        let commits = || commit_count(&log);
        let before = commits();
        let error = book(
            &mut registry,
            &mailbox,
            Trigger::After(Duration::MAX),
            "never",
            "never",
            ScheduleOrigin::Agent,
        )
        .unwrap_err();
        assert_eq!(
            error,
            ScheduleFailure::NoFutureOccurrence(format!("after {}", fmt_duration(Duration::MAX)))
        );
        assert!(registry.by_label.is_empty());
        assert!(
            mailbox
                .address()
                .inspect(|view| view.schedules().is_empty())
                .unwrap()
        );
        assert_eq!(commits(), before);
    }
}
