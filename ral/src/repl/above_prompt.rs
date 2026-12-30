//! Worker output and completions print above the prompt while the user types.

use ral_core::io::write_stdout;
use ral_core::process::{Scope, until_a_signal};
use ral_core::sync::{CondvarExt as _, LockExt as _};
use ral_core::syntax::printable;
use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, TryLockError};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthStr as _;

/// A worker that finds this many texts waiting is held for `HELD` at each: it
/// goes at the editor's pace, and never waits on it for good.
const WAITING: usize = 64;
const HELD: Duration = Duration::from_millis(100);
/// How often a writer behind another asks its scope.
const SLICE: Duration = Duration::from_millis(10);

/// Writes to the terminal, or to whatever stands for it, until `Scope` ends it.
type Bare = Box<dyn FnMut(&Scope, &str) -> io::Result<()> + Send>;

/// rustyline's printer blocks its caller for as long as the editor waits for
/// a second key, so one thread alone calls it.
#[derive(Clone)]
pub(super) struct AbovePromptPrinter(Arc<Shared>);

struct Shared {
    lines: Mutex<PrintQueue>,
    /// Apart, so that no writer's push frees a held one.
    filled: Condvar,
    taken: Condvar,
}

struct PrintQueue {
    waiting: VecDeque<String>,
    /// How many texts have left `waiting`: a held worker is freed only when it
    /// grows, for a wait may end early.
    takes: u64,
    /// Whether a printer takes from `waiting`: without one nothing joins it.
    attached: bool,
    /// Whether what a read gave is being acted on, the drawn line still up:
    /// the printer takes nothing.
    acting: bool,
    /// The thread that reads, which alone holds the terminal and never waits.
    reader: Option<ThreadId>,
    bare: Bare,
}

impl Default for AbovePromptPrinter {
    fn default() -> Self {
        Self::new(|scope, text| write_stdout(scope, text.as_bytes()))
    }
}

impl AbovePromptPrinter {
    /// Use `bare` when no terminal read is in progress.
    fn new(bare: impl FnMut(&Scope, &str) -> io::Result<()> + Send + 'static) -> Self {
        Self(Arc::new(Shared {
            lines: Mutex::new(PrintQueue {
                waiting: VecDeque::new(),
                takes: 0,
                attached: false,
                acting: false,
                reader: None,
                bare: Box::new(bare),
            }),
            filled: Condvar::new(),
            taken: Condvar::new(),
        }))
    }

    pub(super) fn attach(
        &self,
        mut printer: impl rustyline::ExternalPrinter + Send + 'static,
    ) -> std::io::Result<()> {
        // Held over both, so that nothing waits for a printer that never ran.
        let mut lines = self.0.lines.lock_ignore_poison();
        let above = self.clone();
        thread::Builder::new().spawn(move || while printer.print(above.next()).is_ok() {})?;
        lines.attached = true;
        drop(lines);
        Ok(())
    }

    fn next(&self) -> String {
        let mut lines = self.0.lines.lock_ignore_poison();
        loop {
            if !lines.acting
                && let Some(text) = lines.waiting.pop_front()
            {
                lines.takes += 1;
                self.0.taken.notify_one();
                return text;
            }
            lines = self.0.filled.wait_ignore_poison(lines);
        }
    }

    /// Run `read` on this thread, which holds the terminal meanwhile, then
    /// `act` on what it gave, while the line it drew still stands.  Nothing
    /// lands until both are done; what still waits then is printed before
    /// anything later.  Up to two texts that rustyline had taken by the end of
    /// `read` appear at the next prompt.
    pub(super) fn reading<T, U>(&self, read: impl FnOnce() -> T, act: impl FnOnce(T) -> U) -> U {
        {
            let mut lines = self.0.lines.lock_ignore_poison();
            lines.reader = lines.attached.then(|| thread::current().id());
        }
        let read = read();
        self.0.lines.lock_ignore_poison().acting = true;
        let done = act(read);
        let mut lines = self.0.lines.lock_ignore_poison();
        (lines.reader, lines.acting) = (None, false);
        let scope = until_a_signal();
        for text in std::mem::take(&mut lines.waiting) {
            lines.takes += 1;
            let _ = (lines.bare)(&scope, &text);
        }
        drop(lines);
        self.0.taken.notify_all();
        done
    }

    /// The queue, waited for until `scope` ends the wait: its holder may be
    /// writing to a reader that has stalled.
    fn lines(&self, scope: &Scope) -> io::Result<MutexGuard<'_, PrintQueue>> {
        loop {
            match self.0.lines.try_lock() {
                Ok(lines) => return Ok(lines),
                Err(TryLockError::Poisoned(lines)) => return Ok(lines.into_inner()),
                Err(TryLockError::WouldBlock) => {}
            }
            scope.poll().map_err(io::Error::other)?;
            thread::sleep(SLICE);
        }
    }

    /// Print `text`, or queue it while a line is edited.
    ///
    /// # Errors
    /// The write's own, or `scope`'s stop.
    pub(super) fn print(&self, scope: &Scope, text: String) -> io::Result<()> {
        let mut lines = self.lines(scope)?;
        if lines.waiting.len() >= WAITING && lines.reader != Some(thread::current().id()) {
            let (until, takes) = (Instant::now() + HELD, lines.takes);
            while lines.takes == takes
                && let Some(left) = until.checked_duration_since(Instant::now())
            {
                lines = self.0.taken.wait_timeout_ignore_poison(lines, left).0;
            }
        }
        if lines.reader.is_some() {
            lines.waiting.push_back(text);
            self.0.filled.notify_one();
            Ok(())
        } else {
            (lines.bare)(scope, &text)
        }
    }
}

/// `names` in columns, down then across, in a screenful of `cols` by `rows` at
/// most.
pub(super) fn listed(names: &[String], (cols, rows): (usize, usize)) -> String {
    use std::fmt::Write as _;
    let names: Vec<String> = names.iter().map(|n| printable(n)).collect();
    let width = names.iter().map(|n| n.width()).max().unwrap_or(0) + 2;
    let across = (cols / width).max(1);
    // A name wider than the screen wraps.
    let tall = width.div_ceil(cols.max(1));
    let fit = (rows.saturating_sub(4) / tall).max(1);
    let down = names.len().div_ceil(across).min(fit);
    let mut out = String::new();
    for row in 0..down {
        let cells = (0..across).filter_map(|col| names.get(col * down + row));
        let line: String = cells
            .map(|n| [n.as_str(), &" ".repeat(width - n.width())].concat())
            .collect();
        out += line.trim_end();
        out.push('\n');
    }
    if let Some(more @ 1..) = names.len().checked_sub(across * down) {
        let _ = writeln!(out, "… and {more} more");
    }
    out
}

#[cfg(test)]
pub(super) mod testing {
    use super::AbovePromptPrinter;
    use std::sync::mpsc::{Receiver, channel};

    /// A printer that does `.0` with each text.
    pub(super) struct Printer<F>(pub(super) F);

    impl<F: FnMut(String)> rustyline::ExternalPrinter for Printer<F> {
        fn print(&mut self, text: String) -> rustyline::Result<()> {
            (self.0)(text);
            Ok(())
        }
    }

    /// Attach a printer to `above`, and hear what it is given.
    pub(crate) fn heard(above: &AbovePromptPrinter) -> Receiver<String> {
        let (said, heard) = channel();
        above
            .attach(Printer(move |text| {
                let _ = said.send(text);
            }))
            .expect("a printer thread");
        heard
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::testing::{Printer, heard};
    use super::*;
    use std::sync::mpsc::{Sender, channel};

    const WAIT: Duration = Duration::from_secs(10);

    #[derive(Clone, Default)]
    struct Bare(Arc<Mutex<String>>);

    impl Bare {
        fn printer(&self) -> AbovePromptPrinter {
            let written = self.0.clone();
            AbovePromptPrinter::new(move |_, text| {
                written.lock().unwrap().push_str(text);
                Ok(())
            })
        }

        fn text(&self) -> String {
            self.0.lock().unwrap().clone()
        }
    }

    fn say(above: &AbovePromptPrinter, text: impl Into<String>) {
        above.print(&until_a_signal(), text.into()).unwrap();
    }

    /// An `AbovePromptPrinter` whose printer takes one text and never returns, until the
    /// sender is dropped.
    fn stuck(bare: &Bare) -> (AbovePromptPrinter, Sender<()>, impl Fn() + use<>) {
        let above = bare.printer();
        let (took, taken) = channel();
        let (release, held) = channel::<()>();
        above
            .attach(Printer(move |_| {
                let _ = took.send(());
                let _ = held.recv();
            }))
            .expect("a printer thread");
        let printer = above.clone();
        let stick = move || {
            say(&printer, "stuck");
            taken.recv_timeout(WAIT).unwrap();
        };
        (above, release, stick)
    }

    /// A read with nothing to do after it.
    fn during(above: &AbovePromptPrinter, read: impl FnOnce()) {
        above.reading(read, |()| ());
    }

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|&n| n.to_owned()).collect()
    }

    #[test]
    fn listed_runs_down_then_across() {
        let five = names(&["a", "b", "c", "d", "e"]);
        assert_eq!(listed(&five, (9, 24)), "a  c  e\nb  d\n");
    }

    #[test]
    fn listed_aligns_by_display_width() {
        let wide = names(&["界界", "a", "b"]);
        assert_eq!(listed(&wide, (12, 24)), "界界  b\na\n");
    }

    #[test]
    fn listed_fits_the_screen_and_counts_the_rest() {
        let many: Vec<String> = (0..100).map(|i| format!("{i:02}")).collect();
        let shown = listed(&many, (8, 10));
        assert!(shown.lines().count() <= 10, "{shown}");
        assert_eq!(shown.lines().last(), Some("… and 88 more"), "{shown}");
        let long = vec!["x".repeat(20); 9];
        assert_eq!(listed(&long, (8, 13)).lines().last(), Some("… and 6 more"));
    }

    #[test]
    fn texts_reach_the_printer_in_order() {
        let above = AbovePromptPrinter::default();
        let heard = heard(&above);
        during(&above, || {
            for i in 0..200 {
                say(&above, i.to_string());
            }
            for i in 0..200 {
                assert_eq!(heard.recv_timeout(WAIT).unwrap(), i.to_string());
            }
        });
    }

    #[test]
    fn what_waits_at_the_end_of_a_read_precedes_later_text() {
        let bare = Bare::default();
        let (above, _release, stick) = stuck(&bare);
        during(&above, || {
            stick();
            say(&above, "a");
            say(&above, "b");
            assert_eq!(bare.text(), "");
        });
        say(&above, "c");
        assert_eq!(bare.text(), "abc");
    }

    #[test]
    fn without_a_printer_nothing_waits() {
        let bare = Bare::default();
        let above = bare.printer();
        during(&above, || {
            say(&above, "a");
            assert_eq!(bare.text(), "a");
        });
    }

    #[test]
    fn the_reading_thread_is_never_held() {
        let (above, _release, stick) = stuck(&Bare::default());
        during(&above, || {
            stick();
            let start = Instant::now();
            for _ in 0..2 * WAITING {
                say(&above, "");
            }
            assert!(start.elapsed() < HELD * 32, "{:?}", start.elapsed());
        });
    }

    /// While a read's result is acted on, nothing is written and the printer
    /// is given nothing; then what waits is written, in order.
    #[test]
    fn what_is_said_while_a_read_is_acted_on_waits_until_it_is_done() {
        let bare = Bare::default();
        let above = bare.printer();
        let heard = heard(&above);
        above.reading(
            || (),
            |()| {
                say(&above, "a");
                thread::scope(|scope| {
                    scope.spawn(|| say(&above, "b"));
                });
                assert!(heard.recv_timeout(Duration::from_millis(50)).is_err());
                assert_eq!(bare.text(), "");
            },
        );
        say(&above, "c");
        assert_eq!(bare.text(), "abc");
    }

    /// Each of two workers is held at each text, neither freed by the other.
    #[test]
    fn a_full_queue_holds_every_worker_and_frees_it() {
        const EACH: u32 = 3;
        let (above, _release, stick) = stuck(&Bare::default());
        during(&above, || {
            stick();
            for _ in 0..WAITING {
                say(&above, "");
            }
            let start = Instant::now();
            thread::scope(|scope| {
                for _ in 0..2 {
                    scope.spawn(|| (0..EACH).for_each(|_| say(&above, "")));
                }
            });
            assert!(start.elapsed() >= HELD * EACH, "{:?}", start.elapsed());
        });
    }

    #[test]
    fn a_wake_without_a_take_frees_nobody() {
        let (above, _release, stick) = stuck(&Bare::default());
        during(&above, || {
            stick();
            for _ in 0..WAITING {
                say(&above, "");
            }
            let start = Instant::now();
            thread::scope(|scope| {
                let held = scope.spawn(|| say(&above, ""));
                while !held.is_finished() {
                    above.0.taken.notify_all();
                    thread::yield_now();
                }
            });
            assert!(start.elapsed() >= HELD, "{:?}", start.elapsed());
        });
    }
}
