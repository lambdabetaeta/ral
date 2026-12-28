//! One input line, dispatched through the engine protocol.
//!
//! [`step`] runs a source line through the transport with the REPL host,
//! drains to its [`Report`], and fires the lifecycle hooks around it — each a
//! dispatch of its own.  `pre-exec` comes before and is folded over the line,
//! each hook free to rewrite it; after, `chpwd` if the line moved the
//! session's directory, then `post-exec`, which sees the line that ran.

use ral_core::carrier::Transport;
use ral_core::data::FOValue;
use ral_core::data::print::{PrintParams, pretty_print};
use ral_core::fact::OWN_FAILURE;
use ral_core::path::to_text;
use ral_core::protocol::{Ending, Report, Run, RunResult};
use ral_core::shell::runtime::{Chpwd, EventPayload, PostExec, PreExec};
use ral_core::source::SourceOrigin;
use ral_core::{err, errln, outln};
use std::path::Path;
use std::sync::Arc;

use super::host::ReplHost;
use crate::protocol::rc::OutputTheme;

pub(super) enum Step {
    Continue,
    /// The line was stopped before its end, as a Ctrl-C stops it.
    Interrupted,
    Exit(u8),
}

/// The REPL's own numbers for the one value printer.
const PRINT: PrintParams = PrintParams {
    max_width: 80,
    max_string: 72,
    max_depth: 3,
    min_quote_hashes: 0,
    quote_bytes: false,
    max_bytes: 64 * 1024,
};

fn print_result(value: &FOValue, theme: &OutputTheme) {
    let s = match value {
        FOValue::Unit => return,
        FOValue::Bytes { value } => {
            use std::io::Write;
            let _ = std::io::stdout().write_all(value);
            return;
        }
        FOValue::String { value } => value.clone(),
        other => pretty_print(other, &PRINT),
    };
    if ral_core::io::terminal::ui_color()
        && let Some(color) = &theme.value_color
    {
        outln!(
            "{color}{}{s}{}",
            theme.value_prefix,
            ral_core::io::ansi::RESET
        );
    } else {
        outln!("{}{s}", theme.value_prefix);
    }
}

/// An input line's run: the terminal leased, as a foreground command has it.
pub(crate) fn line_run(src: &str) -> Run {
    Run::foreground(src, SourceOrigin::named("<stdin>"))
}

/// Fire `payload`'s lifecycle event on every plugin that registers it.
fn fire<P: EventPayload + Clone>(t: &dyn Transport, host: &Arc<ReplHost>, payload: &P) {
    for hook in host.plugins().on(P::EVENT) {
        if let Err(fault) = host.fire(t, hook, payload.clone(), None) {
            errln!("{fault}");
        }
    }
}

/// `chpwd`'s names are data, so they are the folders' own or the hooks are not
/// run.
fn moved(t: &dyn Transport, host: &Arc<ReplHost>, old: &Path, new: &Path) {
    if host.plugins().on(Chpwd::EVENT).next().is_none() {
        return;
    }
    let chpwd = to_text(old).and_then(|old| {
        let new = to_text(new)?;
        Ok(Chpwd { old, new })
    });
    match chpwd {
        Ok(chpwd) => fire(t, host, &chpwd),
        Err(why) => errln!("ral: the `chpwd` hooks are not run: {why}"),
    }
}

/// Fold the plugins' `pre-exec` hooks over `src` in load order: a hook returns
/// the line to run.  A fault is reported and passed over, so a faulty hook
/// cannot stop every line.
fn pre_exec(t: &dyn Transport, host: &Arc<ReplHost>, src: String) -> String {
    host.plugins().on(PreExec::EVENT).fold(src, |src, hook| {
        host.fire(t, hook, PreExec { src: src.clone() }, None)
            .unwrap_or_else(|fault| {
                errln!("{fault}");
                src
            })
    })
}

/// Dispatch one trimmed non-empty input line between its lifecycle hooks;
/// `post-exec` follows every line, a static failure's included.
///
/// The session is the working directory's outermost handler, so `chpwd`
/// compares its directory across the line: a `cd` that a `within [dir: …]`
/// undid, or a `cd .`, fires nothing.
pub(super) fn step(
    trimmed: &str,
    t: &dyn Transport,
    host: &Arc<ReplHost>,
    theme: &OutputTheme,
) -> Step {
    let src = pre_exec(t, host, trimmed.to_owned());
    let before = t.cwd().ok().flatten();

    let report = match host.dispatch(t, line_run(&src)) {
        Ok(report) => report,
        Err(cause) => {
            errln!("ral: {cause}");
            return Step::Exit(OWN_FAILURE.get());
        }
    };
    let status = report.code();
    let step = match report {
        Report::Ran(RunResult {
            ending: Ending::Ok(value),
            rendered,
            ..
        }) => {
            print_result(&value, theme);
            err!("{rendered}");
            Step::Continue
        }
        Report::Ran(RunResult {
            ending: Ending::Exited(code),
            ..
        }) => Step::Exit(code),
        Report::Checked { .. } => {
            errln!("ral: expected an input-line result, received a check report");
            return Step::Exit(OWN_FAILURE.get());
        }
        Report::Ran(RunResult {
            ending: Ending::Stopped(_),
            rendered,
            ..
        }) => {
            err!("{rendered}");
            Step::Interrupted
        }
        Report::Static { rendered, .. }
        | Report::Faulted { rendered, .. }
        | Report::Ran(RunResult { rendered, .. }) => {
            err!("{rendered}");
            Step::Continue
        }
    };

    if let (Some(old), Ok(Some(new))) = (before, t.cwd())
        && old != new
    {
        moved(t, host, &old, &new);
    }
    let status = status.into();
    fire(t, host, &PostExec { src, status });
    step
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::testkit::dressed;
    use ral_core::Value;
    use ral_core::carrier::IdentityTransport;
    use ral_core::shell::runtime::HookEvent;

    fn run(line: &str, t: &IdentityTransport, host: &Arc<ReplHost>) {
        step(line, t, host, &OutputTheme::default());
    }

    /// What `line` `record`s under the plugins `hooks` name.
    fn recorded(hooks: &[(&str, HookEvent, &str)], line: &str) -> Vec<Value> {
        let (t, host, sink) = dressed(hooks);
        run(line, &t, &host);
        sink.lock().unwrap().clone()
    }

    #[test]
    fn long_bytes_in_a_record_are_elided() {
        let bytes = FOValue::Bytes {
            value: vec![b'a'; 200],
        };
        let record = FOValue::Map {
            entries: std::iter::once(("out".into(), bytes)).collect(),
        };
        let half = "a".repeat(36);
        assert_eq!(
            pretty_print(&record, &PRINT),
            format!("[\n  out: {half} […elided 128 characters…] {half}\n]")
        );
    }

    /// `post-exec` closes every line, run or refused, with the line as run and
    /// its status.
    #[test]
    fn post_exec_hears_every_line_and_its_status() {
        let post = (
            "p",
            HookEvent::PostExec,
            "{ |ev| record $ev[src] $ev[status] }",
        );
        for (line, status) in [
            ("return ()", 0),
            ("fail [status: 64, message: 'x']", 64),
            ("if", 125),
        ] {
            assert_eq!(
                recorded(&[post], line),
                [Value::string(line), Value::int(status)]
            );
        }
        // A hook refuses a line by rewriting it to a failing one.
        let refuse = (
            "p",
            HookEvent::PreExec,
            "{ |_ev| return \"fail [status: 1, message: 'no']\" }",
        );
        assert_eq!(
            recorded(&[refuse, post], "record never"),
            [
                Value::string("fail [status: 1, message: 'no']"),
                Value::int(1)
            ]
        );
    }

    /// Two handlers of one plugin for one event both run, in the order listed.
    #[test]
    fn two_handlers_of_one_event_run_in_order() {
        let first = ("p", HookEvent::PostExec, "{ |_| record first }");
        let second = ("p", HookEvent::PostExec, "{ |_| record second }");
        assert_eq!(
            recorded(&[first, second], "return ()"),
            [Value::string("first"), Value::string("second")]
        );
    }

    /// `_ed-state` is the plugin's in any of its hooks, and lasts the session.
    #[test]
    fn a_state_cell_keeps_its_value_from_one_chpwd_to_the_next() {
        let (t, host, sink) = dressed(&[(
            "p",
            HookEvent::Chpwd,
            "{ |_| record !{_ed-state $[0] { |n| return $[$n + 1] }} }",
        )]);
        let dir = tempfile::tempdir().unwrap();
        let there = ral_core::path::shown(dir.path());
        let there = ral_core::syntax::quote_word(&there);
        run(&format!("cd {there}"), &t, &host);
        run("cd /", &t, &host);
        assert_eq!(*sink.lock().unwrap(), [Value::int(1), Value::int(2)]);
    }

    /// A state cell is its plugin's place in `plugins:`, not its name: two
    /// plugins of one name count apart, one plugin's two hooks together.
    #[test]
    fn plugins_of_one_name_keep_cells_of_their_own() {
        let count = "`chpwd { |_| record !{_ed-state $[0] { |n| return $[$n + 1] }} }";
        let plugins = format!("[[name: p, adds: [{count}, {count}]], [name: p, adds: [{count}]]]");
        let (t, host, sink) = crate::testkit::booted(
            &ral_core::test_helper::rc_source(&[]),
            &ral_core::test_helper::plugins_source(&plugins),
        );
        let dir = tempfile::tempdir().unwrap();
        let there = ral_core::path::shown(dir.path());
        run(
            &format!("cd {}", ral_core::syntax::quote_word(&there)),
            &t,
            &host,
        );
        assert_eq!(*sink.lock().unwrap(), [1, 2, 1].map(Value::int));
    }

    /// A folder's name that is no text is not altered to make one.
    #[cfg(unix)]
    #[test]
    fn chpwd_is_not_run_on_a_name_that_is_not_utf8() {
        use std::os::unix::ffi::OsStrExt as _;
        let (t, host, sink) = dressed(&[("p", HookEvent::Chpwd, "{ |ev| record $ev[old] }")]);
        let odd = Path::new(std::ffi::OsStr::from_bytes(b"/\xff"));
        for (old, new, ran) in [
            (odd, Path::new("/"), 0),
            (Path::new("/"), Path::new("/a"), 1),
        ] {
            moved(&t, &host, old, new);
            assert_eq!(sink.lock().unwrap().len(), ran);
        }
    }

    /// Each `pre-exec` hook sees the line the one before it returned, and one
    /// that fails leaves it as it was.
    #[test]
    fn pre_exec_rewriters_compose_in_load_order() {
        let hooks = [
            ("p", HookEvent::PreExec, "{ |ev| return \"$ev[src] one\" }"),
            (
                "q",
                HookEvent::PreExec,
                "{ |_ev| fail [status: 1, message: 'boom'] }",
            ),
            ("r", HookEvent::PreExec, "{ |ev| return \"$ev[src] two\" }"),
        ];
        assert_eq!(
            recorded(&hooks, "record"),
            [Value::string("one"), Value::string("two")]
        );
    }

    /// `chpwd` observes the session's directory at the line boundary: a `cd`
    /// that a `within [dir: …]` undoes fires nothing, and a plain one fires
    /// once, with the line's `old` and `new`.
    #[test]
    fn chpwd_fires_only_when_the_line_moves_the_session() {
        let root = tempfile::tempdir().unwrap();
        // The session reports the resolved path, not a Windows temp 8.3 alias.
        let root_path = std::fs::canonicalize(root.path()).unwrap();
        let root = root_path.as_path();
        std::fs::create_dir_all(root.join("d").join("x")).unwrap();
        let (t, host, sink) =
            dressed(&[("p", HookEvent::Chpwd, "{ |ev| record $ev[old] $ev[new] }")]);
        run(&format!("cd '{}'", ral_core::path::shown(root)), &t, &host);
        sink.lock().unwrap().clear();

        run(
            &format!(
                "within [dir: '{}'] {{ cd x }}",
                ral_core::path::shown(root.join("d"))
            ),
            &t,
            &host,
        );
        assert!(sink.lock().unwrap().is_empty(), "the session never moved");

        run("cd d", &t, &host);
        assert_eq!(
            *sink.lock().unwrap(),
            vec![
                Value::string(ral_core::path::shown(root)),
                Value::string(ral_core::path::shown(root.join("d"))),
            ]
        );
    }
}
