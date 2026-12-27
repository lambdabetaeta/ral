//! `ral --audit`: stderr holds one JSON envelope, the run's whole ending and
//! its trail.  `--pretty` may change the bytes, never the value.

#![cfg(unix)]

use crate::common::{Output, Scratch, mkfifo, output, ral, ral_bin};
use serde_json::{Value, json};
use std::process::Command;

/// Under a limit on the size of a file, as on a full disk.
#[test]
fn an_audited_programs_lost_output_fails_it_and_publishes_nothing() {
    let dir = Scratch::new("audit_full");
    let file = dir.join("backup");
    let script = format!("!{{ ^seq 1 100000 }} > '{}'", file.display());
    // Alone, `seq` writes the file and fails; audited, ral does.
    for (flags, status) in [(&["-c"][..], 1), (&["--audit", "-c"], 125)] {
        std::fs::write(&file, "old").unwrap();
        let limited = "trap '' XFSZ; ulimit -f 16; exec \"$@\"";
        let mut limited_ral = Command::new("/bin/sh");
        limited_ral.args(["-c", limited, "sh"]).arg(ral_bin());
        let out = output(limited_ral.args(flags).arg(&script), "");
        assert_eq!(out.status, status, "{flags:?}");
        assert!(out.stderr.contains("File too large"), "{flags:?}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "old", "{flags:?}");
    }
}

/// Its last words too, which no later write of its own can miss.
#[test]
fn an_audited_programs_lost_last_words_fail_it() {
    let dir = Scratch::new("audit_last_words");
    mkfifo(&dir.join("fifo"));
    for line in [
        // An unfinished line that the run's own output does not take ...
        "trap '' XFSZ; ulimit -f 0; \"$0\" --audit -c '^printf x' > full",
        // ... and a redirect whose reader has gone.
        ": < fifo & \"$0\" --audit -c '!{ ^sleep 0.3; ^printf x } > fifo'",
    ] {
        let mut sh = Command::new("/bin/sh");
        let sh = sh.args(["-c", line]).arg(ral_bin()).current_dir(&dir.0);
        assert_ne!(output(sh, "").status, 0, "{line}");
    }
}

/// The JSON dump, which the debug traces share stderr with.
fn dump(out: &Output) -> &str {
    let at = out.stderr.find("\n{").map_or(0, |at| at + 1);
    &out.stderr[at..]
}

fn report(out: &Output) -> Value {
    serde_json::from_str(dump(out)).unwrap_or_else(|e| panic!("{e}: {out:?}"))
}

/// Remove the wall-clock stamps, in which two runs of one script differ.
fn untimed(mut value: Value) -> Value {
    fn strip(value: &mut Value) {
        match value {
            Value::Object(fields) => {
                fields.retain(|key, _| key != "start" && key != "end");
                fields.values_mut().for_each(strip);
            }
            Value::Array(items) => items.iter_mut().for_each(strip),
            _ => {}
        }
    }
    strip(&mut value);
    value
}

#[test]
fn an_audit_dumps_the_outcome_and_the_trail_with_what_each_command_wrote() {
    let script = "/bin/echo one; /bin/echo two";
    let compact = ral(&["--audit", "-c", script]);
    let pretty = ral(&["--audit", "--pretty", "-c", script]);
    for out in [&compact, &pretty] {
        assert_eq!(
            (out.status, out.stdout.as_str()),
            (0, "one\ntwo\n"),
            "{out:?}"
        );
    }
    assert_eq!(dump(&compact).trim_end().lines().count(), 1, "{compact:?}");
    assert!(dump(&pretty).lines().count() > 1, "{pretty:?}");
    let root = untimed(report(&compact));
    assert_eq!(root, untimed(report(&pretty)));

    let keys: Vec<_> = root.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["outcome", "trail"]);
    let wrote = |i: usize| {
        let what = &root["trail"][i]["what"];
        assert_eq!(what["tag"], "command", "{root}");
        let command = &what["payload"];
        (&command["argv"][1], &command["stdout"])
    };
    assert_eq!(root["trail"].as_array().unwrap().len(), 2, "{root}");
    assert_eq!(wrote(0), (&json!("one"), &json!("one\n")), "{root}");
    assert_eq!(wrote(1), (&json!("two"), &json!("two\n")), "{root}");
}

#[test]
fn an_audited_failure_is_the_record_a_program_reads() {
    let out = ral(&["--audit", "-c", "fail [status: 64, message: nope]"]);
    assert_eq!(
        report(&out)["outcome"]["payload"],
        json!({
            "frame": "fail",
            "message": "nope",
            "site": {"col": 1, "line": 1, "script": "-c"},
            "status": 64,
        })
    );
}

#[test]
fn an_audit_names_how_the_run_ended() {
    for (script, status, outcome) in [
        ("echo hi", 0, json!({"tag": "ok"})),
        (
            "{ echo hi }",
            0,
            json!({"tag": "ok", "payload": {"tag": "opaque", "payload": {"type": "block"}}}),
        ),
        ("exit 3", 3, json!({"tag": "exited", "payload": 3})),
    ] {
        let out = ral(&["--audit", "-c", script]);
        assert_eq!(out.status, status, "{script}: {out:?}");
        assert_eq!(report(&out)["outcome"], outcome, "{script}");
    }
    for (script, status, tag) in [
        ("fail [status: 64, message: nope]", 64, "err"),
        (
            "/bin/sh -c 'kill -INT $PPID'; /bin/sleep 30",
            130,
            "stopped",
        ),
        ("let = ", 125, "static"),
    ] {
        let out = ral(&["--audit", "-c", script]);
        assert_eq!(out.status, status, "{script}: {out:?}");
        assert_eq!(report(&out)["outcome"]["tag"], tag, "{script}");
    }
}

#[test]
fn audit_without_a_script_or_command_is_rejected() {
    let out = ral(&["--audit"]);
    assert_eq!(out.status, 125, "{out:?}");
    assert_eq!(out.stdout, "");
}

#[test]
fn a_withheld_verb_is_a_check_in_the_trail() {
    let out = ral(&["--audit", "-c", "grant [allow: [shell: []]] { cd / }"]);
    let trail = &report(&out)["trail"];
    let check = &trail[0]["what"]["payload"];
    assert_eq!(
        (&check["resource"], &check["decision"], &check["fields"]),
        (
            &json!({"tag": "shell"}),
            &json!({"tag": "denied"}),
            &json!({"verb": "chdir"})
        ),
        "{out:?}"
    );
}

/// Workers end when they end; the trail holds them in birth order.
#[test]
fn a_gathers_workers_stand_in_birth_order() {
    let script = "par { |d| /bin/sleep $d; return () } ['0.6', '0.3', '0'] $[3]";
    let out = ral(&["--audit", "-c", script]);
    let trail = report(&out)["trail"].as_array().unwrap().clone();
    let slept: Vec<_> = trail
        .iter()
        .filter(|seen| seen["what"]["tag"] == "command")
        .map(|seen| seen["what"]["payload"]["argv"][1].clone())
        .collect();
    assert_eq!(slept, ["0.6", "0.3", "0"], "{out:?}");
}
