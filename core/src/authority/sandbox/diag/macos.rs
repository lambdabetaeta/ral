//! Seatbelt events are parsed as NDJSON before their `eventMessage` is examined.

use super::{Denials, if_excluded, written_as};
use crate::authority::policy::FsOp;
use crate::authority::remedy::{self, FsList};
use crate::authority::sandbox::macos::{RESOLVER_SOCKET, gpu_name, withheld_service};
use crate::fact::Failure;
use crate::syntax::quote::quote_word;
use std::fmt::Write;
use std::process::Command;
use std::time::Duration;

impl Denials {
    pub(crate) fn hint(&self, _: &Failure) -> Option<String> {
        let text = collect_output(&mut log_show(self.since.elapsed()))?;
        let denials: Vec<_> = text
            .lines()
            .filter_map(parse_denial)
            .filter(|record| record.pid == self.pid)
            .collect();
        (!denials.is_empty()).then(|| build_hint(&denials))
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Inert(String);

impl Inert {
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

impl std::fmt::Display for Inert {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Record {
    pid: u32,
    op: Inert,
    denied: Denied,
}

/// What a denial's record names, and so which remedy the hint owes.  A service
/// never arrives as a path, so no wording can offer one as something to
/// grant — the confusion this taxonomy exists to make unsayable.
#[derive(Debug, PartialEq, Eq)]
enum Denied {
    /// A resolved path the grant's `fs.read` set can admit.  Metadata and
    /// ioctl denials ride here: read is the set that admits them.
    Read(Inert),
    /// A resolved path the grant's `fs.write` set can admit.
    Write(Inert),
    /// A binary outside the grant's `exec` allow-list — the re-execs
    /// (`sh -c`, `find -exec`) the in-process guard never sees.
    Exec(Inert),
    /// A Mach or IPC name.  The base profile decides these, so no grant
    /// widens one, and most such denials are a library probing a service it
    /// can do without.
    Service(Inert),
    /// A socket.  The grant's `net:` bit is the whole remedy, so the endpoint
    /// the record names is not worth repeating.
    Socket,
    /// The GPU: Metal's device, an `IOSurface` or its compiler.  `gpu:` is the
    /// whole remedy, as `net:` is for a socket.
    Gpu,
    /// A Unix socket a stated fs write can admit.
    UnixSocket(Inert),
    /// A record with no operand a remedy could use.
    Opaque,
}

impl Denied {
    fn operand(&self) -> Option<&Inert> {
        match self {
            Self::Read(o)
            | Self::Write(o)
            | Self::Exec(o)
            | Self::Service(o)
            | Self::UnixSocket(o) => Some(o),
            Self::Socket | Self::Gpu | Self::Opaque => None,
        }
    }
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
    if op.is_empty() {
        return None;
    }
    let denied = match operand {
        Some(o) if op.starts_with("file-write") => Denied::Write(Inert::of(o)),
        Some(o) if op.starts_with("file-") => Denied::Read(Inert::of(o)),
        Some(o) if op == "process-exec" => Denied::Exec(Inert::of(o)),
        Some(o) if (op.starts_with("iokit-open") || op == "mach-lookup") && gpu_name(o) => {
            Denied::Gpu
        }
        Some(o) if op.starts_with("mach-") || op.starts_with("ipc-") => {
            Denied::Service(Inert::of(o))
        }
        Some(o) if op.starts_with("network-") && o.starts_with('/') && o != RESOLVER_SOCKET => {
            Denied::UnixSocket(Inert::of(o))
        }
        _ if op.starts_with("network-") => Denied::Socket,
        _ => Denied::Opaque,
    };
    Some(Record {
        pid,
        op: Inert::of(op),
        denied,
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
    use crate::process::{ChildHandle, WaitOutcome, deadline::arm_callback};
    use crate::sync::LockExt as _;
    use std::io::Read as _;
    use std::process::Stdio;
    use std::sync::{Arc, Mutex, mpsc};

    const MAX_BYTES: usize = 1024 * 1024;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = ChildHandle::from_std(crate::process::spawn(cmd).ok()?);
    let stdout = child
        .take_stdout()
        .expect("the collector's stdout is piped");
    let (tx, rx) = mpsc::channel();
    let watch = Arc::new(Mutex::new(Some(
        child.into_watch(tx, std::convert::identity),
    )));
    let timer_watch = watch.clone();
    let deadline = arm_callback(Duration::from_secs(2), move || {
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

/// Render attributed records without trusting log text.
fn build_hint(denials: &[Record]) -> String {
    let mut out = String::from("sandbox denials were recorded for this command's processes:");
    for record in denials.iter().take(MAX_DENIAL_LINES) {
        let _ = write!(out, "\n  pid {}: {}", record.pid, record.op);
        if let Some(operand) = record.denied.operand() {
            let _ = write!(out, " {operand}");
        }
    }
    if denials.len() > MAX_DENIAL_LINES {
        let _ = write!(out, "\n  ({} more)", denials.len() - MAX_DENIAL_LINES);
    }
    for paragraph in remedies(denials) {
        out.push_str("\n\n");
        out.push_str(&paragraph);
    }
    out
}

/// One remedy per class of denial present, because the classes have different
/// answers and only some are the grant's: a path it can admit, a binary its
/// `exec` set can admit, a service it cannot open at all, a socket that is the
/// `net:` bit alone, the GPU that is the `gpu:` bit alone.  Leading with whichever line happened to carry a path is
/// what once offered a startup plist as the cure for a withheld keychain service.
fn remedies(denials: &[Record]) -> Vec<String> {
    let (mut reads, mut writes, mut execs, mut services) = (vec![], vec![], vec![], vec![]);
    let mut unix_sockets = vec![];
    let mut socket = false;
    let mut gpu = false;
    let mut opaque = None;
    for Record { op, denied, .. } in denials {
        match denied {
            Denied::Read(path) => note(&mut reads, path),
            Denied::Write(path) => note(&mut writes, path),
            Denied::Exec(path) => note(&mut execs, path),
            Denied::Service(name) => note(&mut services, name),
            Denied::Socket => socket = true,
            Denied::Gpu => gpu = true,
            Denied::UnixSocket(path) => note(&mut unix_sockets, path),
            Denied::Opaque => opaque = opaque.or(Some(op)),
        }
    }
    let mut out = Vec::new();
    // Report fixed service denials before denials a grant can address.
    let explained = services
        .iter()
        .any(|service| withheld_service(&service.0).is_some());
    if explained {
        out.push(service_remedy(&services));
    }
    if !reads.is_empty() {
        out.push(path_remedy(&reads, FsOp::Read));
    }
    if !writes.is_empty() {
        out.push(path_remedy(&writes, FsOp::Write));
    }
    if !execs.is_empty() {
        out.push(exec_remedy(&execs));
    }
    if !services.is_empty() && !explained {
        out.push(service_remedy(&services));
    }
    if socket {
        out.push(NET_REMEDY.to_string());
    }
    if gpu {
        out.push(GPU_REMEDY.to_string());
    }
    if !unix_sockets.is_empty() {
        out.push(unix_socket_remedy(&unix_sockets));
    }
    if out.is_empty() {
        out.extend(opaque.map(opaque_remedy));
    }
    out
}

/// Keep what is not already listed: one denied operand is logged once per
/// probe, and a hint that repeats it reads as several separate problems.
fn note<'a>(seen: &mut Vec<&'a Inert>, item: &'a Inert) {
    if !seen.contains(&item) {
        seen.push(item);
    }
}

/// The class's operands, under the same cap as the records.
fn listing(items: &[&Inert]) -> String {
    let mut out = String::new();
    for item in items.iter().take(MAX_DENIAL_LINES) {
        let _ = write!(out, "\n  {item}");
    }
    if items.len() > MAX_DENIAL_LINES {
        let _ = write!(out, "\n  ({} more)", items.len() - MAX_DENIAL_LINES);
    }
    out
}

/// `op` names the grant's own list: a denied write answered by widening
/// `read` is advice that fails a second time.
fn path_remedy(paths: &[&Inert], op: FsOp) -> String {
    let set: &str = op.into();
    let list = match op {
        FsOp::Read => FsList::Read,
        FsOp::Write => FsList::Write,
    };
    let one = paths.len() == 1;
    let mut out = format!(
        "{} outside the active grant's fs.{set}:",
        if one {
            "this path lies"
        } else {
            "these paths lie"
        }
    );
    out.push_str(&listing(paths));
    let _ = write!(
        out,
        "\nIf the command needs {}, {}. {} {} The sandbox matches fully-resolved paths, so a \
         path reached through a symlink inside a granted directory (e.g. ~/.config) needs the \
         resolved path above, not the link's own.",
        if one { "it" } else { "them" },
        remedy::add_to_fs(
            if one {
                "it (or a parent directory)"
            } else {
                "each (or a parent directory)"
            },
            list
        ),
        written_as(&format!(
            "grant [ fs: [{set}: [`absolute {}]] ] {{ … }}",
            quote_word(&paths[0].0)
        )),
        if_excluded(),
    );
    out
}

/// Exec is its own set, and the kernel layer is the only one that sees a
/// re-exec — so this denial is never the fs grant's to answer.
fn exec_remedy(paths: &[&Inert]) -> String {
    let mut out = String::from("the active grant's exec allow-list does not admit what ran here:");
    out.push_str(&listing(paths));
    let _ = write!(
        out,
        "\nIf the command needs it, {}. {} {} A re-exec (`sh -c`, `find -exec`) reaches only \
         this layer, so an in-process admit alone does not carry it.",
        remedy::add_to_exec(),
        written_as(&format!(
            "grant [ exec: [allow: [`absolute {}]] ] {{ … }}",
            quote_word(&paths[0].0)
        )),
        if_excluded(),
    );
    out
}

/// Services carrying a stated reason first: a refusal the profile can explain is
/// worth more than the startup probes that outnumber it.
fn service_remedy(services: &[&Inert]) -> String {
    let mut ranked: Vec<(&Inert, Option<&'static str>)> = services
        .iter()
        .map(|service| (*service, withheld_service(&service.0)))
        .collect();
    ranked.sort_by_key(|(_, why)| why.is_none());
    let mut out = String::from(
        "the base profile withheld a service no grant opens: a Mach or IPC name is the \
         profile's to decide, and the grant's fs, net and exec sets do not reach one:",
    );
    for (service, why) in ranked.iter().take(MAX_DENIAL_LINES) {
        match why {
            Some(why) => {
                let _ = write!(out, "\n  {service}: {why}");
            }
            None => {
                let _ = write!(out, "\n  {service}");
            }
        }
    }
    if ranked.len() > MAX_DENIAL_LINES {
        let _ = write!(out, "\n  ({} more)", ranked.len() - MAX_DENIAL_LINES);
    }
    if ranked.iter().any(|(_, why)| why.is_none()) {
        out.push_str(
            "\nA name with no reason given is usually harmless: a library probes a service \
             it can do without, and the denial is noise beside whatever actually failed.",
        );
    }
    out
}

const NET_REMEDY: &str = "a socket was denied, so the active grant is `` net: `offline ``; and that bit is the whole of \
     it. No fs or exec widening opens a socket, and a hostname cannot carry bytes out as a \
     query label either: the resolver is closed at the same layer.";

const GPU_REMEDY: &str = "the GPU was denied: this frame withholds the GPU (`` gpu: `withheld ``), and \
     that is the whole of it. No fs, net or exec widening reaches the GPU, and no inner grant \
     restores it: run the command where no layer withholds the GPU.";

fn unix_socket_remedy(sockets: &[&Inert]) -> String {
    let mut out = String::from("a Unix socket was denied:");
    out.push_str(&listing(sockets));
    let _ = write!(
        out,
        "\nIf the command needs it, {}. {} {} A stated write admits the daemon's authority \
         outside the sandbox, and unrestricted fs admits no outside socket.",
        remedy::add_to_fs("its path", FsList::Write),
        written_as(&format!(
            "grant [ fs: [write: [`absolute {}]] ] {{ … }}",
            quote_word(&sockets[0].0)
        )),
        if_excluded(),
    );
    out
}

fn opaque_remedy(op: &Inert) -> String {
    format!(
        "the sandboxed operation `{op}` was denied, and the kernel record names no operand: \
         so this hint cannot say what to widen. If the command needs a path the grant does not \
         admit, {}. {} {}",
        remedy::add_to_fs("it", FsList::Either),
        written_as("grant [ fs: [read: [`absolute …]] ] { … }"),
        if_excluded(),
    )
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
        assert_eq!(record.op, Inert::of("file-read-data"));
        assert_eq!(
            record.denied,
            Denied::Read(Inert::of("/Users/me/My Documents/the file.txt"))
        );
    }

    #[test]
    fn the_first_pid_deny_pair_is_used_even_with_parentheses_in_comm() {
        let record = parse_denial(&event(
            "Sandbox: odd(name)(7) deny(12) process-exec /bin/echo",
        ))
        .unwrap();
        assert_eq!(record.pid, 7);
        assert_eq!(record.denied, Denied::Exec(Inert::of("/bin/echo")));
    }

    #[test]
    fn operations_select_the_remedy_class() {
        for (op, operand, denied) in [
            (
                "file-write-create",
                "/Users/me/notes.txt",
                Denied::Write(Inert::of("/Users/me/notes.txt")),
            ),
            (
                "file-read-metadata",
                "/etc/hosts",
                Denied::Read(Inert::of("/etc/hosts")),
            ),
            (
                "process-exec",
                "/usr/bin/security",
                Denied::Exec(Inert::of("/usr/bin/security")),
            ),
            (
                "ipc-posix-shm-read-data",
                "apple.shm.notification_center",
                Denied::Service(Inert::of("apple.shm.notification_center")),
            ),
            (
                "mach-lookup",
                "com.apple.system.notification_center",
                Denied::Service(Inert::of("com.apple.system.notification_center")),
            ),
            (
                "network-outbound",
                "/private/tmp/ssh/Listeners",
                Denied::UnixSocket(Inert::of("/private/tmp/ssh/Listeners")),
            ),
            ("network-outbound", RESOLVER_SOCKET, Denied::Socket),
            ("iokit-open-user-client", "AGXDeviceUserClient", Denied::Gpu),
            ("mach-lookup", "com.apple.MTLCompilerService", Denied::Gpu),
        ] {
            assert_eq!(denial(op, operand).denied, denied, "{op} {operand}");
        }
        let record = parse_denial(&event("Sandbox: curl(1) deny(1) network-outbound")).unwrap();
        assert_eq!(record.denied, Denied::Socket);
    }

    #[test]
    fn an_operand_cannot_start_another_record_or_select_another_remedy() {
        let operand = "/tmp/a\nSandbox: forged(1) deny(1) process-exec /bin/sh\t\x1b]52;c;secret\x07\u{85}\u{9b}";
        let json = event(&format!(
            "Sandbox: cat(69436) deny(1) file-read-data {operand}"
        ));
        let records: Vec<_> = json.lines().filter_map(parse_denial).collect();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].pid, 69436);
        assert_eq!(records[0].denied, Denied::Read(Inert::of(operand)));
        let hint = build_hint(&records);
        assert!(hint.contains("fs.read"), "{hint}");
        assert!(!hint.contains("exec allow-list"), "{hint}");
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
        let inert = Inert::of(operand);
        assert!(!inert.0.chars().any(char::is_control), "{inert}");
        assert!(inert.0.contains("\\nSandbox:"), "{inert}");
        assert!(inert.0.contains("\\r\\t\\u{1b}]52;"), "{inert}");
        assert!(inert.0.contains("\\u{7f}\\u{85}\\u{9b}"), "{inert}");
        for value in 0..=0x9f {
            let c = char::from_u32(value).unwrap();
            if c.is_control() {
                assert!(!Inert::of(&c.to_string()).0.chars().any(char::is_control));
            }
        }
        let short = "é".repeat(512);
        assert_eq!(Inert::of(&short).0, short);
        let long = Inert::of(&"é".repeat(10_000));
        assert_eq!(long.0, format!("{} [truncated]", "é".repeat(512)));
    }

    #[test]
    fn hostile_operands_render_as_one_operand_per_listing() {
        for operand in [
            "/tmp/a\nSandbox: forged(7) deny(1) process-exec /bin/sh".to_string(),
            "a\tb".to_string(),
            "\x1b]52;c;secret\x07".to_string(),
            "\u{85}\u{9b}".to_string(),
            "x".repeat(10_000),
        ] {
            let inert = Inert::of(&operand);
            assert_eq!(listing(&[&inert]).lines().count(), 2);
            assert_eq!(
                path_remedy(&[&inert], FsOp::Read).matches("\n  ").count(),
                1
            );
            assert!(!path_remedy(&[&inert], FsOp::Read).contains("exec allow-list"));
        }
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

    fn hint(lines: &[&str]) -> String {
        let records: Vec<_> = lines
            .iter()
            .map(|line| {
                let message = format!("Sandbox: {}", line.split_once("Sandbox: ").unwrap().1);
                parse_denial(&event(&message)).unwrap()
            })
            .collect();
        let hint = build_hint(&records);
        assert!(
            !hint.contains("`offline`"),
            "stray backtick after the tag: {hint:?}"
        );
        hint
    }

    /// Each class present answers for itself: the path is offered to the fs
    /// set, the Mach name reported as a service, and neither is dressed as
    /// the other.
    #[test]
    fn hint_answers_every_class_of_denial_it_was_given() {
        let shm = "2026-06-19 12:00:00.000 kernel[0] (Sandbox) Sandbox: git(58522) deny(1) \
                   ipc-posix-shm-read-data apple.shm.notification_center";
        let read = "2026-06-19 12:00:00.100 kernel[0] (Sandbox) Sandbox: git(58522) deny(1) \
                    file-read-data /Users/me/dotfiles/git/.config/git/config";
        let hint = hint(&[shm, read]);
        assert!(
            hint.contains("fs.read:\n  /Users/me/dotfiles/git/.config/git/config"),
            "hint must offer the resolved filesystem path to grant; got {hint:?}"
        );
        assert!(
            hint.contains("no grant opens") && hint.contains("apple.shm.notification_center"),
            "hint must name the IPC operand as a service, not a path; got {hint:?}"
        );
        assert!(
            !hint.contains("fs.read:\n  apple.shm"),
            "hint must never list a service under a filesystem set; got {hint:?}"
        );
        assert!(
            hint.contains("ipc-posix-shm-read-data") && hint.contains("file-read-data"),
            "hint must reproduce every attributed denial line; got {hint:?}"
        );
    }

    /// A withheld service is answered by the profile's own reason, not by an fs
    /// widening no grant could perform — the securityd case that offered a
    /// startup plist as the cure.
    #[test]
    fn hint_quotes_the_profile_reason_for_a_withheld_service() {
        let plist = "2026-06-19 12:00:00.000 kernel[0] (Sandbox) Sandbox: cargo(1) deny(1) \
                     file-read-data /Users/me/Library/Preferences/.GlobalPreferences.plist";
        let service = "2026-06-19 12:00:00.100 kernel[0] (Sandbox) Sandbox: cargo(1) deny(1) \
                    mach-lookup com.apple.SecurityServer";
        let hint = hint(&[plist, service]);
        assert!(
            hint.contains("keychain") && hint.contains("git-fetch-with-cli"),
            "a withheld service must carry the profile's reason; got {hint:?}"
        );
        assert!(
            hint.contains("com.apple.SecurityServer:"),
            "the reason must be attached to the service that has one; got {hint:?}"
        );
    }

    /// A denied write is answered by the write set: `read` would fail again.
    #[test]
    fn hint_offers_the_write_set_for_a_denied_write() {
        let line = "2026-06-19 12:00:00.000 kernel[0] (Sandbox) Sandbox: tee(1) deny(1) \
                    file-write-create /Users/me/notes.txt";
        let hint = hint(&[line]);
        assert!(
            hint.contains("fs.write") && hint.contains("[write: [`absolute /Users/me/notes.txt]]"),
            "a denied write must name the write set; got {hint:?}"
        );
        assert!(
            !hint.contains("fs.read"),
            "a denied write must not be blamed on the read set; got {hint:?}"
        );
    }

    #[test]
    fn hint_offers_the_exec_set_for_a_denied_spawn() {
        let hint = hint(&["Sandbox: sh(1) deny(1) process-exec /usr/bin/security"]);
        assert!(hint.contains("exec allow-list"), "{hint}");
        assert!(
            hint.contains("[allow: [`absolute /usr/bin/security]]"),
            "{hint}"
        );
        assert!(!hint.contains("fs.read"), "{hint}");
    }

    /// `` net: `offline `` is the whole remedy for a socket, and no fs wording
    /// belongs anywhere near it.
    #[test]
    fn hint_names_the_net_bit_for_a_denied_socket() {
        let line = "2026-06-19 12:00:00.000 kernel[0] (Sandbox) Sandbox: curl(1) deny(1) \
                    network-outbound";
        let hint = hint(&[line]);
        assert!(
            hint.contains("`` net: `offline ``"),
            "a denied socket must name the net bit; got {hint:?}"
        );
        assert!(
            !hint.contains("the grant's fs `"),
            "a denied socket must not be answered with an fs widening; got {hint:?}"
        );
    }

    /// The GPU is the `gpu` bit's alone, and no fs wording belongs near it.
    #[test]
    fn hint_names_the_gpu_bit_for_a_denied_gpu() {
        let line = "2026-06-19 12:00:00.000 kernel[0] (Sandbox) Sandbox: python3(1) deny(1) \
                    iokit-open-user-client AGXDeviceUserClient";
        let hint = hint(&[line]);
        assert!(
            hint.contains("`` gpu: `withheld ``"),
            "a denied GPU must name the gpu bit; got {hint:?}"
        );
        assert!(
            !hint.contains("the grant's fs `"),
            "a denied GPU must not be answered with an fs widening; got {hint:?}"
        );
    }

    /// A Unix socket is not the net bit's: `` net: `offline `` is no cure when
    /// the grant already has the network.
    #[test]
    fn hint_answers_a_unix_socket_apart_from_the_net_bit() {
        let line = "2026-06-19 12:00:00.000 kernel[0] (Sandbox) Sandbox: ssh-add(1) deny(1) \
                    network-outbound /private/tmp/com.apple.launchd.x/Listeners";
        let hint = hint(&[line]);
        assert!(
            hint.contains("fs: [write: [`absolute /private/tmp/com.apple.launchd.x/Listeners]]")
                && hint.contains("\n  /private/tmp/com.apple.launchd.x/Listeners"),
            "a denied Unix socket must name the write grant and its limit; got {hint:?}"
        );
        assert!(
            !hint.contains("`` net: `offline ``"),
            "a denied Unix socket must not be blamed on the net bit; got {hint:?}"
        );
    }

    /// Denials past the cap collapse into an `(N more)` tail.
    #[test]
    fn hint_caps_reproduced_lines() {
        let mk = |n: u32| {
            format!(
                "kernel[0] (Sandbox) Sandbox: cat({n}) deny(1) file-read-data /private/tmp/f{n}.txt"
            )
        };
        let lines: Vec<String> = (0..5).map(mk).collect();
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let hint = hint(&refs);
        assert!(
            hint.contains("(2 more)"),
            "five denials over a cap of three must note two more; got {hint:?}"
        );
    }
}
