use super::edit::{builtin_edit_hash, builtin_edit_replace, no_unique_match, window_hashes};
use super::*;
use crate::failure::{EditFailure, ExarchFailure, LiteralMiss};

fn dressed_shell() -> Shell {
    let mut runtime = ral_core::test_helper::core_runtime();
    let builtins = builtins();
    for set in builtins.statics {
        runtime.install_builtins(set);
    }
    for set in &builtins.captured {
        runtime.install_captured_builtins(set);
    }
    Shell::fresh(runtime.into(), ral_core::test_helper::process_cwd(), true)
}

#[test]
fn eol_round_trips_byte_for_byte() {
    for body in ["a\r\nb\r\n", "a\r\r\nb", "a\r\nb\n", "a\rb", "a\n", ""] {
        let eol = Eol::of(body.as_bytes());
        assert_eq!(eol.encode(&eol.decode(body.to_string())), body);
    }
    assert!(
        matches!(Eol::of(b"a\r\nb\n"), Eol::Lf),
        "a mixed file stays raw"
    );
}

/// A `\r\n` split across reads still counts as one CRLF ending.
#[test]
fn eol_scan_agrees_with_eol_across_chunks() {
    for body in ["a\r\nb\r\n", "\na\r\n", "a\r\nb\n", "a\r\r\nb"] {
        let bytes = body.as_bytes();
        for cut in 0..=bytes.len() {
            let mut scan = EolScan::default();
            scan.feed(&bytes[..cut]);
            scan.feed(&bytes[cut..]);
            assert_eq!(
                matches!(scan.eol(), Eol::Crlf),
                matches!(Eol::of(bytes), Eol::Crlf),
                "{body:?} cut at {cut}"
            );
        }
    }
}

/// A line may reach the limit but not pass it, whichever reads carry it.
#[test]
fn line_run_names_the_first_long_line() {
    let at = vec![b'x'; LONGEST_LINE];
    let mut run = LineRun::default();
    assert!(run.feed(b"short\n").is_ok());
    assert!(run.feed(&at).is_ok());
    assert!(run.feed(b"\nshort\nx").is_ok());
    let past = run.feed(&at).expect_err("one byte past the limit");
    assert_eq!(past.0, 4);
}

/// Lines equal in themselves and at equal offsets witness apart by their
/// surroundings, and those deep in a run by their index in the file as read.
#[test]
fn window_hashes_are_unique_among_repeated_lines() {
    let around = |name: &str| {
        let lines = |n| (0..n).map(move |k| format!("    {name}{k}"));
        let target = std::iter::once("    target".to_string());
        lines(5).chain(target).chain(lines(6)).collect::<Vec<_>>()
    };
    let mut run = vec!["dup".to_string(); 200];
    run[0] = "head".into();
    for rows in [[around("a"), around("b")].concat(), run] {
        let hashes = window_hashes(&rows);
        let distinct: std::collections::HashSet<&String> = hashes.iter().collect();
        assert_eq!(distinct.len(), rows.len());
    }
}

/// A family builtin serialises its argument, so a block anywhere in it is
/// refused where it is written, and data of any shape is not.
#[test]
fn a_family_builtin_refuses_a_block_in_its_argument_statically() {
    let shell = dressed_shell();
    let codes = |src: &str| -> Vec<&'static str> {
        match ral_core::compile::compile_and_typecheck(
            src,
            shell.session_schemes(),
            ral_core::source::FileId::DUMMY,
            None,
            ral_core::typecheck::Unit::Script,
            &ral_core::process::SessionScope::default().child(),
            &mut |_, _, _| {
                Err(ral_core::compile::UseRefusal::Unavailable {
                    reason: "this builtin type-checking test has no module loader",
                })
            },
        ) {
            Ok(_) => Vec::new(),
            Err(ral_core::compile::CompileError::Parse(e)) => {
                panic!("{src:?} must parse, got: {e}")
            }
            Err(ral_core::compile::CompileError::Elaborate(errors)) => {
                panic!("{src:?} must elaborate, got: {errors:?}")
            }
            Err(ral_core::compile::CompileError::Types(errs)) => {
                errs.iter().map(|e| e.kind.code()).collect()
            }
            Err(ral_core::compile::CompileError::Use { refusal, .. }) => {
                panic!("{src:?} must not load a module, got: {refusal}")
            }
            Err(
                e @ (ral_core::compile::CompileError::Stopped(_)
                | ral_core::compile::CompileError::Thread(_)),
            ) => panic!("{src:?}: {e}"),
        }
    };
    for refused in [
        "exarch-agents `reply { return 1 }",
        "exarch-agents `reply [a: [{ return 1 }]]",
        "exarch-pins `set [key: 'k', body: `card { return 1 }]",
    ] {
        assert_eq!(codes(refused), ["T0074"], "{refused}");
    }
    for admitted in [
        "exarch-agents `reply [a: [1, 2], b: `ok]",
        "exarch-pins `set [key: 'k', body: `text [spans: []]]",
    ] {
        assert!(codes(admitted).is_empty(), "{admitted}");
    }
}

/// The perimeter test's exarch half: a row whose result only its own call
/// determines is a boundary.  `surface`'s open record is an argument as
/// well as the answer, so it is no cast.
#[test]
fn a_result_only_variable_in_the_exarch_tables_is_a_boundary() {
    for entry in EXARCH_BUILTINS.iter().chain(harness::HARNESS_BUILTINS) {
        let scheme = ral_core::test_access::builtin_scheme(entry);
        assert!(
            !ral_core::test_access::has_nonunit_argument(scheme),
            "{}: a `nonunit` argument",
            entry.decl.name
        );
        assert!(
            !ral_core::test_access::has_result_only_var(scheme) || entry.decl.is_boundary(),
            "{}: a result only its own call determines, and it is no boundary",
            entry.decl.name
        );
    }
    let boundaries: Vec<&str> = EXARCH_BUILTINS
        .iter()
        .chain(harness::HARNESS_BUILTINS)
        .filter(|entry| entry.decl.is_boundary())
        .map(|entry| entry.decl.name.as_ref())
        .collect();
    assert_eq!(
        boundaries,
        [
            "exarch-agents",
            "exarch-board",
            "exarch-pins",
            "exarch-context"
        ]
    );
}

#[test]
fn every_exarch_doc_gives_its_usage() {
    for entry in EXARCH_BUILTINS.iter().chain(harness::HARNESS_BUILTINS) {
        assert_ne!(entry.decl.synopsis(), entry.decl.doc, "{}", entry.decl.name);
    }
}

#[test]
fn every_boundary_in_the_exarch_manifest_returns_data() {
    let shell = dressed_shell();
    // Only the engine's runtime sees whether a survivor is possible at all.
    assert!(shell.lookup_builtin("detach").is_none());
    for name in shell.builtin_names() {
        let entry = shell
            .lookup_builtin(name)
            .expect("every manifest name has a builtin entry");
        if entry.decl.is_boundary() {
            assert!(
                ral_core::test_access::boundary_result_is_data(
                    ral_core::test_access::builtin_scheme(&entry)
                ),
                "{name}: a boundary must return data with deep rows"
            );
        }
    }
}

/// Sourcing the closures and installing their docs is one act, so `help`
/// names the helpers on exactly the shells that have them.
#[test]
fn help_lists_a_library_section_only_on_a_shell_that_sourced_it() {
    use ral_core::protocol::Run;
    use ral_core::shell::run::{RunReport, RunRequest};
    use ral_core::source::SourceOrigin;

    let help = |mut shell: Shell| {
        let run = Run::captured("help", SourceOrigin::named("<test>"));
        let RunReport::Ran {
            ending, captured, ..
        } = shell.run(RunRequest::from(run))
        else {
            panic!("`help` must run")
        };
        ending.into_settled().expect("`help` must run cleanly");
        String::from_utf8(captured.expect("a captured run").stdout.bytes).expect("UTF-8")
    };
    let bare = help(ral_core::test_helper::core_shell());
    assert!(!bare.contains("Library:"), "{bare}");
    let dressed = help(crate::boot::test_shell());
    assert!(
        dressed.contains("Library:") && dressed.contains("view-text-around"),
        "{dressed}"
    );
}

type Builtin = fn(&[Value], &Mooring, &mut Shell) -> Settled<Value>;

/// The refusal of a call which must fail and stay catchable.
fn refusal(shell: &mut Shell, builtin: Builtin, args: &[Value]) -> Error {
    match builtin(args, &Mooring::adrift(), shell) {
        Err(ral_core::shell::runtime::Break::Error(error)) => error,
        _ => panic!("expected a catchable refusal"),
    }
}

fn edit_reason(cause: EditFailure) -> Reason {
    Reason::host(&ExarchFailure::Edit(cause))
}

fn edit(hash: &str, line: &str) -> Value {
    Value::map(vec![
        ("hash".into(), Value::string(hash)),
        ("line".into(), Value::string(line)),
    ])
}

/// The hint is the call's own, read where the refusal is printed.
fn assert_hint(error: &Error, hint: &str) {
    assert_eq!(error.hints(), [Box::<str>::from(hint)]);
    assert_eq!(error.reason.advice(), Vec::<String>::new());
    let plain = error.plain();
    assert!(plain.contains(&format!("\nhint: {hint}")), "{plain}");
}

/// A witness of a line that no window tells apart, taken before the file changed.
#[test]
fn edit_hash_refuses_a_witness_from_a_long_repeat_once_the_file_changes() {
    let block: Vec<String> = (0..200).map(|k| format!("line {k}")).collect();
    let twice = [block.clone(), block].concat().join("\n");
    let equal = vec!["a"; 130].join("\n");
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("file");
    let path = ral_core::path::shown(&file);
    let mut shell = dressed_shell();
    for (before, at, after) in [
        (&twice, 99, format!("new\n{twice}")),
        (&equal, 64, equal.replace('a', "b")),
    ] {
        let hash = window_hashes(&rows_of(before))[at].clone();
        std::fs::write(&file, &after).unwrap();
        let args = [
            Value::string(path.as_str()),
            Value::list(vec![edit(&hash, "changed")]),
        ];
        let error = refusal(&mut shell, builtin_edit_hash, &args);
        assert_eq!(
            error.reason,
            edit_reason(EditFailure::HashAbsent {
                path: path.clone(),
                hash,
            })
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), after);
    }
}

#[test]
fn a_crlf_replacement_of_a_crlf_file_gains_no_return() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("file");
    std::fs::write(&file, "a\r\n").unwrap();
    let path = ral_core::path::shown(&file);
    let args = [path.as_str(), "a\r\n", "b\r\n"].map(Value::string);
    assert!(builtin_edit_replace(&args, &Mooring::adrift(), &mut dressed_shell()).is_ok());
    let hash = window_hashes(&rows_of("b\n"))[0].clone();
    let args = [
        Value::string(path),
        Value::list(vec![edit(&hash, "c\r\nd")]),
    ];
    assert!(builtin_edit_hash(&args, &Mooring::adrift(), &mut dressed_shell()).is_ok());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "c\r\nd\r\n");
}

#[test]
fn edit_hash_refuses_a_stale_or_repeated_target_before_writing() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("file");
    let path = ral_core::path::shown(&file);
    std::fs::write(&file, "body").unwrap();
    let mut shell = dressed_shell();
    let hash = window_hashes(&rows_of("body"))[0].clone();
    let good = || edit(&hash, "changed");
    for (edits, cause) in [
        (
            vec![good(), edit("stale", "changed")],
            EditFailure::HashAbsent {
                path: path.clone(),
                hash: "stale".into(),
            },
        ),
        (
            vec![good(), good()],
            EditFailure::DuplicateTargetLine {
                path: path.clone(),
                line: 1usize.into(),
            },
        ),
    ] {
        let args = [Value::string(path.as_str()), Value::list(edits)];
        let error = refusal(&mut shell, builtin_edit_hash, &args);
        assert_eq!(error.reason, edit_reason(cause));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "body");
    }
}

#[test]
fn literal_misses_keep_proven_evidence_and_distinct_match_counts() {
    for (body, from, evidence) in [
        ("a\nb", r"a\nb", LiteralMiss::Escapes),
        (
            "  indented",
            "indented",
            LiteralMiss::Indentation(1usize.into()),
        ),
        ("absent", "different", LiteralMiss::Absent),
    ] {
        let error = no_unique_match(body, from, "file", &[]);
        assert_eq!(error.hints(), []);
        assert_ne!(error.reason.advice(), Vec::<String>::new());
        let path = "file".into();
        assert_eq!(
            error.reason,
            edit_reason(EditFailure::NoLiteralMatch { path, evidence })
        );
    }
    let starts = ral_core::shell::builtins::strings::occurrence_starts("x x\nx", "x");
    assert_eq!(
        no_unique_match("x x\nx", "x", "file", &starts).reason,
        edit_reason(EditFailure::MultipleLiteralMatches {
            path: "file".into(),
            matches: 3usize.into(),
            lines: vec![1usize.into(), 2usize.into()],
        })
    );
    let args = ["unread", "", "new"].map(Value::string);
    let empty = refusal(&mut dressed_shell(), builtin_edit_replace, &args);
    assert_eq!(empty.reason, edit_reason(EditFailure::EmptyFrom));
}

#[test]
fn a_refusal_of_many_matches_names_only_the_first_lines() {
    let body = "x\n".repeat(1000);
    let starts = ral_core::shell::builtins::strings::occurrence_starts(&body, "x");
    let told = no_unique_match(&body, "x", "file", &starts)
        .reason
        .to_string();
    assert!(
        told.contains("1000 times")
            && told.contains("first on lines 1, 2,")
            && told.contains("9, 10;"),
        "{told}"
    );
}

#[test]
fn the_text_tools_refuse_a_file_past_what_ral_reads_whole() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("huge");
    let sparse = std::fs::File::create(&file).unwrap();
    sparse.set_len(ral_core::io::TEXT_LIMIT as u64 + 1).unwrap();
    let path = ral_core::path::shown(&file);
    let args = [Value::string(path), Value::int(1), Value::int(2)];
    let error = refusal(&mut dressed_shell(), builtin_view_text, &args);
    assert!(error.plain().contains("64 MiB"), "{}", error.plain());
}

#[test]
fn a_search_refuses_more_hits_than_ral_holds() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("many"), "x\n".repeat(1 << 20)).unwrap();
    let args = [
        Value::string("x"),
        Value::string(ral_core::path::shown(root.path())),
    ];
    let error = refusal(&mut dressed_shell(), builtin_grep_files, &args);
    assert_eq!(error.reason, Reason::host(&ExarchFailure::TooManyMatches));
    assert_ne!(error.reason.advice(), Vec::<String>::new());
}

#[test]
fn text_tools_hint_at_a_missing_file_and_at_one_that_is_not_text() {
    let root = tempfile::tempdir().unwrap();
    let missing = ral_core::path::shown(root.path().join("missing.txt"));
    let binary = root.path().join("binary.bin");
    std::fs::write(&binary, [0xff, 0xfe]).unwrap();
    let binary = ral_core::path::shown(&binary);
    let mut shell = dressed_shell();
    let window = || vec![Value::int(1), Value::int(2)];
    let tools: [(&str, Builtin, Vec<Value>); 4] = [
        ("view-text", builtin_view_text, window()),
        ("view-hash", builtin_view_hash, window()),
        (
            "edit-hash",
            builtin_edit_hash,
            vec![Value::list(vec![edit("000000", "x")])],
        ),
        (
            "edit-replace",
            builtin_edit_replace,
            ["old", "new"].map(Value::string).into(),
        ),
    ];
    let quoted = quote_native(OsStr::new(&missing));
    for (tool, builtin, rest) in tools {
        let on = |path: &str| [vec![Value::string(path)], rest.clone()].concat();
        let error = refusal(&mut shell, builtin, &on(&missing));
        assert_eq!(error.context(), Some(tool));
        assert_hint(
            &error,
            &format!(
                "{quoted} does not exist; {tool} never creates a file; `to-string BODY > path` writes a new one"
            ),
        );
        let error = refusal(&mut shell, builtin, &on(&binary));
        assert_hint(&error, "these tools read and edit text only");
    }
}

#[test]
fn walkers_attach_not_found_hint_on_absent_root() {
    let root = tempfile::tempdir().unwrap();
    let missing = ral_core::path::shown(root.path().join("absent"));
    let quoted = quote_native(OsStr::new(&missing));
    let mut shell = dressed_shell();
    let walkers: [(&str, Builtin, Value); 4] = [
        ("grep-files", builtin_grep_files, Value::string("needle")),
        ("grep-hidden", builtin_grep_hidden, Value::string("needle")),
        ("explore-dir", builtin_explore_dir, Value::int(2)),
        ("find-files", builtin_find_files, Value::string("q")),
    ];
    for (tool, builtin, first) in walkers {
        let args = [first, Value::string(missing.as_str())];
        let error = refusal(&mut shell, builtin, &args);
        assert_eq!(error.context(), Some(tool));
        assert!(
            matches!(
                &error.reason,
                Reason::Io(io)
                    if io.operation == IoOperation::Walk
                        && matches!(&io.subject, IoSubject::Path(path) if path == &quoted)
            ),
            "{tool}: {:?}",
            error.reason
        );
        assert_hint(
            &error,
            &format!(
                "{quoted} does not exist; the path is a file or directory, relative to the cwd or absolute"
            ),
        );
    }
}

#[test]
fn range_refusals_use_generic_one_sided_and_half_open_wording() {
    let mut shell = dressed_shell();
    let tools: [(&str, Builtin); 2] = [
        ("view-text", builtin_view_text),
        ("view-hash", builtin_view_hash),
    ];
    for (tool, builtin) in tools {
        let half_open = |end| {
            format!(
                "end must be greater than start (the range [start, end) is half-open), got start=5, end={end}"
            )
        };
        for (start, end, says) in [
            (0, 5, "field \"start\": must be at least 1, got 0".into()),
            (1, -2, "field \"end\": must be at least 1, got -2".into()),
            (5, 5, half_open(5)),
            (5, 3, half_open(3)),
        ] {
            let args = [Value::string("unused"), Value::int(start), Value::int(end)];
            let error = refusal(&mut shell, builtin, &args);
            assert_eq!(error.describe(), format!("{tool}: {says}"));
            assert_eq!(error.hints(), []);
        }
    }
    let args = [Value::int(-1), Value::string(".")];
    let error = refusal(&mut shell, builtin_explore_dir, &args);
    assert_eq!(
        error.describe(),
        "explore-dir: field \"depth\": must be at least 0, got -1"
    );
}

#[cfg(unix)]
#[test]
fn a_file_tool_refuses_a_fifo_without_opening_it() {
    let root = tempfile::tempdir().unwrap();
    let fifo = root.path().join("fifo");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let path = ral_core::path::shown(&fifo);
    let args = [path.as_str(), "a", "b"].map(Value::string);
    let error = refusal(&mut dressed_shell(), builtin_edit_replace, &args);
    assert!(error.plain().contains("not a regular file"), "{error:?}");
}

#[cfg(unix)]
#[test]
fn a_walk_opens_no_fifo_for_its_ignore_rules() {
    let root = tempfile::tempdir().unwrap();
    let fifo = root.path().join(".ignore");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    std::fs::write(root.path().join("file"), "").unwrap();
    let args = [
        Value::string("file"),
        Value::string(ral_core::path::shown(root.path())),
    ];
    let found = builtin_find_files(&args, &Mooring::adrift(), &mut dressed_shell());
    assert!(found.is_ok(), "the walk returns");
}

/// Two editors of one file: neither loses the other's line.
#[test]
fn concurrent_edits_of_one_file_lose_nothing() {
    const ROUNDS: usize = 100;
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("file");
    std::fs::write(&file, "a0;\nb0;\n").unwrap();
    let path = ral_core::path::shown(&file);
    let editor = |name: char| {
        let path = path.clone();
        move || {
            let mut shell = dressed_shell();
            let mut refusals = 0;
            for n in 0..ROUNDS {
                let args = [
                    path.as_str(),
                    &format!("{name}{n};"),
                    &format!("{name}{};", n + 1),
                ]
                .map(Value::string);
                // A refusal says to read again; the edit is made afresh.
                while let Err(refused) = builtin_edit_replace(&args, &Mooring::adrift(), &mut shell)
                {
                    let ral_core::shell::runtime::Break::Error(error) = refused else {
                        panic!("the edit of {name}{n} broke");
                    };
                    // Changed, or renamed over while being opened.
                    refusals += 1;
                    assert!(refusals < 100 * ROUNDS, "{error:?}");
                }
            }
        }
    };
    std::thread::scope(|scope| {
        scope.spawn(editor('a'));
        scope.spawn(editor('b'));
    });
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        format!("a{ROUNDS};\nb{ROUNDS};\n")
    );
}
