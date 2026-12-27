//! A confined command never holds the person's terminal: alone or last in a
//! confined pipeline it has a private one, and elsewhere none.

use super::*;
use crate::common::plugins_ral;
use ral_core::io::ansi::strip;
use ral_core::syntax::quote_word;
use ral_core::test_helper::plugins_source;
use std::os::unix::fs::MetadataExt as _;
use std::time::Instant;

/// `body` under a grant that writes in the working directory alone.
fn confined(body: &str) -> String {
    format!("grant [allow: [read: [`absolute '/'], write: [`cwd .]]] {{ {body} }}")
}

/// Save what a program holds: the device of each standard stream that is a
/// terminal, and whether it can open `/dev/tty`.
const PROBE: &str = r#"
    my $named = open(my $tty, "+<", "/dev/tty") ? "tty" : "-";
    my @held = map { -t $_ ? (stat $_)[6] : "-" } (*STDIN, *STDOUT, *STDERR);
    open(my $said, ">", "$ARGV[0].part"); print $said "@held $named"; close $said;
    rename "$ARGV[0].part", $ARGV[0];
"#;

#[test]
fn only_a_command_alone_or_last_has_a_terminal_and_never_the_persons() {
    let _proof = ral_core::require_confinement!();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("probe.pl"), PROBE).unwrap();
    const RUN: &str = "^perl probe.pl held";
    let grant = |body: &str| confined(body);
    for (line, holds) in [
        (grant(RUN), "p p p tty"),
        (grant(&format!("let x = !{{ {RUN} }}")), "p - p tty"),
        (grant(&format!("{RUN} > out")), "p - p tty"),
        (grant(&format!("{RUN} < /dev/tty 2>&1")), "p p p tty"),
        (
            grant(&format!("{RUN} < /dev/null > out 2> /dev/null")),
            "- - - -",
        ),
        (grant(&format!("^true | {RUN}")), "- p p tty"),
        (grant(&format!("^true | {RUN} > out")), "- - p tty"),
        (grant(&format!("^true | !{{ ^true | {RUN} }}")), "- p p tty"),
        (grant(&format!("{RUN} | cat")), "- - - -"),
        (grant(&format!("^true | {RUN} | cat")), "- - - -"),
        (grant(&format!("!{{ ^true | {RUN} }} | cat")), "- - - -"),
        // A free stage reads the person's terminal itself.
        (format!("{} | cat", grant(RUN)), "- - - -"),
        (format!("^true | {}", grant(RUN)), "- - - -"),
        (
            format!("let h = spawn {{ {} }}; let r = await $h", grant(RUN)),
            "- - - -",
        ),
    ] {
        at_a_prompt_and_in_a_script(dir.path(), &line, |mut session, interactive| {
            let held = dir.path().join("held");
            let told = session.poll_until(WAIT, |_| held.exists());
            let persons = std::fs::metadata(session.name())
                .unwrap()
                .rdev()
                .to_string();
            let back = returned(&mut session, interactive);
            let text = session.finish();
            assert!(told && back, "{line}, {interactive}: {text}");
            let said = std::fs::read_to_string(&held).unwrap();
            std::fs::remove_file(held).unwrap();
            let holds_persons = said.split(' ').any(|device| device == persons);
            let private = |word: &str| word.parse::<u64>().is_ok();
            let words: Vec<_> = said
                .split(' ')
                .map(|w| if private(w) { "p" } else { w })
                .collect();
            assert!(!holds_persons, "{line}, {interactive}: {said}: {text}");
            assert_eq!(words.join(" "), holds, "{line}, {interactive}: {text}");
        });
    }
}

/// What a session of its own, or a place in ral's group, gives a command that
/// lives on: nothing typed after it, neither at ral's prompt nor in the parent shell.
#[test]
fn what_a_confined_command_leaves_reads_nothing() {
    let _proof = ral_core::require_confinement!();
    const LEAVE: &str = r#"
        use POSIX qw(setsid setpgid);
        my ($how, $group) = @ARGV;
        pipe(my $moved, my $tell);
        if (fork == 0) {
            $how eq "session" ? setsid : setpgid(0, $group);
            $SIG{TTIN} = $SIG{HUP} = "IGNORE";
            for my $fd (0 .. 3) {
                next if fork;
                open(STDIN, "<", "/dev/tty") if $fd == 3;
                open(STDIN, "<&=", $fd) if $fd == 1 || $fd == 2;
                alarm 60; syswrite $tell, "x"; close $tell;
                while (1) {
                    # Refused until ral has the terminal back.
                    if (!sysread(STDIN, my $got, 99)) { select(undef, undef, undef, 0.01); next }
                    open(my $f, ">>", "stolen"); print $f $got; close $f;
                }
            }
            sleep 60; exit;
        }
        for (0 .. 3) { sysread $moved, my $reads, 1 }
    "#;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("leave.pl"), LEAVE).unwrap();
    let stolen = dir.path().join("stolen");
    for how in ["session", "group"] {
        // Twice what the free round needed, so that an admitted reader has time to steal.
        let mut confined_lines = 11;
        for free in [true, false] {
            // A free command in ral's group reads as a peer; one apart reads by its descriptor.
            let mut ral = ral_command();
            ral.args(["-i", "--norc"])
                .current_dir(dir.path())
                .env("RAL_INTERACTIVE_MODE", "minimal");
            let mut session = PtySession::spawn_command(ral);
            let run = format!("^perl leave.pl {how} {}", session.pid());
            let run = if free { run } else { confined(&run) };
            session.send_line(&run);
            assert!(prompted_again(&mut session), "{}", session.text());
            // A free reader may be slow to come back to its read.
            let until = Instant::now() + WAIT;
            for line in 1000.. {
                session.send_line(&format!("echo $[{line}*2]"));
                let heard = session.poll_until(WAIT, |s| {
                    printed(&s.text(), &(line * 2).to_string()) || stolen.exists()
                });
                assert!(heard, "{how}: {}", session.text());
                let typed = line - 999;
                if free {
                    confined_lines = confined_lines.max(2 * typed);
                }
                if stolen.exists() || !free && typed >= confined_lines || Instant::now() > until {
                    break;
                }
            }
            // That a free one steals shows that the test would see it.
            assert_eq!(stolen.exists(), free, "{how}: {}", session.finish());
            if free {
                std::fs::remove_file(&stolen).unwrap();
            }
        }
    }
}

/// A free pager at the end keeps all its keys, whatever confined command runs
/// before it, in ral's pipeline or in the parent shell's.
#[test]
fn a_free_pager_loses_no_key_to_a_confined_command() {
    let _proof = ral_core::require_confinement!();
    const KEYS: usize = 200;
    let pager = format!(
        "stty raw -echo </dev/tty; echo up; n=$(dd bs=1 count={KEYS} </dev/tty 2>/dev/null | wc -c); \
         echo done; echo $((n)) > counted"
    );
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("pager"), pager).unwrap();
    // It runs until the pager has read, and reads what terminal it can.
    let first =
        confined("sh -c #'cat </dev/tty & cat <&2 & until [ -e counted ]; do sleep 0.05; done'#");
    let mut inside = under_sh(
        dir.path(),
        r#"exec "$0" "$1""#,
        &format!("{first} | sh pager"),
    );
    let outside = |inside: &mut PtySession| {
        let up = inside.wait_until(WAIT, |t| t.contains("up"));
        assert!(up, "{}", inside.text());
        for _ in 0..KEYS {
            inside.send("j");
            std::thread::sleep(Duration::from_millis(1));
        }
        let counted = dir.path().join("counted");
        let read = inside.poll_until(WAIT, |_| counted.exists());
        assert!(read, "{}", inside.text());
        inside.wait_for_exit(WAIT);
        assert_eq!(
            std::fs::read_to_string(&counted).unwrap().trim(),
            KEYS.to_string()
        );
        std::fs::remove_file(counted).unwrap();
    };
    outside(&mut inside);
    let mut peer = under_sh(dir.path(), r#""$0" "$1" | sh pager"#, &first);
    outside(&mut peer);
}

/// A key at a confined command's terminal is its own, and ends the line if it
/// dies of it; once the last stage has ended, it is the pipeline's.
#[test]
fn a_key_ends_a_confined_line_and_not_the_shell() {
    let _proof = ral_core::require_confinement!();
    for (job, up) in [
        ("sh -c #'echo up$((6*7)); exec sleep 30'#", true),
        (
            "let x = !{ sh -c #'echo up$((6*7)) >&2; exec sleep 30'# }",
            true,
        ),
        ("^true | sh -c #'echo up$((6*7)); exec sleep 30'#", true),
        (
            "^true | !{ sh -c #'echo up$((6*7)); exec sleep 30'# }",
            true,
        ),
        // The first stage alone is left.
        (
            "sh -c #'trap \"\" INT QUIT; exec sleep 30'# | sh -c #'echo up$((6*7))'#",
            false,
        ),
        (
            "sh -c #'exec sleep 30'# | !{ let x = !{from-string}; return () }",
            false,
        ),
    ] {
        for key in [CTRL_C, CTRL_BACKSLASH] {
            let mut session = PtySession::spawn();
            session.send_line(&format!("{}; echo $[1234*2]", confined(job)));
            if job.contains("up$") {
                let up = session.wait_until(WAIT, |t| t.contains("up42"));
                assert!(up, "{job}: {}", session.text());
            }
            if !up {
                let anchored = session.poll_until(WAIT, |s| {
                    let modes = s.termios().local_modes;
                    s.foreground_pgid() != Some(s.pid())
                        && modes.contains(rustix::termios::LocalModes::ISIG)
                });
                assert!(anchored, "{job}: {}", session.text());
            }
            session.send([key]);
            let ended = returned(&mut session, true);
            session.send_line("echo $[2*3]");
            let lives = session.wait_until(WAIT, |t| printed(t, "6"));
            let text = session.finish();
            assert!(ended && lives, "{job}, {key}: {text}");
            assert!(!printed(&text, "2468"), "{job}, {key}: ran on: {text}");
        }
    }
}

/// Job control, Ctrl-C handled, Ctrl-Z and a new size, as in a shell of one's own.
#[test]
fn a_confined_shell_has_job_control() {
    let _proof = ral_core::require_confinement!();
    // `%SIG` would defer the handler to the end of a read that the signal came just before.
    const READ: &str = r#"use POSIX qw(SIGCONT sigaction); $| = 1;
        sigaction SIGCONT, POSIX::SigAction->new(sub { print "back", 6 * 7, "\n" });
        print "go", 6 * 7, "\n"; while (<>) { print "in:$_" }"#;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("read.pl"), READ).unwrap();
    let line = confined("^bash --norc --noprofile -i");
    at_a_prompt_and_in_a_script(dir.path(), &line, |mut session, interactive| {
        for (keys, answer) in [
            ("PS1=ready; echo up$((6*7))\r", "up42"),
            ("perl read.pl\r", "go42"),
            ("typed\r", "in:typed"),
            ("\x1a", "Stopped"),
            ("echo jobs$((6*7))\r", "jobs42"),
            ("fg\r", "back42"),
            ("again\r", "in:again"),
            // Bash loses a line typed before it prompts again.
            ("\x03", "ready"),
            ("echo lives$((6*7))\r", "lives42"),
        ] {
            let sent = session.text().len();
            session.send(keys);
            let said = session.wait_until(WAIT, |t| t[sent..].contains(answer));
            assert!(said, "{keys:?}, {interactive}: {}", session.text());
        }
        session.resize(33, 101);
        session.send_line("until [ \"$(stty size)\" = '33 101' ]; do sleep 0.05; done; exit");
        let back = returned(&mut session, interactive);
        assert!(back, "{interactive}: {}", session.finish());
    });
}

/// The end of a command's output is shown, and shown first; a paste and an output
/// do not wait for each other.
#[test]
fn every_byte_crosses_a_private_terminal() {
    let _proof = ral_core::require_confinement!();
    let dir = tempfile::tempdir().unwrap();
    let many = (0..20).map(|_| confined("sh -c #'seq 1 3000; printf LAST'#"));
    let many: Vec<_> = many.map(|line| format!("{line}\necho ' next'")).collect();
    let mut session = under_sh(dir.path(), r#"exec "$0" "$1""#, &many.join("\n"));
    assert!(session.wait_for_exit(WAIT).success(), "{}", session.text());
    let shown = session.finish().replace('\r', "");
    let numbers: Vec<_> = (1..=3000).map(|n| n.to_string()).collect();
    let all = format!("{}\nLAST next\n", numbers.join("\n")).repeat(20);
    assert!(shown.ends_with(&all), "{shown}");

    // The terminal takes nothing for a while as the command ends.
    let line = confined("sh -c #'seq 1 6000; printf LAST'#");
    let mut session = under_sh(dir.path(), r#"exec "$0" "$1""#, &line);
    std::thread::sleep(Duration::from_millis(1500));
    assert!(session.wait_for_exit(WAIT).success(), "{}", session.text());
    let shown = session.finish().replace('\r', "");
    assert!(shown.ends_with("\n6000\nLAST"), "{shown}");

    let flood = "stty raw -echo; echo up; head -c 300000 /dev/zero | tr '\\0' f; \
        head -c 20000 | tr -dc p | wc -c > pasted";
    std::fs::write(dir.path().join("flood"), flood).unwrap();
    let mut session = under_sh(dir.path(), r#"exec "$0" "$1""#, &confined("sh flood"));
    assert!(session.wait_until(WAIT, |t| t.contains("up")));
    session.paste(&vec![b'p'; 20_000]);
    assert!(session.wait_for_exit(WAIT).success(), "{}", session.text());
    let pasted = std::fs::read_to_string(dir.path().join("pasted")).unwrap();
    assert_eq!(pasted.trim(), "20000");
    assert_eq!(session.finish().matches('f').count(), 300_000);
}

/// Not one that floods the terminal from a session of its own, once the command
/// has ended, and not one that a stage left with its pipe.
#[test]
fn a_leftover_holds_nobody_up() {
    let _proof = ral_core::require_confinement!();
    const FLOOD: &str = r#"use POSIX qw(setsid); pipe(my $r, my $w);
        if (fork == 0) { setsid; close $r; $SIG{HUP} = "IGNORE"; close $w;
            1 while syswrite(STDOUT, "z" x 4096); exit }
        close $w; sysread $r, my $x, 1;"#;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("flood.pl"), FLOOD).unwrap();
    for line in [
        "^perl flood.pl",
        "sh -c #'yes & sleep 0.1'#",
        "^true | perl flood.pl",
        "sh -c #'sleep 60 & echo up'# | cat",
        "sh -c #'sleep 60 & echo up'# 2> errors | cat",
    ] {
        let mut session = under_sh(dir.path(), r#"exec "$0" "$1""#, &confined(line));
        let ended = session.wait_for_exit(WAIT);
        assert!(ended.success(), "{line}: {ended}");
    }
}

/// However ral ends, but for a kill, the terminal is as it was before.
#[test]
fn a_ral_that_is_ended_leaves_the_terminal_as_it_found_it() {
    let _proof = ral_core::require_confinement!();
    let dir = tempfile::tempdir().unwrap();
    for line in [
        "sleep 30",
        "^true | sleep 30",
        "sh -c #'stty raw -echo -opost; exec sleep 30'#",
    ] {
        for signal in [libc::SIGTERM, libc::SIGHUP] {
            let mut session = under_sh(dir.path(), r#"exec "$0" "$1""#, &confined(line));
            let before = session.termios();
            session.wait_for_carried_keys(WAIT);
            session.signal(signal);
            let ended = session.wait_for_exit(WAIT);
            let after = session.termios();
            assert_eq!(
                after.local_modes, before.local_modes,
                "{line}, {signal}: {ended}"
            );
            assert_eq!(
                after.input_modes, before.input_modes,
                "{line}, {signal}: {ended}"
            );
            assert_eq!(
                after.output_modes, before.output_modes,
                "{line}, {signal}: {ended}"
            );
        }
    }
}

/// Not even one that leads a session of its own and dies of no signal; but it is asked
/// to end before, and hears of a hang-up, which its supervisor alone is told.
#[test]
fn a_cancelled_program_does_not_outlive_ral() {
    let _proof = ral_core::require_confinement!();
    const LEAVE: &str = r#"use POSIX qw(setsid); $| = 1;
        for my $name (qw(INT TERM HUP)) {
            $SIG{$name} = sub { open(my $f, ">>", "heard"); print $f "$name "; close $f }
        }
        until (-e "heard") { kill HUP => getppid; select(undef, undef, undef, 0.05) }
        setsid;
        while (1) { open(my $f, ">>", "beats"); print $f "."; close $f;
            print "up\n"; select(undef, undef, undef, 0.02) }"#;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("leave.pl"), LEAVE).unwrap();
    let mut session = under_sh(dir.path(), r#"exec "$0" "$1""#, &confined("^perl leave.pl"));
    let up = session.wait_until(WAIT, |t| t.contains("up"));
    assert!(up, "{}", session.text());
    session.signal(libc::SIGTERM);
    session.wait_for_exit(WAIT);
    let beats = || std::fs::metadata(dir.path().join("beats")).unwrap().len();
    std::thread::sleep(Duration::from_millis(100));
    let last = beats();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(beats(), last, "the program lives on: {}", session.text());
    let heard = std::fs::read_to_string(dir.path().join("heard")).unwrap();
    assert!(
        heard.starts_with("HUP ") && heard.ends_with(" TERM "),
        "{heard}"
    );
}

/// A shell that stops ral has its terminal back, keeps it while ral runs on in
/// the background, and gives it to the command again.
#[test]
fn a_stopped_ral_gives_the_terminal_up() {
    let _proof = ral_core::require_confinement!();
    let dir = tempfile::tempdir().unwrap();
    let script = confined("sh -c #'echo up$((6*7)); read x; echo got:$x'#");
    let mut shell = under_sh(
        dir.path(),
        "PS1=idle exec bash --norc --noprofile -i",
        &script,
    );
    let ral = ral_command().get_program().to_str().unwrap().to_owned();
    shell.send_line(&format!("'{ral}' script.ral"));
    assert!(
        shell.wait_until(WAIT, |t| t.contains("up42")),
        "{}",
        shell.text()
    );
    let job = shell.foreground_pgid().unwrap();
    // SAFETY: the test's own job.
    unsafe { libc::kill(-job, libc::SIGSTOP) };
    assert!(
        shell.wait_until(WAIT, |t| t.contains("Stopped")),
        "{}",
        shell.text()
    );
    for (keys, answer) in [
        ("echo stopped$((6*7))\r", "stopped42"),
        ("bg\recho behind$((6*7))\r", "behind42"),
        ("fg\rtyped\r", "got:typed"),
    ] {
        shell.send(keys);
        let said = shell.wait_until(WAIT, |t| t.contains(answer));
        assert!(said, "{keys:?}: {}", shell.finish());
    }
    // Until then what is typed is the command's.
    let idle = |t: &str| t.rsplit("got:typed").next().unwrap().contains("idle");
    assert!(shell.wait_until(WAIT, idle), "{}", shell.text());
    shell.send_line("echo back$((6*7))");
    let back = shell.wait_until(WAIT, |t| t.contains("back42"));
    assert!(back, "{}", shell.finish());
}

const WAITS: &str = "echo up$((6*7)); until [ -e go ]; do sleep 0.02; done";

/// A prompt in `dir` again after `line`, which awaited `go` while each of `keys` was
/// typed and taken.
fn typed_over(dir: &Path, surface: &str, line: &str, keys: &[&[u8]]) -> PtySession {
    let mut ral = ral_command();
    ral.args(["-i", "--norc"])
        .current_dir(dir)
        .env("HOME", dir)
        .env("XDG_STATE_HOME", dir)
        .env("TERM", "xterm")
        .env("RAL_INTERACTIVE_MODE", surface);
    let mut session = PtySession::spawn_command(ral);
    let prompted = session.wait_until(WAIT, |t| t.contains('❯'));
    assert!(prompted, "{}", session.text());
    session.send_line(&confined(line));
    let up = session.wait_until(WAIT, |t| t.contains("up42"));
    assert!(up, "{}", session.text());
    session.wait_for_carried_keys(WAIT);
    for keys in keys {
        session.send(keys);
        session.wait_for_taken_keys(WAIT);
    }
    let ended = session.text().len();
    std::fs::write(dir.join("go"), "").unwrap();
    let back = session.wait_until(WAIT, |t| t[ended..].contains('❯'));
    assert!(back, "{}", session.text());
    session
}

/// A line typed over a confined command's end is whole at the next prompt, or it is
/// refused there: its end alone never runs.
#[test]
fn a_line_typed_over_the_end_is_never_cut() {
    let _proof = ral_core::require_confinement!();
    // The terminal gives a character in halves, too.
    let begun: [&[u8]; 2] = [b"echo '\xc3", b"\xa9' $[12"];
    for (surface, modes, whole) in [
        ("full", "", true),
        ("full", "stty -echo;", false),
        ("minimal", "", false),
        ("full", "stty raw -echo;", false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let line = format!("sh -c #'{modes} {WAITS}'#");
        let mut session = typed_over(dir.path(), surface, &line, &begun);
        session.send_line("34*2]");
        let settled = session.wait_until(WAIT, |t| printed(t, "é 2468") || t.contains("not run"));
        let text = session.finish();
        assert!(settled, "{surface}, {modes}: {text}");
        assert_eq!(
            printed(&text, "é 2468"),
            whole,
            "{surface}, {modes}: {text}"
        );
    }
}

/// What was typed ahead of a confined command's end and never read is told of: the next
/// line entered is refused, once, and is not kept.
#[test]
fn a_line_that_no_command_read_refuses_the_next_once() {
    let _proof = ral_core::require_confinement!();
    let reads = |body: &str| format!("sh -c #'{body}'#");
    let waits = reads(WAITS);
    for (line, typed, refused) in [
        (waits.clone(), "mkdir lost\r", true),
        (waits.clone(), "mkdir lost\recho $[12", true),
        (waits.clone(), "\r\r", false),
        (reads(&format!("{WAITS}; read a")), "mkdir lost\r", false),
        (
            reads(&format!("{WAITS}; read a")),
            "one\rmkdir lost\r",
            true,
        ),
        // The rest of a line, and what a program in raw mode left of one.
        (
            reads(&format!("{WAITS}; dd bs=1 count=5 2>&1")),
            "echo mkdir lost\r",
            true,
        ),
        (
            reads(&format!("{WAITS}; dd bs=1 count=10 2>&1")),
            "mkdir lost\r",
            true,
        ),
        (
            reads(&format!("stty raw -echo; {WAITS}; stty sane")),
            "mkdir lo",
            true,
        ),
        (
            reads(&format!("stty raw echo; {WAITS}; dd bs=1 count=5 2>&1")),
            "mkdir lo",
            true,
        ),
        (
            format!(
                "grant [allow: [read: [`absolute '/'], write: [`cwd .]], deny: [read: [`absolute /dev/tty]]] {{ {waits} }}"
            ),
            "mkdir lost\r",
            true,
        ),
        // Whoever ran since read nothing of it, and nobody has been told.
        (format!("{waits}; sh -c #'exit 0'#"), "mkdir lost\r", true),
        (format!("^true | {waits}"), "mkdir lost\r", true),
    ] {
        for surface in ["full", "minimal"] {
            let dir = tempfile::tempdir().unwrap();
            let mut session = typed_over(dir.path(), surface, &line, &[typed.as_bytes()]);
            let told = "typed; type it again";
            let first = if refused { told } else { "2468" };
            for (run, says) in [("echo $[1234*2]", first), ("echo $[1234*3]", "3702")] {
                session.send_line(run);
                // Said, and a prompt after it.
                let said = |t: &str| t.rsplit_once(says).is_some_and(|(_, t)| t.contains('❯'));
                let said = session.wait_until(WAIT, said);
                assert!(said, "{line}, {typed:?}: no {says}: {}", session.text());
            }
            let text = strip(&session.finish());
            let case = format!("{surface}, {line}, {typed:?}: {text}");
            assert_eq!(text.matches(told).count(), usize::from(refused), "{case}");
            assert_eq!(printed(&text, "2468"), !refused, "{case}");
            assert!(!dir.path().join("lost").exists(), "{case}");
            let kept = std::fs::read_to_string(dir.path().join("ral/history")).unwrap();
            assert_eq!(kept.contains("1234*2"), !refused, "{case}: {kept}");
        }
    }
}

/// Neither a Ctrl-C at the prompt nor an open quote puts the refusal off.
#[test]
fn a_refusal_is_neither_forgotten_nor_late() {
    let _proof = ral_core::require_confinement!();
    let line = format!("sh -c #'{WAITS}'#");
    for surface in ["full", "minimal"] {
        for (keys, next) in [("\x03", "echo $[1234*2]"), ("", "echo \"open")] {
            let dir = tempfile::tempdir().unwrap();
            let mut session = typed_over(dir.path(), surface, &line, &[b"mkdir lost\r"]);
            let prompts = session.text().matches('❯').count();
            session.send(keys);
            let again = |t: &str| keys.is_empty() || t.matches('❯').count() > prompts;
            assert!(session.wait_until(WAIT, again), "{}", session.text());
            session.send_line(next);
            let told = session.wait_until(WAIT, |t| t.contains("typed; type it again"));
            let text = session.finish();
            assert!(told && !printed(&text, "2468"), "{surface}, {next}: {text}");
        }
    }
}

/// A Ctrl-D typed before a command has its terminal ends its input there too.
#[test]
fn an_early_end_of_input_reaches_the_command() {
    let _proof = ral_core::require_confinement!();
    let dir = tempfile::tempdir().unwrap();
    let mut session = under_sh(
        dir.path(),
        r#"sleep 0.3; exec "$0" "$1""#,
        &confined("^cat"),
    );
    session.send("typed\r\x04");
    let ended = session.wait_for_exit(WAIT);
    assert!(ended.success(), "{ended}: {}", session.text());
}

/// A line that a key queued is not the person's: it runs, and what they typed over
/// the command before it is still theirs.
#[test]
fn a_queued_line_is_not_refused_for_what_was_typed() {
    let _proof = ral_core::require_confinement!();
    let dir = tempfile::tempdir().unwrap();
    let (go, queued) = (dir.path().join("go"), dir.path().join("queued"));
    let first = confined("sh -c #'echo up$((6*7)); until [ -e go ]; do sleep 0.02; done'#");
    let adds = format!(
        "`key [key: 'ctrl-t', guard: `always, handler: {{ |_| [`run {}, `run 'echo b > queued'] }}]",
        quote_word(&first)
    );
    plugins_ral(
        dir.path(),
        &plugins_source(&format!("[[name: p, adds: [{adds}]]]")),
    );
    let mut ral = ral_command();
    ral.args(["-i", "--surface", "readline"])
        .current_dir(dir.path())
        .env("HOME", dir.path())
        .env("XDG_CONFIG_HOME", dir.path())
        .env("XDG_STATE_HOME", dir.path())
        .env("TERM", "xterm");
    let mut session = PtySession::spawn_command(ral);
    let prompted = session.wait_until(WAIT, |t| t.contains('❯'));
    assert!(prompted, "{}", session.text());
    session.send([20]);
    let up = session.wait_until(WAIT, |t| t.contains("up42"));
    assert!(up, "{}", session.text());
    session.wait_for_carried_keys(WAIT);
    session.send("echo $[12");
    // The private terminal's echo: waited for here, it is not taken for the editor's.
    let echoed = session.wait_until(WAIT, |t| t.contains("echo $[12"));
    assert!(echoed, "{}", session.text());
    let ended = session.text().len();
    std::fs::write(go, "").unwrap();
    let shown = session.wait_until(WAIT, |t| {
        let after = strip(&t[ended..]);
        after.contains("echo $[12") || after.contains("not run")
    });
    assert!(shown, "{}", session.text());
    session.send_line("34*2]");
    let ran = session.wait_until(WAIT, |t| printed(&strip(t), "2468"));
    assert!(ran && queued.exists(), "{}", session.finish());
}

/// Ctrl-C at the prompt discards the start of a line, so the next line runs.
#[test]
fn a_ctrl_c_drops_the_start_of_a_line() {
    let _proof = ral_core::require_confinement!();
    let dir = tempfile::tempdir().unwrap();
    let mut session = PtySession::spawn_command({
        let mut ral = ral_command();
        ral.args(["-i", "--norc"])
            .current_dir(dir.path())
            .env("RAL_INTERACTIVE_MODE", "minimal");
        ral
    });
    session.send_line(&confined(
        "sh -c #'echo up$((6*7)); until [ -e go ]; do sleep 0.02; done'#",
    ));
    let up = session.wait_until(WAIT, |t| t.contains("up42"));
    assert!(up, "{}", session.text());
    session.wait_for_carried_keys(WAIT);
    session.send("echo $[12");
    session.wait_for_taken_keys(WAIT);
    std::fs::write(dir.path().join("go"), "").unwrap();
    assert!(prompted_again(&mut session), "{}", session.text());
    session.send([CTRL_C]);
    let again = session.wait_until(WAIT, |t| t.matches('❯').count() >= 3);
    assert!(again, "{}", session.text());
    session.send_line("echo $[1234*2]");
    let ran = session.wait_until(WAIT, |t| printed(t, "2468") || t.contains("not run"));
    let text = session.finish();
    assert!(ran && printed(&text, "2468"), "{text}");
}

/// A ral that its shell stopped and sent to the background takes no terminal for
/// the next command of a last stage.
#[test]
fn a_last_stage_in_the_background_is_lent_nothing() {
    let _proof = ral_core::require_confinement!();
    let dir = tempfile::tempdir().unwrap();
    // It outlives its shell, so each command ends of itself.
    let script = confined(
        "^true | !{ sh -c #'echo up$((6*7)); exec sleep 1.5'#; \
         sh -c #'echo next$((6*7)); exec sleep 3'# }",
    );
    let mut shell = under_sh(
        dir.path(),
        "PS1=idle exec bash --norc --noprofile -i",
        &script,
    );
    let ral = ral_command().get_program().to_str().unwrap().to_owned();
    shell.send_line(&format!("'{ral}' script.ral"));
    assert!(
        shell.wait_until(WAIT, |t| t.contains("up42")),
        "{}",
        shell.text()
    );
    let job = shell.foreground_pgid().unwrap();
    // SAFETY: the test's own job.
    unsafe { libc::kill(-job, libc::SIGSTOP) };
    assert!(
        shell.wait_until(WAIT, |t| t.contains("Stopped")),
        "{}",
        shell.text()
    );
    shell.send_line("bg; echo behind$((6*7))");
    assert!(
        shell.wait_until(WAIT, |t| t.contains("behind42")),
        "{}",
        shell.text()
    );
    assert!(
        shell.wait_until(WAIT, |t| t.contains("next42")),
        "{}",
        shell.text()
    );
    assert_eq!(
        shell.foreground_pgid(),
        Some(shell.pid()),
        "{}",
        shell.text()
    );
}

/// A command that is given no terminal has no key to die of.
#[test]
fn a_signal_without_a_terminal_is_a_failure_and_no_key() {
    let _proof = ral_core::require_confinement!();
    let dir = tempfile::tempdir().unwrap();
    for (streams, runs_on) in [("< /dev/null > out 2> out", true), ("> out", false)] {
        let line = format!("attempt {{ sh -c #'kill -INT $$'# {streams} }}; echo $[1234*2]");
        at_a_prompt_and_in_a_script(dir.path(), &confined(&line), |mut session, interactive| {
            let ended = if interactive {
                prompted_again(&mut session)
            } else {
                session.wait_for_exit(WAIT).success() == runs_on
            };
            let text = session.finish();
            assert!(ended, "{streams}, {interactive}: {text}");
            assert_eq!(
                printed(&text, "2468"),
                runs_on,
                "{streams}, {interactive}: {text}"
            );
        });
    }
}
