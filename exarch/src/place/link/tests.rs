use super::*;
use ral_core::protocol::PROTOCOL_VERSION;
use rustix::process::test_kill_process;

fn here(machine: &str, boot: &str, init: Option<&str>) -> Here {
    Here {
        machine: machine.into(),
        boot: boot.into(),
        init: init.map(Into::into),
    }
}

#[test]
fn only_the_secret_or_another_life_of_the_same_machine_proves_an_end() {
    let secret = Token::mint().unwrap();
    let then = here("box", "a", Some("1"));
    let swept = || Left::Free(secret.as_str().into());
    let forged = || Left::Free("swept".into());
    let same = || here("box", "a", Some("1"));
    let hidden = || here("box", "a", None);
    let restarted = || here("box", "a", Some("2"));
    let rebooted = || here("box", "b", None);
    let other = || here("another", "b", Some("2"));
    for (now, engine, verdict) in [
        (same(), swept(), Ok(())),
        (other(), swept(), Ok(())),
        (restarted(), forged(), Ok(())),
        (rebooted(), forged(), Ok(())),
        (hidden(), forged(), Err(PlaceFailure::Unsaid)),
        (same(), forged(), Err(PlaceFailure::Unsaid)),
        (same(), Left::Nothing, Err(PlaceFailure::Unsaid)),
        (same(), Left::Kept, Err(PlaceFailure::Alive)),
        // Two containers without an id of their own may look like one machine.
        (restarted(), Left::Kept, Err(PlaceFailure::Alive)),
        (restarted(), Left::Nothing, Err(PlaceFailure::Unsaid)),
        (other(), forged(), Err(PlaceFailure::OtherMachine)),
        (other(), Left::Kept, Err(PlaceFailure::OtherMachine)),
    ] {
        let verdict_there = Verdict { here: now, engine };
        assert_eq!(
            judge(&then, &secret, &verdict_there),
            verdict,
            "{verdict_there:?}"
        );
    }
}

/// What dialling a place whose `run` is the shell script `script` fails with.
fn refused(script: &str) -> PlaceFailure {
    let run_dir = OwnDir::for_test("place-link").unwrap();
    let place = Place {
        run: ["/bin/sh", "-c", script, "sh"].map(String::from).into(),
        cwd: "/".into(),
    };
    match launch("box", place, run_dir.clone(), Grant::default()).map(drop) {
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
    let (near, far) = ral_core::process::cloexec_socketpair().unwrap();
    let script = "sleep 1000 & echo $!; (: < /dev/tty) 2> /dev/null && echo terminal; wait";
    let run = ["/bin/sh", "-c", script].map(String::from);
    let link = Link::open(&run, &[], far).unwrap();
    let mut near = WireStream::from(near);
    let mut line = || first_line(&mut near, PATIENCE).unwrap().unwrap();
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
    };
    let launched = launch("box", place, run_dir.clone(), Grant::default()).unwrap();
    let LaunchEngine::Wire(wire) = launched else {
        panic!("a place is across a wire")
    };
    let elsewhere = LocationError::Place {
        name: "box".into(),
        cause: PlaceFailure::Elsewhere,
    };
    assert_eq!(wire.factory.engine().map(drop), Err(elsewhere));
    let parting = Instant::now();
    drop(wire);
    assert!(parting.elapsed() < PARTING * 2);
}
