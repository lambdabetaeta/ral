---
generated_at_commit: e082cae3
generated_at_date: 2026-12-10
verified_at_commit: 3b3d46e2
verified_at_date: 2026-12-01
covers_paths: [exarch/src/port.rs, exarch/src/lib.rs, exarch/src/bus.rs, exarch/src/bus/, exarch/src/record.rs, exarch/src/record/, exarch/src/tui.rs, exarch/src/tui/, exarch/src/headless.rs, exarch/src/host.rs, exarch/src/boot.rs, exarch/src/agent/engine.rs, exarch/src/agent/handle.rs, exarch/src/agent/build.rs, exarch/src/agent/nursery.rs, exarch/src/signals.rs, exarch/src/prompt/host.rs, vendor/edtui/, core/src/external_editor.rs, core/src/io/bounded.rs]
---

# Map: exarch / frontend

**A frontend addresses agents by id through `Port` and observes the host's
feed.** The port reads the cell's folds, never owner resources, and holds
only the fleet's `Registry` and usage meter, not its launch. The owner is
`Agent`; `Host` owns launch and joined end
([[map/exarch/agent|agent]],
[[decisions/261029_a-frontend-holds-a-port|a-frontend-holds-a-port]]).

## Inbound: one mailbox

**`bus/mailbox.rs` linearises the three control folds and their payloads.**

- `AgentMailbox` is the owner end; `AgentAddress` shares cell and home.
  `Mail`, `Schedules` and `Model` live under one mutex. `transact` lends a
  closure-scoped `Txn`; poison ends life instead of recovering memory that
  may disagree with the log. The port reads fold-backed status, not a copy.
- `Txn::post` records every accepted human text, message, child report,
  wakeup, generation-stamped surface batch or command as `Posted`. `next`
  and `drain` commit `Taken` before handing over payloads. Queued posts equal
  `mail.pending()` at every live unlock; `Gone` is unrecorded join plumbing.
- `Agent::admit` checks stale generations and claimed workers before
  `begin` records the mail's `JobOpened`; a declined input opens no job.
  Human fragments coalesce over maximal post runs, ignoring `Gone`, but
  not other posts; a run carries its head's harness preface, so only a run's
  head is prefaced.
  Drain stops at the first rewrite.
- `Free` admits any input at rest; `Gated` consumes one release per job,
  set only at rest, and `Host::revoke` withdraws an unused one; `Parent`
  admits the human and parent, refusing resting peers. Commands, child
  reports and departures are quiet and never held by admission.
- Pending helpers are those whose mail `owes`. A report holds the helper
  cell across status commit and parent notice; paid debt cannot overtake
  delivery. A report after life ends withdraws every pending post, so a dead
  reported helper owes nothing. `Gone` joins quietly.
- Timers only ring weak cell addresses, recording nothing. `Next::Rung`
  and the boundary before each drain let the owner `fire`: read `Schedules`,
  ignore obsolete timer ids, re-check wall time, commit a coalesced wakeup
  plus booking update/retirement, then retime/drop the unlocked timer.
  Returning agents wait on bookings; conversing schedules can open later jobs.
- Report and clear retire bookings and withdraw queued wakeups before timer
  drop. Late rings cannot post; there is no epoch admission. Clear also
  withdraws reports and surfaces, retaining human text, messages and commands.
  Generation checks reject outgoing-engine batches.
- Lock order: descendant cell → ancestor cell → journal → bus channel.
  Only reporting nests cells. The timer registry has no lock; transactions
  never span provider requests, dispatch, joins or the owner's `Context`.

`tui/commands.rs::route_submit` classifies input once:

- Immediate UI commands (`/help`, `/copy`, overlays, …) act on the UI thread.
  `/quit` and `/exit` return `Break`; `App::key` hands the loop `Handoff::Quit`,
  which `?` carries out of it as `Exit::Quit`, without ending agents.
- Reads (`/new`, `/branch`, `/context`, `/resources`) enter through
  `Port::command(agent, Command::Read)` and run at the next tool or exchange
  boundary.
- Rewrites (`/clear`, `/close`, `/evict`, `/rewind`) enter through
  `Port::command(agent, Command::Rewrite)` and hold subsequent input until
  the exchange boundary.
- `/model` posts `Command::Model(Pick)` to the tab that opened the picker.
  The owner builds, commits `ModelChanged` through `Txn::change_model`,
  then swaps its immutable client; the next request reads it afresh.
  `model_picker::persist_landed`, called by `App::commit`, saves project
  selection from live `ModelChanged` records alone, including `via`, after
  `App::synced` covers that exact record. The owner syncs before swapping its
  client. Asking and catch-up save nothing; login/provider notes are view chrome.
- Other text, including unknown slash-shaped lines, enters through
  `Port::submit(agent, text, None)`; the third argument is a harness preface
  only the model reads, which Synod supplies and the TUI never does.
  Queue observation and recall use `Port::{queued, recall}`; `queued` lists
  pending commands beside human text, `Port::recallable` only what `recall`
  would take back. `Port::command` returns the `PostId` the command became,
  so a frontend can tell its `Control::Taken`; the owner's next record is
  that command's outcome (a `Rewound`, say, or its error).
  `PromptState::edit_queued_prompt` checks draft/history state before invoking
  recall, so Up withdraws only text it can display. `AgentAddress::recall`
  withdraws every queued human post under the mailbox lock, across
  intervening reads, rewrites and other inputs, which stay queued in order;
  an ended agent recalls nothing. It is not a barrier-aware trailing-run recall.

## Outbound: records and live edges

**Recording precedes publication, and completion is not channel state.**

- `record/seam.rs::Emitter::commit` appends one commit to `record.jsonl`
  and publishes it whole under the writer's mutex; `emit` commits one record.
  `Transcript`, `Control`, `Display` and `Forensic` are durable classes.
  `begin` seeds the head; `commit_to` appends and steps shared control
  folds together; ordinary `commit` rejects control records;
  `Transient` has no sequence or durable form. The writer owns a `File`
  directly. The first uncommitted append (write, encoding or append-lock
  poison), or durable record refused by the fold, latches `Unavailable`
  across clones and ends the home supplied by `Emitter::bind`. `emit` returns
  that failure; `check_available` observes it; `emit_or_end` leaves it to the
  owner. Producers never report it. The owner's terminus announces it once
  as `Transient::Fault` on the independent fleet sink and makes it the outcome.
- `bus/signal.rs::Signal` is `Commit`, `Synced`, `Born`, or `Transient`, addressed by
  `AgentId`. `Emitter::child` publishes birth before that emitter can send
  any work. `bus/sink.rs::Sink` consumes `fact` per record within one
  `accept`, `synced` for an inclusive stable-storage watermark, and `transient`.
  Attach and `Reader::since` supply the current watermark too; a reopened
  writer starts at zero. Screens draw provisionally, outside actions wait.
- `bus/emitter.rs::FleetBus` owns the session-lived channel and usage meter.
  `host.rs::Host` launches the human's joined children; frontends receive their signals
  without driving agent work. Completion comes from records or terminal
  death, never channel emptiness.
- `bus/channel.rs` coalesces adjacent same-agent `Token` / `Thinking`
  text and replaces adjacent `State`; facts and other edges remain ordered.
  `MERGE_TEXT_CAP` bounds a merged text run; `Transient::Elided` reports
  presentation loss without turning it into a session fault.
  `BusReceiver::{depth, bytes}` supply resource probes.
- `AgentState` is live presentation state (`Ready`, `AwaitingModel`,
  `Evaluating`, `Evicting`, `WaitingOnAgents`), never model context.
  The record layer knows no bus: it publishes through `Publish`; bus knows
  no agent ([[invariants/exarch-is-a-dag|exarch-is-a-dag]]).

`shell_eval/surface.rs` decodes the shell's surface vocabulary once;
pin writes come from the desk, not that decoder. Both record through the
same seam; card interpretation is [[map/exarch/cards|cards]]'s.
The transcript calls workers *errands*: birth and completion carry the same
worker id/title. `surface_notice` (`bus/post.rs`) words the model notice with
elapsed time, actual ending and how to use `await` / `workers`.
`Agent::admit` suppresses redundant wakeups for already-claimed workers.

## Host and observed jobs

**`Host` owns the human's children and their bus; hosts gate, never drive.**

- `Host::{found, resume}` constructs and launches the human's children.
  `children` exposes every adopted child's id in birth order, joined or not;
  `port`, `feed` and `run_dir` expose reach, signals and
  logs. `try_hold` returns a `Hold` (`bus/barrier.rs`) only while no agent
  is taking up an item, never waiting; while it lives no agent takes up an
  item, so no exchange or command runs and no engine is dialled, though an
  open job may still settle. `rebind_engine(root, hold, grants, cwd, system,
  mode)` takes the `Hold` as proof the fleet is held, refuses a helper, and
  waits for the root's one `RebindOutcome::{Rebound { teardown_failures },
  Busy { workers }, Failed, LogRefused}`: a pending rebind wakes the held
  root, which serves it before taking up any item
  ([[map/exarch/agent|agent]]).
  `revoke(root)` answers `Gate::Revoked` or
  `Shut`; `Busy` only while an input that may open a job is in hand or a
  job is open; or `Ended`. After each exchange the
  owner emits `Transient::ExchangeEnded`. `Port::usage` reads run accounting. `end` and `Drop` end the fleet
  and join the human's children, whose teardown joins helpers. The feed stays with the
  host; `Port` has no subscription operation.
- Every agent records a busy period: `JobOpened`'s commit number is `JobId`;
  `JobSettled { job, stopped }` closes it. Opening/registration, settlement
  and addressed Stop share the mailbox lock.
- `Port::stop(agent, JobId)` marks the matching open job and cancels its latest
  exchange with `Interrupted`, recalling human text oldest first. Stale job ids
  and rest are no-ops. `WithdrawalFailed` distinguishes an ended agent from
  recording/sync failure; cancellation or withdrawal may already have happened.
  Recall likewise returns text only after sync, never empty success on failure. Helpers keep
  working; reports and subsequent input can continue the same job, whose
  stopped mark persists.
- Settlement requires an empty queue and no pending helper; a helper whose
  life ended before settlement is joined first. A helper ending after it can
  fail Synod's walk and report. A returning agent also waits for armed
  schedules.
- Synod uses `Admission::Gated`: release after the baselines and after each
  round of closing walks admits the next job; a folder change revokes an
  unused release, retrying until it is `Revoked` or a job opens, and runs
  under a hold. Worker batches, wakeups and messages can
  open it as human text does. The host observes records and takes the walk;
  it never lends a child to a job driver ([[map/synod|synod]]).
- `EngineSevered` records engine loss; `TeardownFailed` records uncertified
  engine end. Failures propagate through joins to `Host::end`. Synod treats
  teardown failure as terminal, not permission for a folder account.

## The session record and its mirrors

**A transcript is a projection of one record, never a second log.**

- `record/session.rs::AgentLog` owns the model `Context` and record seam.
  `render_messages` builds the provider view on call; it is memoised nowhere.
  Fallible `quiesce` commits owed protocol repairs before advancing the
  fold. Success leaves a fresh prompt admissible; failure makes the owner
  explicitly unavailable and reaches the host as a failed session
  ([[internals/session-record|session-record]],
  [[invariants/turn-ends-ready|exchange-ends-ready]]).
- `Born.reader` gives `Scrollback` a `record::Reader`, never an append handle.
  Its crate-private `since` delegates to `record/log.rs::Log::since`, fixing
  extent and read handle under the writer mutex, then streaming commits beyond
  a `Cursor` outside it. Commits arriving after that extent take the channel.
  `record/replay.rs` owns replay/refusal; `Emitter` and `AgentLog` are crate-private.
- `record/view.rs::Blocks<S>` folds each witnessed fact into the blocks a
  reader takes in, and is the one owner of grouping, ownership and lifetime:
  a `Burst` (deliberation, intent-bearing `Call`s and the turn rules between
  them as `Member`s), a run of `Changes`, an `Observation` no call owns, and
  barriers. Thinking, a call or a turn rule joins the burst at the tail, a
  change the run at the tail; a turn rule with no burst open is its own
  `Turn` block; an effect joins the last call made, past whatever landed
  since, until that call's verdict, deduped on arrival; a verdict settles its
  call by `BlockId`; a bare (`summary: None`) call is a `Tool` barrier owning
  nothing. `Delta` reports `Opened`, `Grew`, `Joined` (all at the tail),
  `Observed(at)`, `Patched(at)` (the index of the burst the step changed,
  which it cannot shift: it opens nothing, so evicts nothing), `Rewound`,
  `Cleared`, or `Quiet`; `try_step` also hands back the blocks that left the
  window. Each block carries a printer slot `S`
  and a revision bumped by every in-place change, so a printer's cache of a
  block lives and dies with it and can never go stale. A rewind cuts at the
  first turn at or past its anchor, inside a burst when the turn rule is one
  of its members. Nudges and harness results draw nothing and fold to
  `Quiet`.
- `tui/mirror.rs::Mirror` steps a `Blocks<Face>` and glosses only what a
  step touched: prose's fidelity and continuation, a burst's grain and each
  call's context floor as it was made. `Face` (`tui/block.rs`) holds that
  gloss, the dials and the render memo, keyed by width, dials and revision.
  Live chrome is a fold block too (`Blocks::aside`, `BlockKind::Aside`): it
  closes the tail, so what lands after it opens below it, and it leaves with
  the window like any block. `Scrollback::commit` catches up from the log at
  birth or a commit gap. Duplicate commits fold once. Headless/Synod sinks
  narrate rather than catch up; headless prints a burst or run by its last
  member, the one the step added.
- Resume catches up each child only to its recorded pre-run extent, draws
  the resumed note there, then catches up the new run. The bus's usage meter
  plus resumed usage supplies totals, independent of views.
- A held session directory contains `record.jsonl` alone.
  `tui/export.rs::export_to` renders a validated fixed `Snapshot` through
  `Mirror`, each block as the fold lets it go and the rest at the end,
  creating a new destination rather than overwriting. Live `/export` uses
  `Reader::snapshot`, requiring a watermark-covered extent. Standalone
  `inactive_snapshot` accepts only associated inactive managed sessions,
  session-directory and canonical record-file forms; it holds the actual
  existing run lock before source open and through rendering. Held directory
  identity checks reject replacements. Noncreating `OwnDir::open_update` opens
  a regular source read+write; that same file and required directories sync
  before any destination/stdout. Active/unmanaged sources refuse usefully.
- `Transcript::Cleared` and `Rewound` withdraw context in the same file.
  Resource readings are live diagnostic cards, not pressure histories.

Reopen folds `Context` and control in one read-only pass before quarantine,
then records pending withdrawals, open-job settlement and schedule retirements
with `SessionResumed` and a note naming unread input. Its new cell is empty;
taken-but-unanswered debt and a same-model narrowed window survive. The view
reads all four classes; Synod narrates no `Control`, and each new multi-record
commit yields at most one event it narrates.

## TUI: a view per address

**The TUI owns presentation, never agent liveness.**

- `tui/tui_loop.rs` drains the feed and UI jobs, polls overlays and routes
  input through `App::key` / `paste`. After a drain to empty,
  `Tabs::settled` requires every known human child's `Died`; queued births are
  dispatched before this check. Initial births precede `run`, later
  births precede their creator's death, and helper deaths precede their parent's.
  Natural completion gets an uncapped final drain/frame; `App::leaving`
  returns immediately without that frame. `terminal.rs` owns raw mode,
  alternate screen, bracketed paste, mouse capture and panic restoration.
- `tui::run` restores the terminal and returns `Leaving` (log directories
  and recalled usage). `lib::run` ends and joins the host, then reports with
  final `Port::usage`, including exchanges cut short by quitting.
- `tui/tabs.rs::Status` holds the live pin slots, not `Scrollback`.
  `tui/app.rs` applies `Transient::Pin` / `Unpin` there in first-seen order.
  `/clear` empties the slots; resume starts empty. `Forensic::Pin` / `Unpin`
  persist only keys and remain `Delta::Quiet` in view replay
  ([[design/pins|pins]]).
- `tui/tabs.rs::Tabs` is an id-ordered forest of birth facts and
  `Status` / `Life`; there is no special root tab. It holds a `Port`;
  `row` / `focused_row` read published `AgentRow`s and `rows` takes one
  roster per call. Model/effort/account chrome reads `AgentRow.selected`
  from the cell. A known account is labelled against current availability;
  an unavailable account uses its recorded label snapshot.
- `Transient::Died` is the final owner presentation cue, after availability
  classification, failure reporting and retirement. Terminal delivery uses
  the owner's fleet sink even when append state is poisoned; the poisoned
  log is never recovered. Buffered records preceding death must still draw. Descendants retired by `/clear`
  linger through the same path. After `LINGER`, scrollback, render memos and
  pins drop; held log directories remain for export.
- Focus and matrix navigation are presentation identities. `matrix.rs`
  derives rows/connectors from the forest before clipping; idle demotion is
  computed from the inbox exchange clock, never stored as lifecycle state.
- `scrollback.rs` owns viewport and live tails; `block.rs`, `group.rs` and
  `dial.rs` own graded disclosure. `BLOCKS_WINDOW` (10 000 blocks) is the
  only retention bound; the scrollback has no trim of its own. Its cost is
  memory alone, because nothing per record or per frame walks the window:
  - **Layout is incremental.** `Scrollback::laid` holds, for a prefix of the
    fold's blocks, each block's absolute end row and seam state. A frame lays
    out only blocks past that prefix (`lay`); a change unlays from the first
    block it touched (`Mirror::take_stale`, `relay`), and a record touches
    the tail, or the burst holding the call it settles or observes. Row
    lookup is a binary search (`find`), drawing reads the visible rows only,
    and a retired head is a `VecDeque` drain, with row and block indices
    counted from the scrollback's origin so a held hit or scroll offset
    survives it. A gesture's lookups (hit, hover head, row width, selection)
    read the open line's rows as the last render drew them (`Tail`) ahead of
    the laid block they redraw, since the line can move that block's parts.
    A width change or `/thinking` re-lays every block once:
    about 19 µs a block in a release build, some 0.2 s for a full window,
    which is what keeps the window at 10^4 rather than 10^5.
  - **Readouts are bounded.** The matrix's turn cells walk back over the
    turns shown (`Scrollback::turns`); lines touched is a running count kept
    as changes land, which neither a rewind nor the window takes back,
    since neither reverts the code.
  - **The bound.** Replaying recorded sessions measured 3 to 5 KB a block
    (fold data under 1 KB, memoised rows the rest; median 5 rows a block),
    so a full window is about 30 to 50 MB per view. A single block is
    unbounded (a burst of thousands of calls, a long diff at `Full`), as it
    was under the smaller window; one such outlier measured 0.5 MB.
- `row.rs::Row { gutter, content }` keeps marginal ink out of copying.
  `render.rs` lays out at the known width, records gesture geometry, and
  brackets terminal writes in synchronized updates. `gesture.rs` returns
  effects over immutable views; its caller applies them.
- `rail.rs`, `line.rs` and `group.rs` bind shape to kind, hue to producing
  agent, luminance to magnitude/figure-ground. Machine output is recessed;
  human prompts have their own neutral fence. Cards use one mark interpreter.
- `record/stream.rs::Stream` cuts prose/thinking at newlines; the view draws
  the uncommitted tail in the block that will absorb it, chosen by the fold's
  own rule (`Blocks::takes_answer`, `takes_thinking`, `Burst::grows_thinking`),
  so the record that completes a line never moves the picture. `Boundary` retires
  abandoned tails. `md.rs` shares ral highlighting with tool panels, renders
  math through `tui-math`, and falls back to literal source on refusal.
- `prompt.rs` and `prompt/editor/` own drafts, history, undo and the fuzzy
  slash-command popup. Completion is one undoable edit; recalling another
  draft starts a fresh undo baseline. Vi/Emacs yank and put use a private
  register; only Ctrl-C and `/copy` reach the OS clipboard, through the
  `clipboard` crate (native locally, OSC 52 over ssh). `PromptState` holds the draft, guarded recall, searches
  and the live popup (`refresh_menu`, `menu_key`), over an injected
  `History`; `prompt/search.rs` traverses matches; `prompt/editor.rs` owns
  the editor wrapper, with
  `editor/{editing,navigation,geometry}.rs` for native transactions, visual
  movement and height, and `editor/completion.rs` for popup geometry.
- **Composer input has one owner at a time.** The UI loop admits only key
  presses — Windows also reports releases; under the
  `DISAMBIGUATE_ESCAPE_CODES` flags alone no terminal reports repeats — so
  nothing downstream inspects a key's kind. `App::key` routes each press
  once, in order: the open overlay; prompt-selection copy, on a steerable tab
  outside the matrix; matrix navigation; a live search
  (`PromptState::search_key`: editor-native Vi search, else Ctrl-R history
  search, which Ctrl-R opens); the popup, or Tab into the matrix; chords;
  then interrupt, submit or edit. Only unmodified Enter submits. Watch-only
  tabs cannot edit, paste, accept completion or launch the editor. `Ctrl-G`
  and `Ctrl-X Ctrl-E` ask the UI loop to compose externally. The armed
  `Ctrl-X` is `App`'s `Prefix`, taken by the next key; focus, modal, paste,
  mouse, resize and suspension boundaries drop it.
  `MouseOwner` alone records a left gesture from press through release;
  crossing the prompt edge never transfers a drag. A prompt press yields a
  `Grip`, the editor's selection anchor, held only in `MouseOwner::Prompt`;
  a key or paste ends that ownership, since it may rewrite the draft the
  anchor indexes. Terminal ownership is taken only on a shifted left press;
  any shifted event leaves selection to the terminal. Ctrl-C copies an editor
  selection before considering exchange cancellation, and copy errors are
  reported. Record-backed `/copy` and gesture copying require a watermark-covered
  scrollback without streamed tails; unrelated draft copying is unrestricted.
  Selection clears only after a confirmed clipboard write; failure
  retains it for retry, while success uses the transient copy toast.
- `prompt/history.rs::History` owns the entries, their store and the arrow
  browse position; replacing the entries ends the browse. `tui_loop::run` opens it
  and injects it into `PromptState`. The store is shared
  `$XDG_STATE_HOME/exarch/prompt-history.json`, private and under a
  nonblocking file lock, read through `ral_core::io::read_bounded`. It
  retains at most 500 entries and 1 MiB of prompt bytes, merges other
  sessions' entries on save, and reports failures without losing
  submission. An unreadable startup history leaves an unstored
  `History` and a notice rather than being overwritten. `history_prev` /
  `history_next` either move or report refusal; arrow recall requires Insert
  mode, an empty draft or unchanged history entry, and the absolute buffer
  start/end. Queued recall additionally requires an empty draft and no
  active history browse/search.
- `prompt/search.rs` and `PromptState::search_key` own Ctrl-R search:
  the query and footer preview leave the draft, cursor and undo untouched
  until acceptance; a click in the box is claimed but inert. An empty query
  previews the newest entry; Ctrl-R/Up and Ctrl-S/Down traverse matches.
  Enter adopts without submitting; Esc/Ctrl-C cancel without cancelling the
  exchange. Paste goes to the owning search query, not the draft.
  Paste normalizes CRLF/CR to LF; the large-paste footer is
  only a byte/line summary, never a placeholder that is expanded at submit.
- `terminal.rs::TerminalGuard::edit_text_in_editor` lends terminal modes to
  the external editor. **Only the child receives the saved pre-TUI stderr;
  parent diagnostics remain in `stderr.log`.** The guard's `StderrRedirect`
  holds one owned saved destination that serves both the editor, duplicated
  per edit, and restoration on drop; Windows captures it as a noninheritable
  native handle before the log opens. Absent or closed native stderr becomes
  explicit child discard.
  Stdio is prepared before creating the secret draft or suspending modes.
  The editor follows the shared contract in `ral_core::external_editor`: `EditorCommand::select`
  takes nonblank VISUAL, then EDITOR, then the platform default, splitting
  quoted argv without a shell (`shlex` on Unix, `winsplit` on Windows) and
  refusing NUL; `admit_draft` and `read_draft` cap input and readback at
  `MAX_DRAFT_BYTES` (16 MiB) and keep trailing newlines. The secret draft is
  a consuming `DraftFile` in exarch's cache `editor-drafts` directory,
  outside its writable scratch subtree; `DraftFile::edit` runs the editor
  under `catch_unwind` so `remove(self)` happens exactly once, even on
  unwind, and `after_cleanup` never drops a removal failure. Failure keeps
  the draft and reports a diagnostic; terminal restoration failure exits the
  UI loop. `tui_loop::compose_in_editor` adopts successful text into a
  fresh draft and repaints, never submits it.
- **Patched native edtui is the sole undo owner.** `editor/editing.rs` uses
  its transactions and explicit range/movement primitives for Insert-mode
  grapheme edits, kill/yank and repeat recording. Native history is bounded
  by steps and snapshot bytes; no facade history or second Vi parser exists.
  Pending native commands retain their character arguments, including `u`.
  `vendor/edtui/PATCHES.md` records the local 0.11.7 patch rationale: expose
  grouping without rebuilding editor state, and share extended-grapheme
  geometry across drawing, height, cursor placement and mouse hit-testing.
  Native action execution also snaps cursor boundaries during replay, not
  just after live dispatch. `editor/geometry.rs` consumes this geometry;
  `editor/navigation.rs` moves Insert-mode Up/Down and Ctrl-P/N through visual
  rows, retaining the preferred display column across height-only layout changes.
  Characterwise selection extraction removes exactly its projected byte range,
  leaving unselected newlines intact. **This is not full native Vi
  grapheme-count semantics:** storage and Vi counts remain scalar-indexed.
  Codex-derived host algorithms and their Apache-only boundary are in `NOTICE`;
  the separately patched vendor crate remains MIT-licensed.
- `paste_burst.rs::PasteBurst` buffers rapid unbracketed character runs and
  guards a following Enter, emitting lossless paste chunks instead of submit
  gestures. This is a timing heuristic, not proof of paste: sufficiently slow
  unbracketed input is indistinguishable from typing. Bracketed paste remains
  explicit; no placeholder text is expanded into instructions at submission.
  Bursts form only while `App::takes_text`. `tui_loop::guard_owner` wraps
  every act that may move input (a fact, a death, a job, a tick, a delivered
  key) and finishes the burst when the `InputOwner` changes, so held text
  never crosses owners. A deterministic integration test routes burst output
  through `App`, checking that the guarded Enter inserts a newline rather
  than submitting.
- `overlay.rs` owns the shared bezel. Model, login, provider and rewind
  overlays run in the one UI loop; background results apply only to their
  originating overlay generation. `/rewind` previews and posts to the tab
  it opened on, not whichever tab later acquires focus.
- The status rule times state transitions rather than arriving events.
  `StateSpan` is active activity or `Ended`; retirement cannot be overwritten
  by a later Ready or streaming update. A recording failure is transient
  error chrome followed by ordinary owner retirement, not a fake ready tab.
  Usage and context figures use the same provider data as other frontends.
  `tui/resources.rs` adds frontend-owned probes to the owner's resource card.

## Keys and signals

**Stop cancels the exchange; end cancels life.**

- A TUI tab tracks `JobOpened` / `JobSettled`. Esc / Ctrl-C on an active
  tab calls `Port::stop(agent, job)`; with no matching job no Stop occurs.
  An unclaimed Esc reaches the editable prompt, including Vi's mode change;
  Ctrl-C never edits. Helpers and loose shell workers survive. The TUI has
  no `/stop` command.
- `PromptState::restore_stopped_prompts` prepends every recalled prompt to
  the live draft, preserving text even during history browsing or outside
  insert mode. Stop never uses Up's guarded `edit_queued_prompt` path.
- Overlays, matrix navigation, searches and selected-text copying consume
  their gestures first. A successful Ctrl-C copy retains the draft; only an
  unclaimed key reaches Stop. Raw-mode keys are local, not process signals.
- `signals::face` forwards SIGINT to each human child's `stop_current`, shutdown to
  `Registry::end`. Windows handles Ctrl-C/Ctrl-Break before ral's escalating
  handler; repeated interactive gestures never tick the force-exit ladder.
- Provider waits poll the exchange; ral dispatchers strike their own id.
  Cancelling threads never write to a transport.
- `Port::end(agent)`, `/close`, helper idle timeout and owner drop end life;
  `/quit` returns to `lib::run`, whose `Host::end` ends and joins the fleet.
  Clear prepares first, joins helpers, commits and replaces the engine,
  preserving human/message input. Failed preparation changes nothing;
  failed commit ends life and retires the unused prepared engine.

See [[internals/cancellation|cancellation]] for scope propagation.

## One-shot headless

**`Headless::run(port, feed, …)` observes its one returning root on the
host's feed**, an identity root's or a guest's (`exarch --vm`) alike. It checks that the first signal is the root's `Born`,
retaining its log directory for “Agent log:”. It submits the seed and reads usage through a
port, folds only that agent's records into one `Blocks` memo, and
finishes on a watermark-covered `Control::Status` or terminal `Died`.
Death/disconnection never promotes an unsynced buffered success. Helper facts do not print;
helper faults remain visible and usage includes the fleet. `Replied(v)`
writes its first-order `FOValue` as ral text or JSON to stdout; Failed,
Stopped or death without a reply fail honestly. `lib::run` ends the host afterwards and includes
teardown failures in the result.
