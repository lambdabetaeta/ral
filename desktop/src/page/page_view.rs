//! The page only draws: it is told how the `Blocks` of the root and its helpers have changed,
//! and, of the live state, the root's unfinished answer and state and the number of busy helpers.
#![deny(clippy::wildcard_enum_match_arm)]

use super::messages::{Entry, Live, PageBlock, marks_dto};
use exarch::card::change_card;
use exarch::record::{
    AgentId, AgentState, Block, BlockKind, Blocks, Commit, Delta, EnquiryAction, Event, Forensic,
    Record, Recorded, Sign, Transcript, UserMessage, ViewEvent,
};
use exarch::window::Window;
use std::collections::BTreeMap;
use std::mem;

/// The one agent that a person speaks to here.
pub(crate) const ROOT: AgentId = AgentId::new(0);

#[derive(Default)]
pub(crate) struct PageView {
    /// The exarchate's folder, if it lies on this machine.
    run: Option<String>,
    /// A slot says what is drawn of its block where the kind does not; such a block never changes.
    blocks: Blocks<Option<PageBlock>>,
    /// The line of the root's last clear or rewind: a helper's older line is taken away too.
    cut: u64,
    /// How many blocks the page has rightly.
    keep: usize,
    /// Those below `keep` that have moved, each from which entry on.
    changed: BTreeMap<usize, usize>,
    /// What the page was last told of the root's state and the busy helpers.
    told: Option<(AgentState, u32)>,
    /// The page's copy of the root's unfinished answer.
    open: String,
}

impl PageView {
    pub(crate) fn new(run: Option<String>) -> Self {
        Self {
            run,
            ..Self::default()
        }
    }

    pub(crate) fn slice(&mut self, commit: &Commit) {
        if commit.number() < self.cut {
            return;
        }
        let line = self.blocks.blocks().len();
        for row in commit.records() {
            match row.value() {
                Record::Forensic(Forensic::UsageDelta { usage, .. }) if usage.unreported == 0 => {
                    let parts = usage.parts();
                    let text =
                        format!("{} in / {} out · {}", parts.input, parts.output, parts.cost);
                    self.blocks.aside(Some(PageBlock::Cost { text }));
                }
                // Either ends the conversation, and the driver says why.
                Record::Forensic(
                    Forensic::TeardownFailed { .. } | Forensic::EngineDisconnected { .. },
                ) => {}
                Record::Display(ViewEvent::Change { .. } | ViewEvent::Card { .. }) => {
                    self.step(row, line);
                }
                Record::Transcript(_)
                | Record::Control(_)
                | Record::Display(_)
                | Record::Forensic(_) => {
                    if commit.agent() == ROOT {
                        self.step(row, line);
                    }
                }
            }
        }
    }

    /// Fold `row`, whose line found `line` blocks here.
    fn step(&mut self, row: &Recorded<Record>, line: usize) {
        let (delta, _) = self.blocks.step(row);
        let last = self.blocks.blocks().len().saturating_sub(1);
        match delta {
            Delta::Opened(_) => {
                let above = self.blocks.blocks().get(line..last).and_then(<[_]>::last);
                let own = self.own(row.value(), above);
                if let Some((_, slot)) = self.blocks.slot_mut(last) {
                    *slot = own;
                }
            }
            Delta::Joined => self.touch(last),
            Delta::Observed(at) => self.touch(at),
            // A burst may have been cut within.
            Delta::Rewound | Delta::Cleared => {
                self.cut = row.locus().seq().commit();
                self.keep = self.keep.min(last);
                self.touch(last.saturating_sub(1));
            }
            // The page draws no verdict.
            Delta::Patched(_) | Delta::Quiet => {}
        }
    }

    /// What is drawn of the block that `record` opened, where its kind does not say it; `above` is
    /// the one before it in its line.
    fn own(&self, record: &Record, above: Option<&Block<Option<PageBlock>>>) -> Option<PageBlock> {
        let worded = |above: &Block<_>| {
            matches!(above.kind(), BlockKind::Prompt { arrival: None, .. })
                || matches!(above.slot(), Some(PageBlock::Picture { .. }))
        };
        match record {
            Record::Transcript(Transcript::Attached(picture)) if above.is_some_and(worded) => {
                Some(PageBlock::Picture {
                    picture: picture.clone(),
                })
            }
            Record::Display(ViewEvent::HarnessCall {
                verb: EnquiryAction::Give,
                subject: Some(name),
                outcome: Ok(_),
            }) => self.run.clone().map(|run| PageBlock::File {
                run,
                name: name.clone(),
            }),
            // No act of the agent's asked for it.
            Record::Forensic(_) => Event::of(record)
                .filter(|event| event.sign == Sign::Fault)
                .map(|event| Entry::event(event, true).alone()),
            Record::Transcript(_) | Record::Control(_) | Record::Display(_) => None,
        }
    }

    /// A failure that no line of the log says.
    pub(crate) fn error(&mut self, message: &str) {
        let failure = Entry::event(Event::error(message), true).alone();
        self.blocks.aside(Some(failure));
    }

    /// The block at `at` stands but for its last entry: whatever joins a burst changes no other.
    fn touch(&mut self, at: usize) {
        let stands = match self.blocks.blocks().get(at).map(Block::kind) {
            Some(BlockKind::Burst(burst)) => burst.calls().count().saturating_sub(1),
            _ => 0,
        };
        let from = self.changed.entry(at).or_insert(stands);
        *from = stands.min(*from);
    }

    /// How the page's blocks have changed since it was last asked: how many stand, and then what
    /// goes to which place.
    pub(crate) fn news(&mut self) -> Option<(usize, Vec<(usize, PageBlock)>)> {
        let blocks = self.blocks.blocks();
        let keep = mem::replace(&mut self.keep, blocks.len());
        let changed = mem::take(&mut self.changed);
        let below = changed.range(..keep).map(|(&at, &from)| (at, from));
        let put: Vec<_> = below
            .chain((keep..blocks.len()).map(|at| (at, 0)))
            .map(|(at, from)| {
                let block = &blocks[at];
                let own = block.slot().clone();
                (at, own.unwrap_or_else(|| drawn(block.kind(), from)))
            })
            .collect();
        // The page takes a new answer for the unfinished one.
        let mut new = blocks[keep..].iter().map(Block::kind);
        if new.any(|kind| matches!(kind, BlockKind::Answer { .. })) {
            self.open.clear();
        }
        (!put.is_empty()).then_some((keep, put))
    }

    /// What has changed of the present, if anything.
    pub(crate) fn live(&mut self, window: &Window) -> Option<Live> {
        // An answer in the news takes the unfinished text, so the news is said first.
        debug_assert_eq!(self.keep, self.blocks.blocks().len());
        let root = window.live_state(ROOT)?;
        // Of one that is closed or out of reach, what it did last is no more what it does.
        let state = match window.lost_link() {
            None if window.lives(ROOT) => root.vitals.state,
            _ => AgentState::Ready,
        };
        let now = (state, window.others_at_work(ROOT));
        if self.told == Some(now) && root.answer == self.open {
            return None;
        }
        let more = root.answer.strip_prefix(&self.open);
        let live = Live {
            state: now.0.into(),
            helpers: now.1,
            more: more.is_some(),
            text: more.unwrap_or(&root.answer).to_owned(),
        };
        self.told = Some(now);
        root.answer.clone_into(&mut self.open);
        Some(live)
    }

    /// The words of a person that opened `turn`, with the pictures under them.
    pub(crate) fn prompt(&self, turn: u64) -> Option<UserMessage> {
        let mut blocks = self.blocks.blocks().iter();
        let text = blocks.find_map(|block| {
            if let BlockKind::Prompt {
                text,
                turn: Some(opened),
                arrival: None,
            } = block.kind()
                && *opened == turn
            {
                Some(text.clone())
            } else {
                None
            }
        })?;
        let picture = |block: &Block<_>| match block.slot() {
            Some(PageBlock::Picture { picture }) => Some(picture.clone()),
            _ => None,
        };
        let pictures = blocks.map_while(picture).collect();
        Some(UserMessage { text, pictures })
    }
}

/// A block by its kind, a step from the entry `from` on.
fn drawn(kind: &BlockKind, from: usize) -> PageBlock {
    match kind {
        BlockKind::Prompt {
            text,
            turn,
            arrival: None,
        } => PageBlock::Prompt {
            text: text.clone(),
            turn: *turn,
        },
        BlockKind::Prompt {
            arrival: Some(event),
            ..
        }
        | BlockKind::Event(event) => Entry::event(event.clone(), false).alone(),
        BlockKind::Answer { text } => PageBlock::Answer { text: text.clone() },
        BlockKind::Tool { cmd } => Entry::call("ral", cmd, &[]).alone(),
        BlockKind::Effect(effect) => Entry::effect(effect).alone(),
        BlockKind::Changes { changes, .. } => PageBlock::Card {
            marks: marks_dto(changes.iter().flat_map(|change| change_card(change).0)),
        },
        BlockKind::Card { card } if !card.0.is_empty() => PageBlock::Card {
            marks: marks_dto(card.0.clone()),
        },
        BlockKind::Burst(burst) => PageBlock::Step {
            keep: from,
            entries: (burst.calls().skip(from))
                .map(|call| Entry::call(call.intent(), call.cmd(), call.effects()))
                .collect(),
        },
        // Nothing is drawn, but places stay the fold's.
        BlockKind::Card { .. } | BlockKind::Turn { .. } | BlockKind::Aside => PageBlock::Step {
            keep: 0,
            entries: Vec::new(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_fixture::pictures;
    use exarch::card::{Card, Change, Mark, RawBytes};
    use exarch::provider::Usage;
    use exarch::record::{NonEmpty, Voice};
    use ral_core::data::datum::Datum as _;
    use ral_core::fact::Read;
    use ral_core::shell::runtime::{Observation, Observed, WriteOutcome};
    use serde_json::{Value, json};

    const HELPER: AgentId = AgentId::new(1);

    fn view() -> PageView {
        PageView::new(Some("kept".into()))
    }

    fn commit(agent: AgentId, line: u64, records: Vec<Record>) -> Commit {
        let mut records = records.into_iter();
        let first = records.next().unwrap();
        let rest = records.collect();
        Commit::placeholder(agent, line, NonEmpty { first, rest })
    }

    fn slice(view: &mut PageView, agent: AgentId, line: u64, records: Vec<Record>) {
        view.slice(&commit(agent, line, records));
    }

    /// The page's `setBlocks`.
    fn set(page: &mut Vec<Value>, view: &mut PageView) {
        let Some((keep, put)) = view.news() else {
            return;
        };
        page.truncate(keep);
        for (at, block) in put {
            let mut block = json!(block);
            if block["kind"] == "step" {
                let stand = usize::try_from(block["keep"].as_u64().unwrap()).unwrap();
                let mut entries = (page.get(at))
                    .map_or_else(Vec::new, |old| old["entries"].as_array().unwrap().clone());
                entries = entries[..stand].to_vec();
                entries.extend(block["entries"].as_array().unwrap().clone());
                block["entries"] = entries.into();
                block["keep"] = 0.into();
            }
            if at == page.len() {
                page.push(block);
            } else {
                page[at] = block;
            }
        }
    }

    /// What a window that opens now is told of `lines`.
    fn told(lines: Vec<(AgentId, Vec<Record>)>) -> Vec<Value> {
        let (mut view, mut page) = (view(), Vec::new());
        for (line, (agent, records)) in (1..).zip(lines) {
            slice(&mut view, agent, line, records);
        }
        set(&mut page, &mut view);
        page
    }

    fn prompt(turn: u64, text: &str, voice: Voice) -> Record {
        let text = text.into();
        Transcript::UserPrompt { turn, text, voice }.into()
    }

    fn answer(text: &str) -> Record {
        let message = json!({"role": "Assistant", "content": [{"Text": text}]});
        Transcript::AssistantMessage {
            turn: 1,
            message: serde_json::from_value(message).unwrap(),
            stop_reason: None,
            reply_author: None,
        }
        .into()
    }

    fn call(intent: Option<&str>) -> Record {
        Record::Display(ViewEvent::ToolCall {
            tool: "ral".into(),
            cmd: "ls".into(),
            summary: intent.map(str::to_owned),
        })
    }

    fn read(path: &str) -> Record {
        let what = Observed::Read(Read { path: path.into() });
        let site = ral_core::test_helper::site();
        Record::Display(ViewEvent::Observation {
            deferred: false,
            value: Observation::instant(site, "/work".into(), None, what).encode(),
        })
    }

    fn change(path: &str) -> Record {
        Record::Display(ViewEvent::Change {
            deferred: false,
            change: Change {
                path: path.into(),
                outcome: WriteOutcome::Committed,
                diff: None,
            },
        })
    }

    fn card() -> Record {
        let bytes = RawBytes(b"seen".to_vec());
        let card = Card(vec![Mark::Raw { bytes }]);
        Record::Display(ViewEvent::Card { card })
    }

    fn give(outcome: Result<&str, &str>) -> Record {
        Record::Display(ViewEvent::HarnessCall {
            verb: EnquiryAction::Give,
            subject: Some("poster.pdf".into()),
            outcome: outcome.map(str::to_owned).map_err(str::to_owned),
        })
    }

    fn error(text: &str) -> Record {
        Record::Forensic(Forensic::Error { text: text.into() })
    }

    fn spent(unreported: u32) -> Record {
        let usage = Usage {
            input: 7,
            dollars: 0.5,
            unreported,
            ..Usage::default()
        };
        Record::Forensic(Forensic::UsageDelta {
            usage,
            generation: None,
            provider: None,
        })
    }

    struct Dice(u64);

    impl Dice {
        fn below(&mut self, n: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) % n
        }
    }

    /// Any record a line may bear; `turn` is the last one begun.
    fn any(dice: &mut Dice, turn: &mut u64) -> Record {
        let text = ["one", "two", " "][usize::try_from(dice.below(3)).unwrap()];
        match dice.below(16) {
            0 => {
                *turn += 1;
                let voice = [Voice::Human, Voice::Wakeup][usize::from(dice.below(2) == 0)];
                prompt(*turn, text, voice)
            }
            1 => Transcript::Steering {
                text: text.into(),
                voice: Voice::Human,
            }
            .into(),
            2 => {
                *turn += 1;
                Record::Forensic(Forensic::TurnStarted {
                    turn: *turn,
                    tuning: exarch::provider::Tuning::default(),
                    via: None,
                })
            }
            3 => Record::Display(ViewEvent::Thinking { text: text.into() }),
            4 => call((dice.below(4) > 0).then_some(text)),
            5..=7 => read(["a", "b", "c"][usize::try_from(dice.below(3)).unwrap()]),
            8 => change(text),
            9 => card(),
            10 => answer(text),
            11 => error(text),
            12 => spent(0),
            13 => Transcript::Rewound {
                anchor: 1 + dice.below(*turn + 1),
            }
            .into(),
            14 if dice.below(3) == 0 => Transcript::Cleared.into(),
            _ => call(Some(text)),
        }
    }

    /// The design rests on this: a page told in pieces, as the lines come, has what a window
    /// opened late is told at once.
    #[test]
    fn the_page_has_what_the_fold_has_however_often_it_is_told() {
        for seed in 1..=500 {
            let mut dice = Dice(seed * 0x9E37_79B9 + 1);
            let (mut watching, mut late) = (view(), view());
            let (mut page, mut turn, mut held) = (Vec::new(), 0, Vec::new());
            for line in 1..=60 {
                let agent = if dice.below(4) == 0 { HELPER } else { ROOT };
                let records = (0..=dice.below(2))
                    .map(|_| any(&mut dice, &mut turn))
                    .collect();
                let said = commit(agent, line, records);
                let mut heard = Vec::new();
                // A helper's line may come after later ones.
                if agent == ROOT {
                    heard.push(said);
                } else {
                    held.push(said);
                }
                if dice.below(3) == 0 {
                    heard.append(&mut held);
                }
                for said in heard {
                    watching.slice(&said);
                    late.slice(&said);
                }
                if dice.below(2) == 0 {
                    set(&mut page, &mut watching);
                }
            }
            set(&mut page, &mut watching);
            let mut at_once = Vec::new();
            set(&mut at_once, &mut late);
            assert_eq!(page, at_once, "seed {seed}");
        }
    }

    #[test]
    fn what_was_withdrawn_is_gone_and_a_helper_s_older_line_adds_nothing() {
        for withdraw in [Transcript::Cleared, Transcript::Rewound { anchor: 1 }] {
            let (mut view, mut page) = (view(), Vec::new());
            let asked = vec![prompt(1, "withdrawn", Voice::Wakeup), answer("withdrawn")];
            slice(&mut view, ROOT, 1, asked);
            set(&mut page, &mut view);
            slice(&mut view, ROOT, 3, vec![withdraw.into()]);
            set(&mut page, &mut view);
            assert_eq!(page.len(), 1);
            assert!(!json!(page).to_string().contains("withdrawn"), "{page:?}");
            slice(&mut view, HELPER, 2, vec![card()]);
            assert!(view.news().is_none());
        }
    }

    #[test]
    fn a_helper_s_edit_stands_alone_while_the_root_s_step_goes_on() {
        let (mut view, mut page) = (view(), Vec::new());
        slice(&mut view, ROOT, 1, vec![call(Some("look"))]);
        set(&mut page, &mut view);
        // Older than the root's last line, and shown.
        slice(&mut view, ROOT, 3, vec![read("a")]);
        slice(&mut view, HELPER, 2, vec![change("found")]);
        set(&mut page, &mut view);
        slice(&mut view, ROOT, 4, vec![read("b")]);
        set(&mut page, &mut view);
        let kinds: Vec<_> = page.iter().map(|block| &block["kind"]).collect();
        assert_eq!(kinds, ["step", "card"]);
        let seen = page[0]["entries"][0]["beneath"].as_array().unwrap();
        assert_eq!(seen.len(), 2, "{page:?}");
        let unseen = vec![call(Some("own")), answer("own"), error("own")];
        slice(&mut view, HELPER, 5, unseen);
        assert!(view.news().is_none());
    }

    #[test]
    fn what_is_drawn_of_what_the_kind_does_not_say() {
        // Urgent where it failed unasked; what ends the conversation, the driver says.
        let lost = Forensic::TeardownFailed {
            failure: "still there".into(),
        };
        let page = told(vec![(
            ROOT,
            vec![error("boom"), give(Err("too large")), lost.into()],
        )]);
        let urgent: Vec<_> = page.iter().map(|b| &b["entries"][0]["urgent"]).collect();
        assert_eq!(urgent, [true, false]);

        let [low, high] = pictures();
        let attached =
            |p: &exarch::record::Picture| Record::Transcript(Transcript::Attached(p.clone()));
        let (mut view, mut page) = (view(), Vec::new());
        let sent = vec![
            prompt(1, "see", Voice::Human),
            attached(&low),
            attached(&high),
        ];
        slice(&mut view, ROOT, 1, sent);
        // A resume brings one with no words.
        slice(&mut view, ROOT, 2, vec![attached(&low)]);
        set(&mut page, &mut view);
        let kinds: Vec<_> = page.iter().map(|block| &block["kind"]).collect();
        assert_eq!(kinds, ["prompt", "picture", "picture", "step"]);
        let back = view.prompt(1).unwrap();
        assert_eq!(
            (back.text.as_str(), back.pictures),
            ("see", vec![low, high])
        );

        let given = || vec![(ROOT, vec![give(Ok("/kept/poster.pdf"))])];
        let file = json!({"kind": "file", "run": "kept", "name": "poster.pdf"});
        assert_eq!(told(given()), [file]);
        let mut elsewhere = PageView::new(None);
        slice(&mut elsewhere, ROOT, 1, given().remove(0).1);
        assert_eq!(json!(elsewhere.news().unwrap().1[0].1)["kind"], "step");

        let page = told(vec![(HELPER, vec![spent(0)]), (ROOT, vec![spent(1)])]);
        assert_eq!(
            page,
            [json!({"kind": "cost", "text": "7 in / 0 out · $0.5000"})]
        );
    }
}
