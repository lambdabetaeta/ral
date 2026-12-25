use super::{Entry, RunDeclined, claim, list, locked_scan, select};
use crate::app::{self, Scratch};
use crate::host::Stage;
use crate::provider::credential::CredentialStore;
use crate::provider::{Bureau, Holdings};
use crate::record::{
    AgentId, Birth, BirthKind, Brief, Decision, Line, LocalControl, LocalPost, LocalSender, Memory,
    NonEmpty, PostId, SeedKind, Selected, SharedFolder, Started, commit_line, recover,
};
use crate::tests::with_xdg_home;
use clap::Parser;
use ral_core::own::OwnDir;
use ral_core::path::{Visibility, XdgKind};
use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::Path;
use std::time::{Duration, SystemTime};

fn options(c: &crate::cli::Cli, stage: Option<&Stage>) -> recover::ResumeOptions {
    crate::resume_options(crate::Frontend::of(c), stage)
}

fn append_line(run: &OwnDir, line: &Line) {
    let mut bytes = commit_line(line);
    bytes.push(b'\n');
    run.append(app::RECORD).unwrap().write_all(&bytes).unwrap();
}

fn found(run: &OwnDir, resumable: bool) {
    found_as(run, resumable, None, Selected::for_test("test-model"));
}

fn found_as(run: &OwnDir, resumable: bool, place: Option<&str>, selected: Selected) {
    drop(app::RunLock::try_acquire(run).unwrap());
    append_line(
        run,
        &Line::Decision(Decision::Found {
            started: Started {
                name: "main".into(),
                selected,
                grants: ral_core::protocol::RecordedGrants::default(),
                began: None,
            },
            resumable,
            place: place.map(str::to_owned),
            returns: false,
            machine: false,
            system: "system".into(),
        }),
    );
}

#[test]
fn resume_selection_skips_only_ineligible_candidates_and_never_repairs() {
    with_xdg_home(
        "runs::tests::resume_selection_skips_only_ineligible_candidates_and_never_repairs",
        |cwd| {
            let project = app::EXARCH.project(cwd).unwrap();
            let new = |second| {
                project
                    .create_dir(&format!("2026-08-13-1200{second:02}-42"))
                    .unwrap()
            };
            let older = new(0);
            found(&older, true);
            let scratch = Scratch::found(
                app::EXARCH,
                &older,
                app::RunLock::try_existing(&older).unwrap(),
            )
            .unwrap();
            let scratch_path = scratch.path().to_owned();
            drop(scratch);
            let closed = new(1);
            found(&closed, true);
            append_line(
                &closed,
                &Line::Decision(Decision::Close {
                    target: AgentId::new(0),
                    closed: Vec::new(),
                    taken: None,
                    withdrawn: Vec::new(),
                    report: None,
                }),
            );
            let placed = new(5);
            found_as(&placed, true, Some("box"), Selected::for_test("test-model"));
            let nonresumable = new(2);
            found(&nonresumable, false);
            let unpublished = new(3);
            let held = new(4);
            let lock = app::RunLock::try_acquire(&held).unwrap();
            held.publish(app::RECORD, b"torn head", Visibility::Private)
                .unwrap();

            let c = crate::cli::Cli::try_parse_from(["exarch", "--resume"]).unwrap();
            let select = |target: Option<&Path>, at| select(cwd, target, options(&c, None), at);
            for (run, message) in [
                (&closed, "every agent in it was closed"),
                (&nonresumable, "not founded to be resumed"),
                (&unpublished, "it has no log yet"),
                (&held, "another exarch holds its lock"),
                (&placed, "resume it with --at 'box'"),
            ] {
                let before = run
                    .list()
                    .unwrap()
                    .into_iter()
                    .map(|entry| entry.name)
                    .collect::<Vec<_>>();
                let reason = select(Some(&run.path().join(app::RECORD)), None)
                    .err()
                    .unwrap();
                assert!(reason.contains(message), "{reason}");
                assert_eq!(
                    run.list()
                        .unwrap()
                        .into_iter()
                        .map(|entry| entry.name)
                        .collect::<Vec<_>>(),
                    before
                );
            }
            for (at, run) in [(None, &older), (Some("box"), &placed)] {
                let chosen = select(None, at).unwrap();
                assert!(chosen.run.same_directory(run));
            }
            assert!(!scratch_path.exists(), "selection must not make scratch");
            for (at, message) in [
                (Some("jail"), "resume it with --at 'box'"),
                (Some("box"), ""),
            ] {
                let reason = select(Some(placed.path()), at).err();
                assert_eq!(reason.is_none(), message.is_empty());
                assert!(reason.is_none_or(|reason| reason.contains(message)));
            }
            let reason = select(Some(older.path()), Some("box")).err().unwrap();
            assert!(reason.contains("resume it without --at"), "{reason}");

            drop(lock);
            let reason = select(None, None)
                .err()
                .expect("damage must stop discovery");
            assert!(
                reason.contains("could not validate") && reason.contains("120004-42"),
                "{reason}"
            );
            assert_eq!(held.read(app::RECORD).unwrap(), b"torn head");
            assert!(app::RunLock::try_existing(&held).is_ok());
        },
    );
}

#[test]
fn headless_admission_refusals_leave_the_run_and_scratch_alone() {
    with_xdg_home(
        "runs::tests::headless_admission_refusals_leave_the_run_and_scratch_alone",
        |cwd| {
            let project = app::EXARCH.project(cwd).unwrap();
            let older = project.create_dir("2026-08-13-120000-42").unwrap();
            found(&older, true);
            append_line(
                &older,
                &Line::Local {
                    agent: AgentId::new(0),
                    rows: NonEmpty::one(
                        LocalControl::Posted(LocalPost {
                            sender: LocalSender::Human,
                            text: "an older interrupted run".into(),
                        })
                        .into(),
                    ),
                },
            );
            drop(
                Scratch::found(
                    app::EXARCH,
                    &older,
                    app::RunLock::try_existing(&older).unwrap(),
                )
                .unwrap(),
            );
            let run = project.create_dir("2026-08-13-120001-42").unwrap();
            found(&run, true);
            let scratch =
                Scratch::found(app::EXARCH, &run, app::RunLock::try_existing(&run).unwrap())
                    .unwrap();
            let scratch_path = scratch.path().to_owned();
            drop(scratch);
            let cache = app::EXARCH
                .own(XdgKind::Cache)
                .unwrap()
                .dir("scratch")
                .unwrap();
            let item = scratch_path.file_name().unwrap().to_str().unwrap();
            let stale = cache.create_dir(item).unwrap();
            stale
                .publish("proof", b"old scratch", Visibility::Private)
                .unwrap();
            let binding = run.read("scratch").unwrap();

            append_line(
                &run,
                &Line::Decision(Decision::Stage(NonEmpty::one((
                    AgentId::new(0),
                    SeedKind::Prompt,
                    "pending prompt".into(),
                )))),
            );
            run.append(app::RECORD).unwrap().write_all(b"{").unwrap();
            let c = crate::cli::Cli::try_parse_from(["exarch", "--headless", "--resume"]).unwrap();
            let bytes = run.read(app::RECORD).unwrap();
            for target in [None, Some(run.path())] {
                let reason = select(cwd, target, options(&c, None), None).err().unwrap();
                assert!(
                    reason.contains(
                        "headless resume requires --prompt, --file, or an eligible --continue"
                    ) && reason.contains("120001-42"),
                    "{reason}"
                );
                assert_eq!(run.read(app::RECORD).unwrap(), bytes);
                assert_eq!(run.read("scratch").unwrap(), binding);
                let current = cache.dir(item).unwrap();
                assert!(current.same_directory(&stale));
                assert_eq!(current.read("proof").unwrap(), b"old scratch");
                assert!(app::RunLock::try_existing(&run).is_ok());
            }
        },
    );
}

/// Whether there is anything to continue is a fact of the fold, so
/// selection succeeds and the planner refuses.
#[test]
fn a_headless_continue_with_nothing_interrupted_is_refused_by_the_planner() {
    with_xdg_home(
        "runs::tests::a_headless_continue_with_nothing_interrupted_is_refused_by_the_planner",
        |cwd| {
            let run = app::EXARCH
                .project(cwd)
                .unwrap()
                .create_dir("2026-08-13-120000-42")
                .unwrap();
            found(&run, true);
            drop(
                Scratch::found(app::EXARCH, &run, app::RunLock::try_existing(&run).unwrap())
                    .unwrap(),
            );
            let bytes = run.read(app::RECORD).unwrap();
            let c =
                crate::cli::Cli::try_parse_from(["exarch", "--headless", "--resume", "--continue"])
                    .unwrap();
            let chosen = select(cwd, None, options(&c, Some(&Stage::Continue)), None).unwrap();
            let ready = recover::Outcome::Ready {
                selected: Box::new(Selected::for_test("test-model")),
                system: "system".into(),
                due: Vec::new(),
            };
            let reason = recover::plan(
                chosen.tree,
                chosen.admitted,
                &chosen.options,
                &BTreeMap::from([(AgentId::new(0), ready)]),
            )
            .err()
            .unwrap()
            .to_string();
            assert!(
                reason.contains("agent \"main\" is not interrupted"),
                "{reason}"
            );
            assert_eq!(run.read(app::RECORD).unwrap(), bytes);
        },
    );
}

#[test]
fn a_root_that_cannot_reopen_leaves_the_file_unchanged() {
    with_xdg_home(
        "runs::tests::a_root_that_cannot_reopen_leaves_the_file_unchanged",
        |cwd| {
            let project = app::EXARCH.project(cwd).unwrap();
            let run = project.create_dir("2026-08-13-120000-42").unwrap();
            found_as(&run, true, None, Selected::for_test(""));
            run.append(app::RECORD).unwrap().write_all(b"{").unwrap();
            let bytes = run.read(app::RECORD).unwrap();
            let c = crate::cli::Cli::try_parse_from(["exarch", "--resume"]).unwrap();
            for target in [None, Some(run.path())] {
                let reason = select(cwd, target, options(&c, None), None).err().unwrap();
                assert!(
                    reason.contains("without an account, service or model"),
                    "{reason}"
                );
                assert_eq!(run.read(app::RECORD).unwrap(), bytes);
                assert!(run.try_stat("scratch").unwrap().is_none());
                assert!(app::RunLock::try_existing(&run).is_ok());
            }
        },
    );
}

#[test]
fn selection_skips_unpublished_runs_but_does_not_read_a_locked_record() {
    let run = OwnDir::for_test("lock-resumable").unwrap();
    assert!(matches!(
        locked_scan(&run),
        Ok(Err(RunDeclined::Unpublished))
    ));
    assert!(run.list().unwrap().is_empty());
    let lock = app::RunLock::try_acquire(&run).unwrap();
    run.publish(
        app::RECORD,
        b"torn head",
        ral_core::path::Visibility::Private,
    )
    .unwrap();
    assert!(matches!(locked_scan(&run), Ok(Err(RunDeclined::Held))));
    drop(lock);
    app::RunLock::try_existing(&run).unwrap();
    assert!(
        locked_scan(&run).is_err(),
        "a torn published head is damage"
    );
}

/// A founding line with what the list reads of it.
fn founded(run: &OwnDir, resumable: bool, place: Option<&str>, returns: bool, machine: bool) {
    drop(app::RunLock::try_acquire(run).unwrap());
    append_line(
        run,
        &Line::Decision(Decision::Found {
            started: started("main"),
            resumable,
            place: place.map(str::to_owned),
            returns,
            machine,
            system: "system".into(),
        }),
    );
}

fn started(name: &str) -> Started {
    Started {
        name: name.into(),
        selected: Selected::for_test("test-model"),
        grants: ral_core::protocol::RecordedGrants::default(),
        began: None,
    }
}

fn control(run: &OwnDir, row: LocalControl) {
    append_line(
        run,
        &Line::Local {
            agent: AgentId::new(0),
            rows: NonEmpty::one(row.into()),
        },
    );
}

fn said(run: &OwnDir, text: &str) {
    control(
        run,
        LocalControl::Posted(LocalPost {
            sender: LocalSender::Human,
            text: text.into(),
        }),
    );
}

fn shared(run: &OwnDir, folders: Vec<SharedFolder>) {
    control(
        run,
        LocalControl::Briefed(Brief {
            brief: "brief".into(),
            folders,
        }),
    );
}

fn born(run: &OwnDir, child: u64, kind: BirthKind) {
    append_line(
        run,
        &Line::Decision(Decision::Birth(Birth {
            child: AgentId::new(child),
            actor: AgentId::new(0),
            started: started("child"),
            kind,
            system: "system".into(),
            rows: Vec::new(),
        })),
    );
}

fn used(run: &OwnDir, seconds: u64) {
    let at = SystemTime::UNIX_EPOCH + Duration::from_secs(seconds);
    run.append(app::RECORD).unwrap().set_modified(at).unwrap();
}

fn scratch(run: &OwnDir) {
    let lock = app::RunLock::try_existing(run).unwrap();
    drop(Scratch::found(app::EXARCH, run, lock).unwrap());
}

fn nth(project: &OwnDir, second: u32) -> OwnDir {
    project
        .create_dir(&format!("2026-08-13-1200{second:02}-42"))
        .unwrap()
}

/// Every file of every folder of `project`, with its length and time.
fn everything(project: &OwnDir) -> Vec<(String, u64, Option<SystemTime>)> {
    let mut found = Vec::new();
    for run in project.list().unwrap() {
        for file in project.dir(&run.name).unwrap().list().unwrap() {
            let name = format!("{}/{}", run.name, file.name);
            found.push((name, file.stat.len, file.stat.mtime));
        }
    }
    found.sort();
    found
}

#[test]
fn the_list_is_by_last_use_and_says_what_cannot_be_resumed() {
    with_xdg_home(
        "runs::tests::the_list_is_by_last_use_and_says_what_cannot_be_resumed",
        |cwd| {
            let project = app::EXARCH.project(cwd).unwrap();
            let new = |second, resumable, place, returns, machine| {
                let run = nth(&project, second);
                founded(&run, resumable, place, returns, machine);
                run
            };

            let plain = new(0, true, None, false, false);
            said(&plain, "alpha");
            born(
                &plain,
                1,
                BirthKind::New {
                    command: PostId::at(1),
                },
            );
            born(
                &plain,
                2,
                BirthKind::Branch {
                    command: PostId::at(2),
                },
            );
            let task = "task".into();
            born(
                &plain,
                3,
                BirthKind::Helper {
                    task,
                    memory: Memory::Amnemon,
                },
            );
            let apps = new(1, true, None, false, false);
            let folder = SharedFolder {
                name: "letters".into(),
                folder: "/letters".into(),
                read_only: true,
            };
            shared(&apps, Vec::new());
            shared(&apps, vec![folder.clone()]);
            append_line(
                &apps,
                &Line::Decision(Decision::Stage(NonEmpty::one((
                    AgentId::new(0),
                    SeedKind::Prompt,
                    "beta".into(),
                )))),
            );
            said(&apps, "later");
            let headless = new(2, true, None, true, false);
            said(&headless, "headless");
            let wordless = new(3, true, None, false, false);
            let living = new(4, true, None, false, false);
            let machine = new(5, false, None, false, true);
            said(&machine, "in a machine");
            let toolless = new(6, false, None, false, false);
            said(&toolless, "without tools");
            let placed = new(7, true, Some("jail"), false, false);
            said(&placed, "at a place");
            let damaged = nth(&project, 8);
            damaged
                .publish(app::RECORD, b"torn", Visibility::Private)
                .unwrap();
            let unpublished = nth(&project, 9);
            for (second, run) in [
                &plain, &apps, &headless, &wordless, &living, &machine, &toolless, &placed,
                &damaged,
            ]
            .into_iter()
            .enumerate()
            {
                used(run, 100 + second as u64);
            }
            used(&plain, 500);
            let _held = app::RunLock::try_existing(&apps).unwrap();
            let name = |run: &OwnDir| ral_core::path::file_name(run.path()).unwrap().to_owned();
            #[cfg(unix)]
            let _socket =
                crate::window::socket::Socket::bind(name(&living).to_str().unwrap()).unwrap();

            let before = everything(&project);
            let listed = list(&project, None).unwrap();
            let at_place = list(&project, Some("jail")).unwrap();
            assert_eq!(everything(&project), before);
            assert!(unpublished.list().unwrap().is_empty());

            let mut order = vec![&plain, &damaged, &placed, &toolless, &machine];
            if cfg!(unix) {
                order.push(&living);
            }
            order.push(&apps);
            let names: Vec<_> = order
                .iter()
                .map(|run| name(run).into_string().unwrap())
                .collect();
            assert_eq!(
                listed.iter().map(|e| e.name.clone()).collect::<Vec<_>>(),
                names
            );
            let of = |entries: &[Entry], run: &OwnDir| {
                let name = name(run).into_string().unwrap();
                entries.iter().find(|e| e.name == name).unwrap().clone()
            };
            let entry = of(&listed, &plain);
            assert_eq!(
                (
                    entry.words.as_deref(),
                    entry.agents,
                    entry.folders,
                    entry.unfit
                ),
                (Some("alpha"), 3, None, None)
            );
            let entry = of(&listed, &apps);
            assert_eq!(entry.words.as_deref(), Some("beta"));
            assert_eq!(entry.folders, Some(vec![folder]));
            assert!(!entry.lives);
            #[cfg(unix)]
            assert!(of(&listed, &living).lives);
            for (run, unfit) in [
                (&damaged, "recorded by an older exarch, or damaged"),
                (&placed, "its shell is at 'jail'"),
                (&toolless, "it has no tools to go on with"),
                (&machine, "it ran in a machine, which is gone"),
            ] {
                assert_eq!(of(&listed, run).unfit.as_deref(), Some(unfit));
            }
            assert_eq!(of(&at_place, &placed).unfit, None);
            assert_eq!(
                of(&at_place, &plain).unfit.as_deref(),
                Some("its shell is on this machine")
            );
        },
    );
}

#[test]
fn a_claim_refused_says_why_and_leaves_the_lock_free() {
    with_xdg_home(
        "runs::tests::a_claim_refused_says_why_and_leaves_the_lock_free",
        |cwd| {
            let project = app::EXARCH.project(cwd).unwrap();
            let c = crate::cli::Cli::try_parse_from(["exarch", "--resume"]).unwrap();
            let headless =
                crate::cli::Cli::try_parse_from(["exarch", "--headless", "--resume"]).unwrap();
            let claimed =
                |run: &OwnDir, c, at| claim(app::EXARCH, run.clone(), options(c, None), at);

            let good = nth(&project, 0);
            found(&good, true);
            scratch(&good);
            let unbound = nth(&project, 1);
            found(&unbound, true);
            let placed = nth(&project, 2);
            found_as(
                &placed,
                true,
                Some("jail"),
                Selected::for_test("test-model"),
            );
            let toolless = nth(&project, 3);
            found(&toolless, false);

            for (run, c, at, why) in [
                (&unbound, &c, None, "its scratch directory cannot be used"),
                (&placed, &c, None, "resume it with --at 'jail'"),
                (&good, &c, Some("jail"), "resume it without --at"),
                (&toolless, &c, None, "not founded to be resumed"),
                (&good, &headless, None, "headless resume requires"),
            ] {
                let refusal = claimed(run, c, at).err().unwrap();
                assert!(
                    refusal.contains(why) && !refusal.starts_with("cannot resume"),
                    "{refusal}"
                );
                app::RunLock::try_existing(run).unwrap();
            }

            let resume = claimed(&good, &c, None).unwrap();
            assert!(app::RunLock::try_existing(&good).is_err(), "claimed");
            let why = claimed(&good, &c, None).err().unwrap();
            assert_eq!(why, "another exarch holds its lock");
            assert_eq!(resume.runnable(&Bureau::scripted([])), Ok(()));
            let holdings = Holdings::offline_for_test(CredentialStore::default());
            resume.runnable(&Bureau::Live(holdings)).unwrap_err();
        },
    );
}

#[test]
fn a_bare_interactive_resume_passes_over_headless_and_apps_runs() {
    with_xdg_home(
        "runs::tests::a_bare_interactive_resume_passes_over_headless_and_apps_runs",
        |cwd| {
            let project = app::EXARCH.project(cwd).unwrap();
            let [plain, apps, headless] = [0, 1, 2].map(|second| {
                let run = nth(&project, second);
                founded(&run, true, None, second == 2, false);
                scratch(&run);
                run
            });
            shared(&apps, Vec::new());
            let chosen = |args: &[&str], stage| {
                let c = crate::cli::Cli::try_parse_from(args).unwrap();
                select(cwd, None, options(&c, stage), None).unwrap().run
            };
            assert!(chosen(&["exarch", "--resume"], None).same_directory(&plain));
            let stage = Stage::Prompt("go".into());
            let args = ["exarch", "--headless", "--resume"];
            assert!(chosen(&args, Some(&stage)).same_directory(&headless));
        },
    );
}
