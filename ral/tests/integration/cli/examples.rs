//! The example programs, run on fixture files and argv by the real binary.

use crate::common::{Output, output, ral_command};
use std::path::{Path, PathBuf};

fn example(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../examples")
        .join(name)
        .join(format!("{name}.ral"))
}

fn write_csv<const N: usize>(path: &Path, records: &[[&str; N]]) {
    let mut writer = csv::Writer::from_path(path).unwrap();
    for record in records {
        writer.write_record(record).unwrap();
    }
    writer.flush().unwrap();
}

/// The rows of `out`, not maps: a repeated header is part of the contract.
fn rows(out: &Output) -> Vec<Vec<String>> {
    assert_eq!(out.status, 0, "{out:?}");
    csv::ReaderBuilder::new()
        .has_headers(false)
        .from_reader(out.stdout.as_bytes())
        .records()
        .map(|row| row.unwrap().iter().map(str::to_owned).collect())
        .collect()
}

#[test]
fn csv_select_encodes_cells_in_requested_order_with_repeats() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input.csv");
    let records = [
        ["plain", "comma,header", "quote\"header", "CRLF\r\nheader"],
        ["", "a,b", "\"one\"\n", "雪🙂\r"],
    ];
    write_csv(&input, &records);
    let select = |columns: &[&str]| {
        output(
            ral_command()
                .arg(example("csv-select"))
                .arg(&input)
                .args(columns),
            "",
        )
    };
    let [plain, comma, quote, crlf] = records[0];
    assert_eq!(
        rows(&select(&[crlf, quote, comma, plain, quote])),
        records.map(|[p, c, q, l]| [l, q, c, p, q])
    );
    let out = select(&["missing"]);
    assert_ne!(out.status, 0, "{out:?}");
    assert!(out.stderr.contains("no such column: missing"), "{out:?}");
    assert_eq!(out.stdout, "");
}

#[test]
fn join_csv_decodes_both_unsorted_inputs_and_encodes_only_matches() {
    let dir = tempfile::tempdir().unwrap();
    let (left, right) = (dir.path().join("left.csv"), dir.path().join("right.csv"));
    let (a, b) = ("a,\n\"key\"", "b\r\nkey");
    write_csv(
        &left,
        &[["id", "left"], [b, "L,b"], ["only", "-"], [a, "L\na"]],
    );
    write_csv(
        &right,
        &[["id", "right"], [a, "R\"a"], ["none", "-"], [b, "R\rb"]],
    );
    let out = output(
        ral_command()
            .arg(example("join-csv"))
            .args([&left, &right])
            .arg("id"),
        "",
    );
    assert_eq!(
        rows(&out),
        [
            ["id", "left", "right"],
            [b, "L,b", "R\rb"],
            [a, "L\na", "R\"a"]
        ]
    );
}

/// The alarm cancels a probe that never answers; a port that is up ends the
/// alarm.
#[cfg(unix)]
#[test]
fn wait_for_port_reports_a_port_up_or_gives_up_at_its_deadline() {
    for (probe, status, says) in [
        ("exit 0", 0, "host.invalid:43210 is up"),
        (
            "exec /bin/sleep 300",
            1,
            "host.invalid:43210 never came up within 1s",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        crate::common::executable(
            &dir.path().join("nc"),
            &format!("#!/bin/sh\necho \"$*\" >> \"$0.argv\"\n{probe}\n"),
        );
        let out = output(
            ral_command()
                .arg(example("wait-for-port"))
                .args(["host.invalid", "43210", "1"])
                .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display())),
            "",
        );
        assert_eq!(out.status, status, "{out:?}");
        assert!(
            out.stdout.contains(says) || out.stderr.contains(says),
            "{out:?}"
        );
        let argv = std::fs::read_to_string(dir.path().join("nc.argv")).unwrap();
        assert_eq!(argv, "-z -w 1 -- host.invalid 43210\n");
    }
}
