//! Seatbelt events are parsed as NDJSON before their `eventMessage` is examined.

use super::Denials;
use crate::authority::sandbox::macos::withheld_service;
use crate::fact::Failure;
use std::fmt::Write;
use std::process::Command;
use std::time::Duration;

impl Denials {
    pub(crate) fn hint(&self, _: &Failure) -> Option<String> {
        let text = collect_output(&mut log_show(self.since.elapsed()))?;
        let mut denials = Vec::new();
        for record in text.lines().filter_map(parse_denial) {
            // One denied operand is logged once per probe.
            if record.pid == self.pid && !denials.contains(&record) {
                denials.push(record);
            }
        }
        (!denials.is_empty()).then(|| build_hint(&denials))
    }
}

#[derive(Debug, PartialEq, Eq)]
struct EscapedText(String);

impl EscapedText {
    fn of(text: &str) -> Self {
        let mut out = String::new();
        let mut chars = text.chars();
        for c in chars.by_ref().take(512) {
            match c {
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if c.is_control() => {
                    let _ = write!(out, "\\u{{{:x}}}", u32::from(c));
                }
                c => out.push(c),
            }
        }
        if chars.next().is_some() {
            out.push_str(" [truncated]");
        }
        Self(out)
    }
}

impl std::fmt::Display for EscapedText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Record {
    pid: u32,
    op: EscapedText,
    /// What was denied, where the record names it: a path, a service or a socket.
    operand: Option<EscapedText>,
}

fn parse_denial(line: &str) -> Option<Record> {
    #[derive(serde::Deserialize)]
    struct Event {
        #[serde(rename = "eventMessage")]
        message: String,
    }
    let event: Event = serde_json::from_str(line).ok()?;
    let message = event.message.strip_prefix("Sandbox: ")?;
    let (pid, rest) = message.match_indices('(').find_map(|(start, _)| {
        let after = &message[start + 1..];
        let end = after.find(|c: char| !c.is_ascii_digit())?;
        if end == 0 {
            return None;
        }
        let pid = &after[..end];
        let deny = after[end..].strip_prefix(") deny(")?;
        let end = deny.find(|c: char| !c.is_ascii_digit())?;
        if end == 0 {
            return None;
        }
        Some((pid, deny[end..].strip_prefix(") ")?))
    })?;
    let pid = pid.parse().ok()?;
    let rest = rest.trim_start();
    let (op, operand) = rest
        .split_once(char::is_whitespace)
        .map_or((rest, None), |(op, operand)| {
            (op, (!operand.is_empty()).then_some(operand))
        });
    (!op.is_empty()).then(|| Record {
        pid,
        op: EscapedText::of(op),
        operand: operand.map(EscapedText::of),
    })
}

fn log_show(elapsed: Duration) -> Command {
    use crate::site::{Silent, site};
    let mut cmd = site!(Silent::LogShow, Command::new("/usr/bin/log"));
    cmd.args([
        "show",
        "--predicate",
        "eventMessage BEGINSWITH \"Sandbox: \"",
        "--style",
        "ndjson",
        "--last",
        &format!("{}s", elapsed.as_secs().saturating_add(1)),
    ]);
    cmd
}

fn collect_output(cmd: &mut Command) -> Option<String> {
    use crate::process::{ChildHandle, Deadlines, WaitOutcome};
    use crate::sync::LockExt as _;
    use std::io::Read as _;
    use std::process::Stdio;
    use std::sync::{Arc, Mutex, mpsc};

    const MAX_BYTES: usize = 1024 * 1024;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let deadlines = Deadlines::start().ok()?;
    crate::process::ensure_installed().ok()?;
    let mut child = ChildHandle::from_std(crate::process::spawn(cmd).ok()?);
    let stdout = child
        .take_stdout()
        .expect("the collector's stdout is piped");
    let (tx, rx) = mpsc::channel();
    let watch = Arc::new(Mutex::new(Some(
        child.into_watch(tx, std::convert::identity),
    )));
    let timer_watch = watch.clone();
    let deadline = deadlines.arm(Duration::from_secs(2), move || {
        if let Some(watch) = timer_watch.lock_ignore_poison().as_ref() {
            watch.kill();
        }
    });
    let mut bytes = Vec::new();
    let read = stdout.take(MAX_BYTES as u64).read_to_end(&mut bytes);
    let failed = read.is_err() || bytes.len() == MAX_BYTES;
    if failed && let Some(watch) = watch.lock_ignore_poison().as_ref() {
        watch.kill();
    }
    let outcome = rx.recv();
    // Disarm before reaping: the watch pins the PID.
    let timed_out = if let Some(claimed) = deadline.disarm() {
        claimed.wait();
        true
    } else {
        false
    };
    let watch = watch
        .lock_ignore_poison()
        .take()
        .expect("the collector owns its watch");
    if outcome.is_err() {
        watch.kill();
    }
    let reaped = watch.reap();
    if failed || timed_out || reaped.is_err() || !matches!(outcome, Ok(WaitOutcome::Exited(0))) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

/// Records shown before the hint starts counting.
const MAX_DENIAL_LINES: usize = 3;

const REMEDY: &str = "If the command needs one of these, widen the grant that withholds it: a path is in its \
     `allow: [read: …]` or `allow: [write: …]`, a Unix socket in `write` alone, a program in its \
     `allow: [run: …]`, the network and the GPU, with the services they use, in its `net` and `gpu`; any other Mach \
     or IPC service is the base profile's, which no grant opens.";

/// Render attributed records without trusting log text.
fn build_hint(denials: &[Record]) -> String {
    let mut out = String::from("sandbox denials were recorded for this command's processes:");
    for Record { pid, op, operand } in denials.iter().take(MAX_DENIAL_LINES) {
        let _ = write!(out, "\n  pid {pid}: {op}");
        if let Some(operand) = operand {
            let _ = write!(out, " {operand}");
            if let Some(why) = withheld_service(&operand.0) {
                let _ = write!(out, " ({why})");
            }
        }
    }
    if denials.len() > MAX_DENIAL_LINES {
        let _ = write!(out, "\n  ({} more)", denials.len() - MAX_DENIAL_LINES);
    }
    out.push_str("\n\n");
    out.push_str(REMEDY);
    out
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use std::time::Instant;

    fn event(message: &str) -> String {
        serde_json::json!({"eventMessage": message}).to_string()
    }

    fn denial(op: &str, operand: &str) -> Record {
        parse_denial(&event(&format!(
            "Sandbox: cat(69436) deny(1) {op} {operand}"
        )))
        .unwrap()
    }

    #[test]
    fn parses_pid_operation_and_resolved_path_with_spaces() {
        let record = denial("file-read-data", "/Users/me/My Documents/the file.txt");
        assert_eq!(record.pid, 69436);
        assert_eq!(record.op, EscapedText::of("file-read-data"));
        let operand = EscapedText::of("/Users/me/My Documents/the file.txt");
        assert_eq!(record.operand, Some(operand));
    }

    #[test]
    fn the_first_pid_deny_pair_is_used_even_with_parentheses_in_comm() {
        let record = parse_denial(&event(
            "Sandbox: odd(name)(7) deny(12) process-exec /bin/echo",
        ))
        .unwrap();
        assert_eq!(record.pid, 7);
        assert_eq!(record.operand, Some(EscapedText::of("/bin/echo")));
    }

    #[test]
    fn an_operand_cannot_start_another_record() {
        let operand = "/tmp/a\nSandbox: forged(1) deny(1) process-exec /bin/sh\t\x1b]52;c;secret\x07\u{85}\u{9b}";
        let json = event(&format!(
            "Sandbox: cat(69436) deny(1) file-read-data {operand}"
        ));
        let records: Vec<_> = json.lines().filter_map(parse_denial).collect();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].pid, 69436);
        assert_eq!(records[0].operand, Some(EscapedText::of(operand)));
        let hint = build_hint(&records);
        assert!(!hint.contains("\nSandbox:"), "{hint}");
        assert!(!hint.contains('\x1b'), "{hint}");
    }

    #[test]
    fn invalid_events_and_headers_are_rejected() {
        for message in [
            "prefix Sandbox: cat(1) deny(1) file-read-data /tmp/a",
            "Sandbox: cat(x) deny(1) file-read-data /tmp/a",
            "Sandbox: cat(1) deny(x) file-read-data /tmp/a",
            "Sandbox: cat(1) deny() file-read-data /tmp/a",
            "Sandbox: cat(999999999999999999999) deny(1) file-read-data /tmp/a\nSandbox: forged(7) deny(1) process-exec /bin/sh",
            "Sandbox: cat(1) deny(1) ",
        ] {
            assert!(parse_denial(&event(message)).is_none(), "{message}");
        }
        assert!(parse_denial("Sandbox: cat(1) deny(1) file-read-data /tmp/a").is_none());
        assert!(parse_denial(r#"{"eventMessage":7}"#).is_none());
    }

    #[test]
    fn inert_escapes_controls_and_caps_unicode_scalars() {
        let operand = "a\nSandbox: forged(7) deny(1) process-exec /bin/sh\r\t\x1b]52;c;secret\x07\x7f\u{85}\u{9b}";
        let inert = EscapedText::of(operand);
        assert!(!inert.0.chars().any(char::is_control), "{inert}");
        assert!(inert.0.contains("\\nSandbox:"), "{inert}");
        assert!(inert.0.contains("\\r\\t\\u{1b}]52;"), "{inert}");
        assert!(inert.0.contains("\\u{7f}\\u{85}\\u{9b}"), "{inert}");
        for value in 0..=0x9f {
            let c = char::from_u32(value).unwrap();
            if c.is_control() {
                assert!(
                    !EscapedText::of(&c.to_string())
                        .0
                        .chars()
                        .any(char::is_control)
                );
            }
        }
        let short = "é".repeat(512);
        assert_eq!(EscapedText::of(&short).0, short);
        let long = EscapedText::of(&"é".repeat(10_000));
        assert_eq!(long.0, format!("{} [truncated]", "é".repeat(512)));
    }

    fn fixture(role: &str) -> Command {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "authority::sandbox::diag::macos::tests::collector_fixture",
            "--nocapture",
        ])
        .env("RAL_DIAG_FIXTURE", role);
        cmd
    }

    #[test]
    fn collector_fixture() {
        use std::io::Write as _;
        match std::env::var("RAL_DIAG_FIXTURE").as_deref() {
            Ok("hang") => loop {
                std::thread::park();
            },
            Ok("flood") => {
                let _ = std::io::stdout().write_all(&vec![b'x'; 2 * 1024 * 1024]);
            }
            Ok("success") => crate::outln!("collector marker"),
            Ok("failure") => std::process::exit(1),
            _ => {}
        }
    }

    #[test]
    fn a_failed_or_bounded_collector_supplies_no_hint() {
        assert!(
            collect_output(&mut fixture("success"))
                .unwrap()
                .contains("collector marker")
        );
        for role in ["hang", "flood", "failure"] {
            let started = Instant::now();
            let diagnostic = collect_output(&mut fixture(role));
            assert!(diagnostic.is_none(), "{role}: {diagnostic:?}");
            assert!(
                started.elapsed() < Duration::from_secs(4),
                "{role} exceeded its bound"
            );
        }
    }

    /// Each denial is told as recorded, a service with the profile's own
    /// reason, up to the cap; the remedy is said once.
    #[test]
    fn a_hint_tells_each_denial_and_one_remedy() {
        let path = "/Users/me/.config/git/config";
        let mut records = vec![
            denial("file-read-data", path),
            denial("mach-lookup", "com.apple.SecurityServer"),
            parse_denial(&event("Sandbox: curl(1) deny(1) network-outbound")).unwrap(),
        ];
        let whole = build_hint(&records);
        assert!(whole.contains(&format!("pid 69436: file-read-data {path}\n")));
        assert!(whole.contains("com.apple.SecurityServer (securityd hands out keychain"));
        assert!(whole.contains("pid 1: network-outbound\n"));
        assert!(
            whole.ends_with(REMEDY) && !whole.contains("more)"),
            "{whole}"
        );
        records.extend(["/a", "/b"].map(|at| denial("file-read-data", at)));
        assert!(build_hint(&records).contains("(2 more)"));
    }
}
