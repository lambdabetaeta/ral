//! The guest session's news, as a ready boundary writes it to the run's
//! stderr: what a command left running, and ral's cleanup failures that the
//! command's own ending outranked.

use crate::fact::{DomainFailure, StandardStream};
use crate::process::domain::News;
use std::fmt::Write as _;

/// `news` as stderr lines, each ending in `\n`; one hint follows the
/// adoptions.
pub(super) fn lines(news: &[News]) -> String {
    let mut out = String::new();
    for item in news {
        let line = match item {
            News::Adopted {
                command,
                processes,
                total,
                held,
            } => adopted(command, processes, *total, held),
            News::Failed { command, failure } => failed(command, failure),
        };
        let _ = writeln!(out, "ral: {line}");
    }
    let adopted: u64 = news
        .iter()
        .filter_map(|item| match item {
            News::Adopted { total, .. } => Some(*total),
            News::Failed { .. } => None,
        })
        .sum();
    if adopted > 0 {
        let (them, their) = if adopted == 1 {
            ("it", "its")
        } else {
            ("them", "their")
        };
        let _ = writeln!(
            out,
            "ral: hint: stop {them} with {their} own command, or start a program meant to \
             outlive the session with `detach`."
        );
    }
    out
}

fn adopted(
    command: &str,
    processes: &[(u32, String)],
    total: u64,
    held: &[StandardStream],
) -> String {
    let (noun, them, they_are, their) = if total == 1 {
        ("process", "it", "it is", "its")
    } else {
        ("processes", "them", "they are", "their")
    };
    let listed = if processes.is_empty() {
        String::new()
    } else {
        let named: Vec<String> = processes
            .iter()
            .map(|(pid, comm)| format!("{comm} ({pid})"))
            .collect();
        let more = total.saturating_sub(u64::try_from(named.len()).expect("a count fits in u64"));
        let more = if more > 0 {
            format!(" and {more} more")
        } else {
            String::new()
        };
        format!(": {}{more}", named.join(", "))
    };
    let held = if held.is_empty() {
        String::new()
    } else {
        let streams: Vec<&str> = held.iter().copied().map(<&str>::from).collect();
        format!(
            ", which still held its {}; {their} later output is discarded",
            series(&streams)
        )
    };
    format!(
        "`{command}` left {total} {noun} running{listed}{held}. The session adopted {them}; \
         {they_are} killed when the session ends."
    )
}

fn failed(command: &str, failure: &DomainFailure) -> String {
    std::iter::once(format!(
        "cleanup after `{command}` failed: {}.",
        failure.describe()
    ))
    .chain(failure.advice())
    .collect::<Vec<_>>()
    .join(" ")
}

/// `a`, `a and b`, `a, b and c`.
fn series(items: &[&str]) -> String {
    match items {
        [init @ .., last] if !init.is_empty() => format!("{} and {last}", init.join(", ")),
        _ => items.concat(),
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;

    fn adoption(
        command: &str,
        processes: &[(u32, &str)],
        total: u64,
        held: Vec<StandardStream>,
    ) -> News {
        News::Adopted {
            command: command.into(),
            processes: processes
                .iter()
                .map(|&(pid, comm)| (pid, comm.into()))
                .collect(),
            total,
            held,
        }
    }

    #[test]
    fn one_adopted_process_is_it() {
        assert_eq!(
            lines(&[adoption(
                "tmux new -d -s build",
                &[(4711, "tmux")],
                1,
                Vec::new()
            )]),
            "ral: `tmux new -d -s build` left 1 process running: tmux (4711). The session \
             adopted it; it is killed when the session ends.\n\
             ral: hint: stop it with its own command, or start a program meant to outlive the \
             session with `detach`.\n"
        );
    }

    #[test]
    fn held_streams_and_unnamed_processes_are_reported() {
        let serve = adoption(
            "bash serve.sh",
            &[(5120, "python3"), (5122, "sh")],
            2,
            vec![StandardStream::Stdout],
        );
        let forks = adoption(
            "make serve",
            &[(1, "make"), (2, "sh"), (3, "cc1")],
            7,
            vec![StandardStream::Stdout, StandardStream::Stderr],
        );
        assert_eq!(
            lines(&[serve, forks]),
            "ral: `bash serve.sh` left 2 processes running: python3 (5120), sh (5122), \
             which still held its stdout; their later output is discarded. The session adopted \
             them; they are killed when the session ends.\n\
             ral: `make serve` left 7 processes running: make (1), sh (2), cc1 (3) and 4 more, \
             which still held its stdout and stderr; their later output is discarded. The \
             session adopted them; they are killed when the session ends.\n\
             ral: hint: stop them with their own command, or start a program meant to outlive \
             the session with `detach`.\n"
        );
    }

    #[test]
    fn an_outranked_cleanup_failure_names_its_command_and_advice() {
        use crate::fact::Count;
        let failure = DomainFailure::Outlived {
            domain: "ral-exec/session-3/exec-17".into(),
            grace_ms: Count::from_u64(500),
            pids: vec![5120, 5122],
        };
        assert_eq!(
            lines(&[News::Failed {
                command: "make -j8".into(),
                failure,
            }]),
            "ral: cleanup after `make -j8` failed: guest command domain \
             `ral-exec/session-3/exec-17` still held processes 5120, 5122 500 ms after ral \
             killed it. The session keeps it, listed as unkilled among its remnants, and kills \
             it again when the session ends.\n"
        );
    }
}
