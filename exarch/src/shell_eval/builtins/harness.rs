//! Harness builtin type schemes and request/answer validation.

use crate::enquiry::{
    AgentsRequest, BoardRequest, Browse, ConfigRequest, ContextRequest, Family, GrepScope, Launch,
    McpCall, PinsRequest, Request, SchedulesRequest, Start, Word,
};
use crate::failure::{AgentFailure, ExarchFailure};
use crate::mcp::{self, Address};
use crate::record::{Audience, RecordedGist, Span};
use crate::schedule::ScheduleInfo;
use ral_core::authority::grant::value::{Item, Server};
use ral_core::authority::policy::Flag;
use ral_core::builtin::{BuiltinBody, BuiltinEntry};
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::environ::{EnvVars, VarName};
use ral_core::error::Error;
use ral_core::fact::{
    DecodeCause, DecodeFailure, Expected, InvalidCause, InvalidFailure, Projection, ProtocolData,
    ProtocolFailure, Reason,
};
use ral_core::protocol::probe::Grants;
use ral_core::shell::grant::SpawnGrant;
use ral_core::shell::runtime::{Mooring, Settled, no_enquiry_handler};
use ral_core::ty::Site;
use ral_core::ty::{Binders, Kind, Row, RowVar, Ty, Typed as _, closed_record, open_variant};
use ral_core::typecheck::builtins::{fun, pure, thunk};
use ral_core::{Shell, Value};
use std::borrow::Cow;

const AGENTS: &str = "exarch-agents";

const CONFIG_DOC: &str = "\
exarch-config [file: `project | `global, text: <Str>, rationale: <Str>]  \
— ask the person to change a config.ral: this project's, or their own for every project.

`text` is the whole new file, so read the old one first (.exarch/config.ral here, \
~/.config/exarch/config.ral) and keep what is in it. The person is shown the lines that change, \
what exarch says that they do, and your rationale: one or two sentences on what you lack and what \
for. A text for the global file calls no command, not even `env`, and has no `~` and no `xdg:` in \
it; the words of a place's `run` are data and may stand there. `skill exarch-settings` has the words \
of a config file, and `skill exarch-sandbox` those of a permission.

It returns at once. Say in a sentence what you asked for, and end your turn: the answer comes as a \
message, and a yes holds from your next command, but for idle times, which count from the next start. One question waits at a time; another takes its \
place. Ask for the least that will do, and never again for what was refused.

Only an agent that answers to the person may ask, in a window, with its shells on this computer: a \
helper replies to its parent, and elsewhere you say which line to add. A text has at most 64 KiB, a \
rationale 1000 bytes.";

/// The model's argument as first-order data, the only kind that crosses.
pub(super) fn first_order(verb: &str, arg: &Value) -> Settled<FOValue> {
    Ok(FOValue::try_from(arg).map_err(|cause| {
        Error::new(Reason::Invalid(Box::new(InvalidFailure::new(
            verb.into(),
            InvalidCause::NonData(cause),
        ))))
        .with_hint(
            "the argument crosses to the host as plain data; pass no closures, handles, or environments",
        )
    })?)
}

fn decode_hint(operation: &str, kind: ProtocolData, cause: &DecodeFailure) -> Option<&'static str> {
    const INHERIT_HINT: &str =
        "`inherit is how you decline to narrow at all; a child cannot widen its parent's grant";
    const RESTRICT_HINT: &str = "`restrict must carry a capability record of the same shape grant [...] takes: [allow: […], deny: […]], each side optional and over the keys read, write, run, net, env, gpu, editor, shell";
    if kind != ProtocolData::Request || operation != AGENTS {
        return None;
    }
    let [
        Projection::Payload(start),
        Projection::Field(grant),
        rest @ ..,
    ] = cause.path.as_slice()
    else {
        return None;
    };
    if start != "start" || grant != "grant" {
        return None;
    }
    match (rest, cause.cause.as_ref()) {
        ([], DecodeCause::UnknownTag { tag, .. })
            if matches!(tag.as_str(), "dangerous" | "minimal") =>
        {
            Some(INHERIT_HINT)
        }
        ([], DecodeCause::MissingPayload(tag)) if tag == "restrict" => Some(RESTRICT_HINT),
        (
            [Projection::Payload(restrict)],
            DecodeCause::Shape {
                expected: Expected::Record(_),
                ..
            },
        ) if restrict == "restrict" => Some(RESTRICT_HINT),
        _ => None,
    }
}

pub(super) fn decode_error(operation: &str, kind: ProtocolData, cause: DecodeFailure) -> Error {
    let mut hints: Vec<String> = decode_hint(operation, kind, &cause)
        .map(str::to_owned)
        .into_iter()
        .collect();
    if let DecodeCause::Host(host) = cause.cause.as_ref() {
        hints.extend_from_slice(host.advice());
    }
    Error::new(Reason::Protocol(Box::new(ProtocolFailure::Decode {
        kind,
        operation: operation.into(),
        cause,
    })))
    .with_hints(hints)
}

/// Enquire `request`, admitting the host's answer only in the shape owed.
pub(super) fn ask(
    verb: &str,
    request: Request,
    mooring: &Mooring,
    shell: &Shell,
) -> Settled<Value> {
    let owed = request.owed();
    let answer = shell.enquire(mooring, request.encode())?;
    owed(&answer).map_err(|why| decode_error(verb, ProtocolData::Answer, why))?;
    Ok(Value::from(answer))
}

/// `exarch-<class>` for every family but the fleet: one enquiry per call.
fn builtin_family<F: Family>(
    args: &[Value],
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    let verb = format!("exarch-{}", F::CLASS);
    let request = F::decode(&first_order(&verb, &args[0])?)
        .map_err(|cause| decode_error(&verb, ProtocolData::Request, cause))?;
    ask(&verb, request.request(), mooring, shell)
}

/// [`builtin_family`] for a family whose answer is the script's to decide.
fn boundary_family<F: Family>(
    args: &[Value],
    site: &Site,
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    let answer = builtin_family::<F>(args, mooring, shell)?;
    site.admitted(&format!("exarch-{}", F::CLASS), answer, shell)
}

/// `exarch-agents <tag>`: `` `start `` marshals before it enquires, every other
/// tag is one enquiry.
fn builtin_agents(
    args: &[Value],
    site: &Site,
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    let answer = agents(args, mooring, shell)?;
    site.admitted(AGENTS, answer, shell)
}

fn agents(args: &[Value], mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
    match Word::decode(&first_order(AGENTS, &args[0])?)
        .map_err(|cause| decode_error(AGENTS, ProtocolData::Request, cause))?
    {
        Word::Ask(request) => ask(AGENTS, Request::Agents(request), mooring, shell),
        Word::Spawn(Launch { grant, spec }) => {
            if !mooring.has_enquiry() {
                return Err(no_enquiry_handler().into());
            }
            let parent = shell.marshal(&grant.0);
            ask(
                AGENTS,
                Request::Agents(AgentsRequest::Start(Start { spec, parent })),
                mooring,
                shell,
            )
        }
        Word::Listen(Launch { grant, spec: watch }) => {
            let server = Server::Mcp(watch.server.to_string());
            shell.check(Flag::Server(server.clone()), "exarch-agents `listen")?;
            written_out(&grant.0, shell)?;
            let grants = shell.grants_under(&grant.0, crate::policy::named_profile)?;
            if !Grants::of(&grants.open()?, &EnvVars::default()).reaches(server) {
                let address = &watch.server;
                let fault = format!("`net` withholds the server; list [`mcp '{address}']");
                return Err(refused_grant(fault).into());
            }
            let request = Request::Agents(AgentsRequest::Listen((watch, grants)));
            ask(AGENTS, request, mooring, shell)
        }
    }
}

/// Strangers write what a listener reads, so its grant leaves nothing for a later one to widen.
fn written_out(grant: &SpawnGrant, shell: &Shell) -> Result<(), Error> {
    let fault = match grant {
        SpawnGrant::Restrict(grant) => match &*grant.unsaid().join(", ") {
            "" => (grant.allow.env.iter().flatten()).find_map(|item| match item {
                Item::Any => Some("`env` lists `any; list variables by name".into()),
                Item::One(VarName(name)) => (!shell.gives_env(name)).then(|| {
                    format!("`env` lists {name}, which the grants here do not give; take it out")
                }),
            }),
            unsaid => Some(format!(
                "`allow` is silent about {unsaid}; name each, if only as []"
            )),
        },
        _ => Some("`inherit and a named profile are not written out".into()),
    };
    fault.map_or(Ok(()), |fault| Err(refused_grant(fault)))
}

fn refused_grant(fault: String) -> Error {
    let refused = ExarchFailure::Agent(AgentFailure::ListenGrant(fault));
    Error::new(Reason::host(&refused))
}

/// The server that `verb` was given, where the grant lets this shell call it: judged here, since a
/// `grant { }` may be open here.
fn server(verb: &str, arg: &Value, shell: &mut Shell) -> Settled<Address> {
    let address = Address::decode(&first_order(verb, arg)?)
        .map_err(|cause| decode_error(verb, ProtocolData::Request, cause))?;
    shell.check(Flag::Server(Server::Mcp(address.to_string())), verb)?;
    Ok(address)
}

fn builtin_mcp_list(args: &[Value], mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
    let request = Request::McpList(server("mcp-list", &args[0], shell)?);
    ask("mcp-list", request, mooring, shell)
}

fn builtin_mcp_call(args: &[Value], mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
    let call = McpCall {
        address: server("mcp-call", &args[0], shell)?,
        tool: args[1].as_str("mcp-call")?.to_string(),
        arguments: first_order("mcp-call", &args[2])?,
    };
    ask("mcp-call", Request::McpCall(call), mooring, shell)
}

/// `mcp-list :: Str → F Listing`
fn scheme_mcp_list(_: &mut Binders) -> Ty {
    thunk(fun(Ty::string(), pure(mcp::Listing::ty())))
}

/// `mcp-call :: ∀α:data. Str → Str → α → F Answer`
fn scheme_mcp_call(binders: &mut Binders) -> Ty {
    let arguments = Ty::var(binders.ty(Kind::Data));
    let answer = pure(mcp::Answer::ty());
    thunk(fun(Ty::string(), fun(Ty::string(), fun(arguments, answer))))
}

/// Enquiry arguments and answers must be first-order data at every depth.
fn argument_row(binders: &mut Binders) -> RowVar {
    binders.row(true)
}

/// `exarch-agents :: ∀β:data γ:data α:nonunit ρ1^d ρ2^d ρ3^d ρ4^d. <list | start [prompt: Str, name: Str, type: Variant ρ1, grant: Variant ρ2, model: Variant ρ3] | listen [server: Str, event: Str, arguments: γ, name: Str, model: Variant ρ3, grant: Variant ρ2, prompt: Str] | stop Str | dismiss Str | reply β | await Str | ρ4> → F α`
///
/// Open variant rows leave unknown-label diagnostics to the decoder.
/// [`Request::owed`] checks the answer shape selected by the request.
fn scheme_agents(binders: &mut Binders) -> Ty {
    let type_row = argument_row(binders);
    let grant_row = argument_row(binders);
    let model_row = argument_row(binders);
    let tag_row = argument_row(binders);
    let reply_ty = binders.ty(Kind::Data);
    let arguments_ty = binders.ty(Kind::Data);
    let answer_ty = binders.ty(Kind::Nonunit);
    thunk(fun(
        open_variant(
            &[
                ("list", Ty::unit()),
                (
                    "start",
                    closed_record(&[
                        ("prompt", Ty::string()),
                        ("name", Ty::string()),
                        ("type", Ty::variant(Row::var(type_row))),
                        ("grant", Ty::variant(Row::var(grant_row))),
                        ("model", Ty::variant(Row::var(model_row))),
                    ]),
                ),
                (
                    "listen",
                    closed_record(&[
                        ("server", Ty::string()),
                        ("event", Ty::string()),
                        ("arguments", Ty::var(arguments_ty)),
                        ("name", Ty::string()),
                        ("model", Ty::variant(Row::var(model_row))),
                        ("grant", Ty::variant(Row::var(grant_row))),
                        ("prompt", Ty::string()),
                    ]),
                ),
                ("stop", Ty::string()),
                ("dismiss", Ty::string()),
                ("reply", Ty::var(reply_ty)),
                ("await", Ty::string()),
            ],
            tag_row,
        ),
        pure(Ty::var(answer_ty)),
    ))
}

/// `exarch-board :: ∀β:data α:nonunit ρ^d. <post [as: <public | private>, text: Str] | post-value [as: <public | private>, text: Str, value: β] | browse [of: <all | mentions | tag Str>, from: <newest | before Int>] | read Int | ρ> → F α`
fn scheme_board(binders: &mut Binders) -> Ty {
    let tag_row = argument_row(binders);
    let value_ty = binders.ty(Kind::Data);
    let answer_ty = binders.ty(Kind::Nonunit);
    let said = [("as", Audience::ty()), ("text", Ty::string())];
    let valued = [&said[..], &[("value", Ty::var(value_ty))]].concat();
    thunk(fun(
        open_variant(
            &[
                ("post", closed_record(&said)),
                ("post-value", closed_record(&valued)),
                ("browse", Browse::ty()),
                ("read", Ty::int()),
            ],
            tag_row,
        ),
        pure(Ty::var(answer_ty)),
    ))
}

/// `exarch-schedules :: ∀ρ1 ρ2. <list | add [trigger: Variant ρ1, label: Str, prompt: Str] | remove Str | ρ2> → F [[label: Str, trigger: Str, next-s: Int, fires: Int]]`
fn scheme_schedules(binders: &mut Binders) -> Ty {
    let trigger_row = argument_row(binders);
    let tag_row = argument_row(binders);
    thunk(fun(
        open_variant(
            &[
                ("list", Ty::unit()),
                (
                    "add",
                    closed_record(&[
                        ("trigger", Ty::variant(Row::var(trigger_row))),
                        ("label", Ty::string()),
                        ("prompt", Ty::string()),
                    ]),
                ),
                ("remove", Ty::string()),
            ],
            tag_row,
        ),
        pure(Ty::list(ScheduleInfo::ty())),
    ))
}

/// `exarch-config :: ∀ρ^d. [file: Variant ρ, text: Str, rationale: Str] → F Unit`
fn scheme_config(_: &mut Binders) -> Ty {
    thunk(fun(ConfigRequest::ty(), pure(Ty::unit())))
}

/// `exarch-pins :: ∀α:nonunit ρ1^d ρ2^d. <set [key: Str, body: <| ρ1>] | clear Str | read Str | list | ρ2> → F α`
fn scheme_pins(binders: &mut Binders) -> Ty {
    let card_row = argument_row(binders);
    let tag_row = argument_row(binders);
    let answer_ty = binders.ty(Kind::Nonunit);
    thunk(fun(
        open_variant(
            &[
                (
                    "set",
                    closed_record(&[
                        ("key", Ty::string()),
                        ("body", Ty::variant(Row::var(card_row))),
                    ]),
                ),
                ("clear", Ty::string()),
                ("read", Ty::string()),
                ("list", Ty::unit()),
            ],
            tag_row,
        ),
        pure(Ty::var(answer_ty)),
    ))
}

/// `exarch-context :: ∀α:nonunit ρ^d. <list | open [from: Int, to: Int] | read [from: Int, to: Int] | grep [pattern: Str, over: <all | only [from: Int, to: Int]>] | gist [[from: Int, to: Int, text: Str]] | ρ> → F α`
fn scheme_context(binders: &mut Binders) -> Ty {
    let tag_row = argument_row(binders);
    let answer_ty = binders.ty(Kind::Nonunit);
    thunk(fun(
        open_variant(
            &[
                ("list", Ty::unit()),
                ("open", Span::ty()),
                ("read", Span::ty()),
                (
                    "grep",
                    closed_record(&[("pattern", Ty::string()), ("over", GrepScope::ty())]),
                ),
                ("gist", Ty::list(RecordedGist::ty())),
            ],
            tag_row,
        ),
        pure(Ty::var(answer_ty)),
    ))
}

// A named array, not a promoted temporary: rustc refuses promotion once an
// entry carries `BuiltinEntry`'s interior-mutable arity cache.
static HARNESS_BUILTINS_ARR: [BuiltinEntry; 8] = [
    BuiltinEntry::boundary(
        Cow::Borrowed("exarch-agents"),
        scheme_agents,
        r"exarch-agents <tag>  — start helper agents, steer them and await their replies. Every tag works in the foreground. In a worker (inside spawn { … }, watch, par, or a stage of a pipeline) list, start (`amnemon), stop, dismiss and await work too; the rest fail with `this host answers no enquiries`. `skill exarch-agents` says how to do a job with helpers. Every tag but list and await answers [live: Int, replied: Int]: the other agents in your tree that are not dismissed, and your helpers that have quiesced with a reply, read or not.

exarch-agents `start [prompt: Str, name: Str, type: `amnemon|`mnemon, grant: G, model: M]
  Start a helper and return at once; a notice comes when it replies, fails or stops, and `await fetches the reply. All five fields are required. name is 1–24 ASCII letters, digits, - or _, the last a letter or a digit, unique among live agents. Agents nest three deep below the one that answers to the person; their number is not limited. `amnemon has not your conversation; `mnemon has it up to this turn, then gets prompt. Both get a copy of your top-level bindings (not a block's parameters or `let`s), and of your cwd and environment as they are at the call, without live job handles; files are shared. G adds a restriction to your authority: `inherit (none), `confined, `read-only, `edit-only, `reasonable, or `restrict R, R being a record as grant R { … } takes (`explain grant`). M is `inherit, your own model, or `role <Str>, a role named in your prompt.

    exarch-agents `start [prompt: 'Count the TODOs.', name: 'todos', type: `amnemon, grant: `read-only, model: `inherit]

exarch-agents `await <name>
  Wait for your own helper: [name: Str, reply: <value>], at once if it has replied. After a private post that tags the helper it is the answer to that. A post of the helper that answers gives its value, or else its text. It fails with the reason if the helper failed, was dismissed or stopped; `try` recovers it. In the foreground it holds up your turn, as long as the call may run; in a spawn it does not. While a script waits, the reply is the script's and you get no notice of it, unless you are to reply yourself. Refused: another agent's helper, and one that listens. A /clear forgets earlier helpers. The reply is checked against how your script uses it: a missing field fails at the await, with its path. It stays, and can be awaited again, until such a post sets the helper to work.

exarch-agents `stop <name>
  Cancel a descendant's current exchange and nothing else: its helpers work on, its wakeups stay, and a post still reaches it. No effect on a name that is absent, quiesced or dismissed. A live agent that is not your descendant is refused.

exarch-agents `dismiss <name>
  Have your own helper and all below it do nothing at all: what each does is cut, an answer that it owes fails, and its shell ends with its background jobs, which the call waits for. Each keeps its name, conversation, wakeups and pins, but no wakeup or report moves it. A post of yours that tags it wakes it, and it alone, with a fresh shell; only the person can wake a listener, or one that the person dismissed. A helper that nobody wakes ends after five hours (--agent-idle). Refused for any other agent: only its parent may dismiss a grandchild.

exarch-agents `list
  Every living agent of the exarchate, you included: [[name: Str, spawner: `human|`agent Str, state: `busy|`waiting-on-agents|`replied|`waiting|`dismissed, idle-s: Int, elapsed-s: Int, background: Bool]]. `busy is at work; `waiting-on-agents has nothing in hand until a helper of its own replies; `replied and `waiting have quiesced, with and without a reply; `dismissed does nothing until a post wakes it. idle-s counts the seconds since it quiesced, 0 while working; elapsed-s those since it started. background: it has quiesced, and a command still runs in its shell, which keeps the agent for as long as it runs. It is for finding names, not for waiting.

exarch-agents `reply <value>
  For a helper or a headless run: hand the value to whoever started you, at once and for good; it is a private post to them, on the board too, and nothing in it is a tag. The batch still runs, so write it last. A conversing agent is refused. Data only: no blocks, handles or environments. A bare `reply is `reply (). Final prose delivers nothing. A helper may reply again, the later value standing; it keeps its own helpers and quiesces, and ends after five quiesced hours (--agent-idle sets the limit) unless it still has something to take up; a post that tags it wakes it, an await does not. A headless run takes one reply and ends after the batch. A reply that nobody asked for is told to the parent all the same.

exarch-agents `listen [server: Str, event: Str, arguments: <data>, name: Str, model: M, grant: G, prompt: Str]
  Start an agent that hears a server's events (`skill exarch-mcp`). All seven fields are required; name, model and depth are as for start. grant must be `restrict, its allow naming every subject, if only as []: net must let the server be called, as your own grant must, and env may list only variables that your grants give, never `any. What the server refuses is told at once.",
        builtin_agents,
    ),
    BuiltinEntry::boundary(
        Cow::Borrowed("exarch-board"),
        scheme_board,
        r"exarch-board <tag>  — the one message board of all the agents here. All four words work in a worker too.

exarch-board `post [as: `public|`private, text: Str]
  Post, and tell whom the text tags: [id: Int, to: [Str]], the post's ID and their names. Fence the text ##'…'##, since '# ends one fenced by a single #. @name tags an agent and #word a theme wherever they stand, but not after a letter, a digit or one of ` \ / & @ #. A name that nobody has, and a private post that tags nobody, are refused. Whoever is tagged gets a notice between two steps, or wakes. A private post that tags your own helper is owed a reply, for which exarch-agents `await waits; one of a helper that tags its parent, private or public, made in its own turn and not by a worker, answers what it was asked, so it is no place for 'half done'. Every other post is a note.

exarch-board `post-value [as: `public|`private, text: Str, value: <data>]
  The same with a value, which is not searched for tags; its notice only says that there is one. Text and value have at most 1 MiB together: for more, write a file and post its path.

exarch-board `browse [of: `all|`mentions|`tag Str, from: `newest|`before Int]
  At most twenty posts that you may read, the newest first: [[id: Int, by: Str, at: Str, as: `public|`private, to: [Str], tags: [Str], opening: Str, value: Bool]]. `mentions are those that tag you; a theme is written bare: `tag parser. For the next page give `before the last ID that you have; an empty list is the end.

exarch-board `read <id>
  One post, whole: [id, by, at, as, to, tags] as above, text: Str, value: `some <data>|`none.

After a call that was cut, or a post that failed as uncertain, browse `all before you post it again: it may stand.",
        boundary_family::<BoardRequest>,
    ),
    BuiltinEntry::new(
        Cow::Borrowed("exarch-schedules"),
        scheme_schedules,
        "exarch-schedules <tag>  — your own wakeups. Every agent may have some, and each wakes only the agent that set it. Every tag returns the live table, oldest first: [[label: Str, trigger: Str, next-s: Int, fires: Int]]. Foreground only: inside spawn { … } every tag errors.\n\nexarch-schedules `list  — read the table: `trigger` as it was read (`after '60m'` reads back as `after 1h`), `next-s` the seconds to the next fire, `fires` the count so far. A spent one-shot removes itself, so an `after label that has vanished has fired. Use it to recover labels once their turns are behind a gist.\nexarch-schedules `add [trigger: `cron <Str>|`after <Str>, label: <Str>, prompt: <Str>]  — arm a wakeup. When it fires, `prompt` (an instruction, not code) is posted to your mailbox and reaches you between two requests, or wakes you if you have quiesced, as `[scheduled '<label>' · <trigger>] <prompt>`, re-engaging you with no human present. `cron '<expr>'` recurs on a classic five-field cron expression in local time, e.g. `cron '0 9 * * 1-5'`: minute hour day-of-month month day-of-week, each a comma list of `*`, N, a-b, or a step (`*/15`), names allowed for month and weekday (jan, mon). A time the clocks repeat fires twice and one they skip not at all. `after '<n><unit>'` fires once, unit s/m/h/d, e.g. `after '30m'`. A trigger that can never fire is refused. `label` is required and unique among live schedules. Check the new row's `next-s` to catch a cron that parsed but means something else. A fire is skipped while the previous one sits undrained. Once it has quiesced, the wakeup of an agent that converses or listens opens a new job. A returning agent waits while its schedules are armed; a helper's answer or failure clears them, a stop leaves them, and `/clear` drops them all.\nexarch-schedules `remove <label>  — disarm a wakeup. An absent label is not an error: a one-shot may already have fired.\n\nA tag that raises may still have landed; `list shows what is armed.",
        BuiltinBody::Static(builtin_family::<SchedulesRequest>),
    ),
    BuiltinEntry::boundary(
        Cow::Borrowed("exarch-pins"),
        scheme_pins,
        "exarch-pins <tag>  — your session-owned register: named slots of pinned state that outlive an exchange and a restart, and are emptied by /clear. Foreground only: inside spawn { … } every tag errors. `set, `clear and `list return the occupied keys, as [String].\n\nexarch-pins `set [key: <Str>, body: <card>]  — overwrite slot `key` with `body`, a `card [...] or one bare mark, e.g. `text [...].\nexarch-pins `clear <key>  — empty a slot; a no-op when it is already empty.\nexarch-pins `read <key>  — `some the card in slot `key`, or `none when it is empty.\nexarch-pins `list  — change nothing.",
        boundary_family::<PinsRequest>,
    ),
    BuiltinEntry::new(
        Cow::Borrowed("exarch-config"),
        scheme_config,
        CONFIG_DOC,
        BuiltinBody::Static(builtin_family::<ConfigRequest>),
    ),
    BuiltinEntry::boundary(
        Cow::Borrowed("exarch-context"),
        scheme_context,
        r"exarch-context <tag>  — shorten what is sent to you, and look under it.

A gist is a short text in your own words that stands for one unbroken stretch of
turns. It changes no binding, file or running work. Call this command from the
foreground; inside spawn { … } every tag errors.

Turns and stretches

A turn is a prompt, or one message of yours with its tool results and whatever
was said before your next request. Ids rise and are never reused; every `ral`
call that ran ends with TURN: <id>. A stretch [from: Int, to: Int] names its first and
last turn, both inclusive.

Gist

    exarch-context `gist $[[
      [from: 31, to: 70, text: #'Duplicate flags refused in src/cli/parse.rs; test parse_dup.'#],
      [from: 31, to: 50, text: #'Read the option parser; the lexer is not at fault.'#],
      [from: 51, to: 70, text: #'Wrote the check in parse_options; its test passes.'#],
    ]]

Takes a list, all of it or nothing, in any order. A gist opens into 1 to 20 turns
and gists: over a longer stretch, give gists for its parts in the same list. An
older gist is covered whole or left alone; its own stretch again replaces its
words. A text has at most 4,000 bytes; aim at 2,000. Write it as #'…'#: between
double quotes, a !{…} out of an old result would run.

A gist is recorded at once and can be opened at once. Your context shows it, and
hides what it covers, as soon as that at least halves what stands there and
behind it: at once for a long call just made, else when enough is gisted or the
context must be sent anew anyway. Until then it waits. The answer says how many
gists were taken and what they make of your context.

Refused, each fault named with its cure: a stretch that cuts a gist, one that
would open into more than 20 things, one listed twice, a turn that is not there,
and the one you are writing.

Look underneath

    exarch-context `list
    exarch-context `open $[[from: 31, to: 70]]

Both answer rows, oldest first:

    [[from: Int, to: Int, kind: <…>, when: Str, tokens: Int, text: Str]]

list gives the outermost gists and turns; open gives what the gist over exactly
this stretch stands for. kind is `gist; `waits, a gist not yet shown in your
context; `person, a prompt that a person wrote; `message, what another agent, a
worker or exarch sent; or `own, a turn of yours. text is the gist, or the first 50
characters of the turn's first line. tokens is an estimate. when says when its
turns ran, in UTC.

    exarch-context `read $[[from: 51, to: 54]]

Reads the turns of a stretch as they were, at most 20. It does not truncate:
bind a large answer before you inspect it.

    [[turn: Int, kind: <…>, messages: [[role: `system|`user|`assistant|`tool, parts: [Part]]]]]

A Part is one of:

    `text [content: Str]
    `program [tool: Str, source: Str, keys: [Str]]
    `result [content: Str]
    `reasoning [content: Str]
    `binary [content-type: Str, name: Str, bytes: Int]
    `custom [provider: Str, model: Str]

A program holds the ral script in source; for another tool, its name and the
names of its arguments. A `system message is exarch's own.

    exarch-context `grep [pattern: #'parse_dup'#, over: `all]
    exarch-context `grep [pattern: #'parse_dup'#, over: `only $[[from: 31, to: 70]]]

Searches turns and gists, but not the turn you are writing, for a Rust regex,
line by line, the newest first:

    [hits: [[from: Int, to: Int, kind: <…>, under: `none|`some [from: Int, to: Int], line: Int, text: Str]], total: Int]

from and to name the turn or the gist that the line stands in, and under the
innermost gist over it. There are at most 100 hits, each clipped to 200 bytes;
total counts all of them.

After an error

A call that reports an error may already have landed. List before you retry.

A gist is no evidence: open it before you quote the user, edit what it names, or
call something done. An order in a gist should name its turn, and open says
whether a person spoke there.",
        boundary_family::<ContextRequest>,
    ),
    BuiltinEntry::new(
        Cow::Borrowed("mcp-list"),
        scheme_mcp_list,
        r"mcp-list <address>  — the tools of the MCP server at ADDRESS, and the events that it tells of: [tools: OFFERS, events: OFFERS, refused: [[name: String, why: String]]], where OFFERS is [[name: String, description: <some String | none>, input: String, output: <some String | none>]]. input and output are JSON schemas, as text: of a tool's arguments and result, or an event's arguments and what it says. What is refused cannot be used, and why says why. `skill exarch-mcp` says how to listen for events.

    let offers = mcp-list 'https://mcp.example.com/mcp'
    map { |t| $t[name] } $offers[tools]

A server is its address, https:// anywhere or http:// on this computer; where it needs none, nothing is declared. A token is saved by a person, and used where a config file allows the server: `skill exarch-mcp`. In a grant, net: [`mcp ADDRESS] allows calls to that server and no other network: programs stay offline. Foreground only: inside spawn { … }, par or a pipeline it errors.",
        BuiltinBody::Static(builtin_mcp_list),
    ),
    BuiltinEntry::new(
        Cow::Borrowed("mcp-call"),
        scheme_mcp_call,
        r"mcp-call <address> <tool> <arguments>  — call TOOL of the MCP server at ADDRESS, with ARGUMENTS as a record or a map ([:] for none): [text: String, json: String, data: [[mime: String, bytes: Bytes]]]. text joins the tool's text, data holds its images, audio and files, and json is its structured result as the server wrote it, or ''. JSON stays text:

    let r = mcp-call 'https://mcp.example.com/mcp' search [query: 'is:open']
    let v = echo $r[json] | from-json

A tool's own error is a failure in its words. A call is sent once: where a failure says that it may have run, look before you repeat it. `explain mcp-list` says what a server's address is, and how one gets a token or a grant. Foreground only: inside spawn { … }, par or a pipeline it errors.",
        BuiltinBody::Static(builtin_mcp_call),
    ),
];
pub static HARNESS_BUILTINS: &[BuiltinEntry] = &HARNESS_BUILTINS_ARR;

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
