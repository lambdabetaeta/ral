use super::*;
use crate::record::tests::{assert_sealed_acceptance, assert_sealed_refusal, pending_post};
use crate::record::{
    Authored, Display, EnquiryAction, Forest, Line, LocalControl, LocalPost, LocalRow, LocalSender,
    Pre, Presentation, Refusal, Schedule, ScheduleOrigin, Sum, parse_line,
};
use ral_core::path::Visibility;
use std::collections::HashSet;
use std::{iter, mem};

type States = BTreeMap<AgentId, ControlState>;

const AT: u64 = 100;
const ROOT: AgentId = AgentId::new(0);
const CHILD: AgentId = AgentId::new(1);
const GRAND: AgentId = AgentId::new(2);

fn local_line(agent: AgentId, row: impl Into<LocalRow>) -> Line {
    Line::Local {
        agent,
        rows: NonEmpty::one(row.into()),
    }
}

fn post(sender: LocalSender) -> LocalControl {
    LocalControl::Posted(LocalPost {
        sender,
        text: "input".into(),
    })
}

fn take(id: PostId) -> LocalControl {
    LocalControl::Taken {
        posts: NonEmpty::one(id),
    }
}

fn display_as(verb: EnquiryAction) -> Presentation {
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
        states: states.iter().map(|(&id, state)| (id, state)).collect(),
        context: context.and_then(|id| tree.agents.get(&id)?.context.as_ref()),
    }
}

/// The decision `build` makes at the end of the scanned run.
fn built(
    tree: &ValidatedTree,
    build: impl FnOnce(&Pre<'_>) -> Result<Decision, Refusal>,
) -> Decision {
    let states = controls(tree);
    build(&pre(tree, &states, AT, None)).unwrap()
}

fn local(run: &Arc<Run>, states: &mut States, agent: AgentId, control: LocalControl) -> Commit {
    run.emitter(agent)
        .local(
            rows_of(NonEmpty::one(control), []),
            Some(states.get_mut(&agent).unwrap()),
            None,
            None,
        )
        .unwrap()
}

/// Write what `build` makes of the state before over every held state, and
/// hold the states it births.
fn decide_by(
    run: &Arc<Run>,
    states: &mut States,
    agent: AgentId,
    build: impl FnOnce(&Pre<'_>) -> Result<Decision, Refusal>,
    at: u64,
) {
    let held = states.iter_mut().map(|(id, state)| (*id, state));
    let appended = run.decide_by(agent, build, held, None, Some(at)).unwrap();
    if let Some(state) = appended.born {
        let child = appended
            .commits
            .iter()
            .map(Commit::agent)
            .find(|id| !states.contains_key(id))
            .expect("a newborn shows a slice");
        drop(states.insert(child, state));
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
    decide_by(
        run,
        &mut states,
        GRAND,
        |pre| pre.pay(GRAND, Status::Stopped, Some("done".into())),
        AT,
    );
    let new = Verb::New {
        name: Some("requested".into()),
    };
    drop(local(
        run,
        &mut states,
        ROOT,
        post(LocalSender::Command(new)),
    ));
    for (label, cron) in [("cron", Some("* * * * *")), ("once", None)] {
        let booking = LocalControl::Scheduled {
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
    decide_by(run, &mut states, ROOT, |_| Ok(seed), AT);
    (dir, root)
}

/// The run in `dir`, extended by the sealed `line`, is refused for `reason`.
fn refuse(dir: &OwnDir, line: &Line, reason: &str) {
    let image = fixture_dir("sealed-line");
    drop(
        image
            .publish(RECORD, &dir.read(RECORD).unwrap(), Visibility::Private)
            .unwrap(),
    );
    assert_sealed_refusal(&image, AT, line, reason);
}

/// The run in `dir`, extended by the sealed `line`, is accepted.
fn accepts(dir: &OwnDir, line: &Line) {
    let image = fixture_dir("sealed-line");
    drop(
        image
            .publish(RECORD, &dir.read(RECORD).unwrap(), Visibility::Private)
            .unwrap(),
    );
    assert_sealed_acceptance(&image, AT, line);
}

/// `decision` with its fields altered by `forge`.
fn forged(decision: &Decision, forge: impl FnOnce(&mut Decision)) -> Line {
    let mut decision = decision.clone();
    forge(&mut decision);
    Line::Decision(decision)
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

    let paid = built(&tree, |pre| {
        pre.pay(CHILD, Status::Stopped, Some("report".into()))
    });
    accepts(&dir, &Line::Decision(paid.clone()));
    let report_to = |to: Option<(AgentId, String)>| {
        forged(&paid, |decision| {
            let Decision::Pay { report, .. } = decision else {
                unreachable!("a payment")
            };
            *report = to;
        })
    };
    refuse(&dir, &report_to(None), "field `report`");
    refuse(
        &dir,
        &report_to(Some((GRAND, "report".into()))),
        "field `report`",
    );
    let unowed = built(&tree, |pre| {
        pre.pay(GRAND, Status::Stopped, Some("done".into()))
    });
    refuse(&dir, &Line::Decision(unowed), "field `report`");
    let rootless = Decision::Pay {
        agent: ROOT,
        status: Status::Stopped,
        report: None,
    };
    refuse(&dir, &Line::Decision(rootless), "taken, unanswered seed");

    let close = built(&tree, |pre| {
        pre.close(CHILD, None, Cause::Ended, Some("closed".into()))
    });
    accepts(&dir, &Line::Decision(close.clone()));
    let close_forged = |forge: fn(&mut Vec<AgentId>, &mut Vec<PostId>, &mut Option<Cause>)| {
        forged(&close, |decision| {
            let Decision::Close {
                closed,
                withdrawn,
                failed,
                ..
            } = decision
            else {
                unreachable!("a close")
            };
            forge(closed, withdrawn, failed);
        })
    };
    refuse(
        &dir,
        &close_forged(|closed, _, _| closed.clear()),
        "field `closed`",
    );
    refuse(
        &dir,
        &close_forged(|_, withdrawn, _| withdrawn.clear()),
        "field `withdrawn`",
    );
    refuse(
        &dir,
        &close_forged(|_, _, failed| *failed = None),
        "field `failed`",
    );

    let unborn = AgentId::new(3);
    let spawned = |lineage, child| Decision::Spawn {
        child,
        started: started_as(lineage, "helper"),
        task: "task".into(),
        inherited: None,
        system: "system".into(),
        rows: vec![display_as(EnquiryAction::Spawn)],
    };
    refuse(
        &dir,
        &Line::Decision(spawned(Lineage::New { actor: ROOT }, unborn)),
        "a spawn births a helper",
    );
    refuse(
        &dir,
        &Line::Decision(spawned(Lineage::Helper { parent: ROOT }, GRAND)),
        "already used",
    );
    let hatch = |name: &str| Decision::Hatch {
        child: unborn,
        started: started_as(Lineage::New { actor: ROOT }, name),
        command,
        inherited: None,
        system: "system".into(),
        rows: Vec::new(),
    };
    accepts(&dir, &Line::Decision(hatch("requested")));
    refuse(
        &dir,
        &Line::Decision(hatch("wrong name")),
        "differs from the requested name",
    );
    refuse(
        &dir,
        &Line::Decision(Decision::Stage(NonEmpty::one((
            CHILD,
            SeedKind::Prompt,
            "input".into(),
        )))),
        "distinct, open human root",
    );

    let fire = |booking, next_unix_ms, wakeup: bool| {
        Line::Decision(Decision::Fire {
            agent: ROOT,
            label: "cron".into(),
            booking,
            next_unix_ms,
            wakeup: wakeup.then(|| (ScheduleOrigin::Agent, "input".into())),
        })
    };
    refuse(
        &dir,
        &fire(booking - 1, Some(AT + 1), true),
        "field `booking`",
    );
    refuse(&dir, &fire(booking, Some(AT), true), "must be after");
    refuse(&dir, &fire(booking, Some(AT + 1), false), "field `wakeup`");

    let mut grand_state = states[&GRAND].clone();
    drop(
        root.seam()
            .run()
            .decide_by(
                GRAND,
                |pre| pre.close(GRAND, None, Cause::Ended, None),
                [(GRAND, &mut grand_state)],
                None,
                Some(AT),
            )
            .unwrap(),
    );
    assert_eq!(scanned(&dir).agents[&GRAND].control, grand_state);
    assert_sealed_refusal(
        &dir,
        AT,
        &local_line(GRAND, Authored::Present(Forensic::Cancelled.into())),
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
            &local_line(
                agent,
                LocalControl::Withdrawn {
                    posts: NonEmpty::one(id),
                },
            ),
            &format!(
                "post {} is withdrawn only inside the decision of its sender",
                id.get()
            ),
        );
    }

    // No typed local row spells an import, so forge the sealed bytes.
    let body = format!(
        r#"{{"at_unix_ms":{AT},"line":{{"kind":"local","agent":0,"rows":[{{"transcript":{{"kind":"import","turn":1}}}}]}}}}"#
    );
    let image = fixture_dir("sealed-line");
    let mut bytes = dir.read(RECORD).unwrap();
    bytes.extend_from_slice(
        format!(
            "{{\"sum\":\"{}\",\"commit\":{body}}}\n",
            Sum::of(body.as_bytes())
        )
        .as_bytes(),
    );
    drop(image.publish(RECORD, &bytes, Visibility::Private).unwrap());
    let error = scan(image.open_update(RECORD).unwrap(), &image)
        .err()
        .expect("a local line spells no import");
    assert!(error.to_string().contains("import"), "{error}");

    let booking = states[&ROOT].schedules().booked("once").unwrap();
    let one_shot = Line::Decision(Decision::Fire {
        agent: ROOT,
        label: "once".into(),
        booking,
        next_unix_ms: Some(AT + 1),
        wakeup: Some((ScheduleOrigin::Agent, "input".into())),
    });
    refuse(&dir, &one_shot, "only a recurring booking has a successor");
}

#[test]
fn a_decision_line_has_one_physical_order() {
    let (dir, root) = world();
    let tree = scanned(&dir);
    let unborn = AgentId::new(3);
    let owners = |decision: &Decision| {
        Line::Decision(decision.clone())
            .project()
            .into_iter()
            .map(|(agent, _)| agent)
            .collect::<Vec<_>>()
    };

    let close = built(&tree, |pre| {
        pre.close(CHILD, None, Cause::Ended, Some("closed".into()))
    });
    accepts(&dir, &Line::Decision(close.clone()));
    let rows = Line::Decision(close).project();
    assert!(matches!(
        rows.first(),
        Some((GRAND, Record::Control(Control::SessionClosed)))
    ));
    assert!(matches!(
        rows.last(),
        Some((ROOT, Record::Control(Control::Posted(_))))
    ));
    assert!(matches!(
        rows.get(rows.len() - 2),
        Some((CHILD, Record::Control(Control::SessionClosed)))
    ));

    let mut states = controls(&tree);
    let clear_post = local(
        root.seam().run(),
        &mut states,
        ROOT,
        post(LocalSender::Command(Verb::Clear)),
    );
    let tree = scanned(&dir);
    let clear = built(&tree, |pre| pre.clear(ROOT, PostId::of(&clear_post)));
    accepts(&dir, &Line::Decision(clear.clone()));
    let reversed = forged(&clear, |decision| {
        let Decision::Clear { closed, .. } = decision else {
            unreachable!("a clear")
        };
        assert_eq!(closed.as_slice(), [GRAND, CHILD], "deepest first");
        closed.reverse();
    });
    refuse(&dir, &reversed, "field `closed`");

    let message = Decision::Message {
        actor: ROOT,
        target: CHILD,
        text: "hello".into(),
        rows: vec![display_as(EnquiryAction::Message)],
    };
    accepts(&dir, &Line::Decision(message.clone()));
    assert_eq!(owners(&message), [ROOT, CHILD]);

    let command = pending_post(&controls(&tree)[&ROOT], |sender| {
        matches!(sender, Sender::Command(Verb::New { .. }))
    });
    let hatch = Decision::Hatch {
        child: unborn,
        started: started_as(Lineage::New { actor: ROOT }, "requested"),
        command,
        inherited: None,
        system: "system".into(),
        rows: vec![display_as(EnquiryAction::New)],
    };
    accepts(&dir, &Line::Decision(hatch.clone()));
    assert_eq!(owners(&hatch), [ROOT, ROOT, unborn, unborn]);

    let spawn = Decision::Spawn {
        child: unborn,
        started: started_as(Lineage::Helper { parent: ROOT }, "helper"),
        task: "task".into(),
        inherited: None,
        system: "system".into(),
        rows: vec![display_as(EnquiryAction::Spawn)],
    };
    accepts(&dir, &Line::Decision(spawn.clone()));
    assert_eq!(owners(&spawn), [ROOT, unborn, unborn, unborn]);
}

const STAMP: u64 = 1_000;

/// A line `apply` accepts is one its bytes read back to.
fn assert_reads_back(line: &Line) {
    let bytes = commit_line(line);
    let (_, back) = parse_line(&bytes).expect("a written line reads back");
    assert_eq!(commit_line(&back), bytes, "{line:?}");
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
    let fifth = AgentId::new(5);
    decide_by(
        run,
        &mut states,
        fifth,
        |pre| pre.pay(fifth, Status::Stopped, Some("done".into())),
        AT,
    );
    let close = post(LocalSender::Command(Verb::Close));
    drop(local(run, &mut states, fifth, close));

    let new = |name: Option<&str>| {
        post(LocalSender::Command(Verb::New {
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
    decide_by(run, &mut states, ROOT, |_| Ok(second_root), AT);
    let seeds = Decision::Stage(NonEmpty {
        first: (ROOT, SeedKind::Prompt, "go".into()),
        rest: vec![(AgentId::new(4), SeedKind::Prompt, "go".into())],
    });
    decide_by(run, &mut states, ROOT, |_| Ok(seeds), AT);
    let seed = pending_post(&states[&AgentId::new(4)], |sender| {
        matches!(sender, Sender::Seed(_))
    });
    drop(local(run, &mut states, AgentId::new(4), take(seed)));

    drop(local(run, &mut states, ROOT, new(None)));
    let branch = Verb::Branch {
        name: Some("fork".into()),
    };
    drop(local(
        run,
        &mut states,
        ROOT,
        post(LocalSender::Command(branch)),
    ));
    drop(local(
        run,
        &mut states,
        ROOT,
        post(LocalSender::Command(Verb::Clear)),
    ));
    drop(local(
        run,
        &mut states,
        ROOT,
        post(LocalSender::Human { preface: None }),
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
        let booking = LocalControl::Scheduled {
            label: label.into(),
            schedule: schedule_with(cron),
        };
        drop(local(run, &mut states, ROOT, booking));
    }
    decide_by(
        run,
        &mut states,
        ROOT,
        |pre| pre.fire(ROOT, "pending", Some(STAMP), "earlier".into()),
        10,
    );
    let tree = scanned(&dir);
    (dir, tree)
}

/// Every candidate decision over `tree`, built with the free choices each
/// decision offers: presentation rows or none, each pending post (or none) as
/// the command, close or reserved seed it names, an inherited snapshot or none,
/// a report or none, each failure cause, each booking with and without a
/// successor. `apply` refuses most; the rest must read back.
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
    let causes = [Cause::Ended, Cause::Panicked("boom".into())];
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
        let at = pre(tree, &states, STAMP, Some(actor));
        for &other in &agents {
            for rows in presentations() {
                out.push(Decision::Message {
                    actor,
                    target: other,
                    text: "hello".into(),
                    rows: rows.clone(),
                });
                out.extend(at.dismiss(actor, other, rows));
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
                out.extend(at.pay(actor, status.clone(), report.clone()));
            }
        }
        for taken in optional(actor) {
            for cause in &causes {
                for report in &reports {
                    out.extend(at.close(actor, taken, cause.clone(), report.clone()));
                }
            }
        }
        for command in pending(actor) {
            out.extend(at.clear(actor, command));
        }
        out.extend(at.rebind(actor, "rebound".into()));
        for kind in kinds {
            out.push(Decision::Stage(NonEmpty::one((
                actor,
                kind,
                "go".to_owned(),
            ))));
        }
        for label in ["cron", "once", "pending"] {
            for next in [None, Some(STAMP + 1)] {
                out.extend(at.fire(actor, label, next, "wake".into()));
            }
        }
        for reserved in optional(actor) {
            for rows in presentations() {
                for report in &reports {
                    out.extend(at.open(
                        actor,
                        reserved,
                        ChatMessage::user("note"),
                        rows.clone(),
                        report.clone(),
                    ));
                }
            }
        }
    }
    out
}

/// Whichever of the candidates `apply` accepts reads back from the bytes it
/// is written as. Every variant is reached.
#[test]
fn every_decision_that_apply_accepts_reads_back_from_the_line_it_writes() {
    let mut reached = HashSet::new();
    for (_dir, tree) in [family(), booked()] {
        let states = controls(&tree);
        for decision in candidates(&tree) {
            let context = Line::Decision(decision.clone()).context_agent();
            let at = pre(&tree, &states, STAMP, context);
            let line = Line::Decision(decision);
            if line.apply(&at).is_ok() {
                assert_reads_back(&line);
                let Line::Decision(decision) = &line else {
                    unreachable!("a decision")
                };
                let _ = reached.insert(mem::discriminant(decision));
            }
        }
    }
    let forest = Forest::default();
    let empty = Pre {
        number: 1,
        stamp: STAMP,
        forest: &forest,
        states: BTreeMap::new(),
        context: None,
    };
    for resumable in [false, true] {
        let found = Decision::Found {
            started: started_as(Lineage::Found { resumable }, "main"),
            system: "system".into(),
        };
        let line = Line::Decision(found.clone());
        assert!(line.apply(&empty).is_ok(), "{found:?}");
        assert_reads_back(&line);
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
    let at = pre(&tree, &states, STAMP, Some(root));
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
    let dismiss = |rows| at.dismiss(root, fifth, rows).unwrap();
    let open = |rows| {
        at.open(root, Some(seed), ChatMessage::user("note"), rows, None)
            .unwrap()
    };
    let builders: [&dyn Fn(Vec<Presentation>) -> Decision; 5] =
        [&spawn, &hatch, &message, &dismiss, &open];

    let outcome = |build: &dyn Fn(Vec<Presentation>) -> Decision, rows: Vec<Presentation>| {
        let extra = rows.len();
        let line = Line::Decision(build(rows));
        let stepped = line
            .apply(&at)
            .unwrap_or_else(|why| panic!("{line:?} is not accepted: {why}"));
        let facts = line.project().len() - extra;
        let mut after = states.clone();
        after.extend(stepped.touched);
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
