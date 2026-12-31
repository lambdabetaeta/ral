//! The plugins as the host holds them.
//!
//! [`Plugins`] is one table of their hooks in precedence order (list order,
//! then the order within `adds:`), told once, in the boot answer, with their
//! state cells.  The handlers stay in the engine.
//!
//! No lock is held across a dispatch, since the host answers the dispatch's
//! enquiries from this very table.

use ral_core::carrier::Transport;
use ral_core::data::FOValue;
use ral_core::io::ansi::{self, BOLD_YELLOW, RESET};
use ral_core::io::terminal;
use ral_core::process::until_a_signal;
use ral_core::shell::runtime::{
    BufferChange, Candidate, Completion, EventPayload, HookEvent, HookName, Keymap, Line, Mark,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::host::ReplHost;
use crate::command_at::command_at;
use crate::protocol::keys::KeyChord;
use crate::protocol::plugin::{KeyBinding, PluginHook, Trigger};

// ── The table ───────────────────────────────────────────────────────────

/// Failures in a row that turn a hook on the editing path off.
const STRIKES: u32 = 3;

/// One hook, and what fires it.
pub(super) struct Hook {
    pub(super) plugin: String,
    /// The plugin's place in `plugins:`.
    pub(super) place: usize,
    pub(super) name: HookName,
    on: BoundTrigger,
    /// Failures in a row, an overrun wall being one.
    strikes: AtomicU32,
}

enum BoundTrigger {
    Event(HookEvent),
    Key(KeyBinding),
}

impl Hook {
    /// The binding, of a key's hook.
    pub(super) fn key(&self) -> Option<&KeyBinding> {
        match &self.on {
            BoundTrigger::Key(binding) => Some(binding),
            BoundTrigger::Event(_) => None,
        }
    }

    /// Count a run's outcome; whether it is the one that turns the hook off.
    fn strike(&self, failed: bool) -> bool {
        if failed {
            self.strikes.fetch_add(1, Ordering::Relaxed) + 1 == STRIKES
        } else {
            self.strikes.store(0, Ordering::Relaxed);
            false
        }
    }
}

#[derive(Default)]
pub(crate) struct Plugins {
    hooks: Vec<Hook>,
    /// Each plugin's `_ed-state` cell, by its place in `plugins:`.
    pub(super) cells: Mutex<HashMap<usize, FOValue>>,
}

impl Plugins {
    pub(super) fn new(told: Vec<PluginHook>) -> Self {
        let hooks = told
            .into_iter()
            .map(|hook| Hook {
                name: hook.name(),
                place: hook.place.0,
                plugin: hook.plugin,
                on: match hook.on {
                    Trigger::Event(event) => BoundTrigger::Event(event),
                    Trigger::Key(spec) => {
                        BoundTrigger::Key(spec.bind().expect("the installer bound it"))
                    }
                },
                strikes: AtomicU32::new(0),
            })
            .collect();
        Self {
            hooks,
            cells: Mutex::default(),
        }
    }

    /// The hooks `event` fires, those turned off left out.
    pub(super) fn on(&self, event: HookEvent) -> impl Iterator<Item = &Hook> {
        self.hooks.iter().filter(move |hook| {
            matches!(hook.on, BoundTrigger::Event(on) if on == event)
                && hook.strikes.load(Ordering::Relaxed) < STRIKES
        })
    }

    /// The hook at `index`, as [`Self::claimant`] gave it.
    pub(super) fn at(&self, index: usize) -> &Hook {
        &self.hooks[index]
    }

    /// The place of the first binding of exactly `chords` whose guard allows
    /// the text `left` of the cursor; `None` leaves the key to the editor's
    /// built-in action.
    pub(super) fn claimant(&self, chords: &[KeyChord], left: &str) -> Option<usize> {
        self.hooks.iter().position(|hook| {
            hook.key().is_some_and(|binding| {
                binding.chords == chords && binding.guard.as_ref().is_none_or(|g| g.is_match(left))
            })
        })
    }

    /// The distinct bound sequences, in table order: the line editor takes one
    /// handler a sequence.
    pub(super) fn bound_keys(&self) -> Vec<&[KeyChord]> {
        let mut out: Vec<&[KeyChord]> = Vec::new();
        for binding in self.hooks.iter().filter_map(Hook::key) {
            if !out.contains(&&binding.chords[..]) {
                out.push(&binding.chords);
            }
        }
        out
    }

    /// A warning for each binding that can never fire.  An unguarded one blocks
    /// every later one on its sequence, and every one whose sequence it is a
    /// proper prefix of wherever it sits: the line editor consults a bound
    /// prefix before reading on.
    pub(super) fn shadowed(&self) -> Vec<String> {
        let keys = || self.hooks.iter().filter_map(|h| Some((h, h.key()?)));
        keys()
            .enumerate()
            .filter_map(|(i, (hook, dead))| {
                let (_, (by, live)) = keys().enumerate().find(|(j, (_, b))| {
                    b.guard.is_none()
                        && dead.chords.starts_with(&b.chords)
                        && (*j < i || b.chords.len() < dead.chords.len())
                })?;
                Some(notice(
                    &hook.plugin,
                    &format!(
                        "warning: keybinding '{}' of plugin '{}' will never fire: an unguarded '{}' \
                         binding of plugin '{}' claims it first",
                        dead.key, hook.plugin, live.key, by.plugin
                    ),
                ))
            })
            .collect()
    }
}

// ── Notices ─────────────────────────────────────────────────────────────

/// `what` of plugin `name`, as a notice.
fn notice(name: &str, what: &str) -> String {
    let c = terminal::stderr_color();
    let (yellow, reset) = (ansi::when(c, BOLD_YELLOW), ansi::when(c, RESET));
    format!("{yellow}plugin{reset} '{name}': {what}")
}

// ── Circuit breaker ─────────────────────────────────────────────────────

/// Foreground wall for a single buffer-change hook run, its keystroke budget.
/// The wall is cooperative — the machine polls cancellation at every step, so
/// any handler doing ordinary work (iteration, command spawns, recursion) is
/// preempted at the next step.
const BUFFER_CHANGE: Duration = Duration::from_millis(100);

/// The same wall, longer, for a `complete` hook, which runs on a Tab press and
/// may consult the disk or a command.
const COMPLETE: Duration = Duration::from_millis(500);

/// Run `hook` on `payload` within `budget`.  A fault is printed at once, and a
/// hook that fails, or overruns, [`STRIKES`] times in a row is turned off,
/// saying so.
fn run_braked<P: EventPayload>(
    t: &dyn Transport,
    host: &Arc<ReplHost>,
    hook: &Hook,
    budget: Duration,
    payload: P,
) -> Option<P::Result> {
    let outcome = host.fire(t, hook, payload, Some(budget), &until_a_signal());
    let off = hook.strike(outcome.is_err());
    let print = |text| {
        let _ = host.above.print(&until_a_signal(), text);
    };
    let result = outcome.map_err(|fault| print(format!("{fault}\n"))).ok();
    if off {
        let what = format!(
            "hook '{}' disabled for this session (it failed, or overran its {}ms budget, \
             {STRIKES} times in a row)",
            <&str>::from(P::EVENT),
            budget.as_millis()
        );
        print(notice(&hook.plugin, &what) + "\n");
    }
    result
}

// ── Braked hooks ────────────────────────────────────────────────────────

/// What the `buffer-change` hooks draw on the line, in load order.
pub(super) fn marks(t: &dyn Transport, host: &Arc<ReplHost>, change: &BufferChange) -> Vec<Mark> {
    host.plugins()
        .on(BufferChange::EVENT)
        .filter_map(|hook| run_braked(t, host, hook, BUFFER_CHANGE, change.clone()))
        .flatten()
        .collect()
}

/// The plugins' `complete` hooks, in load order, over the word at the cursor:
/// the first non-empty list of candidates claims it, replacing from the byte
/// its word starts at.
pub(super) fn candidates(
    t: &dyn Transport,
    host: &Arc<ReplHost>,
    line: &Line,
    keymap: Keymap,
) -> Option<(usize, Vec<Candidate>)> {
    let mut hooks = host.plugins().on(Completion::EVENT).peekable();
    hooks.peek()?;
    let at = command_at(line)?;
    let start = at.before.len();
    let payload = Completion {
        line: line.clone(),
        at,
        keymap,
    };
    hooks
        .filter_map(|hook| run_braked(t, host, hook, COMPLETE, payload.clone()))
        .find(|found| !found.is_empty())
        .map(|found| (start, found))
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::protocol::keys::parse_key_notation;
    use crate::protocol::plugin::KeySpec;
    use crate::repl::above_prompt::testing::heard;
    use crate::testkit::{booted, dressed};
    use ral_core::Value;
    use ral_core::data::datum::UnsignedInt;
    use ral_core::shell::runtime::{Guard, InputMode, KeyPress};

    /// What `run` prints above the prompt, as the editor would be given it.
    fn printed(host: &Arc<ReplHost>, run: impl FnOnce()) -> Vec<String> {
        const END: &str = "end";
        let heard = heard(&host.above);
        host.above.reading(
            || {
                run();
                host.above.print(&until_a_signal(), END.into()).unwrap();
                std::iter::repeat_with(|| heard.recv_timeout(Duration::from_secs(10)).unwrap())
                    .take_while(|text| text != END)
                    .collect()
            },
            |said| said,
        )
    }

    fn candidate(replacement: &str, display: &str) -> Candidate {
        Candidate {
            replacement: replacement.into(),
            display: display.into(),
        }
    }

    fn asked(
        t: &dyn Transport,
        host: &Arc<ReplHost>,
        left: &str,
        right: &str,
    ) -> Option<(usize, Vec<Candidate>)> {
        let line = Line {
            left: left.into(),
            right: right.into(),
        };
        candidates(t, host, &line, Keymap::Emacs)
    }

    /// The first plugin in list order whose `complete` hook offers anything
    /// claims the word: the hook sees the command at the cursor, and its
    /// candidates replace from the word's start.
    #[test]
    fn a_complete_hook_claims_the_word_or_passes_it_on() {
        let (t, host, sink) = dressed(&[
            (
                "p",
                HookEvent::Complete,
                "{ |c| let at = $c[at]; if $[!{nth $[0] $at[words]} == git] { \
                 record $at[current] $at[before] $at[prefix] $at[word][left] $at[word][right] \
                 $c[line][left] $c[keymap] ...$at[words]; \
                 return [[replacement: 'main', display: 'main (current)']] } else { return [] } }",
            ),
            (
                "q",
                HookEvent::Complete,
                "{ |c| cd /; map { |w| return [replacement: $w, display: $w] } $c[at][words] }",
            ),
        ]);
        let before = t.cwd().unwrap();
        let said = printed(&host, || {
            assert_eq!(
                asked(&t, &host, "git checkout ma", "in"),
                Some((13, vec![candidate("main", "main (current)")]))
            );
            let string = |s: &str| Value::string(s);
            assert_eq!(
                *sink.lock().unwrap(),
                [
                    Value::int(2),
                    string("git checkout "),
                    string("ma"),
                    string("ma"),
                    string("in"),
                    string("git checkout ma"),
                    Value::variant("emacs", None),
                    string("git"),
                    string("checkout"),
                    string("main"),
                ]
            );
            assert_eq!(
                asked(&t, &host, "cd x", ""),
                Some((3, vec![candidate("cd", "cd"), candidate("x", "x")]))
            );
            assert_eq!(t.cwd().unwrap(), before, "the hook runs aside");
            // A lexical fault anywhere in the line leaves no command to see.
            assert_eq!(asked(&t, &host, "cd x", r#" "bad\q**"#), None);
        });
        assert!(said.is_empty(), "passing is silent: {said:?}");
    }

    /// A `complete` hook that always fails is disabled on its third Tab, with
    /// one notice, and is not run on the fourth.
    #[test]
    fn a_failing_complete_hook_trips_the_breaker_on_the_third_tab() {
        let (t, host, _) = dressed(&[(
            "p",
            HookEvent::Complete,
            "{ |_| fail [status: 1, message: 'boom'] }",
        )]);
        let seen = printed(&host, || {
            for _ in 0..4 {
                assert_eq!(asked(&t, &host, "git ", ""), None);
            }
        });
        assert_eq!(seen.len(), 4, "three faults, then the notice: {seen:?}");
        assert!(
            seen[3].contains("hook 'complete' disabled for this session"),
            "{seen:?}"
        );
    }

    /// Plugins with one binding each, `(plugin, key, guard)`, an empty guard
    /// being none.
    fn bound(entries: &[(&str, &str, &str)]) -> Plugins {
        let hook = |(at, &(plugin, key, guard)): (u64, &(&str, &str, &str))| PluginHook {
            plugin: plugin.into(),
            place: UnsignedInt(0),
            at: UnsignedInt(at),
            on: Trigger::Key(KeySpec {
                key: key.into(),
                guard: match guard {
                    "" => Guard::Always,
                    pattern => Guard::When(pattern.into()),
                },
            }),
        };
        Plugins::new((0..).zip(entries).map(hook).collect())
    }

    /// The first binding of the whole sequence whose guard allows the text left
    /// of the cursor; failing any, the editor's own action.
    #[test]
    fn a_key_goes_to_the_first_binding_whose_guard_allows() {
        let plugins = bound(&[
            ("a", "tab", "^git "),
            ("b", "tab", r"\*\*$"),
            ("c", "ctrl-x ctrl-t", ""),
        ]);
        for (key, left, claimant) in [
            ("tab", "git **", Some("a")),
            ("tab", "cd **", Some("b")),
            ("tab", "ls ", None),
            ("ctrl-x ctrl-t", "", Some("c")),
            ("ctrl-x", "", None),
            ("ctrl-x ctrl-t ctrl-f", "", None),
        ] {
            let found = plugins.claimant(&parse_key_notation(key).unwrap(), left);
            assert_eq!(
                found.map(|at| &*plugins.at(at).plugin),
                claimant,
                "{key} {left:?}"
            );
        }
        let keys = ["tab", "ctrl-x ctrl-t"].map(|key| parse_key_notation(key).unwrap());
        assert_eq!(plugins.bound_keys(), keys);
    }

    /// An unguarded binding kills what comes after it on its own sequence, and
    /// whatever extends that sequence, listed before it or after.
    #[test]
    fn dead_bindings_are_those_an_unguarded_one_always_forestalls() {
        for (entries, dead) in [
            (
                &[
                    ("a", "ctrl-t", ""),
                    ("b", "ctrl-t", "x"),
                    ("c", "tab", "y"),
                    ("d", "tab", "z"),
                ][..],
                &[("b", "a")][..],
            ),
            (
                &[
                    ("a", "ctrl-x ctrl-f ctrl-t", ""),
                    ("b", "ctrl-x ctrl-f", ""),
                    ("c", "ctrl-x ctrl-f ctrl-u", "y"),
                ],
                &[("a", "b"), ("c", "b")],
            ),
            (
                &[
                    ("a", "ctrl-x ctrl-f", "x"),
                    ("b", "ctrl-x ctrl-f ctrl-t", ""),
                ],
                &[],
            ),
        ] {
            let warnings = bound(entries).shadowed();
            assert_eq!(warnings.len(), dead.len(), "{warnings:?}");
            for (warning, (dead, by)) in warnings.iter().zip(dead) {
                assert!(
                    warning.contains(&format!("of plugin '{dead}' will never fire"))
                        && warning.ends_with(&format!("plugin '{by}' claims it first")),
                    "{warning}"
                );
            }
        }
    }

    /// Two failures, overruns or faults, and then a success leave a hook on;
    /// three in a row turn it off.
    #[test]
    fn three_failures_in_a_row_turn_a_hook_off() {
        const HOOK: &str = "`complete { |c| let what = !{nth $[0] $c[at][words]}; \
            if $[$what == fault] { fail [status: 1, message: 'boom'] } elsif $[$what == overrun] { spin $[0] } \
            else { return [[replacement: ok, display: ok]] } }";
        let file = format!(
            "let spin = {{ |n| spin $[$n + 1] }}\n{}",
            ral_core::test_helper::plugins_source(&format!("[[name: p, adds: [{HOOK}]]]"))
        );
        for (runs, on) in [
            (&["fault", "fault", "ok", "fault", "fault"][..], true),
            (&["fault", "overrun", "fault"], false),
        ] {
            let (t, host, _) = booted(&ral_core::test_helper::rc_source(&[]), &file);
            let said = printed(&host, || {
                for word in runs {
                    asked(&t, &host, &format!("{word} "), "");
                }
            });
            let overran = said
                .iter()
                .filter(|line| line.contains("timed out"))
                .count();
            let overruns = runs.iter().filter(|&&word| word == "overrun").count();
            assert_eq!(overran, overruns, "{said:?}");
            let left = host.plugins().on(Completion::EVENT).count();
            assert_eq!(left == 1, on, "{runs:?}");
        }
    }

    /// One plugin listed twice, at two keys, is two hooks: each key runs its
    /// own handler.
    #[test]
    fn a_plugin_listed_twice_on_two_keys_binds_both() {
        let listed = ral_core::test_helper::plugins_source("[!{$p ctrl-t}, !{$p alt-c}]");
        let file = format!(
            "let p = {{ |k| return [name: p, adds: \
             [`key [key: $k, guard: `always, handler: {{ |p| record $k $p[key]; return [] }}]]] }}\n{listed}"
        );
        let (t, host, sink) = booted(&ral_core::test_helper::rc_source(&[]), &file);
        for key in ["ctrl-t", "alt-c"] {
            let chords = parse_key_notation(key).unwrap();
            let at = host.plugins().claimant(&chords, "").expect("bound");
            let press = KeyPress {
                line: Line::default(),
                key: key.into(),
                mode: InputMode::Insert,
                keymap: Keymap::Emacs,
            };
            host.fire(&t, host.plugins().at(at), press, None, &until_a_signal())
                .unwrap();
        }
        assert_eq!(
            *sink.lock().unwrap(),
            ["ctrl-t", "ctrl-t", "alt-c", "alt-c"].map(Value::string)
        );
    }
}
