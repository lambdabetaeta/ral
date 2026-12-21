use super::*;
use crate::record::decision::Pre;
use crate::record::tests::{assert_sealed_acceptance, assert_sealed_refusal, pending_post};
use crate::record::{Display, EnquiryAction, Forest, Schedule, ScheduleOrigin};
use ral_core::path::Visibility;
use std::collections::HashSet;
use std::{iter, mem};

type Line = Vec<(AgentId, Record)>;
type States = BTreeMap<AgentId, ControlState>;

const AT: u64 = 100;
const ROOT: AgentId = AgentId::new(0);
const CHILD: AgentId = AgentId::new(1);
const GRAND: AgentId = AgentId::new(2);

fn one(agent: AgentId, control: Control) -> Line {
    vec![(agent, Record::Control(control))]
}

fn post(sender: Sender) -> Control {
    Control::Posted(Post {
        sender,
        text: "input".into(),
    })
}

fn take(id: PostId) -> Control {
    Control::Taken {
        posts: NonEmpty::one(id),
    }
}

fn display_as(verb: EnquiryAction) -> Record {
    Display::HarnessCall {
        verb,
        subject: None,
        payload: "not authority".into(),
        failed: true,
    }
    .into()
}

fn started_as(lineage: Lineage, name: &str) -> Started {
    Started {
        lineage,
        name: name.into(),
        selected: Selected::for_test("model"),
        grants: RecordedGrants::default(),
    }
}

fn schedule_with(cron: Option<&str>) -> Schedule {
    Schedule {
        prompt: "check".into(),
        trigger: "often".into(),
        cron: cron.map(Into::into),
        next_unix_ms: 1,
        fires: 0,
        origin: ScheduleOrigin::Agent,
    }
}

fn controls(tree: &ValidatedTree) -> States {
    tree.agents
        .iter()
        .map(|(id, agent)| (*id, agent.control.clone()))
        .collect()
}

/// The pre-state at the end of `tree`, with `context`'s agent's transcript.
fn pre<'a>(
    tree: &'a ValidatedTree,
    states: &'a States,
    stamp: u64,
    context: Option<AgentId>,
) -> Pre<'a> {
    Pre {
        number: tree.written.commit + 1,
        stamp,
        forest: &tree.forest,
        states,
        context: context.and_then(|id| tree.agents.get(&id)?.context.as_ref()),
    }
}

/// The flat line `decision` writes at the end of the scanned run.
fn written(
    tree: &ValidatedTree,
    decision: &Decision,
    stamp: u64,
    context: Option<AgentId>,
) -> Line {
    let states = controls(tree);
    decision
        .entries(&pre(tree, &states, stamp, context))
        .unwrap()
        .into_iter()
        .collect()
}

fn local(run: &RunLog, states: &mut States, agent: AgentId, control: Control) -> Commit {
    run.emitter(agent)
        .commit_to(
            states.get_mut(&agent).unwrap(),
            NonEmpty::one(control),
            Vec::new(),
            None,
        )
        .unwrap()
}

/// Write `decision` over every held state, and hold the states it births.
fn decide(
    run: &RunLog,
    states: &mut States,
    decision: &Decision,
    context: Option<&Context>,
    at: u64,
) {
    let held = states.iter_mut().map(|(id, state)| (*id, state));
    for (commit, born) in run.decide(decision, held, context, Some(at)).unwrap() {
        if let Some(state) = born {
            drop(states.insert(commit.agent(), state));
        }
    }
}

/// A root over a helper that owes its task, which has a grandchild that has
/// paid. The root holds a staged seed and a pending `/new`, and books a cron
/// and a one-shot wakeup.
fn world() -> (TestDir, AgentLog) {
    let dir = fixture_dir("decision-world");
    let (root, _) = founding(&dir, "system", RecordedGrants::default());
    let child = mnemon(&root, CHILD);
    let _grand = mnemon(&child, GRAND);
    let run = root.seam().run();
    let mut states = controls(&scanned(&dir));
    let task = pending_post(&states[&GRAND], |sender| {
        matches!(sender, Sender::Agent { .. })
    });
    drop(local(run, &mut states, GRAND, take(task)));
    let pay = Decision::Pay {
        agent: GRAND,
        status: Status::Stopped,
        report: Some("done".into()),
    };
    decide(run, &mut states, &pay, None, AT);
    let new = Verb::New {
        name: Some("requested".into()),
    };
    drop(local(run, &mut states, ROOT, post(Sender::Command(new))));
    for (label, cron) in [("cron", Some("* * * * *")), ("once", None)] {
        let booking = Control::Scheduled {
            label: label.into(),
            schedule: schedule_with(cron),
        };
        drop(local(run, &mut states, ROOT, booking));
    }
    let seed = Decision::Stage(NonEmpty::one((
        ROOT,
        SeedKind::Prompt,
        "waiting for a take".into(),
    )));
    decide(run, &mut states, &seed, None, AT);
    (dir, root)
}

/// The run in `dir`, extended by the sealed `line`, is refused for `reason`.
fn refuse(dir: &OwnDir, line: &[(AgentId, Record)], reason: &str) {
    let image = fixture_dir("sealed-line");
    drop(
        image
            .publish(RECORD, &dir.read(RECORD).unwrap(), Visibility::Private)
            .unwrap(),
    );
    assert_sealed_refusal(&image, AT, line, reason);
}

/// The run in `dir`, extended by the sealed `line`, is accepted.
fn accepts(dir: &OwnDir, line: &[(AgentId, Record)]) {
    let image = fixture_dir("sealed-line");
    drop(
        image
            .publish(RECORD, &dir.read(RECORD).unwrap(), Visibility::Private)
            .unwrap(),
    );
    assert_sealed_acceptance(&image, AT, line);
}

#[test]
fn sealed_decisions_cannot_omit_pairings_or_smuggle_other_authority() {
    let (dir, root) = world();
    let tree = scanned(&dir);
    let states = controls(&tree);
    let command = pending_post(&states[&ROOT], |sender| {
        matches!(sender, Sender::Command(Verb::New { .. }))
    });
    let booking = states[&ROOT].schedules().booked("cron").unwrap();

    let pay = |agent, report: Option<&str>| Decision::Pay {
        agent,
        status: Status::Stopped,
        report: report.map(Into::into),
    };
    let paid = written(&tree, &pay(CHILD, Some("report")), AT, None);
    accepts(&dir, &paid);
    let mut unpaired = paid.clone();
    unpaired.push((CHILD, display_as(EnquiryAction::Message)));
    refuse(
        &dir,
        &unpaired,
        "the line is not what its payment decision writes",
    );
    let mut piggybacked = paid;
    piggybacked.push((GRAND, Forensic::Cancelled.into()));
    refuse(
        &dir,
        &piggybacked,
        "the line is not what its payment decision writes",
    );
    let mut unowed = written(&tree, &pay(GRAND, None), AT, None);
    assert!(unowed.iter().all(|(agent, _)| *agent == GRAND));
    unowed.extend(one(CHILD, post(Sender::Report { child: GRAND })));
    refuse(&dir, &unowed, "no debt authorizes a report");
    refuse(
        &dir,
        &one(
            ROOT,
            Control::Status {
                status: Status::Stopped,
            },
        ),
        "taken, unanswered seed",
    );

    let close = written(
        &tree,
        &Decision::Close {
            target: CHILD,
            taken: None,
            owed: Some((Cause::Ended, "closed".into())),
        },
        AT,
        None,
    );
    accepts(&dir, &close);
    let mut missing = close.clone();
    missing.retain(|(agent, _)| *agent != GRAND);
    refuse(&dir, &missing, "agent 2 has no control pre-state here");
    let mut unresolved = close.clone();
    unresolved.retain(|(agent, row)| {
        *agent != CHILD || !matches!(row, Record::Control(Control::Withdrawn { .. }))
    });
    refuse(
        &dir,
        &unresolved,
        "the line is not what its close decision writes",
    );
    let mut late_presentation = close;
    late_presentation.push((CHILD, Forensic::Cancelled.into()));
    refuse(
        &dir,
        &late_presentation,
        "the line is not what its close decision writes",
    );

    let unborn = AgentId::new(3);
    let mut spawn = written(
        &tree,
        &Decision::Spawn {
            child: unborn,
            started: started_as(Lineage::Helper { parent: ROOT }, "helper"),
            task: "task".into(),
            inherited: None,
            system: "system".into(),
            rows: vec![display_as(EnquiryAction::Spawn)],
        },
        AT,
        None,
    );
    spawn[0].1 = Record::Control(take(command));
    refuse(&dir, &spawn, "carries only Display or Forensic rows");
    let hatch = Decision::Hatch {
        child: unborn,
        started: started_as(Lineage::New { actor: ROOT }, "requested"),
        command,
        inherited: None,
        system: "system".into(),
        rows: Vec::new(),
    };
    let mut hatched = written(&tree, &hatch, AT, None);
    accepts(&dir, &hatched);
    for (_, row) in &mut hatched {
        if let Record::Control(Control::SessionStarted(started)) = row {
            started.name = "wrong name".into();
        }
    }
    refuse(&dir, &hatched, "differs from the requested name");
    refuse(
        &dir,
        &one(CHILD, post(Sender::Seed(SeedKind::Prompt))),
        "distinct, open human root",
    );

    let fired = |booking, next| Control::Fired {
        label: "cron".into(),
        booking,
        next_unix_ms: Some(next),
    };
    let wake = |booking, next| {
        let mut line = one(ROOT, post(Sender::Wakeup { booking }));
        line.extend(one(ROOT, fired(booking, next)));
        line
    };
    refuse(
        &dir,
        &wake(booking - 1, AT + 1),
        "the line is not what its fire decision writes",
    );
    refuse(&dir, &wake(booking, AT), "successor must be after");
    refuse(
        &dir,
        &one(ROOT, fired(booking, AT + 1)),
        "posts exactly one wakeup",
    );

    let mut grand_state = states[&GRAND].clone();
    let grand_close = Decision::Close {
        target: GRAND,
        taken: None,
        owed: None,
    };
    drop(
        root.seam()
            .run()
            .decide(&grand_close, [(GRAND, &mut grand_state)], None, Some(AT))
            .unwrap(),
    );
    assert_eq!(scanned(&dir).agents[&GRAND].control, grand_state);
    assert_sealed_refusal(
        &dir,
        AT,
        &[(GRAND, Forensic::Cancelled.into())],
        "unknown or closed",
    );
}

#[test]
fn a_local_line_cannot_carry_what_only_a_decision_owns() {
    let (dir, _root) = world();
    let states = controls(&scanned(&dir));

    let task = pending_post(&states[&CHILD], |sender| {
        matches!(sender, Sender::Agent { .. })
    });
    let report = pending_post(&states[&CHILD], |sender| {
        matches!(sender, Sender::Report { .. })
    });
    let seed = pending_post(&states[&ROOT], |sender| {
        matches!(sender, Sender::Seed(SeedKind::Prompt))
    });
    for (agent, id) in [(CHILD, task), (CHILD, report), (ROOT, seed)] {
        refuse(
            &dir,
            &one(
                agent,
                Control::Withdrawn {
                    posts: NonEmpty::one(id),
                },
            ),
            &format!(
                "post {} is withdrawn only inside the decision of its sender",
                id.get()
            ),
        );
    }

    let import = Transcript::Import {
        turn: 1,
        message: ChatMessage::user("imported"),
    };
    refuse(
        &dir,
        &[(ROOT, import.into())],
        "Transcript::Import is written only inside a decision",
    );

    let booking = states[&ROOT].schedules().booked("once").unwrap();
    let mut one_shot = one(ROOT, post(Sender::Wakeup { booking }));
    one_shot.extend(one(
        ROOT,
        Control::Fired {
            label: "once".into(),
            booking,
            next_unix_ms: Some(AT + 1),
        },
    ));
    refuse(&dir, &one_shot, "only a recurring booking has a successor");
}

#[test]
fn a_decision_line_has_one_physical_order() {
    let (dir, _root) = world();
    let tree = scanned(&dir);
    let unborn = AgentId::new(3);

    let close = written(
        &tree,
        &Decision::Close {
            target: CHILD,
            taken: None,
            owed: Some((Cause::Ended, "closed".into())),
        },
        AT,
        None,
    );
    accepts(&dir, &close);
    let mut interleaved = close;
    let report = interleaved.pop().unwrap();
    let closed = interleaved.pop().unwrap();
    assert!(matches!(report.1, Record::Control(Control::Posted(_))));
    assert!(matches!(closed.1, Record::Control(Control::SessionClosed)));
    interleaved.extend([report, closed]);
    refuse(
        &dir,
        &interleaved,
        "the line is not what its close decision writes",
    );

    let message = Decision::Message {
        actor: ROOT,
        target: CHILD,
        text: "hello".into(),
        rows: vec![display_as(EnquiryAction::Message)],
    };
    let mut swapped = written(&tree, &message, AT, None);
    accepts(&dir, &swapped);
    swapped.reverse();
    refuse(
        &dir,
        &swapped,
        "the line is not what its message decision writes",
    );

    let hatch = Decision::Hatch {
        child: unborn,
        started: started_as(Lineage::New { actor: ROOT }, "requested"),
        command: pending_post(&controls(&tree)[&ROOT], |sender| {
            matches!(sender, Sender::Command(Verb::New { .. }))
        }),
        inherited: None,
        system: "system".into(),
        rows: Vec::new(),
    };
    let mut early = written(&tree, &hatch, AT, None);
    early.insert(0, (ROOT, display_as(EnquiryAction::Spawn)));
    refuse(&dir, &early, "a hatch opens by taking its pending command");

    let spawn = Decision::Spawn {
        child: unborn,
        started: started_as(Lineage::Helper { parent: ROOT }, "helper"),
        task: "task".into(),
        inherited: None,
        system: "system".into(),
        rows: vec![display_as(EnquiryAction::Spawn)],
    };
    let mut third = written(&tree, &spawn, AT, None);
    accepts(&dir, &third);
    third.push((GRAND, Forensic::Cancelled.into()));
    refuse(
        &dir,
        &third,
        "the line is not what its spawn decision writes",
    );
}

const STAMP: u64 = 1_000;

/// A decision that `entries` writes is a line that `line` accepts: the
/// reading rebuilds that very line.
fn assert_reads_back(pre: &Pre<'_>, decision: &Decision) {
    if let Err(why) = decision.line(pre) {
        panic!("{decision:?} writes a line that is not accepted: {why}");
    }
}

/// A root with a finished round and every kind of pending command, over
/// helpers in each state of debt: 1 owes an untaken task and has a helper 3,
/// 2 has taken its task, 5 has paid. 4 is a second root that has taken a seed.
fn family() -> (TestDir, ValidatedTree) {
    let dir = fixture_dir("round-trip-family");
    let (mut root, _) = founding(&dir, "system", RecordedGrants::default());
    let first = mnemon(&root, AgentId::new(1));
    let _under = mnemon(&first, AgentId::new(3));
    let _second = mnemon(&root, AgentId::new(2));
    let _fifth = mnemon(&root, AgentId::new(5));
    complete_round(&mut root, "one", "answer");
    let run = root.seam().run();
    let mut states = controls(&scanned(&dir));
    let agent_post = |sender: &Sender| matches!(sender, Sender::Agent { .. });
    for id in [2, 5].map(AgentId::new) {
        let task = pending_post(&states[&id], agent_post);
        drop(local(run, &mut states, id, take(task)));
    }
    let pay = Decision::Pay {
        agent: AgentId::new(5),
        status: Status::Stopped,
        report: Some("done".into()),
    };
    decide(run, &mut states, &pay, None, AT);
    let close = post(Sender::Command(Verb::Close));
    drop(local(run, &mut states, AgentId::new(5), close));

    let new = |name: Option<&str>| {
        post(Sender::Command(Verb::New {
            name: name.map(Into::into),
        }))
    };
    let made = local(run, &mut states, ROOT, new(Some("second")));
    let second_root = Decision::Hatch {
        child: AgentId::new(4),
        started: started_as(Lineage::New { actor: ROOT }, "second"),
        command: PostId::of(&made),
        inherited: None,
        system: "system".into(),
        rows: Vec::new(),
    };
    decide(run, &mut states, &second_root, None, AT);
    let seeds = Decision::Stage(NonEmpty {
        first: (ROOT, SeedKind::Prompt, "go".into()),
        rest: vec![(AgentId::new(4), SeedKind::Prompt, "go".into())],
    });
    decide(run, &mut states, &seeds, None, AT);
    let seed = pending_post(&states[&AgentId::new(4)], |sender| {
        matches!(sender, Sender::Seed(_))
    });
    drop(local(run, &mut states, AgentId::new(4), take(seed)));

    drop(local(run, &mut states, ROOT, new(None)));
    let branch = Verb::Branch {
        name: Some("fork".into()),
    };
    drop(local(run, &mut states, ROOT, post(Sender::Command(branch))));
    drop(local(
        run,
        &mut states,
        ROOT,
        post(Sender::Command(Verb::Clear)),
    ));
    drop(local(
        run,
        &mut states,
        ROOT,
        post(Sender::Human { preface: None }),
    ));
    let tree = scanned(&dir);
    (dir, tree)
}

/// A root with three bookings: `cron` and `once` are idle, and `pending` is a
/// cron whose last fire left its wakeup unread.
fn booked() -> (TestDir, ValidatedTree) {
    let dir = fixture_dir("round-trip-bookings");
    let (root, _) = founding(&dir, "system", RecordedGrants::default());
    let run = root.seam().run();
    let mut states = controls(&scanned(&dir));
    for (label, cron) in [
        ("cron", Some("* * * * *")),
        ("once", None),
        ("pending", Some("* * * * *")),
    ] {
        let booking = Control::Scheduled {
            label: label.into(),
            schedule: schedule_with(cron),
        };
        drop(local(run, &mut states, ROOT, booking));
    }
    let earlier = Decision::fire(
        ROOT,
        &states[&ROOT],
        "pending",
        Some(STAMP),
        "earlier".into(),
    )
    .expect("the booking exists");
    decide(run, &mut states, &earlier, None, 10);
    let tree = scanned(&dir);
    (dir, tree)
}

/// Every candidate decision over `tree`. For each agent and each ordered pair
/// of agents, a variant takes every option it offers: presentation rows or
/// none, each pending post (or none) as the command, close or reserved seed it
/// names, an inherited snapshot or none, a report or none, each failure cause,
/// each booking with and without a successor or a wakeup. `require` refuses
/// most; the rest must read back.
fn candidates(tree: &ValidatedTree) -> Vec<Decision> {
    let states = controls(tree);
    let agents: Vec<_> = (0..=5).map(AgentId::new).collect();
    let pending = |agent: AgentId| -> Vec<PostId> {
        states.get(&agent).map_or_else(Vec::new, |state| {
            state.mail().pending().map(|(id, _)| id).collect()
        })
    };
    let optional = |agent: AgentId| -> Vec<Option<PostId>> {
        iter::once(None)
            .chain(pending(agent).into_iter().map(Some))
            .collect()
    };
    let inheritances = |agent: AgentId| -> [Option<Inherited>; 2] {
        let linked = tree
            .agents
            .get(&agent)
            .and_then(|saved| saved.context.as_ref())
            .map(|context| Inherited {
                turns: context.linked(),
                evictions: context.evictions(),
            });
        [None, linked]
    };
    let presentations = || [Vec::new(), vec![display_as(EnquiryAction::Message)]];
    let reports = [None, Some("report".to_owned())];
    let owed = [
        None,
        Some((Cause::Ended, "report".to_owned())),
        Some((Cause::Panicked("boom".into()), "report".to_owned())),
    ];
    let statuses = [
        Status::Stopped,
        Status::Failed(Cause::Panicked("boom".into())),
    ];
    let kinds = [SeedKind::Prompt, SeedKind::Continue];
    let child = AgentId::new(10);
    let mut out = Vec::new();

    for &actor in &agents {
        for inherited in inheritances(actor) {
            for rows in presentations() {
                let started = started_as(Lineage::Helper { parent: actor }, "helper");
                out.push(Decision::Spawn {
                    child,
                    started,
                    task: "task".into(),
                    inherited: inherited.clone(),
                    system: "system".into(),
                    rows: rows.clone(),
                });
                for lineage in [Lineage::New { actor }, Lineage::Branch { actor }] {
                    for name in ["fresh", "second", "fork"] {
                        for command in pending(actor) {
                            out.push(Decision::Hatch {
                                child,
                                started: started_as(lineage, name),
                                command,
                                inherited: inherited.clone(),
                                system: "system".into(),
                                rows: rows.clone(),
                            });
                        }
                    }
                }
            }
        }
    }
    for &actor in &agents {
        for &other in &agents {
            for rows in presentations() {
                out.push(Decision::Message {
                    actor,
                    target: other,
                    text: "hello".into(),
                    rows: rows.clone(),
                });
                out.push(Decision::Dismiss {
                    actor,
                    helper: other,
                    rows,
                });
            }
            for (first, second) in iter::zip(kinds, kinds.into_iter().rev()) {
                let seeds = NonEmpty {
                    first: (actor, first, "go".to_owned()),
                    rest: vec![(other, second, "again".to_owned())],
                };
                out.push(Decision::Stage(seeds));
            }
        }
        for status in &statuses {
            for report in &reports {
                out.push(Decision::Pay {
                    agent: actor,
                    status: status.clone(),
                    report: report.clone(),
                });
            }
        }
        for taken in optional(actor) {
            for owed in &owed {
                out.push(Decision::Close {
                    target: actor,
                    taken,
                    owed: owed.clone(),
                });
            }
        }
        for command in pending(actor) {
            out.push(Decision::Clear {
                owner: actor,
                command,
            });
        }
        out.push(Decision::Rebind {
            owner: actor,
            system: "rebound".into(),
        });
        for kind in kinds {
            out.push(Decision::Stage(NonEmpty::one((
                actor,
                kind,
                "go".to_owned(),
            ))));
        }
        for label in ["cron", "once", "pending"] {
            for next in [None, Some(STAMP + 1)] {
                for wakeup in [None, Some("wake".to_owned())] {
                    out.push(Decision::Fire {
                        agent: actor,
                        label: label.into(),
                        next,
                        wakeup,
                    });
                }
            }
        }
        for reserved in optional(actor) {
            for rows in presentations() {
                for report in &reports {
                    out.push(Decision::Open {
                        agent: actor,
                        reserved,
                        note: ChatMessage::user("note"),
                        rows: rows.clone(),
                        report: report.clone(),
                    });
                }
            }
        }
    }
    out
}

/// Whichever of the candidates `require` accepts, `line` accepts: the reading
/// of what `entries` writes rebuilds that very line. Every variant is reached.
#[test]
fn every_decision_that_require_accepts_reads_back_from_the_line_it_writes() {
    let mut reached = HashSet::new();
    for (_dir, tree) in [family(), booked()] {
        let states = controls(&tree);
        for decision in candidates(&tree) {
            let at = pre(&tree, &states, STAMP, decision.context_agent());
            if decision.entries(&at).is_ok() {
                assert_reads_back(&at, &decision);
                let _ = reached.insert(mem::discriminant(&decision));
            }
        }
    }
    let (forest, states) = (Forest::default(), States::new());
    let empty = Pre {
        number: 1,
        stamp: STAMP,
        forest: &forest,
        states: &states,
        context: None,
    };
    for resumable in [false, true] {
        let found = Decision::Found {
            started: started_as(Lineage::Found { resumable }, "main"),
            system: "system".into(),
        };
        assert_reads_back(&empty, &found);
        let _ = reached.insert(mem::discriminant(&found));
    }
    assert_eq!(reached.len(), 12, "a variant of Decision is never written");
}

/// Which presentation rows a decision carries changes no control state.
#[test]
fn authority_is_unchanged_when_presentation_rows_vary() {
    let (_dir, tree) = family();
    let states = controls(&tree);
    let [root, first, fifth] = [0, 1, 5].map(AgentId::new);
    let seed = pending_post(&states[&root], |sender| {
        matches!(sender, Sender::Seed(SeedKind::Prompt))
    });
    let command = |wanted: fn(&Verb) -> bool| {
        pending_post(
            &states[&root],
            |sender| matches!(sender, Sender::Command(verb) if wanted(verb)),
        )
    };
    let spawn = |rows| Decision::Spawn {
        child: AgentId::new(10),
        started: started_as(Lineage::Helper { parent: root }, "helper"),
        task: "task".into(),
        inherited: None,
        system: "system".into(),
        rows,
    };
    let hatch = |rows| Decision::Hatch {
        child: AgentId::new(10),
        started: started_as(Lineage::New { actor: root }, "fresh"),
        command: command(|verb| matches!(verb, Verb::New { name: None })),
        inherited: None,
        system: "system".into(),
        rows,
    };
    let message = |rows| Decision::Message {
        actor: first,
        target: root,
        text: "hello".into(),
        rows,
    };
    let dismiss = |rows| Decision::Dismiss {
        actor: root,
        helper: fifth,
        rows,
    };
    let open = |rows| Decision::Open {
        agent: root,
        reserved: Some(seed),
        note: ChatMessage::user("note"),
        rows,
        report: None,
    };
    let builders: [&dyn Fn(Vec<Record>) -> Decision; 5] =
        [&spawn, &hatch, &message, &dismiss, &open];

    let pre = pre(&tree, &states, STAMP, Some(root));
    let outcome = |build: &dyn Fn(Vec<Record>) -> Decision, rows: Vec<Record>| {
        let extra = rows.len();
        let decision = build(rows);
        let (line, stepped) = decision
            .line(&pre)
            .unwrap_or_else(|why| panic!("{decision:?} writes a line that is not accepted: {why}"));
        let facts = line.iter().count() - extra;
        let mut after = states.clone();
        after.extend(stepped.states);
        (facts, after)
    };
    for build in builders {
        let bare = outcome(build, Vec::new());
        for rows in [
            vec![display_as(EnquiryAction::Dismiss)],
            vec![
                display_as(EnquiryAction::Message),
                Forensic::Cancelled.into(),
            ],
        ] {
            assert_eq!(outcome(build, rows), bare, "{:?}", build(Vec::new()));
        }
    }
}
