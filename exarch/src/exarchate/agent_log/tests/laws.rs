//! The laws of the context, over random runs of the log: between two folds a
//! request is the one before it and something more, unless a rewind or a clear
//! came between, and a fold leaves all before its place; and the context folded
//! from the file is the live one.

use super::*;
use crate::picture::{Picture, tests::SEEN};
use crate::provider::ReplyAuthor;
use genai::chat::MessageContent;

struct Run {
    log: AgentLog,
    /// Their logs share the file, so they stay.
    ancestors: Vec<AgentLog>,
    /// The folds made where `halving` said.
    halved: usize,
    rng: fastrand::Rng,
}

/// Each operation can change which context is sent.
#[derive(PartialEq)]
enum Sent {
    Appends,
    Changes,
}

fn claude(tools: Toolset) -> Reader {
    Provider::scripted("claude-opus-5-6", Script::new()).reader(tools, false)
}

/// The tools a reply may have been written under.
fn toolsets() -> [Toolset; 2] {
    [Toolset::default(), Toolset::offered(false)]
}

fn thought_reply(text: &str, tools: Toolset) -> (ChatMessage, Option<ReplyAuthor>) {
    let parts = vec![
        ContentPart::ThoughtSignature("signed".into()),
        ContentPart::ReasoningContent("thought".into()),
        ContentPart::Text(text.into()),
    ];
    let reply_author = ReplyAuthor {
        signer: "key".into(),
        model: "claude-opus-5-6".into(),
        sendable: None,
        tools: claude(tools).label.tools,
    };
    (
        ChatMessage::assistant(MessageContent::from(parts)),
        Some(reply_author),
    )
}

impl Run {
    fn new(seed: u64) -> Self {
        Self {
            log: fresh_root(),
            ancestors: Vec::new(),
            halved: 0,
            rng: fastrand::Rng::with_seed(seed),
        }
    }

    fn pending(&self) -> Option<String> {
        self.log
            .context()
            .pending_calls()
            .next()
            .map(str::to_string)
    }

    /// Take the conversation one step on: a prompt, a reply, a call or its end.
    fn talk(&mut self, step: usize) {
        // Long enough now and then that a gist over it halves what stands.
        let long = "x".repeat(if self.rng.u8(..8) == 0 { 2_000 } else { 0 });
        let text = format!("step {step} {long}");
        if let Some(id) = self.pending() {
            let result = ToolResult { id, content: text };
            if self.rng.u8(..3) == 0 {
                self.look(result);
            } else {
                // The child has no live state here, so it cannot dispatch.
                let shown = Forensic::Cancelled.into();
                self.log.answer_call(shown, result).unwrap();
            }
        } else if !self.log.context().is_awaiting_assistant() || self.rng.u8(..6) == 0 {
            self.log.append_user(text, Voice::Human).unwrap();
        } else if self.log.context().extensible()
            && self.log.context().unclosed_turn().is_some()
            && self.rng.u8(..6) == 0
        {
            self.log.append_steering(text, Voice::Human).unwrap();
        } else if self.rng.bool() {
            let tools = toolsets()[self.rng.usize(..2)];
            let (message, reply_author) = thought_reply(&text, tools);
            self.log
                .append_assistant(message, None, reply_author)
                .unwrap();
        } else {
            let mut call = assistant_with_tool(&format!("call-{step}"));
            if self.rng.bool() {
                let second = assistant_with_tool(&format!("second-{step}"));
                call.content.extend(second.content);
            }
            self.log.append_assistant(call, None, None).unwrap();
        }
    }

    /// Dispatch the call, look at a picture, and answer.
    fn look(&mut self, result: ToolResult) {
        let picture = Picture::of(SEEN).unwrap();
        let id = result.id.clone();
        for row in [
            LocalTranscript::ToolDispatched { id },
            LocalTranscript::Looked {
                path: "seen.png".into(),
                picture,
            },
            LocalTranscript::ToolResult(result),
        ] {
            drop(self.log.record_line(NonEmpty::one(row.into())).unwrap());
        }
    }

    /// Gist a short run of shown nodes, over all of them that are closed.
    fn gist(&mut self) {
        let context = self.log.context();
        if context.any_waiting() {
            return;
        }
        let writing = context.unclosed_turn();
        let ends: Vec<_> = shown(context)
            .into_iter()
            .filter(|&(_, to)| writing != Some(to))
            .collect();
        if ends.is_empty() {
            return;
        }
        let first = self.rng.usize(..ends.len());
        let last = (first + self.rng.usize(..6)).min(ends.len() - 1);
        self.log
            .gist(&[(ends[first].0, ends[last].1, "a gist")])
            .unwrap();
    }

    fn fold(&mut self) {
        let context = self.log.context();
        let models = [claude(Toolset::default()), reader("glm-6")];
        let foreseen = models.each_ref().map(|to| context.bytes_folded(to));
        let now = models.each_ref().map(|to| context.bytes_now(to));
        let copier = self.rng.usize(..2);
        let copied = (context.is_ready() && self.rng.bool())
            .then(|| context.copied(self.rng.usize(..2_000), &models[copier]))
            .flatten();
        let copies = copied.is_some();
        self.log.fold(0, copied).unwrap();
        let sent = models.each_ref().map(|to| self.log.context().bytes_now(to));
        if copies {
            assert!(sent[copier] < now[copier].min(foreseen[copier]));
        } else {
            assert_eq!(sent, foreseen, "a fold is foreseen");
        }
    }

    /// Fold where `halving` says, as an agent does before a request: every
    /// message before that place stays as it was, for every reader.
    fn halve(&mut self, readers: &[Reader]) -> Sent {
        let context = self.log.context();
        let asking = &readers[self.rng.usize(..readers.len())];
        let Some(from) = context
            .is_awaiting_assistant()
            .then(|| context.halving(asking))
            .flatten()
        else {
            return Sent::Appends;
        };
        let before = requests(&self.log, readers);
        self.log.fold(from, None).unwrap();
        self.halved += 1;
        let rows = self.log.context().rows();
        let gist = rows.iter().find(|row| row.span.from() == from);
        let head = format!("[EXARCH // {}, ", gist.expect("a gist").span.capitalised());
        for (before, after) in before.iter().zip(requests(&self.log, readers)) {
            let at = after.iter().position(|message| message.contains(&head));
            let at = at.expect("the gist is sent");
            assert_eq!(after[..at], before[..at]);
        }
        Sent::Changes
    }

    fn step(&mut self, step: usize, readers: &[Reader]) -> Sent {
        match self.rng.u8(..24) {
            0..14 => self.talk(step),
            14..18 => self.gist(),
            18 => {
                self.fold();
                return Sent::Changes;
            }
            19 => return self.halve(readers),
            20 => {
                let rows = shown(self.log.context());
                if !rows.is_empty() {
                    let anchor = rows[self.rng.usize(..rows.len())].0;
                    if self.log.context().rewindable(anchor).is_ok() {
                        self.log.rewind(anchor).unwrap();
                        return Sent::Changes;
                    }
                }
            }
            21 => {
                if self.ancestors.is_empty() && self.log.context().is_ready() {
                    clear_root(&mut self.log);
                    return Sent::Changes;
                }
            }
            _ => {
                if self.ancestors.len() < 3 {
                    let id = AgentId::new(self.log.id().get() + 1);
                    let child = mnemon(&self.log, id);
                    self.ancestors.push(std::mem::replace(&mut self.log, child));
                    return Sent::Changes;
                }
            }
        }
        Sent::Appends
    }
}

fn requests(log: &AgentLog, readers: &[Reader]) -> Vec<Vec<String>> {
    let request = |reader| {
        let messages = log.context().rendered_for(reader);
        let json = |message| serde_json::to_string(message).unwrap();
        messages.iter().map(json).collect()
    };
    readers.iter().map(request).collect()
}

#[test]
fn a_request_only_grows_between_folds_and_the_file_folds_to_the_same() {
    let [bare, ral] = toolsets().map(claude);
    let readers = [bare, ral, reader("glm-6")];
    let mut halved = 0;
    for seed in 0..6 {
        let mut run = Run::new(seed);
        // The last request that could be sent: none is inside a batch, where a
        // picture still moves behind the next answer.
        let mut sent = requests(&run.log, &readers);
        for step in 0..120 {
            if run.step(step, &readers) == Sent::Changes {
                sent = vec![Vec::new(); readers.len()];
            }
            if run.pending().is_none() {
                let now = requests(&run.log, &readers);
                for (before, after) in sent.iter().zip(&now) {
                    assert!(after.starts_with(before), "seed {seed}, step {step}");
                }
                sent = now;
            }
            let when = format!("seed {seed}, step {step}");
            assert_same_context(run.log.context(), &read_context(&run.log), &when);
        }
        halved += run.halved;
    }
    assert!(halved > 0, "no run folded from `halving`");
}
