use super::*;

/// A root over core, exarch's host surface, and the `extra` sets.
fn dressed_shell(extra: &[&'static [BuiltinEntry]]) -> Shell {
    let mut runtime = ral_core::test_helper::core_runtime();
    let surface = host_surface();
    for set in surface.statics {
        runtime.install_builtins(set);
    }
    for set in &surface.captured {
        runtime.install_captured_builtins(set);
    }
    for set in extra {
        runtime.install_builtins(set);
    }
    Shell::root(runtime.into(), ral_core::test_helper::process_cwd())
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

/// Two identical lines sharing an offset within their floor windows are
/// separated by folded context alone — what a bare line hash cannot do.
#[test]
fn window_hashes_distinguish_repeated_lines_by_context() {
    let mut rows: Vec<String> = vec!["fn alpha() {".to_string()];
    for k in 0..5 {
        rows.push(format!("    a{k}"));
    }
    let t1 = rows.len();
    rows.push("    target".to_string());
    for k in 0..6 {
        rows.push(format!("    a{k}"));
    }
    rows.push("}".to_string());
    rows.push("fn beta() {".to_string());
    for k in 0..5 {
        rows.push(format!("    b{k}"));
    }
    let t2 = rows.len();
    rows.push("    target".to_string());
    for k in 0..6 {
        rows.push(format!("    b{k}"));
    }
    rows.push("}".to_string());

    let hashes = window_hashes(&rows);
    assert_eq!(
        line_hash(&rows[t1]),
        line_hash(&rows[t2]),
        "same line content"
    );
    assert_ne!(
        hashes[t1], hashes[t2],
        "distinct neighbourhoods must witness distinctly, even at equal offsets"
    );
}

/// What adaptive context buys over a fixed window: even a run where every
/// fixed-radius window repeats still witnesses distinctly, the interior
/// falling back to its index.
#[test]
fn window_hashes_are_unique_across_a_long_identical_run() {
    let mut rows: Vec<String> = vec!["head".to_string()];
    rows.extend((0..200).map(|_| "dup".to_string()));
    rows.push("tail".to_string());

    let hashes = window_hashes(&rows);
    let distinct: std::collections::HashSet<&String> = hashes.iter().collect();
    assert_eq!(
        distinct.len(),
        rows.len(),
        "every line, even deep in a 200-line identical run, must witness uniquely"
    );
}

/// A family builtin serialises its argument, so a block anywhere in it is
/// refused where it is written, and data of any shape is not.
#[test]
fn a_family_builtin_refuses_a_block_in_its_argument_statically() {
    let shell = dressed_shell(&[]);
    let codes = |src: &str| -> Vec<&'static str> {
        match ral_core::compile::compile_and_typecheck(
            src,
            shell.session_schemes(),
            ral_core::source::FileId::DUMMY,
            None,
            ral_core::typecheck::Unit::Script,
            &mut |_, _, _| {
                Err(ral_core::compile::UseRefusal::Unavailable {
                    reason: "this builtin type-checking test has no module loader".into(),
                })
            },
        ) {
            Ok(_) => Vec::new(),
            Err(ral_core::compile::CompileError::Parse(e)) => {
                panic!("{src:?} must parse, got: {e}")
            }
            Err(ral_core::compile::CompileError::Types(errs)) => {
                errs.iter().map(|e| e.kind.code()).collect()
            }
            Err(ral_core::compile::CompileError::Use { refusal, .. }) => {
                panic!("{src:?} must not load a module, got: {refusal}")
            }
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
        ["exarch-agents", "exarch-pins", "exarch-transcript"]
    );
}

#[test]
fn every_boundary_in_the_exarch_manifest_returns_data() {
    let shell = dressed_shell(&[]);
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

/// The generic host surface omits `detach`; exarch's engine runtime installs it.
#[test]
fn detach_is_absent_from_the_host_surface() {
    let shell = dressed_shell(&[]);
    assert!(
        shell.lookup_builtin("detach").is_none(),
        "the host surface must not carry `detach`: it cannot see the capabilities that \
         decide whether a survivor is possible at all"
    );
}

/// `/clear` reboots through the same recipe, so the fresh engine re-gains
/// the verb.
#[cfg(unix)]
#[test]
fn clear_reboots_a_shell_that_still_carries_detach() {
    let scratch = std::sync::Arc::new(
        crate::app::Scratch::for_test(crate::app::EXARCH, "detach-clear").expect("scratch dir"),
    );
    let cwd = ral_core::host::cwd().expect("test process has a cwd");
    let engine = crate::agent::engine::Engine::root(
        &crate::INSTALLERS,
        cwd,
        ral_core::authority::policy::GrantStack::default(),
        ral_core::io::terminal::TerminalState::default(),
        scratch,
    )
    .expect("the recipe boots");

    let engine = engine.prepare_rebirth().expect("an identity root reboots");
    let names = engine
        .read(|t| t.builtin_names())
        .expect("an identity engine never severs");
    assert!(
        names.iter().any(|n| n == "detach"),
        "the shell `/clear` boots must carry the verb its predecessor had"
    );
}

/// Sourcing the closures and installing their docs is one act, so `help`
/// names the helpers on exactly the shells that have them.
#[test]
fn help_lists_a_library_section_only_on_a_shell_that_sourced_it() {
    use ral_core::protocol::Run;
    use ral_core::source::SourceOrigin;

    use ral_core::shell::run::{RunReport, RunRequest};

    let run_help = |shell: &mut Shell| -> String {
        let req = RunRequest::from(Run::captured("help", SourceOrigin::named("<test>")));
        match shell.run(req) {
            RunReport::Ran {
                ending, captured, ..
            } => {
                ending.into_settled().expect("`help` must run cleanly");
                String::from_utf8(
                    captured
                        .expect("Capture io yields captured bytes")
                        .stdout
                        .bytes,
                )
                .expect("help output is UTF-8")
            }
            RunReport::Static { .. } => panic!("`help` must compile"),
            RunReport::Checked { .. } => panic!("`help` must evaluate, not only check"),
        }
    };

    let mut bare = ral_core::test_helper::core_shell();
    let bare_out = run_help(&mut bare);
    assert!(
        !bare_out.contains("Library:"),
        "a shell that never sourced the agent library must list no Library section, got:\n{bare_out}"
    );

    let mut dressed = crate::boot::test_shell();
    let dressed_out = run_help(&mut dressed);
    assert!(
        dressed_out.contains("Library:"),
        "an exarch-dressed shell must list a Library section, got:\n{dressed_out}"
    );
    assert!(
        dressed_out.contains("view-text-around"),
        "the Library section must name the sourced helpers, got:\n{dressed_out}"
    );
}

fn refusal<T>(result: Settled<T>) -> Error {
    match result {
        Err(ral_core::shell::runtime::Break::Error(error)) => error,
        _ => panic!("expected catchable refusal"),
    }
}

fn edit_reason(cause: EditFailure) -> Reason {
    Reason::host(&ExarchFailure::Edit(cause))
}

#[test]
fn edit_hash_absence_and_duplicate_targets_refuse_before_writing() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("file");
    let path = ral_core::path::shown(&file);
    std::fs::write(&file, "body").unwrap();
    let mut shell = dressed_shell(&[]);
    let edit = |hash: &str| {
        Value::map(vec![
            ("hash".into(), Value::string(hash)),
            ("line".into(), Value::string("changed")),
        ])
    };
    let error = refusal(builtin_edit_hash(
        &[
            Value::string(path.as_str()),
            Value::list(vec![edit("stale")]),
        ],
        &Mooring::adrift(),
        &mut shell,
    ));
    assert_eq!(
        error.reason,
        edit_reason(EditFailure::HashAbsent(EditFailureHashAbsent {
            path: path.clone(),
            hash: "stale".into()
        }))
    );
    let hash = window_hashes(&rows_of("body"))[0].clone();
    let error = refusal(builtin_edit_hash(
        &[
            Value::string(path.as_str()),
            Value::list(vec![edit(&hash), edit(&hash)]),
        ],
        &Mooring::adrift(),
        &mut shell,
    ));
    assert_eq!(
        error.reason,
        edit_reason(EditFailure::DuplicateTargetLine(
            EditFailureDuplicateTargetLine {
                path,
                line: 1usize.into()
            }
        ))
    );
    assert_eq!(std::fs::read_to_string(file).unwrap(), "body");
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
        assert_eq!(
            error.reason,
            edit_reason(EditFailure::NoLiteralMatch(EditFailureNoLiteralMatch {
                path: "file".into(),
                evidence
            }))
        );
    }
    let starts = ral_core::shell::builtins::strings::occurrence_starts("x x\nx", "x");
    assert_eq!(
        no_unique_match("x x\nx", "x", "file", &starts).reason,
        edit_reason(EditFailure::MultipleLiteralMatches(
            EditFailureMultipleLiteralMatches {
                path: "file".into(),
                matches: 3usize.into(),
                lines: vec![1usize.into(), 2usize.into()],
            }
        ))
    );
    let mut shell = dressed_shell(&[]);
    assert_eq!(
        refusal(builtin_edit_replace(
            &[
                Value::string("unread"),
                Value::string(""),
                Value::string("new")
            ],
            &Mooring::adrift(),
            &mut shell
        ))
        .reason,
        edit_reason(EditFailure::EmptyFrom)
    );
}

#[test]
fn read_text_file_attaches_not_found_and_non_utf8_hints() {
    let root = tempfile::tempdir().unwrap();
    let missing = ral_core::path::shown(root.path().join("missing.txt"));
    let non_utf8_file = root.path().join("binary.bin");
    std::fs::write(&non_utf8_file, [0xff, 0xfe]).unwrap();
    let non_utf8 = ral_core::path::shown(&non_utf8_file);
    let dir = ral_core::path::shown(root.path());
    let mut shell = dressed_shell(&[]);

    let dummy_edit = Value::list(vec![Value::map(vec![
        ("hash".into(), Value::string("h000000")),
        ("line".into(), Value::string("x")),
    ])]);

    let call = |tool: &str, path: &str, shell: &mut Shell| match tool {
        "view-text" => builtin_view_text(
            &[Value::string(path), Value::int(1), Value::int(2)],
            &Mooring::adrift(),
            shell,
        ),
        "view-hash" => builtin_view_hash(
            &[Value::string(path), Value::int(1), Value::int(2)],
            &Mooring::adrift(),
            shell,
        ),
        "edit-hash" => builtin_edit_hash(
            &[Value::string(path), dummy_edit.clone()],
            &Mooring::adrift(),
            shell,
        ),
        "edit-replace" => builtin_edit_replace(
            &[
                Value::string(path),
                Value::string("old"),
                Value::string("new"),
            ],
            &Mooring::adrift(),
            shell,
        ),
        _ => unreachable!(),
    };

    let shown_missing = quote_native(OsStr::new(&missing));
    for tool in ["view-text", "view-hash", "edit-hash", "edit-replace"] {
        let error = refusal(call(tool, &missing, &mut shell));
        let expected_hint = format!(
            "{shown_missing} does not exist; {tool} never creates a file; `to-string BODY > path` writes a new one"
        );
        assert_eq!(error.context(), Some(tool));
        assert_eq!(error.hints(), [Box::<str>::from(expected_hint.as_str())]);
        assert_eq!(error.reason.advice(), Vec::<String>::new());
        let plain = error.plain();
        assert!(
            plain.contains(&format!("\nhint: {expected_hint}")),
            "{plain}"
        );

        let error = refusal(call(tool, &non_utf8, &mut shell));
        assert_eq!(
            error.hints(),
            [Box::<str>::from("these tools read and edit text only")]
        );
        assert_eq!(error.reason.advice(), Vec::<String>::new());
        let plain = error.plain();
        assert!(
            plain.contains("\nhint: these tools read and edit text only"),
            "{plain}"
        );
    }

    let dir_error = refusal(call("view-text", &dir, &mut shell));
    assert_eq!(dir_error.context(), Some("view-text"));
    assert_eq!(dir_error.hints(), []);
}

#[test]
fn walkers_attach_not_found_hint_on_absent_root() {
    let root = tempfile::tempdir().unwrap();
    let missing = ral_core::path::shown(root.path().join("absent"));
    let shown_missing = quote_native(OsStr::new(&missing));
    let expected_hint = format!(
        "{shown_missing} does not exist; the path is a file or directory, relative to the cwd or absolute"
    );
    let mut shell = dressed_shell(&[]);

    let cases: [(&str, Settled<Value>); 4] = [
        (
            "grep-files",
            builtin_grep_files(
                &[Value::string("needle"), Value::string(missing.as_str())],
                &Mooring::adrift(),
                &mut shell,
            ),
        ),
        (
            "grep-hidden",
            builtin_grep_hidden(
                &[Value::string("needle"), Value::string(missing.as_str())],
                &Mooring::adrift(),
                &mut shell,
            ),
        ),
        (
            "explore-dir",
            builtin_explore_dir(
                &[Value::int(2), Value::string(missing.as_str())],
                &Mooring::adrift(),
                &mut shell,
            ),
        ),
        (
            "find-files",
            builtin_find_files(
                &[Value::string("q"), Value::string(missing.as_str())],
                &Mooring::adrift(),
                &mut shell,
            ),
        ),
    ];

    for (tool, result) in cases {
        let error = refusal(result);
        assert_eq!(error.context(), Some(tool));
        assert!(
            matches!(
                &error.reason,
                Reason::Io(io)
                    if io.operation == IoOperation::Walk
                        && matches!(&io.subject, IoSubject::Path(path) if path == &shown_missing)
            ),
            "{tool}: unexpected reason {:?}",
            error.reason
        );
        assert_eq!(error.hints(), [Box::<str>::from(expected_hint.as_str())]);
        assert_eq!(error.reason.advice(), Vec::<String>::new());
        let plain = error.plain();
        assert!(
            plain.contains(&format!("\nhint: {expected_hint}")),
            "{plain}"
        );
    }
}

#[test]
fn edit_hash_attaches_missing_hash_and_line_hints() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("file.txt");
    let path = ral_core::path::shown(&file);
    std::fs::write(&file, "body").unwrap();
    let mut shell = dressed_shell(&[]);

    for (record, field, expected_hint) in [
        (
            Value::map(vec![("line".into(), Value::string("replacement"))]),
            "hash",
            "set hash to a witness from view-hash/view-hash-around",
        ),
        (
            Value::map(vec![("hash".into(), Value::string("h000000"))]),
            "line",
            "set line to the replacement text",
        ),
    ] {
        let error = refusal(builtin_edit_hash(
            &[Value::string(path.as_str()), Value::list(vec![record])],
            &Mooring::adrift(),
            &mut shell,
        ));
        assert_eq!(
            error.reason,
            Reason::Invalid(Box::new(
                InvalidFailure::new("edit-hash".into(), InvalidCause::MissingField(field.into()))
                    .index(0usize.into())
            ))
        );
        assert_eq!(error.hints(), [Box::<str>::from(expected_hint)]);
        assert_eq!(error.reason.advice(), Vec::<String>::new());
        let plain = error.plain();
        assert!(
            plain.contains(&format!("\nhint: {expected_hint}")),
            "{plain}"
        );
    }

    for malformed in [
        Value::int(7),
        Value::map(vec![
            ("hash".into(), Value::int(7)),
            ("line".into(), Value::string("x")),
        ]),
    ] {
        let error = refusal(builtin_edit_hash(
            &[Value::string(path.as_str()), Value::list(vec![malformed])],
            &Mooring::adrift(),
            &mut shell,
        ));
        assert_eq!(error.hints(), []);
    }
}

#[test]
fn range_refusals_use_generic_one_sided_and_half_open_wording() {
    let mut shell = dressed_shell(&[]);

    for tool in ["view-text", "view-hash"] {
        let call = |start: i64, end: i64, shell: &mut Shell| {
            let args = [Value::string("unused"), Value::int(start), Value::int(end)];
            if tool == "view-text" {
                builtin_view_text(&args, &Mooring::adrift(), shell)
            } else {
                builtin_view_hash(&args, &Mooring::adrift(), shell)
            }
        };

        let low_start = refusal(call(0, 5, &mut shell));
        assert_eq!(
            low_start.describe(),
            format!("{tool}: field \"start\": must be at least 1, got 0")
        );
        assert_eq!(low_start.hints(), []);

        let low_end = refusal(call(1, -2, &mut shell));
        assert_eq!(
            low_end.describe(),
            format!("{tool}: field \"end\": must be at least 1, got -2")
        );
        assert_eq!(low_end.hints(), []);

        for (start, end) in [(5, 5), (5, 3)] {
            let inverted = refusal(call(start, end, &mut shell));
            assert_eq!(
                inverted.describe(),
                format!(
                    "{tool}: end must be greater than start (the range [start, end) is half-open), got start={start}, end={end}"
                )
            );
            assert_eq!(inverted.hints(), []);
        }
    }

    let neg_depth = refusal(builtin_explore_dir(
        &[Value::int(-1), Value::string(".")],
        &Mooring::adrift(),
        &mut shell,
    ));
    assert_eq!(
        neg_depth.describe(),
        "explore-dir: field \"depth\": must be at least 0, got -1"
    );
    assert_eq!(neg_depth.hints(), []);
}
