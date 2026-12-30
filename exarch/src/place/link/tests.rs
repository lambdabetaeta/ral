use super::*;
use ral_core::protocol::PROTOCOL_VERSION;
use rustix::process::{Pid, test_kill_process};

fn here(machine: &str, boot: &str, init: Option<&str>) -> MachineBoot {
    MachineBoot {
        machine: machine.into(),
        boot: boot.into(),
        init: init.map(Into::into),
    }
}

#[test]
fn only_the_secret_or_another_life_of_the_same_machine_proves_an_end() {
    let secret = Token::mint().unwrap();
    let then = RemoteEngine {
        run: Token::mint().unwrap(),
        id: Token::mint().unwrap(),
        proof: proof(secret.as_str()),
        here: here("box", "a", Some("1")),
    };
    let swept = || LockState::Free(secret.as_str().into());
    let forged = || LockState::Free("swept".into());
    let same = || here("box", "a", Some("1"));
    let hidden = || here("box", "a", None);
    let restarted = || here("box", "a", Some("2"));
    let rebooted = || here("box", "b", None);
    let other = || here("another", "b", Some("2"));
    for (now, mark, verdict) in [
        (same(), swept(), Ok(())),
        (other(), swept(), Ok(())),
        (restarted(), forged(), Ok(())),
        (rebooted(), forged(), Ok(())),
        (hidden(), forged(), Err(PlaceFailure::Unsaid)),
        (same(), forged(), Err(PlaceFailure::Unsaid)),
        (same(), LockState::Nothing, Err(PlaceFailure::Unsaid)),
        (same(), LockState::Kept, Err(PlaceFailure::Alive)),
        // Two containers without an id of their own may look like one machine.
        (restarted(), LockState::Kept, Err(PlaceFailure::Alive)),
        (restarted(), LockState::Nothing, Err(PlaceFailure::Unsaid)),
        (other(), forged(), Err(PlaceFailure::OtherMachine)),
        (other(), LockState::Kept, Err(PlaceFailure::Alive)),
    ] {
        assert_eq!(judge(&then, &now, &mark), verdict, "{mark:?}, {now:?}");
    }
}

/// A life of many helpers leaves many engines, all of them asked for at once.
#[test]
fn the_engines_of_a_long_life_are_judged_together() {
    let run_dir = OwnDir::for_test("place-retire").unwrap();
    let run = Token::mint().unwrap();
    let secrets: Vec<_> = (0..300).map(|_| Token::mint().unwrap()).collect();
    let engine = |secret: &Token| RemoteEngine {
        run: run.clone(),
        id: Token::mint().unwrap(),
        proof: proof(secret.as_str()),
        here: here("box", "a", None),
    };
    let engines: Vec<_> = secrets.iter().map(engine).collect();
    // The verdict of a dial that asks for so many.
    let verdict = |marks: Vec<LockState>| {
        let asked = marks.len();
        let verdict = ral_core::data::json::to_datum_vec(Verdict {
            here: here("box", "a", None),
            engines: marks,
        });
        let mut line = format!("exarch {PROTOCOL_VERSION} ").into_bytes();
        line.extend(verdict);
        line.push(b'\n');
        std::fs::write(run_dir.path().join(asked.to_string()), line).unwrap();
    };
    let answer = |first: Vec<LockState>| {
        verdict(first);
        let script = format!(
            "[ $2 = end ] && cat {}/$(($# - 3))",
            run_dir.path().display()
        );
        let place = Place {
            run: ["/bin/sh", "-c", &script, "sh"].map(String::from).into(),
            cwd: "/".into(),
            replica: None,
        };
        retire(
            "box",
            place,
            run_dir.clone(),
            &engines,
            &ral_core::process::SessionScope::default(),
        )
    };
    let swept = |secret: &Token| LockState::Free(secret.as_str().into());
    let (first, second) = secrets.split_at(AT_ONCE);
    verdict(second.iter().map(swept).collect());
    let mut marks: Vec<_> = first.iter().map(swept).collect();
    assert_eq!(answer(marks), Ok(None));
    let failed = |cause| LocationError::Place {
        name: "box".into(),
        cause,
    };
    marks = first.iter().map(swept).collect();
    marks[0] = LockState::Nothing;
    assert_eq!(answer(marks), Ok(Some(failed(PlaceFailure::Unsaid))));
    marks = first.iter().map(swept).collect();
    marks[1] = LockState::Kept;
    assert_eq!(answer(marks), Err(failed(PlaceFailure::Alive)));
}

/// What dialling a place whose `run` is the shell script `script` fails with.
fn refused(script: &str) -> PlaceFailure {
    let run_dir = OwnDir::for_test("place-link").unwrap();
    let place = Place {
        run: ["/bin/sh", "-c", script, "sh"].map(String::from).into(),
        cwd: "/".into(),
        replica: None,
    };
    match dialler(
        "box",
        place,
        run_dir.clone(),
        &ral_core::process::SessionScope::default(),
    )
    .map(drop)
    {
        Err(LocationError::Place { name, cause }) => {
            assert_eq!(name, "box");
            cause
        }
        Err(other) => panic!("{other}"),
        Ok(()) => panic!("it was reached"),
    }
}

#[test]
fn a_far_end_that_is_no_exarch_of_this_version_is_refused_by_its_first_line() {
    let there = PROTOCOL_VERSION - 1;
    assert_eq!(
        refused(&format!("echo 'exarch {there} a shape of its own'; cat")),
        PlaceFailure::Version {
            here: PROTOCOL_VERSION,
            there,
        }
    );
    assert_eq!(
        refused(r"printf 'Welcome!\033[2J\n'; cat"),
        PlaceFailure::Garbled("Welcome![2J".into())
    );
    assert_eq!(
        refused(r"printf 'no such\033 container\n' >&2; exit 125"),
        PlaceFailure::Ended {
            said: "no such container".into(),
        }
    );
}

#[test]
fn a_link_has_no_terminal_and_its_group_ends_with_it() {
    let script = "sleep 1000 & echo $!; (: < /dev/tty) 2> /dev/null && echo terminal; wait";
    let run = ["/bin/sh", "-c", script].map(String::from);
    let (near, link) = Link::open(&run, &[]).unwrap();
    let mut near = channel::Stream::from(near);
    let mut line = || first_line(&mut near, ROOM, PATIENCE, None).unwrap();
    let helper = Pid::from_raw(line().trim().parse().unwrap()).unwrap();
    drop(link);
    assert_eq!(line(), "");
    let gone = || test_kill_process(helper).is_err().then_some(());
    assert!(ral_core::test_helper::eventually(Duration::from_secs(5), gone).is_some());
}

/// A name that leads to one machine and then to another, as a balanced one does, and at the
/// run's end to nobody who answers.
#[test]
fn a_runs_engines_are_all_on_one_machine() {
    let run_dir = OwnDir::for_test("place-elsewhere").unwrap();
    let greeting = |machine: &str| {
        let said = ral_core::data::json::to_datum_vec(Greeting {
            here: here(machine, "a", None),
            scratch: "/scratch".into(),
        });
        let said = String::from_utf8(said).unwrap();
        format!("echo 'exarch {PROTOCOL_VERSION} {said}'")
    };
    let been = run_dir.path().join("been");
    let script = format!(
        "[ $2 = clear ] && exec sleep 60; if [ -e {0} ]; then {1}; else : > {0}; {2}; fi; cat > /dev/null",
        been.display(),
        greeting("second"),
        greeting("first"),
    );
    let place = Place {
        run: ["/bin/sh", "-c", &script, "sh"].map(String::from).into(),
        cwd: "/".into(),
        replica: None,
    };
    let factory = dialler(
        "box",
        place,
        run_dir.clone(),
        &ral_core::process::SessionScope::default(),
    )
    .unwrap();
    let first = factory
        .dial(&ral_core::process::SessionScope::default())
        .unwrap();
    let elsewhere = LocationError::Place {
        name: "box".into(),
        cause: PlaceFailure::Elsewhere,
    };
    assert_eq!(
        factory
            .dial(&ral_core::process::SessionScope::default())
            .map(drop),
        Err(elsewhere)
    );
    let parting = Instant::now();
    std::thread::scope(|threads| {
        threads.spawn(|| drop((first, factory)));
        // Nor does a stop let any other wait on a mute place go on for longer.
        let (near, _mute) = ral_core::process::cloexec_socketpair().unwrap();
        let stop = ral_core::process::SessionScope::default();
        stop.cancel(ral_core::process::RootCause::Cancelled);
        let stopped = first_line(&mut near.into(), ROOM, PATIENCE, Some((&stop, PARTING)));
        assert_eq!(stopped, Err(PlaceFailure::Silent(PARTING)));
    });
    assert!(parting.elapsed() < PARTING * 2);
}

/// A run that ends before its first engine is asked for: the link ends, and then the scratch goes.
#[test]
fn an_engine_never_asked_for_ends_before_its_scratch_is_cleared() {
    let run_dir = OwnDir::for_test("place-unasked").unwrap();
    let said = ral_core::data::json::to_datum_vec(Greeting {
        here: here("box", "a", None),
        scratch: "/scratch".into(),
    });
    let script = format!(
        "cd {}; if [ $2 = clear ]; then kill -0 $(cat link) || : > alone; exit; fi; \
         echo $$ > link; echo 'exarch {PROTOCOL_VERSION} {}'; cat > /dev/null",
        run_dir.path().display(),
        String::from_utf8(said).unwrap(),
    );
    let place = Place {
        run: ["/bin/sh", "-c", &script, "sh"].map(String::from).into(),
        cwd: "/".into(),
        replica: None,
    };
    drop(
        dialler(
            "box",
            place,
            run_dir.clone(),
            &ral_core::process::SessionScope::default(),
        )
        .unwrap(),
    );
    assert!(run_dir.path().join("alone").exists());
}

/// An answered `clear` goes on after the run has ended, and a refused engine's link is heard.
#[test]
fn a_link_is_heard_when_unreaped_and_left_to_clear_when_answered() {
    let run_dir = OwnDir::for_test("place-leave").unwrap();
    let said = ral_core::data::json::to_datum_vec(Greeting {
        here: here("box", "a", None),
        scratch: "/scratch".into(),
    });
    let answer = String::from_utf8(ral_core::data::json::to_datum_vec(())).unwrap();
    let script = format!(
        "if [ $2 = clear ]; then echo 'exarch {PROTOCOL_VERSION} {answer}'; sleep 1; : > {}; exit; fi; \
         echo refused >&2; echo 'exarch {PROTOCOL_VERSION} {}'; cat > /dev/null",
        run_dir.path().join("cleared").display(),
        String::from_utf8(said).unwrap(),
    );
    let place = Place {
        run: ["/bin/sh", "-c", &script, "sh"].map(String::from).into(),
        cwd: "/".into(),
        replica: None,
    };
    let scope = ral_core::process::SessionScope::default();
    drop(dialler("box", place, run_dir.clone(), &scope).unwrap());
    let log = std::fs::read_to_string(run_dir.path().join(crate::app::ENGINE_LOG)).unwrap();
    assert_eq!(log, "box: refused\n");
    let cleared = || run_dir.path().join("cleared").exists().then_some(());
    assert!(ral_core::test_helper::eventually(Duration::from_secs(5), cleared).is_some());
}
