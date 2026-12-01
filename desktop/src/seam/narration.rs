//! Role-indexed folds exhaustively match the bus; helpers are tracked by identity.
#![deny(clippy::wildcard_enum_match_arm)]

use crate::product::RuntimeMode;
use crate::wire::{DesktopEvent, MarkDto, ReadoutDto, Severity, TenureId, marks_dto};
use exarch::card::{Card, change_card, observation_display_card};
use exarch::port::Sink;
use exarch::provider::ProviderError;
use exarch::record::fault::Readout;
use exarch::record::{AgentId, Born};
use exarch::record::{
    Display, Forensic, Record, Recorded, Settlement, Transcript, Transient, Voice,
    context_rows_card,
};
use ral_core::sync::LockExt as _;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Trunk,
    Helper,
}

fn process_card(card: Card) -> DesktopEvent {
    DesktopEvent::ProcessCard {
        marks: marks_dto(card),
    }
}

fn provider_error_severity(record: &ProviderError) -> Severity {
    match record {
        ProviderError::Api { .. }
        | ProviderError::Overflow { .. }
        | ProviderError::Terminal(_)
        | ProviderError::Credential(_)
        | ProviderError::Unavailable(_) => Severity::Bad,
        ProviderError::Cancelled(_)
        | ProviderError::Transient { .. }
        | ProviderError::Refused(_)
        | ProviderError::Truncated { .. } => Severity::Warn,
    }
}

/// Only the trunk's human messages reach the transcript.
fn project_transcript(role: Role, transcript: &Transcript) -> Option<DesktopEvent> {
    match transcript {
        Transcript::UserPrompt {
            text,
            voice: Voice::Human,
            ..
        }
        | Transcript::Steering {
            text,
            voice: Voice::Human,
            ..
        } if role == Role::Trunk => Some(DesktopEvent::Human { text: text.clone() }),
        Transcript::UserPrompt { .. }
        | Transcript::Steering { .. }
        | Transcript::System { .. }
        | Transcript::Import { .. }
        | Transcript::Inherited { .. }
        | Transcript::AssistantMessage { .. }
        | Transcript::ToolResults { .. }
        | Transcript::Evicted(_)
        | Transcript::Rewound { .. }
        | Transcript::Cleared => None,
    }
}

fn display(role: Role, display: &Display) -> Option<DesktopEvent> {
    match display {
        Display::ToolCall { .. } | Display::HarnessCall { .. } | Display::Observation { .. }
            if role == Role::Helper =>
        {
            None
        }
        Display::Change { change } if role == Role::Helper => {
            Some(process_card(change_card(change)))
        }
        Display::Card { card } if role == Role::Helper => Some(process_card(card.clone())),
        Display::ToolCall { tool, cmd, summary } => Some(DesktopEvent::ToolCall {
            tool: tool.clone(),
            cmd: cmd.clone(),
            summary: summary.clone(),
        }),
        Display::HarnessCall {
            verb,
            subject,
            payload,
            failed,
        } => Some(DesktopEvent::HarnessCall {
            verb: verb.clone(),
            subject: subject.clone(),
            payload: payload.clone(),
            failed: *failed,
        }),
        Display::Observation { value } => observation_display_card(value).map(process_card),
        Display::Change { change } => Some(DesktopEvent::Card {
            marks: marks_dto(change_card(change)),
        }),
        Display::Card { card } => Some(DesktopEvent::Card {
            marks: marks_dto(card.clone()),
        }),
        Display::Context { rows } => Some(process_card(context_rows_card(rows))),
        Display::Done { .. }
        | Display::Thinking { .. }
        | Display::Answer { .. }
        | Display::Verdict { .. }
        | Display::SubagentDone { .. } => None,
    }
}

fn forensic(role: Role, forensic: &Forensic) -> Option<DesktopEvent> {
    match forensic {
        Forensic::Error { .. } | Forensic::ProviderError { .. } if role == Role::Helper => None,
        // An unreported turn carries no figures; the stall readout says what happened.
        Forensic::UsageDelta { usage, .. } if usage.unreported == 0 => Some(DesktopEvent::Usage {
            input: usage.input,
            output: usage.output,
            dollars: usage.dollars,
            unmetered: usage.unmetered,
        }),
        Forensic::Error { text } => Some(DesktopEvent::Error {
            message: text.clone(),
        }),
        Forensic::ProviderError { error } => Some(match error.stall_cause() {
            Some(cause) => {
                DesktopEvent::Stalled(ReadoutDto::new(Readout::stall(cause), Severity::Warn))
            }
            None => DesktopEvent::ProviderError(ReadoutDto::new(
                Readout::fatal(error),
                provider_error_severity(error),
            )),
        }),
        Forensic::Cancelled
        | Forensic::Nudge { .. }
        | Forensic::SystemNote { .. }
        | Forensic::HarnessResult { .. }
        | Forensic::Pin { .. }
        | Forensic::Reap { .. }
        | Forensic::Prune { .. }
        | Forensic::Unpin { .. }
        | Forensic::SessionEnded
        | Forensic::SessionClosed
        | Forensic::EngineSevered { .. }
        | Forensic::TeardownFailed { .. }
        | Forensic::Retried { .. }
        | Forensic::UsageDelta { .. }
        | Forensic::TurnStarted { .. } => None,
    }
}

fn project(role: Role, record: &Record) -> Option<DesktopEvent> {
    match record {
        Record::Transcript(transcript) => project_transcript(role, transcript),
        Record::Control(_) => None,
        Record::Display(record) => display(role, record),
        Record::Forensic(record) => forensic(role, record),
    }
}

fn transient(role: Role, t: &Transient) -> Option<DesktopEvent> {
    match t {
        Transient::Token(_)
        | Transient::State(_)
        | Transient::StopReason(_)
        | Transient::Boundary
            if role == Role::Helper =>
        {
            None
        }
        Transient::Token(text) => Some(DesktopEvent::Token { text: text.clone() }),
        Transient::State(state) => Some(DesktopEvent::State {
            state: (*state).into(),
        }),
        Transient::StopReason(reason) => Some(DesktopEvent::StopReason {
            reason: reason.clone(),
        }),
        Transient::Resources { card, .. } => Some(process_card(card.clone())),
        // Plumbing faults have no durable copy.
        Transient::Fault { text } | Transient::Elided { text } => Some(DesktopEvent::Error {
            message: text.clone(),
        }),
        Transient::Boundary => Some(DesktopEvent::Boundary),
        Transient::Thinking(_)
        | Transient::Pin { .. }
        | Transient::Unpin { .. }
        | Transient::ExchangeEnded
        | Transient::Died { .. } => None,
    }
}

#[derive(Default)]
struct Router {
    // The trunk signals before any helper can be spawned.
    root: Option<AgentId>,
    busy: BTreeSet<AgentId>,
}

impl Router {
    fn role(&mut self, id: AgentId) -> Role {
        if id == *self.root.get_or_insert(id) {
            Role::Trunk
        } else {
            Role::Helper
        }
    }

    fn route_fact(&mut self, id: AgentId, fact: &Record) -> Option<DesktopEvent> {
        match fact {
            Record::Display(Display::SubagentDone {
                name,
                outcome,
                elapsed_ms,
            }) => {
                #[allow(
                    clippy::cast_precision_loss,
                    reason = "elapsed-ms display precision; far below f64's mantissa"
                )]
                let elapsed_secs = *elapsed_ms as f64 / 1000.0;
                Some(DesktopEvent::HelperDone {
                    name: name.clone(),
                    ok: *outcome == Settlement::Replied,
                    elapsed_secs,
                })
            }
            Record::Transcript(_)
            | Record::Control(_)
            | Record::Display(_)
            | Record::Forensic(_) => project(self.role(id), fact),
        }
    }

    fn route_born(&mut self, id: AgentId) -> Option<DesktopEvent> {
        if self.root == Some(id) {
            None
        } else {
            self.set_busy(id, true)
        }
    }

    fn route_transient(&mut self, id: AgentId, t: &Transient) -> Option<DesktopEvent> {
        let role = self.role(id);
        if role == Role::Helper {
            match t {
                Transient::State(state) => return self.set_busy(id, state.pending()),
                Transient::Died { .. } => return self.set_busy(id, false),
                Transient::Token(_)
                | Transient::Thinking(_)
                | Transient::Boundary
                | Transient::StopReason(_)
                | Transient::Resources { .. }
                | Transient::Pin { .. }
                | Transient::Unpin { .. }
                | Transient::Fault { .. }
                | Transient::Elided { .. }
                | Transient::ExchangeEnded => {}
            }
        }
        transient(role, t)
    }

    fn set_busy(&mut self, id: AgentId, pending: bool) -> Option<DesktopEvent> {
        let changed = if pending {
            self.busy.insert(id)
        } else {
            self.busy.remove(&id)
        };
        changed.then(|| DesktopEvent::Helpers {
            busy: u32::try_from(self.busy.len()).expect("busy helper count exceeds u32::MAX"),
        })
    }
}

pub(crate) struct TenureContext {
    pub(crate) mode: RuntimeMode,
    pub(crate) cwd: Option<PathBuf>,
    pub(crate) tenures: Vec<(TenureId, String, PathBuf)>,
}

impl Default for TenureContext {
    fn default() -> Self {
        Self {
            mode: RuntimeMode::Vm,
            cwd: None,
            tenures: Vec::new(),
        }
    }
}

pub(crate) type TenureMap = Arc<Mutex<TenureContext>>;

fn match_host_tenures(
    candidate: &str,
    tenures: &[(TenureId, String, PathBuf)],
) -> Option<(Option<TenureId>, String)> {
    for (id, _, root) in tenures {
        let root_shown = ral_core::path::shown(root);
        let root_trimmed = root_shown.trim_end_matches('/');
        if candidate == root_trimmed {
            return Some((Some(*id), String::new()));
        }
        if let Some(rel) = candidate
            .strip_prefix(root_trimmed)
            .and_then(|s| s.strip_prefix('/'))
        {
            return Some((Some(*id), rel.to_string()));
        }
    }
    None
}

fn lexical_join(base: &str, rel: &str) -> String {
    let base = base.replace('\\', "/");
    let (prefix, rest) = if let Some(stripped) = base.strip_prefix('/') {
        ("/", stripped)
    } else if base.as_bytes().get(1) == Some(&b':') {
        let end = if base.as_bytes().get(2) == Some(&b'/') {
            3
        } else {
            2
        };
        (&base[..end], &base[end..])
    } else {
        ("", base.as_str())
    };
    let mut parts: Vec<&str> = rest
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    for seg in rel.split('/').filter(|s| !s.is_empty() && *s != ".") {
        if seg == ".." {
            parts.pop();
        } else {
            parts.push(seg);
        }
    }
    if prefix.is_empty() {
        parts.join("/")
    } else {
        format!("{prefix}{}", parts.join("/"))
    }
}

pub(crate) fn normalize_diff_path(raw: &str, ctx: &TenureContext) -> (Option<TenureId>, String) {
    let normalized = raw.replace('\\', "/");
    let mut rel = normalized.as_str();
    while let Some(stripped) = rel.strip_prefix("./") {
        rel = stripped;
    }

    if ctx.mode == RuntimeMode::Vm {
        if rel == "/work" {
            return (None, String::new());
        }
        if let Some(rest) = rel.strip_prefix("/work/") {
            let (name, sub) = rest.split_once('/').unwrap_or((rest, ""));
            if let Some((id, _, _)) = ctx.tenures.iter().find(|(_, n, _)| n == name) {
                return (Some(*id), sub.to_string());
            }
            return (None, rest.to_string());
        }
        if !ral_core::path::is_absolute(rel) {
            let (name, sub) = rel.split_once('/').unwrap_or((rel, ""));
            if let Some((id, _, _)) = ctx.tenures.iter().find(|(_, n, _)| n == name) {
                return (Some(*id), sub.to_string());
            }
        }
    }

    if let Some(found) = match_host_tenures(rel, &ctx.tenures) {
        return found;
    }

    if ctx.mode == RuntimeMode::Host
        && !ral_core::path::is_absolute(rel)
        && let Some(cwd) = ctx.cwd.as_deref()
    {
        let joined = lexical_join(&ral_core::path::shown(cwd), rel);
        if let Some(found) = match_host_tenures(&joined, &ctx.tenures) {
            return found;
        }
    }

    if ctx.tenures.len() == 1 && !ral_core::path::is_absolute(rel) {
        return (
            Some(ctx.tenures[0].0),
            rel.trim_start_matches('/').to_string(),
        );
    }

    (None, rel.trim_start_matches('/').to_string())
}

pub(crate) struct Narrator<F: FnMut(DesktopEvent)> {
    emit: F,
    router: Router,
    tenures: TenureMap,
}

impl<F: FnMut(DesktopEvent)> Narrator<F> {
    pub(crate) fn new(emit: F, tenures: TenureMap) -> Self {
        Self {
            emit,
            router: Router::default(),
            tenures,
        }
    }

    #[cfg(test)]
    fn for_test(emit: F) -> Self {
        Self::new(emit, Arc::default())
    }

    fn send(&mut self, event: Option<DesktopEvent>) {
        if let Some(mut event) = event {
            match &mut event {
                DesktopEvent::Card { marks } | DesktopEvent::ProcessCard { marks } => {
                    let ctx = self.tenures.lock_ignore_poison();
                    for mark in marks {
                        if let MarkDto::Diff {
                            path,
                            rel_path,
                            tenure,
                            ..
                        } = mark
                        {
                            let (t, r) = normalize_diff_path(path, &ctx);
                            *tenure = t;
                            *rel_path = r;
                        }
                    }
                }
                DesktopEvent::Human { .. }
                | DesktopEvent::Token { .. }
                | DesktopEvent::Boundary
                | DesktopEvent::State { .. }
                | DesktopEvent::Preparing { .. }
                | DesktopEvent::ToolCall { .. }
                | DesktopEvent::HarnessCall { .. }
                | DesktopEvent::Helpers { .. }
                | DesktopEvent::HelperDone { .. }
                | DesktopEvent::Usage { .. }
                | DesktopEvent::StopReason { .. }
                | DesktopEvent::Error { .. }
                | DesktopEvent::ProviderError(_)
                | DesktopEvent::Stalled(_)
                | DesktopEvent::Failure { .. } => {}
            }
            (self.emit)(event);
        }
    }
}

impl<F: FnMut(DesktopEvent)> Sink for Narrator<F> {
    fn fact(&mut self, id: AgentId, rec: &Recorded<Record>) {
        let event = self.router.route_fact(id, rec.value());
        self.send(event);
    }

    fn born(&mut self, id: AgentId, _born: &Born) {
        let event = self.router.route_born(id);
        self.send(event);
    }

    fn transient(&mut self, id: AgentId, t: &Transient) {
        let event = self.router.route_transient(id, t);
        self.send(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::MarkDto;
    use exarch::card::Mark;
    use exarch::record::AgentState;
    use ral_core::data::datum::Datum as _;
    use ral_core::fact::Done;
    use ral_core::fact::{Read, Worker};
    use ral_core::shell::runtime::{Observation, Observed};

    fn observation_wire(what: Observed) -> ral_core::data::FOValue {
        Observation::instant(ral_core::test_helper::site(), None, what).encode()
    }

    #[test]
    fn a_trunk_human_prompt_projects_as_human() {
        for transcript in [
            Transcript::UserPrompt {
                turn: 1,
                text: "hello".into(),
                voice: Voice::Human,
                preface: None,
            },
            Transcript::Steering {
                text: "hello".into(),
                voice: Voice::Human,
                preface: None,
            },
        ] {
            assert!(matches!(
                project(Role::Trunk, &Record::Transcript(transcript)),
                Some(DesktopEvent::Human { text }) if text == "hello"
            ));
        }
    }

    #[test]
    fn a_prompts_preface_never_reaches_the_window() {
        let prompt = Transcript::UserPrompt {
            turn: 1,
            text: "hello".into(),
            voice: Voice::Human,
            preface: Some("The folders shared with you".into()),
        };
        assert!(matches!(
            project(Role::Trunk, &Record::Transcript(prompt)),
            Some(DesktopEvent::Human { text }) if text == "hello"
        ));
    }

    #[test]
    fn a_helper_prompt_projects_nothing() {
        for transcript in [
            Transcript::UserPrompt {
                turn: 1,
                text: "hello".into(),
                voice: Voice::Human,
                preface: None,
            },
            Transcript::Steering {
                text: "hello".into(),
                voice: Voice::Human,
                preface: None,
            },
        ] {
            assert!(project(Role::Helper, &Record::Transcript(transcript)).is_none());
        }
    }

    #[test]
    fn a_helpers_own_card_collapses_to_process_card() {
        let card = Card(vec![]);
        let record = Record::Display(Display::Card { card });
        let Some(DesktopEvent::ProcessCard { marks }) = project(Role::Helper, &record) else {
            panic!("a helper's own deliberate card still stays inside the dial");
        };
        assert!(marks.is_empty());
    }

    #[test]
    fn raw_with_invalid_utf8_projects_to_lossy_text() {
        let bytes = vec![0xff, 0xfe];
        let expected = String::from_utf8_lossy(&bytes).into_owned();
        let card = Card(vec![Mark::Raw { bytes }]);
        let Some(DesktopEvent::Card { marks }) =
            project(Role::Trunk, &Record::Display(Display::Card { card }))
        else {
            panic!("expected a Card event");
        };
        let [MarkDto::Raw { text }] = marks.as_slice() else {
            panic!("expected exactly one Raw mark");
        };
        assert_eq!(*text, expected);
    }

    #[test]
    fn context_and_a_lone_observation_both_collapse_to_process_card() {
        let context = Record::Display(Display::Context { rows: Vec::new() });
        let observation = Record::Display(Display::Observation {
            value: observation_wire(Observed::Worker(Worker {
                id: ral_core::shell::runtime::WorkerId(1),
                title: "watch build".to_string(),
            })),
        });
        for record in [context, observation] {
            let Some(DesktopEvent::ProcessCard { marks }) = project(Role::Trunk, &record) else {
                panic!("expected a ProcessCard event for {record:?}");
            };
            assert!(!marks.is_empty(), "every one of these renders some ink");
        }
    }

    #[test]
    fn a_helpers_observation_reaches_the_window_not_at_all() {
        let observation = Record::Display(Display::Observation {
            value: observation_wire(Observed::Read(Read {
                path: "src/lib.rs".to_string(),
            })),
        });
        assert!(project(Role::Helper, &observation).is_none());
    }

    #[test]
    fn a_settled_background_block_reaches_the_window_not_at_all() {
        assert!(
            project(
                Role::Trunk,
                &Record::Display(Display::Done {
                    id: None,
                    title: "building".into(),
                    elapsed_ms: None,
                    outcome: Done::Ok(()),
                })
            )
            .is_none()
        );
    }

    #[test]
    fn the_first_signal_seen_names_the_root_whatever_its_id() {
        let mut router = Router::default();
        let Some(DesktopEvent::Token { text }) =
            router.route_transient(AgentId::new(7), &Transient::Token("hi".into()))
        else {
            panic!("the first signal, from whatever id, is the root's own");
        };
        assert_eq!(text, "hi");
    }

    #[test]
    fn a_helpers_token_and_state_are_dropped_but_its_process_card_folds_in() {
        let mut router = Router::default();
        router.route_transient(AgentId::new(0), &Transient::Token("root warms up".into()));

        assert!(
            router
                .route_transient(
                    AgentId::new(1),
                    &Transient::Token("a helper's prose".into())
                )
                .is_none()
        );

        let context = Record::Display(Display::Context { rows: Vec::new() });
        let Some(DesktopEvent::ProcessCard { marks }) =
            router.route_fact(AgentId::new(1), &context)
        else {
            panic!("a helper's structural facts still fold into the dial");
        };
        assert!(
            !marks.is_empty(),
            "a context survey always renders some ink"
        );
    }

    fn wire(event: Option<DesktopEvent>) -> serde_json::Value {
        serde_json::to_value(event.expect("an event")).expect("serialisable event")
    }

    fn stalled(cause: ProviderError) -> ProviderError {
        ProviderError::Truncated {
            cause: Box::new(exarch::provider::CutShort::Stalled(cause)),
        }
    }

    fn service_failure(cause: ral_core::fact::ServiceCause) -> ral_core::fact::ServiceFailure {
        ral_core::fact::ServiceFailure {
            service: "fixture-service".into(),
            operation: ral_core::fact::ServiceOperation::Chat,
            context: Vec::new(),
            cause: Box::new(cause),
        }
    }

    fn terminal_provider_error() -> ProviderError {
        ProviderError::Terminal(service_failure(ral_core::fact::ServiceCause::Url(
            ral_core::fact::ProviderUrlFailure::InvalidPort,
        )))
    }

    #[test]
    fn a_stall_is_a_warning_beside_graded_provider_errors() {
        use exarch::provider::{CancelSite, CutShort};
        use ral_core::fact::{
            CredentialCause, CredentialFailure, CredentialService, GenaiFailure,
            GenaiFailureHttpError, RetryableProviderCause, ServiceCause, StreamTimeoutKind,
        };

        let response = || {
            service_failure(ServiceCause::Genai(GenaiFailure::HttpError(
                GenaiFailureHttpError {
                    status: 400,
                    canonical_reason: "Bad Request".into(),
                    body: "no".into(),
                    headers: Vec::new(),
                },
            )))
        };
        let api = || ProviderError::Api {
            model: "m".into(),
            cause: response(),
        };
        let overflow = ProviderError::Overflow {
            model: "m".into(),
            provider: None,
            sent: None,
            limit: None,
            listed: None,
            cause: Box::new(response()),
        };
        let transient = ProviderError::Transient {
            cause: RetryableProviderCause::Service(service_failure(ServiceCause::StreamTimeout(
                StreamTimeoutKind::Read,
            ))),
            attempts: 1,
        };
        let cut = ProviderError::Truncated {
            cause: Box::new(CutShort::OutputCap {
                stop_reason: "length".into(),
            }),
        };
        let graded = [
            (api(), "provider_error", "bad"),
            (overflow, "provider_error", "bad"),
            (terminal_provider_error(), "provider_error", "bad"),
            (
                ProviderError::Credential(CredentialFailure {
                    account: "fixture-account".into(),
                    service: CredentialService::Codex,
                    cause: CredentialCause::Removed,
                }),
                "provider_error",
                "bad",
            ),
            (
                ProviderError::Cancelled(CancelSite::MidStream),
                "provider_error",
                "warn",
            ),
            (transient, "provider_error", "warn"),
            (cut, "provider_error", "warn"),
            (stalled(api()), "stalled", "warn"),
        ];
        for (error, tag, severity) in graded {
            let value = wire(forensic(Role::Trunk, &Forensic::ProviderError { error }));
            assert_eq!(value["type"], tag);
            assert_eq!(value["severity"], severity);
        }
    }

    #[test]
    fn a_helpers_errors_stay_in_the_log_and_the_trunks_reach_the_window() {
        let error = Forensic::Error {
            text: "boom".into(),
        };
        let provider = Forensic::ProviderError {
            error: terminal_provider_error(),
        };
        assert!(forensic(Role::Helper, &error).is_none());
        assert!(forensic(Role::Helper, &provider).is_none());
        assert_eq!(
            wire(forensic(Role::Trunk, &error)),
            serde_json::json!({ "type": "error", "message": "boom" })
        );
    }

    #[test]
    fn a_helper_shows_neither_boundaries_states_stop_reasons_nor_tokens() {
        let transients = [
            Transient::Token("t".into()),
            Transient::State(AgentState::Ready),
            Transient::StopReason("end_turn".into()),
            Transient::Boundary,
        ];
        let trunk = transients
            .iter()
            .map(|t| wire(transient(Role::Trunk, t)))
            .collect::<Vec<_>>();
        assert_eq!(
            trunk,
            [
                serde_json::json!({ "type": "token", "text": "t" }),
                serde_json::json!({ "type": "state", "state": "ready" }),
                serde_json::json!({ "type": "stop_reason", "reason": "end_turn" }),
                serde_json::json!({ "type": "boundary" }),
            ]
        );
        assert!(
            transients
                .iter()
                .all(|t| transient(Role::Helper, t).is_none())
        );
    }

    #[test]
    fn a_helper_shows_no_tool_calls_and_its_change_becomes_a_process_card() {
        let call = Record::Display(Display::ToolCall {
            tool: "ral".into(),
            cmd: "ls".into(),
            summary: None,
        });
        let harness = Record::Display(Display::HarnessCall {
            verb: "v".into(),
            subject: None,
            payload: "p".into(),
            failed: false,
        });
        for record in [&call, &harness] {
            assert!(project(Role::Trunk, record).is_some());
            assert!(project(Role::Helper, record).is_none());
        }

        let change = Record::Display(Display::Change {
            change: exarch::card::Change {
                path: "a.txt".into(),
                outcome: ral_core::shell::runtime::WriteOutcome::Committed,
                diff: None,
            },
        });
        let (mut trunk, helper) = (
            wire(project(Role::Trunk, &change)),
            wire(project(Role::Helper, &change)),
        );
        assert_eq!(trunk["type"], "card");
        assert_eq!(helper["type"], "process_card");
        trunk["type"] = helper["type"].clone();
        assert_eq!(trunk, helper);
    }

    #[test]
    fn an_unreported_usage_routes_to_no_event() {
        let mut router = Router::default();
        router.route_transient(AgentId::new(0), &Transient::State(AgentState::Ready));
        let usage = exarch::provider::Usage {
            unreported: 1,
            ..exarch::provider::Usage::default()
        };
        let fact = Record::Forensic(Forensic::UsageDelta {
            usage,
            generation: None,
            provider: None,
        });
        for id in [0, 1] {
            assert!(router.route_fact(AgentId::new(id), &fact).is_none());
        }
    }

    #[test]
    fn a_helpers_usage_still_counts_toward_the_one_bill() {
        let mut router = Router::default();
        router.route_transient(AgentId::new(0), &Transient::State(AgentState::Ready));

        let usage = exarch::provider::Usage {
            input: 7,
            output: 3,
            cache_creation: None,
            cache_read: None,
            dollars: 0.125,
            unmetered: false,
            unreported: 0,
        };
        let fact = Record::Forensic(Forensic::UsageDelta {
            usage,
            generation: None,
            provider: None,
        });
        let Some(DesktopEvent::Usage { input, .. }) = router.route_fact(AgentId::new(1), &fact)
        else {
            panic!("a helper's usage must still reach the window");
        };
        assert_eq!(input, 7);
    }

    fn busy_count(event: Option<DesktopEvent>) -> Option<u32> {
        let DesktopEvent::Helpers { busy } = event? else {
            panic!("expected a Helpers event");
        };
        Some(busy)
    }

    fn ready_router() -> Router {
        let mut router = Router::default();
        router.route_transient(AgentId::new(7), &Transient::State(AgentState::Ready));
        router
    }

    #[test]
    fn births_and_deaths_count_each_helper_once() {
        let mut router = ready_router();
        let first = AgentId::new(8);
        let second = AgentId::new(9);
        assert!(router.route_born(AgentId::new(7)).is_none());
        assert_eq!(busy_count(router.route_born(first)), Some(1));
        assert!(router.route_born(first).is_none());
        assert_eq!(busy_count(router.route_born(second)), Some(2));
        assert_eq!(
            busy_count(router.route_transient(first, &Transient::Died { failures: vec![] })),
            Some(1)
        );
        assert!(
            router
                .route_transient(first, &Transient::Died { failures: vec![] })
                .is_none()
        );
        assert_eq!(
            busy_count(router.route_transient(second, &Transient::Died { failures: vec![] })),
            Some(0)
        );
        assert!(
            router
                .route_transient(AgentId::new(7), &Transient::Died { failures: vec![] })
                .is_none()
        );
    }

    #[test]
    fn ready_settles_a_resident_helper_before_it_dies() {
        let mut router = ready_router();
        let helper = AgentId::new(8);
        assert_eq!(busy_count(router.route_born(helper)), Some(1));
        assert_eq!(
            busy_count(router.route_transient(helper, &Transient::State(AgentState::Ready))),
            Some(0)
        );
        assert!(
            router
                .route_transient(helper, &Transient::Died { failures: vec![] })
                .is_none()
        );
    }

    #[test]
    fn repeated_states_emit_only_changes_to_the_busy_set() {
        let mut router = ready_router();
        let helper = AgentId::new(8);
        let ready = Transient::State(AgentState::Ready);
        assert!(router.route_transient(helper, &ready).is_none());
        for _ in 0..2 {
            assert_eq!(
                busy_count(
                    router.route_transient(helper, &Transient::State(AgentState::AwaitingModel))
                ),
                Some(1)
            );
            for state in [
                AgentState::AwaitingModel,
                AgentState::Evaluating,
                AgentState::Evicting,
                AgentState::WaitingOnAgents,
            ] {
                assert!(
                    router
                        .route_transient(helper, &Transient::State(state))
                        .is_none()
                );
            }
            assert_eq!(busy_count(router.route_transient(helper, &ready)), Some(0));
            assert!(router.route_transient(helper, &ready).is_none());
        }
    }

    #[test]
    fn two_helpers_settle_in_either_order() {
        for order in [[8, 9], [9, 8]] {
            let mut router = ready_router();
            for (id, expected) in [(8, 1), (9, 2)] {
                assert_eq!(
                    busy_count(router.route_born(AgentId::new(id))),
                    Some(expected)
                );
            }
            for (id, expected) in order.into_iter().zip([1, 0]) {
                assert_eq!(
                    busy_count(
                        router.route_transient(
                            AgentId::new(id),
                            &Transient::State(AgentState::Ready)
                        )
                    ),
                    Some(expected)
                );
                assert!(
                    router
                        .route_transient(AgentId::new(id), &Transient::Died { failures: vec![] })
                        .is_none()
                );
            }
        }
    }

    #[test]
    fn a_second_conversation_routes_its_nonzero_root_through_the_callback() {
        for root in [0, 7] {
            let mut events = Vec::new();
            let mut narrator = Narrator::for_test(|event| events.push(event));
            narrator.transient(AgentId::new(root), &Transient::Token("root prose".into()));
            narrator.transient(
                AgentId::new(root + 1),
                &Transient::Token("helper prose".into()),
            );
            assert!(
                matches!(events.as_slice(), [DesktopEvent::Token { text }] if text == "root prose")
            );
        }
    }

    #[test]
    fn narrator_normalizes_diff_paths_for_vm_host_and_relative() {
        let tenures = Arc::new(Mutex::new(TenureContext {
            mode: RuntimeMode::Vm,
            cwd: None,
            tenures: vec![(
                TenureId::from(0),
                "Repo".into(),
                PathBuf::from("/home/user/Repo"),
            )],
        }));
        let mut events = Vec::new();
        let mut narrator = Narrator::new(|e| events.push(e), tenures);

        let card = Card(vec![Mark::Diff {
            path: "/work/Repo/src/lib.rs".into(),
            hunks: vec![],
        }]);
        let event = narrator
            .router
            .route_fact(AgentId::new(0), &Record::Display(Display::Card { card }));
        narrator.send(event);

        let [DesktopEvent::Card { marks }] = events.as_slice() else {
            panic!("expected card event");
        };
        let [
            crate::wire::MarkDto::Diff {
                path,
                rel_path,
                tenure,
                ..
            },
        ] = marks.as_slice()
        else {
            panic!("expected diff mark");
        };
        assert_eq!(*path, "/work/Repo/src/lib.rs");
        assert_eq!(*rel_path, "src/lib.rs");
        assert_eq!(*tenure, Some(TenureId::from(0)));
    }

    #[test]
    fn normalize_diff_path_handles_vm_relative_and_multi_tenure_host_cwd() {
        let vm_ctx = TenureContext {
            mode: RuntimeMode::Vm,
            cwd: None,
            tenures: vec![
                (
                    TenureId::from(0),
                    "repo-a".into(),
                    PathBuf::from("/h/repo-a"),
                ),
                (
                    TenureId::from(1),
                    "repo-b".into(),
                    PathBuf::from("/h/repo-b"),
                ),
            ],
        };
        assert_eq!(
            normalize_diff_path("repo-a/src/lib.rs", &vm_ctx),
            (Some(TenureId::from(0)), "src/lib.rs".into())
        );
        assert_eq!(
            normalize_diff_path("./repo-b/Cargo.toml", &vm_ctx),
            (Some(TenureId::from(1)), "Cargo.toml".into())
        );

        let host_ctx = TenureContext {
            mode: RuntimeMode::Host,
            cwd: Some(PathBuf::from("/h/repo-a")),
            tenures: vec![
                (
                    TenureId::from(0),
                    "repo-a".into(),
                    PathBuf::from("/h/repo-a"),
                ),
                (
                    TenureId::from(1),
                    "repo-b".into(),
                    PathBuf::from("/h/repo-b"),
                ),
            ],
        };
        assert_eq!(
            normalize_diff_path("src/lib.rs", &host_ctx),
            (Some(TenureId::from(0)), "src/lib.rs".into())
        );
        assert_eq!(
            normalize_diff_path("../repo-b/Cargo.toml", &host_ctx),
            (Some(TenureId::from(1)), "Cargo.toml".into())
        );
        assert_eq!(
            normalize_diff_path("/tmp/scratch/foo.txt", &host_ctx),
            (None, "tmp/scratch/foo.txt".into())
        );
    }

    #[test]
    fn helper_display_change_emits_process_card_with_normalized_diff() {
        let tenures = Arc::new(Mutex::new(TenureContext {
            mode: RuntimeMode::Host,
            cwd: Some(PathBuf::from("/home/user/Docs")),
            tenures: vec![(
                TenureId::from(1),
                "Docs".into(),
                PathBuf::from("/home/user/Docs"),
            )],
        }));
        let mut events = Vec::new();
        let mut narrator = Narrator::new(|e| events.push(e), tenures);
        let _ = narrator.router.role(AgentId::new(0));

        let change = Display::Change {
            change: exarch::card::Change {
                path: "/home/user/Docs/letter.txt".into(),
                outcome: ral_core::shell::runtime::WriteOutcome::Committed,
                diff: Some(exarch::card::Diff {
                    hunks: vec![],
                    added: 0,
                    removed: 0,
                }),
            },
        };
        let event = narrator
            .router
            .route_fact(AgentId::new(1), &Record::Display(change));
        narrator.send(event);

        let [DesktopEvent::ProcessCard { marks }] = events.as_slice() else {
            panic!("expected process card event");
        };
        let [
            crate::wire::MarkDto::Diff {
                path,
                rel_path,
                tenure,
                ..
            },
        ] = marks.as_slice()
        else {
            panic!("expected diff mark");
        };
        assert_eq!(*path, "/home/user/Docs/letter.txt");
        assert_eq!(*rel_path, "letter.txt");
        assert_eq!(*tenure, Some(TenureId::from(1)));
    }

    #[test]
    fn subagent_done_becomes_a_named_helper_done_whatever_its_outcome() {
        let mut router = Router::default();
        router.route_transient(AgentId::new(0), &Transient::State(AgentState::Ready));

        let done = |outcome| {
            Record::Display(Display::SubagentDone {
                name: "letters".to_string(),
                outcome,
                elapsed_ms: 2_000,
            })
        };
        let Some(DesktopEvent::HelperDone {
            name,
            ok,
            elapsed_secs,
        }) = router.route_fact(AgentId::new(0), &done(Settlement::Replied))
        else {
            panic!("expected a HelperDone event");
        };
        assert_eq!(name, "letters");
        assert!(ok);
        assert!((elapsed_secs - 2.0).abs() < f64::EPSILON);

        let Some(DesktopEvent::HelperDone { ok, .. }) = router.route_fact(
            AgentId::new(0),
            &done(Settlement::Failed {
                reason: exarch::record::ChildFailure::Panicked("boom".into()),
            }),
        ) else {
            panic!("expected a HelperDone event");
        };
        assert!(!ok);
    }

    #[test]
    fn report_fire_clear_and_resume_lines_project_no_event() {
        use exarch::record::{Control, Record};
        use serde_json::json;

        let selected = exarch::provider::Selected::for_test("m");
        let post = json!({"voice": "wakeup", "text": "wake"});
        let schedule =
            json!({"prompt": "wake", "trigger": "after 1s", "next_unix_ms": 1000, "fires": 1});
        let lines = [
            (
                "report",
                vec![
                    json!({"status": {"status": {"failed": {"panicked": "ended"}}}}),
                    json!({"unscheduled": {"label": "wake"}}),
                    json!({"withdrawn": {"posts": [2, 3]}}),
                ],
            ),
            (
                "recurring fire",
                vec![
                    json!({"posted": post}),
                    json!({"scheduled": {"label": "wake", "schedule": schedule}}),
                ],
            ),
            (
                "terminal fire",
                vec![
                    json!({"posted": post}),
                    json!({"unscheduled": {"label": "wake"}}),
                ],
            ),
            (
                "clear",
                vec![
                    json!({"withdrawn": {"posts": [2, 3]}}),
                    json!({"unscheduled": {"label": "one"}}),
                    json!({"unscheduled": {"label": "two"}}),
                ],
            ),
            (
                "resume",
                vec![
                    json!({"session_resumed": {"selected": selected, "returns": true, "at_unix_ms": 1}}),
                    json!({"withdrawn": {"posts": [2, 3]}}),
                    json!({"job_settled": {"job": 1, "stopped": false}}),
                    json!({"unscheduled": {"label": "wake"}}),
                ],
            ),
        ];
        for (name, controls) in lines {
            let mut records: Vec<Record> = controls
                .into_iter()
                .map(|value| {
                    Record::Control(
                        serde_json::from_value::<Control>(value).expect("production control shape"),
                    )
                })
                .collect();
            if name == "resume" {
                records.push(Record::Forensic(Forensic::SystemNote {
                    text: "the restart withdrew two queued inputs".into(),
                }));
            }
            for role in [Role::Trunk, Role::Helper] {
                let events = records
                    .iter()
                    .filter_map(|record| project(role, record))
                    .count();
                assert_eq!(events, 0, "{name}");
            }
        }
    }
}
