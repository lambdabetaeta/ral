use super::{Unfit, chosen, claim, clear_unbegun, list, released, select, sweep_unbegun};
use crate::app::{self, Scratch};
use crate::host::Stage;
use crate::product::{EXARCH_PRODUCT, Product, Shells};
use crate::provider::credential::CredentialStore;
use crate::provider::{ProviderSource, ProviderStores};
use crate::record::{
    AgentId, Brief, Decision, Line, LocalControl, LocalPost, LocalSender, ModelSelection, NonEmpty,
    RecordedFolder, SeedKind, ShellLocation, Started, commit_line, recover,
};
use crate::tests::with_xdg_home;
use clap::Parser;
use ral_core::own::OwnDir;
use ral_core::path::{Visibility, XdgKind};
use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

fn options(c: &crate::cli::Cli, stage: Option<&Stage>) -> recover::ResumeOptions {
    crate::launcher::resume_options(
        &crate::product::EXARCH_PRODUCT,
        crate::cli::Frontend::of(c),
        stage,
    )
}

fn append_line(run: &OwnDir, line: &Line) {
    let mut bytes = commit_line(line);
    bytes.push(b'\n');
    run.append(app::RECORD).unwrap().write_all(&bytes).unwrap();
}

fn start(run: &OwnDir) {
    start_with(run, &ShellLocation::Here, false, "test-model");
}

fn at(place: &str) -> ShellLocation {
    ShellLocation::At(place.into())
}

fn start_with(run: &OwnDir, location: &ShellLocation, returns: bool, model: &str) {
    drop(app::ExarchateLock::try_acquire(run).unwrap());
    append_line(
        run,
        &Line::Decision(Decision::Start {
            started: Started {
                name: "main".into(),
                selected: ModelSelection::for_test(model),
                grants: ral_core::protocol::RecordedGrants::default(),
                began: None,
            },
            tools: *location != ShellLocation::Chat,
            place: match location {
                ShellLocation::At(place) => Some(place.clone()),
                ShellLocation::Here | ShellLocation::Machine | ShellLocation::Chat => None,
            },
            returns,
            machine: *location == ShellLocation::Machine,
            system: "system".into(),
        }),
    );
}

#[test]
fn resume_selection_skips_only_ineligible_candidates_and_never_repairs() {
    with_xdg_home(
        "exarchates::tests::resume_selection_skips_only_ineligible_candidates_and_never_repairs",
        |cwd| {
            let project = app::EXARCH.project(cwd).unwrap();
            let new = |second| {
                project
                    .create_dir(&format!("2026-08-13-1200{second:02}-42"))
                    .unwrap()
            };
            let older = new(0);
            start(&older);
            said(&older, "an older one");
            let scratch = Scratch::start(
                app::EXARCH,
                &older,
                app::ExarchateLock::try_existing(&older).unwrap(),
            )
            .unwrap();
            let scratch_path = scratch.path().to_owned();
            drop(scratch);
            let closed = new(1);
            start(&closed);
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
            start_with(&placed, &at("box"), false, "test-model");
            said(&placed, "at a place");
            let chat = new(2);
            start_with(&chat, &ShellLocation::Chat, false, "test-model");
            let machine = new(6);
            start_with(&machine, &ShellLocation::Machine, false, "test-model");
            said(&machine, "in a machine");
            let unpublished = new(3);
            let held = new(4);
            let lock = app::ExarchateLock::try_acquire(&held).unwrap();
            held.write_new(app::RECORD, b"torn head", Visibility::Private)
                .unwrap();

            let c = crate::cli::Cli::try_parse_from(["exarch", "--resume"]).unwrap();
            let select = |target: Option<&Path>, location: &ShellLocation| {
                select(
                    cwd,
                    target,
                    options(&c, None),
                    location,
                    app::ExarchateLock::deadline(),
                )
            };
            for (run, message) in [
                (&closed, "every agent in it was closed"),
                (&chat, "resume it with --chat"),
                (&machine, "resume it with --vm"),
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
                let reason = select(Some(&run.path().join(app::RECORD)), &ShellLocation::Here)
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
            for (location, message) in [(at("jail"), "resume it with --at 'box'"), (at("box"), "")]
            {
                let reason = select(Some(placed.path()), &location).err();
                assert_eq!(reason.is_none(), message.is_empty());
                assert!(reason.is_none_or(|reason| reason.contains(message)));
            }
            let reason = select(Some(older.path()), &at("box")).err().unwrap();
            assert!(reason.contains("resume it without --at"), "{reason}");

            let stopped = |message: &str| {
                let reason = select(None, &ShellLocation::Here)
                    .err()
                    .expect("no older one is taken");
                assert!(
                    reason.contains(message) && reason.contains("120004-42"),
                    "{reason}"
                );
            };
            stopped("holds its lock");
            drop(lock);
            stopped("could not validate");
            assert_eq!(held.read(app::RECORD).unwrap(), b"torn head");
            assert!(app::ExarchateLock::try_existing(&held).is_ok());

            held.remove(app::RECORD).unwrap();
            // One that would not be taken anyway stops nothing by its lock.
            let _busy = app::ExarchateLock::try_acquire(&chat).unwrap();
            for (location, run) in [
                (ShellLocation::Here, &older),
                (at("box"), &placed),
                (ShellLocation::Machine, &machine),
            ] {
                let chosen = select(None, &location).unwrap();
                assert!(chosen.run.same_directory(run));
            }
            assert!(!scratch_path.exists(), "selection must not make scratch");
        },
    );
}

/// Each step of one resume is given the same deadline.
#[test]
fn a_held_run_is_waited_for_once_in_all() {
    with_xdg_home(
        "exarchates::tests::a_held_run_is_waited_for_once_in_all",
        |cwd| {
            let run = nth(&app::EXARCH.project(cwd).unwrap(), 0);
            start(&run);
            said(&run, "hi");
            let _held = app::ExarchateLock::try_existing(&run).unwrap();
            let c = crate::cli::Cli::try_parse_from(["exarch", "--resume"]).unwrap();
            let here = &ShellLocation::Here;

            let began = Instant::now();
            let deadline = app::ExarchateLock::deadline();
            let moment = deadline - began;
            chosen(cwd, None, false, here, deadline).unwrap();
            let refused = released(&run, deadline).unwrap_err();
            let claimed = select(cwd, None, options(&c, None), here, deadline);
            let waited = began.elapsed();

            assert!(waited >= moment && waited < 2 * moment, "{waited:?}");
            assert_eq!(claimed.err(), Some(refused.clone()));
            assert!(
                refused.contains(&name(&run)) && refused.contains("exarch attach"),
                "{refused}"
            );
        },
    );
}

#[test]
fn headless_admission_refusals_leave_the_run_and_scratch_alone() {
    with_xdg_home(
        "exarchates::tests::headless_admission_refusals_leave_the_run_and_scratch_alone",
        |cwd| {
            let project = app::EXARCH.project(cwd).unwrap();
            let older = project.create_dir("2026-08-13-120000-42").unwrap();
            start(&older);
            append_line(
                &older,
                &Line::Local {
                    agent: AgentId::new(0),
                    rows: NonEmpty::one(
                        LocalControl::Posted(LocalPost {
                            sender: LocalSender::Human,
                            text: "an older interrupted run".into(),
                            pictures: Vec::new(),
                        })
                        .into(),
                    ),
                },
            );
            drop(
                Scratch::start(
                    app::EXARCH,
                    &older,
                    app::ExarchateLock::try_existing(&older).unwrap(),
                )
                .unwrap(),
            );
            let run = project.create_dir("2026-08-13-120001-42").unwrap();
            start(&run);
            let scratch = Scratch::start(
                app::EXARCH,
                &run,
                app::ExarchateLock::try_existing(&run).unwrap(),
            )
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
                .write_new("proof", b"old scratch", Visibility::Private)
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
                let reason = select(
                    cwd,
                    target,
                    options(&c, None),
                    &ShellLocation::Here,
                    app::ExarchateLock::deadline(),
                )
                .err()
                .unwrap();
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
                assert!(app::ExarchateLock::try_existing(&run).is_ok());
            }
        },
    );
}

/// Whether there is anything to continue is a fact of the fold, so
/// selection succeeds and the planner refuses.
#[test]
fn a_headless_continue_with_nothing_interrupted_is_refused_by_the_planner() {
    with_xdg_home(
        "exarchates::tests::a_headless_continue_with_nothing_interrupted_is_refused_by_the_planner",
        |cwd| {
            let run = app::EXARCH
                .project(cwd)
                .unwrap()
                .create_dir("2026-08-13-120000-42")
                .unwrap();
            start(&run);
            said(&run, "done with");
            let posts = NonEmpty::one(serde_json::from_str("2").unwrap());
            control(&run, LocalControl::Withdrawn { posts });
            drop(
                Scratch::start(
                    app::EXARCH,
                    &run,
                    app::ExarchateLock::try_existing(&run).unwrap(),
                )
                .unwrap(),
            );
            let bytes = run.read(app::RECORD).unwrap();
            let c =
                crate::cli::Cli::try_parse_from(["exarch", "--headless", "--resume", "--continue"])
                    .unwrap();
            let chosen = select(
                cwd,
                None,
                options(&c, Some(&Stage::Continue)),
                &ShellLocation::Here,
                app::ExarchateLock::deadline(),
            )
            .unwrap();
            // Its log says nothing of a sandbox, and none is made up.
            let refused = chosen.sandbox().unwrap_err();
            let typed = format!("exarch --resume '{run}' --base reasonable");
            assert!(refused.contains(&typed), "{refused}");
            let ready = recover::Outcome::Ready {
                selected: Box::new(ModelSelection::for_test("test-model")),
                system: "system".into(),
            };
            let reason = recover::plan(
                chosen.tree,
                chosen.admitted,
                &chosen.options,
                &BTreeMap::from([(AgentId::new(0), ready)]),
                None,
                None,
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
        "exarchates::tests::a_root_that_cannot_reopen_leaves_the_file_unchanged",
        |cwd| {
            let project = app::EXARCH.project(cwd).unwrap();
            let run = project.create_dir("2026-08-13-120000-42").unwrap();
            start_with(&run, &ShellLocation::Here, false, "");
            said(&run, "words");
            run.append(app::RECORD).unwrap().write_all(b"{").unwrap();
            let bytes = run.read(app::RECORD).unwrap();
            let c = crate::cli::Cli::try_parse_from(["exarch", "--resume"]).unwrap();
            for target in [None, Some(run.path())] {
                let reason = select(
                    cwd,
                    target,
                    options(&c, None),
                    &ShellLocation::Here,
                    app::ExarchateLock::deadline(),
                )
                .err()
                .unwrap();
                assert!(
                    reason.contains("without an account, service or model"),
                    "{reason}"
                );
                assert_eq!(run.read(app::RECORD).unwrap(), bytes);
                assert!(run.try_stat("scratch").unwrap().is_none());
                assert!(app::ExarchateLock::try_existing(&run).is_ok());
            }
        },
    );
}

#[test]
fn a_run_whose_first_post_was_torn_has_nothing_to_resume() {
    let run = OwnDir::for_test("torn-post").unwrap();
    start(&run);
    run.append(app::RECORD)
        .unwrap()
        .write_all(b"{\"sum\":")
        .unwrap();
    assert!(matches!(
        super::resumable(&run, &ShellLocation::Here, app::ExarchateLock::deadline()),
        Ok(Err(Unfit::Unbegun))
    ));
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
            pictures: Vec::new(),
        }),
    );
}

fn shared(run: &OwnDir, folders: Vec<RecordedFolder>) {
    control(
        run,
        LocalControl::Briefed(Brief {
            brief: "brief".into(),
            folders,
            outcome: None,
            profile: None,
        }),
    );
}

fn scratch(run: &OwnDir) {
    let lock = app::ExarchateLock::try_existing(run).unwrap();
    drop(Scratch::start(app::EXARCH, run, lock).unwrap());
}

fn nth(project: &OwnDir, second: u32) -> OwnDir {
    project
        .create_dir(&format!("2026-08-13-1200{second:02}-42"))
        .unwrap()
}

fn name(run: &OwnDir) -> String {
    ral_core::path::shown(ral_core::path::file_name(run.path()).unwrap())
}

#[test]
fn the_list_is_by_last_use_and_says_what_cannot_be_resumed() {
    with_xdg_home(
        "exarchates::tests::the_list_is_by_last_use_and_says_what_cannot_be_resumed",
        |cwd| {
            // A socket's path is short, and macOS's TMPDIR is too deep for one.
            let short = if cfg!(windows) {
                std::env::temp_dir()
            } else {
                "/tmp".into()
            };
            let state = tempfile::tempdir_in(short).unwrap();
            // SAFETY: the test has a process of its own.
            unsafe {
                std::env::set_var("XDG_STATE_HOME", state.path());
            }
            let project = app::EXARCH.project(cwd).unwrap();
            let new = |second, location: &ShellLocation, returns, words: Option<&str>| {
                let run = nth(&project, second);
                start_with(&run, location, returns, "test-model");
                words.inspect(|words| said(&run, words));
                run
            };
            let plain = new(0, &ShellLocation::Here, false, Some("alpha"));
            said(&plain, "later");
            let apps = new(1, &ShellLocation::Here, false, None);
            let folder = RecordedFolder {
                name: "letters".into(),
                folder: "/letters".into(),
                read_only: true,
                withdrawn: None,
            };
            shared(&apps, vec![folder.clone()]);
            let staged = (AgentId::new(0), SeedKind::Prompt, "beta".into());
            append_line(
                &apps,
                &Line::Decision(Decision::Stage(NonEmpty::one(staged))),
            );
            let toolless = new(2, &ShellLocation::Chat, false, Some("without tools"));
            let placed = new(3, &at("jail"), false, Some("at a place"));
            let damaged = nth(&project, 4);
            damaged
                .write_new(app::RECORD, b"torn", Visibility::Private)
                .unwrap();
            let living = new(5, &ShellLocation::Here, false, None);
            let _socket = crate::window::socket::Socket::bind(app::EXARCH, &name(&living)).unwrap();
            let machine = new(9, &ShellLocation::Machine, false, None);
            shared(&machine, vec![folder.clone()]);
            let sandbox = crate::policy::Sandbox::for_test("reasonable");
            control(&machine, LocalControl::Sandboxed(sandbox));
            said(&machine, "in a machine");
            // Not listed: a headless one, one without words, one without a log.
            new(6, &ShellLocation::Here, true, Some("headless"));
            new(7, &ShellLocation::Here, false, None);
            nth(&project, 8);

            let here = "resume it without --at";
            let expected = [
                (&damaged, "", None, "another version, or damaged"),
                (&placed, "at a place", None, "--at 'jail'"),
                (&toolless, "without tools", None, "resume it with --chat"),
                (&apps, "beta", Some(vec![folder]), ""),
                (&plain, "alpha", None, ""),
                (&living, "", None, ""),
                (&machine, "in a machine", None, "resume it with --vm"),
            ];
            for (nth, (run, ..)) in expected.iter().enumerate() {
                let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1000 - nth as u64);
                run.append(app::RECORD).unwrap().set_modified(at).unwrap();
            }
            let _held = app::ExarchateLock::try_existing(&apps).unwrap();
            let listed = list(app::EXARCH, &project, false, Some(&ShellLocation::Here)).unwrap();
            assert_eq!(listed.len(), 7);
            for (entry, (run, words, folders, unfit)) in listed.iter().zip(expected) {
                assert_eq!(entry.name, name(run));
                assert_eq!(entry.words.as_deref().unwrap_or_default(), words);
                assert_eq!(entry.folders, folders);
                assert_eq!(entry.lives, entry.name == name(&living));
                let why = entry.unfit.as_deref().unwrap_or_default();
                assert!(why.contains(unfit) && why.is_empty() == unfit.is_empty());
            }
            let at_place = list(app::EXARCH, &project, false, Some(&at("jail"))).unwrap();
            assert_eq!(at_place[1].unfit, None);
            assert!(at_place[4].unfit.as_ref().unwrap().contains(here));
        },
    );
}

#[test]
fn a_claim_holds_the_lock_and_a_refused_one_lets_it_go() {
    with_xdg_home(
        "exarchates::tests::a_claim_holds_the_lock_and_a_refused_one_lets_it_go",
        |cwd| {
            let project = app::EXARCH.project(cwd).unwrap();
            let c = crate::cli::Cli::try_parse_from(["exarch"]).unwrap();
            let claimed = |run: &OwnDir| {
                claim(
                    app::EXARCH,
                    run.clone(),
                    options(&c, None),
                    &ShellLocation::Here,
                    app::ExarchateLock::deadline(),
                )
            };
            let [good, unbound] = [0, 1].map(|second| {
                let run = nth(&project, second);
                start(&run);
                said(&run, "hi");
                run
            });
            scratch(&good);
            let why = claimed(&unbound).err().unwrap();
            assert!(why.contains("its scratch directory"), "{why}");
            app::ExarchateLock::try_existing(&unbound).unwrap();

            let resume = claimed(&good).unwrap();
            let why = claimed(&good).err().unwrap();
            assert!(why.contains("another exarch holds its lock"), "{why}");
            assert_eq!(resume.runnable(&ProviderSource::scripted([])), Ok(()));
            let stores = ProviderStores::offline_for_test(CredentialStore::default());
            resume.runnable(&ProviderSource::Live(stores)).unwrap_err();
        },
    );
}

#[test]
fn a_bare_interactive_resume_passes_over_headless_and_apps_runs() {
    with_xdg_home(
        "exarchates::tests::a_bare_interactive_resume_passes_over_headless_and_apps_runs",
        |cwd| {
            let project = app::EXARCH.project(cwd).unwrap();
            let [plain, apps, headless] = [0, 1, 2].map(|second| {
                let run = nth(&project, second);
                start_with(&run, &ShellLocation::Here, second == 2, "test-model");
                scratch(&run);
                run
            });
            shared(&apps, Vec::new());
            for run in [&plain, &apps, &headless] {
                said(run, "hi");
            }
            let chosen = |args: &[&str], stage| {
                let c = crate::cli::Cli::try_parse_from(args).unwrap();
                let deadline = app::ExarchateLock::deadline();
                select(
                    cwd,
                    None,
                    options(&c, stage),
                    &ShellLocation::Here,
                    deadline,
                )
                .unwrap()
                .run
            };
            assert!(chosen(&["exarch", "--resume"], None).same_directory(&plain));
            let stage = Stage::Prompt("go".into());
            let args = ["exarch", "--headless", "--resume"];
            assert!(chosen(&args, Some(&stage)).same_directory(&headless));
        },
    );
}

#[test]
fn an_apps_list_is_of_every_project_and_removing_one_leaves_nothing() {
    with_xdg_home(
        "exarchates::tests::an_apps_list_is_of_every_project_and_removing_one_leaves_nothing",
        |cwd| {
            let folder = RecordedFolder {
                name: "letters".into(),
                folder: "/letters".into(),
                read_only: true,
                withdrawn: None,
            };
            let begun = |at: &Path, second, location, words: Option<&str>| {
                let run = nth(&app::EXARCH.project(at).unwrap(), second);
                drop(app::ExarchateLock::try_acquire(&run).unwrap());
                start_with(&run, &location, false, "test-model");
                shared(&run, vec![folder.clone()]);
                words.inspect(|words| said(&run, words));
                run
            };
            let other = cwd.join("other");
            let ended = begun(cwd, 0, ShellLocation::Here, Some("alpha"));
            let elsewhere = begun(&other, 1, ShellLocation::Machine, Some("beta"));
            // Not listed: one without words, and a terminal's.
            let _ = begun(cwd, 2, ShellLocation::Here, None);
            let terminals = nth(&app::EXARCH.project(&other).unwrap(), 3);
            start(&terminals);
            said(&terminals, "gamma");
            let third = begun(&cwd.join("third"), 4, ShellLocation::Machine, Some("delta"));
            for (run, used) in [(&ended, 2), (&elsewhere, 3), (&third, 1)] {
                let used = SystemTime::UNIX_EPOCH + Duration::from_secs(used);
                run.append(app::RECORD).unwrap().set_modified(used).unwrap();
            }
            assert!(app::EXARCH.windows().is_ok());
            // A file beside the projects' folders is no project.
            let state = app::EXARCH.xdg_dir(XdgKind::State).unwrap();
            std::fs::write(state.join("kept.json"), "{}").unwrap();

            let shown = |run: &OwnDir| ral_core::path::shown(run.path());
            let fit = |shells| {
                let product = Product {
                    shells,
                    ..EXARCH_PRODUCT
                };
                let listed = super::of_app(&product).unwrap().into_iter();
                listed
                    .map(|entry| (entry.run, entry.unfit.is_none()))
                    .collect::<Vec<_>>()
            };
            let all = |ends| {
                [(&elsewhere, true), (&ended, ends), (&third, true)]
                    .map(|(run, fit)| (shown(run), fit))
            };
            // Nor does a project that will not open hide the others.
            #[cfg(unix)]
            let shut = |mode| {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(state.join("shut"), PermissionsExt::from_mode(mode))
                    .unwrap();
            };
            #[cfg(unix)]
            {
                std::fs::create_dir(state.join("shut")).unwrap();
                shut(0);
            }
            assert_eq!(fit(Shells::LaunchDirectory), all(true));
            assert_eq!(fit(Shells::MachineOnly), all(false));
            #[cfg(unix)]
            shut(0o700);

            let used = |run| {
                let lock = app::ExarchateLock::try_existing(run).unwrap();
                let scratch = Scratch::start(app::EXARCH, run, lock).unwrap();
                std::fs::write(scratch.path().join("secret"), "s").unwrap();
                scratch
            };
            let scratches = used(&ended).path().parent().unwrap().to_path_buf();
            assert!(only(&scratches, "retired-").join("secret").exists());
            // As one that was killed leaves it.
            let killed = scratches.join(format!("run-{}", "a".repeat(32)));
            std::fs::create_dir(&killed).unwrap();
            let living = used(&elsewhere);

            let run = shown(&ended);
            let held = app::ExarchateLock::try_existing(&ended).unwrap();
            assert!(super::remove(&run).unwrap_err().contains("closed first"));
            assert!(ended.path().join(app::RECORD).exists());
            let folder = ended.path().to_path_buf();
            // Windows removes no folder that is held.
            #[cfg(windows)]
            {
                let given = ended.make_dir(app::FILES).unwrap();
                drop((held, ended));
                super::remove(&run).unwrap_err();
                assert!(folder.join(app::RECORD).exists());
                drop(given);
            }
            #[cfg(unix)]
            drop((held, ended));
            super::remove(&run).unwrap();
            assert!(!folder.exists() && !killed.exists());
            assert_eq!(only(&scratches, "r"), living.path());
            super::remove(&run).unwrap_err();
        },
    );
}

#[cfg(unix)]
#[test]
fn one_that_may_not_be_read_is_refused_and_not_passed_over_for_an_older() {
    use std::os::unix::fs::PermissionsExt;
    if rustix::process::geteuid().is_root() {
        return;
    }
    with_xdg_home(
        "exarchates::tests::one_that_may_not_be_read_is_refused_and_not_passed_over_for_an_older",
        |cwd| {
            let project = app::EXARCH.project(cwd).unwrap();
            for second in [0, 1] {
                let run = nth(&project, second);
                start(&run);
                said(&run, "alpha");
                let made = SystemTime::UNIX_EPOCH + Duration::from_secs(1000);
                run.append(app::RECORD).unwrap().set_modified(made).unwrap();
            }
            let newer = project.path().join("2026-08-13-120001-42");
            let shut = |mode| {
                std::fs::set_permissions(&newer, PermissionsExt::from_mode(mode)).unwrap();
            };
            shut(0);
            let here = &ShellLocation::Here;
            let listed = list(app::EXARCH, &project, false, Some(here));
            let c = crate::cli::Cli::try_parse_from(["exarch", "--resume"]).unwrap();
            let chosen = select(
                cwd,
                None,
                options(&c, None),
                here,
                app::ExarchateLock::deadline(),
            );
            shut(0o700);
            let listed = listed.unwrap();
            assert_eq!(listed.len(), 2);
            let why = listed[0]
                .unfit
                .as_ref()
                .expect("the newer cannot be resumed");
            assert!(why.contains("cannot be read"), "{why}");
            let why = chosen.err().expect("the older is not taken for it");
            assert!(why.contains("120001-42"), "{why}");
        },
    );
}

/// The one folder in `at` whose name begins so.
fn only(at: &Path, name: &str) -> PathBuf {
    let entries = std::fs::read_dir(at).unwrap().map(|entry| entry.unwrap());
    let mut found = entries
        .filter(|entry| entry.file_type().unwrap().is_dir())
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with(name)
        });
    let one = found.next().expect("there is one");
    assert_eq!(found.next(), None);
    one
}

/// A launch that was killed before anything was said leaves its folder for the next one to clear.
#[test]
fn a_sweep_clears_the_folders_in_which_nothing_was_said() {
    with_xdg_home(
        "exarchates::tests::a_sweep_clears_the_folders_in_which_nothing_was_said",
        |cwd| {
            let project = app::EXARCH.project(cwd).unwrap();
            let begun = |second| {
                let run = nth(&project, second);
                drop(app::ExarchateLock::try_acquire(&run).unwrap());
                scratch(&run);
                run.write_new(app::STDERR_LOG, b"words", Visibility::Private)
                    .unwrap();
                run
            };
            // A dead launch holds nothing, and Windows removes no folder that is held.
            let dead = name(&begun(0));
            let unsaid = {
                let run = begun(4);
                start(&run);
                name(&run)
            };
            // Killed as it wrote its binding, or its log.
            let writing = {
                let run = begun(6);
                run.open_write(".ral-write-0.0").unwrap();
                name(&run)
            };
            let [held, more, logged] = [1, 2, 3].map(begun);
            let _lock = app::ExarchateLock::try_existing(&held).unwrap();
            more.write_new("notes", b"", Visibility::Private).unwrap();
            start(&logged);
            let words = (AgentId::new(0), SeedKind::Prompt, "hi".into());
            let staged = Decision::Stage(NonEmpty::one(words));
            append_line(&logged, &Line::Decision(staged));
            let unlocked = name(&nth(&project, 5));
            let young = name(&app::EXARCH.new_dir(cwd).unwrap().0);
            let windows = app::EXARCH.windows().unwrap();
            for run in [&dead, &young] {
                (windows.write_new(&format!("{run}.sock"), b"", Visibility::Private)).unwrap();
            }
            sweep_unbegun(app::EXARCH, cwd);
            let listened: Vec<_> = (windows.list().unwrap().into_iter())
                .map(|entry| entry.name)
                .collect();
            assert_eq!(listened, [format!("{young}.sock")]);
            let new = name(&app::EXARCH.new_dir(cwd).unwrap().0);
            let left: Vec<_> = (project.list().unwrap().into_iter())
                .map(|entry| entry.name)
                .collect();
            for run in [dead, unsaid, writing, unlocked] {
                assert!(!left.contains(&run), "{run}");
            }
            for run in [name(&held), name(&more), name(&logged), young, new] {
                assert!(left.contains(&run), "{run}");
            }
        },
    );
}

#[test]
fn a_log_with_no_words_goes_with_its_folder_unless_somebody_holds_it() {
    use crate::agent::{LaunchConfig, LaunchEngine};
    use crate::host::Host;
    use crate::provider::{Provider, scripted::Script};
    let project = OwnDir::for_test("unsaid").unwrap();
    let logged = |name: &str, words: Option<&str>| {
        let run = project.make_dir(name).unwrap();
        let lock = app::ExarchateLock::try_acquire(&run).unwrap();
        let scratch = app::Scratch::for_test(app::EXARCH, name).unwrap();
        let (host, _) = Host::start(
            LaunchConfig::for_test(&run),
            "system".into(),
            LaunchEngine::for_test(std::sync::Arc::new(scratch)),
            std::sync::Arc::new(Provider::scripted("test-model", Script::new())),
            ral_core::protocol::RecordedGrants::default(),
            words.map(|words| Stage::Prompt(words.into())),
        )
        .unwrap();
        assert_eq!(host.end(), [] as [String; 0]);
        lock
    };
    let left = |name| project.try_stat(name).unwrap().is_some();
    let held = logged("unsaid", None);
    assert!(!clear_unbegun(&project, "unsaid") && left("unsaid"));
    drop(held);
    assert!(clear_unbegun(&project, "unsaid") && !left("unsaid"));
    drop(logged("said", Some("hi")));
    assert!(!clear_unbegun(&project, "said") && left("said"));
}

#[test]
fn each_given_file_is_saved_under_its_own_name() {
    with_xdg_home(
        "exarchates::tests::each_given_file_is_saved_under_its_own_name",
        |cwd| {
            let project = app::EXARCH.project(cwd).unwrap();
            let run = project.create_dir("2026-08-13-120000-42").unwrap();
            let files = run.make_dir(app::FILES).unwrap();
            for bytes in [b"first".as_slice(), b"second"] {
                files
                    .write_beside("poster.pdf", bytes, Visibility::Private)
                    .unwrap();
            }
            let downloads = tempfile::tempdir().unwrap();
            let run = run.path().to_str().unwrap();
            for (name, bytes) in [("poster 2.pdf", "second"), ("poster.pdf", "first")] {
                assert_eq!(super::save(run, name, downloads.path()).unwrap(), name);
                let saved = std::fs::read_to_string(downloads.path().join(name)).unwrap();
                assert_eq!(saved, bytes);
            }
            let why = super::save(run, "gone.pdf", downloads.path()).unwrap_err();
            assert!(why.starts_with("The file could not be read"), "{why}");
            assert!(!downloads.path().join("gone.pdf").exists());
        },
    );
}
