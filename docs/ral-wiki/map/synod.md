---
generated_at_commit: e08de85f
generated_at_date: 2026-11-25
covers_paths: [guest-abi/, ral-guest/, netgate/, vm-manager/, synod/, vm-image/]
---

# Map: synod

**Synod shares the folders a person chooses with an office assistant inside a
hardware VM, adds and withdraws them while it runs, and accounts for each
folder's changes after each job.** It embeds [[map/exarch|exarch]] as a
library, supplying its own persona, grant and window. Folders are worked in
place; an account reads metadata, not file contents, and offers no
restoration operation. Sharing and withdrawal are decided in
[[decisions/261125_hot-shared-folders|hot-shared-folders]].

## The crates

One runtime agreement connects the host, guest, engine and image tools
([[decisions/261027_the-vm-crates-are-layered|the-vm-crates-are-layered]]).

- `guest-abi` — dependency-free, std-only runtime constants, boot grammar,
  packet framing and the mounts wire.
- `ral-core` — the engine, wire transport, path judgments and pure egress
  policy data; it depends on `guest-abi`.
- `exarch` — provider machinery, agents, the threaded fleet host, policy
  loading and guest-engine construction; it depends on core.
- `netgate` — host CONNECT gate, TCP/IP stack and audit ledger; it depends
  on core and `guest-abi`.
- `vm-manager` — machine construction, lifecycle and media; its runtime
  workspace dependency is `guest-abi`, and it has no privileged half.
- `ral-guest` — binary-only Linux PID 1 over `guest-abi`.
- `ral-vm-image-build-tools` (`vm-image/build-tools/`) — manifest production
  and checking over core and `guest-abi`.
- `synod` — binary-only composition of exarch, core, `guest-abi`, netgate
  and vm-manager. Its internal modules are crate-private.

## guest-abi/ and ral-guest/ — the guest

One PID 1 assembles and supervises the guest without an exec between stages.

- `guest-abi/src/{boot,ports,link,layout,packet,mounts}.rs` owns the runtime
  agreement. `boot::Net` validates routing once and preserves it through
  private fields. Changes to boot, layout, framing, `mounts`, the factory
  port or the mounts port bump `boot::CONTRACT` beside its writer and reader.
- The boot line names no folder (`CONTRACT` 5). `mounts` carries the host's
  folder requests to PID 1 on `ports::MOUNTS`: `Request::{Mount, Unmount,
  Vacated}` and `Reply::{Done, Busy, Failed, InDoubt}`, over the checked
  `Tag`, `FolderName` and `Mark`. The engine path defaults because it belongs
  to the image.
- `ral.port` and `ral.net` name separate host-side control and network ports:
  confusing them connects different protocols.
  Without a network, the engine receives no proxy environment for a missing peer.
- `packet` is shared by host and guest without a Linux gate to prevent codec
  drift. Frames have no prologue and reject invalid lengths before allocation.
  Raw `read_exact` prevents read-ahead bytes being lost on descriptor handoff;
  framing or I/O failure ends the link because a frame boundary cannot be guessed.
- `ral-guest/src/main.rs` refuses a non-init process before any side effect,
  ignores argv, then calls `assemble::assemble` and `init::serve`.
- `assemble/{plan,run}.rs` loads modules to a fixpoint, adopts the console,
  probes rootfs/session disk pairs, formats the session disk, assembles the
  overlay, installs the engine, reclaims the initramfs and switches root.
  Mount primitives are shared through `mount.rs`.
- Module metadata supplies a load-order hint; missing symbols can resolve after
  another pass, so loading repeats while it makes progress. An absent manifest
  permits kernels with built-in drivers; `EEXIST` already satisfies a requirement.
- The host supplies the boot clock because the guest has no reliable RTC.
  It is set once; long sessions can drift, and further correction belongs on
  the protocol rather than under a second clock authority in PID 1.
- `init/serve.rs` orders clock, mounts, cgroups, the read-only `/work`,
  sysctls, the mounts listener, control dial, networking, root engine,
  factory and the `ral-mounts` thread. `reap::mask` blocks signals before
  threads; children unmask before exec. `engine.rs` constructs one closed
  command/environment and hands each engine its stream unread on fd 3.
  Each engine joins `ENGINE_CGROUP` (`/sys/fs/cgroup/ral-engine`, beside
  `ral-exec`) first thing in `pre_exec`, through a `cgroup.procs` descriptor
  opened before the fork; a failed join fails the spawn.
- `mount.rs::work` makes propagation private, the root-only `/run/ral` and
  its stage, and a tmpfs alias at `/run/ral/work` bound onto `/work` and
  remounted `RDONLY | NOSUID | NODEV`. `/work` holds only the folders'
  mountpoints.
- `init/mounts.rs` binds `MOUNTS` before the control dial and runs the
  `ral-mounts` thread, which serves the host's requests in order and powers
  the guest off after an `InDoubt` reply. `folders.rs` stages a share at
  `/run/ral/stage`, checks VZ's idle mark there, moves it onto
  `/work/<name>`, `statfs`es the other live folders, and certifies a
  withdrawal with a non-lazy unmount, scanning `/proc` for holders on
  `EBUSY`: `Busy` only when every holder found is a detached command (in
  `ral-exec`), its text only the list of those commands; a holder outside
  it, such as an engine, gives `Failed`, naming it. `maintenance.rs` freezes
  `ral-engine` and stops `ral-exec`'s survivors, each wait bounded.
  `FROZEN_BUDGET` (10 s) is checked once, after the frozen `syncfs` and
  before `umount2`; that flush, the unmount and the holder scan may overrun
  it. Only the host's `REQUEST_PATIENCE` (60 s) ends the window, by ending
  the machine.
- Each guest engine installs core's per-command jail: fresh credentials,
  cgroup budgets, `NO_NEW_PRIVS`, descriptor marking and seccomp, plus a private
  network namespace for ``net: `offline``. The admitted utility and descendants
  have no per-grant fs/exec projection; VM mounts/topology and Unix modes remain
  the file perimeter, and host `NetPolicy` remains the destination gate
  ([[internals/capability-enforcement#Guest jail|guest jail boundary]]).
- `init/fleet.rs` owns admission and the host-CID-only engine factory;
  binding precedes the root spawn. `MachineFactory` dials this listener to
  create one engine per helper. `init/halt.rs` owns reaping, deepest-first
  engine cgroup cleanup and TERM/grace/KILL shutdown with `cgroup.kill`.
  Engine cleanup spares the shared `ral-exec/detached` survivor leaf. Halt
  closes the fleet, thaws `ral-engine` (a freeze is written only while the
  fleet is open, under its lock), then kills the whole `ral-exec` tree,
  including that leaf, and `ral-engine`.
- `pump::start` owns tun/net descriptors in two threads, one writer per
  direction, with raw `read_exact`. Any I/O end or caught panic records the
  first fatal notification through `reap::fail` and signals PID 1 with TERM.
  Root exit ends the session; the root is never restarted.

## netgate/ — the host network boundary

The guest's tun has one peer: **a host TCP/IP stack that admits only vetted
CONNECT destinations**, with no network adapter on the VM
([[design/egress|egress]]).

- `ral_core::egress` owns `Host`, `NetPolicy`, `admits` and refusal text;
  exarch loads policy and passes only its search bit to the agent.
- `netgate/src/lib.rs` exports `run`, `Config`, `Session`, `Dialer`,
  `System`, `AuditLog` and `LEDGER`. `stack.rs` owns `Config`, `pipe.rs`
  owns `Wake`, and private `refusal.rs` serves decoding and vetting.
- `connect.rs` decodes bounded CONNECT headers; `vet.rs` resolves once,
  rejects non-public addresses and dials only vetted destinations. `ledger.rs`
  owns strict-poison audit writes and rotation: admission is recorded before
  sending 200, refusal before returning it, and close includes byte counts.
- `device.rs` uses core's `WireStream`; `pipe.rs` owns bounded rings and
  backpressure. Directional EOF is independent of whole-worker retirement:
  upload EOF shuts the origin's write half; download EOF closes only output.
  A full frame inbox drops packets so guest TCP backs off; transmit blocks
  on the wire. Full byte rings leave bytes in smoltcp's receive buffer.
  Rings ignore poison because joining reports worker panics and surviving
  peers must remain able to wake; ledger poison stays strict.
- `stack.rs` tracks live workers without joining them on the poll thread.
  Drained output can send FIN; whole-worker completion starts `FIN_GRACE`.
  `Session::{stop, join}` wakes and joins the workers. There is no active
  tunnel timeout; `TUNNEL_CAP` bounds the population.

The stack speaks bare IP (`medium-ip`) because its peer is a tun, with no
UDP sockets. Vetting and dials raise no separate card: their accounting is
the ledger, and the invoking exec already surfaces the operation. The fuzz
workspace isolates nightly/libfuzzer dependencies; ordinary parser tests
replay its corpus. Loopback tests retain real address vetting but dial local
fixtures, and run serially because thread-count assertions are process-wide.
Timeout margins allow scheduling jitter; finite join waits make a hung
session fail its case instead of hanging the suite.

## vm-manager/ — machines and media

The crate root is the public facade; backend children import their owning
modules directly. **Only real machines are constructed.**

- `spec.rs` owns `Share { folder, read_only }` and its `resolve`, media
  resolution, `SIZE` (4 vCPUs, 6144 MiB) and `boot_line`, the caller of the
  sole ABI command-line writer. `machine.rs` owns `Booted`, `Wires`,
  `Socket`, `MAX_FOLDERS` (8), `StopEvidence`, `Withdrawn`, `MountError
  { Refused, Ended }`, `UnmountError { Refused, Busy, Ended }` and the
  `Hypervisor`/`Machine` traits; `Hypervisor::boot(&self)` boots with no
  folder, and every machine method is required.
- `shares.rs::Shares` is the backend-independent order of every sharing
  change over the mounts wire: expose then mount; certify the unmount, then
  withdraw; roll back a refused mount; and end the machine, with
  `StopEvidence`, on any change it cannot confirm. Every later call returns
  that ending. `mount` resolves the folder before refusing a duplicate
  name. A backend supplies only an `Exposure`: its `Device` (a `u32` index on
  OpenVMM, a `usize` slot on VZ) and `tag`, built by `numbered`, the one
  total tag constructor, with no tag parsed back; expose, withdraw, its idle
  mark if any, and end. `PLUG_PATIENCE` (15 s) bounds each backend's half,
  client-side. The guest's text gives the cause; the host adds the
  consequence.
- `direct(artifact)` and `detect(media)` check availability before
  construction and resolve artifacts before another process opens them.
  `detect` checks availability before invoking its lazy `BootMedia`, so a
  refused host inflates nothing. Missing hardware support, entitlement, WHP,
  `openvmm.exe` or media gives a refusal. MSI cabinets cannot hold a
  two-gigabyte rootfs file, so installed media is compressed.
- `media::locate` tries bundle `../Resources/boot`, installed `boot` beside
  the executable, then a `target` ancestor's checkout output. Packed rootfs
  plus checksum wins in an installation; checkout rootfs is under
  `vm-image/out/rootfs/`.
- `Layout::ready` verifies and publishes `rootfs-<sha256>.img`, the raw disk
  both backends attach. `publish` locks `<leaf>.lock`, prepares a unique temporary file, syncs it
  and publishes without replacement. `inflate` bounds the zstd window.
- `lifecycle.rs::await_dials` receives control and net against one 60-second
  deadline; its refusals (`Undialled`, with a per-wire cause, or
  `EndedBeforeDial` for a guest power event) quote the console and name the
  hypervisor's own log when it has one. `stop_within` polls every `PULSE`
  for five seconds before forcing, and a force that fails is returned in
  place of `ForcedStop`.
  `SessionDisk` holds a std exclusive lease in a unique
  `ral-vm-session-<epoch>-<pid>-<suffix>` directory under `temp_dir()`, the
  one session directory on both backends. It is private from creation:
  mode `0700` on Unix, and on Windows a protected owner DACL given to
  `CreateDirectoryW`; there it also holds the backend's `AF_UNIX` sockets. `session.img` is sparse and
  `SESSION_BYTES` (8 GiB) on both. Removal retries for two seconds; `sweep`
  reclaims aged, unleased directories without following links or other
  reparse points, and one predicate admits our own socket entries
  (`r.sock`, `v.sock`, `v.sock_<digits>`, each an `AF_UNIX` reparse point)
  to both `Drop` and `sweep`. On macOS it also holds `idle/`, VZ's idle
  share, which `Drop` and `sweep` recognise by shape.
- `error.rs` owns data-only `Error`; `worded(spell)` renders at the caller's
  boundary. `GuestConsole::{Kept, Unkept}` distinguishes a retained empty
  console from no retained copy. `GuestConsole::report` supplies engine-loss
  diagnostics. Windows refusals include `HypervisorPlatformOff`,
  `NoVmm { looked_in }`, `SocketPathTooLong { path }` (set both `TMP` and
  `TEMP`, since Windows reads `TMP` first), `NoPlainSpelling` (a path Win32
  would read as another) and `VmmFailed` (OpenVMM's own failure, with its
  log's tail), each naming its remedy. Sharing adds `TooManyFolders`,
  `MountRefused`, `UnmountRefused` and `MountsUndialled`, which reads as a
  socket-transport fault, since the guest listens on `MOUNTS` before it
  dials; an outdated image is named by `stale_image` under `Undialled` and
  `EndedBeforeDial` on the control wire.
- `vz/{mod,config,queue}.rs` owns the macOS arm64 machine, configuration
  and serial-queue operations. It requires the virtualization entitlement,
  boots `MAX_FOLDERS` virtio-fs slot devices (`s0…s7`) on a per-boot idle
  share, attaches RO rootfs and RW sparse session disks, and multiplexes both
  accepted wires on one vsock device, dialling the mounts port after them.
  `Slots` points a slot at a folder with `setShare` on the machine's queue;
  the guest's mount confirms it against the idle mark, and `Vacated`
  confirms each withdrawal. `force_stop` observes its completion.
  Every wait on the machine thread is bounded: `PLUG_PATIENCE` for share,
  unshare, force and the stop on shutdown or drop (kept above twice
  `STOP_GRACE` at compile time); `BOOT_PATIENCE` for the boot report;
  `CONNECT_PATIENCE` for a guest dial.
  Its console goes to stdout without a retained copy.
  The generated `objc2` binding avoids a Swift shim and its second toolchain;
  configuration construction needs no entitlement, but validation already does.
- `openvmm/{mod,hypervisor,proto,relay,ttrpc,process,afunix,console,win}.rs`
  owns the Windows x86_64 machine: one unprivileged `openvmm.exe` on WHP,
  spawned by absolute path into a kill-on-close Job Object it joins at
  creation, and ready once `r.sock` accepts
  ([[decisions/261124_windows-runs-openvmm|windows-runs-openvmm]]).
  `proto.rs` and `ttrpc.rs` hand-encode `CreateVM`, `ResumeVM`,
  `AddVpciDevice` and `RemoveVpciDevice` over `r.sock`;
  with `relay.rs`'s `CONNECT`/`OK` parser they compile under
  `cfg(any(windows, test))`, so their golden tests run on Linux. The machine has
  direct kernel boot, raw rootfs and session disks on VMBus SCSI, a VPCI
  virtio-fs device hot-added per folder by `Devices` (tag `s<n>` and
  `instance_id(n)`, never reused; `metadata` or `metadata;ro`), which owns
  the boot's RPC client and `live: Option<(Vmm, SessionDisk)>`, taken by
  the first stop (`Devices::end`, or `Guest::stop` through
  `Shares::exposure()`); the hybrid vsock relay at
  `v.sock`, a COM1 console that OpenVMM opens on Synod's pipe, and no
  network adapter. Guest power events exit the process (0 shutdown, 64/65/66
  reset/crash/watchdog), and the exit code is the stop. The console tees
  stdout, a bounded log and a line ring; OpenVMM's stderr is a sibling log.
  Guest RAM is committed at boot and faulted in lazily.
- `Machine::dial_engine(&self) -> Result<Socket, DialError>` asks for
  `guest_abi::ports::FACTORY`; `connect_guest(&self, port: u32)` has the same
  result type. Both backends implement it: macOS on the vsock device,
  Windows by `CONNECT <port>` on `v.sock`, where a port with no listener is
  `DialError::Unanswered`.
- `dial.rs` owns `DialError` and `DialBackend`, independent of ral-core.
  Failures retain machine/device/completion state, timeout versus disconnected
  wait, backend and native platform domain/code/detail, or the original
  `io::Error`. Presentation does not replace this evidence.

## synod/src/ — five layers

The order is **folder < wire < assistant < seam < window**; `site.rs` is a
leaf shared by the layers' typed I/O sites. `main.rs` declares the modules
and composes the desktop application.

| Layer | Files | Responsibility |
|---|---|---|
| L0 folder | `folder/{grant,manifest,changes}.rs` | Authority and the account of each folder; only core and guest ABI workspace dependencies |
| L1 wire | `wire.rs` | Every `TS` type, pure DTO constructors, `WindowReport::of`, `OPENABLE`, `open_as` |
| L2 assistant | `assistant/{accounts,menu,prompt,conversation,baseline,guest,signin}.rs` | Product assembly and conversation lifecycle |
| L3 seam | `seam/{narration,ipc}.rs` | Event folding and event-name constants |
| L4 window | `window/{state,conversation,files,accounts,highlight,live,seal}.rs` | Tauri state, commands, publication and the live-frame scheme |

- Tauri, its plugins, `url`, L4 and the desktop `main` compile only for
  macOS or Windows. L0–L3 compile on Linux; its `main` prints a refusal.
  `just check-x86` and `just check-arm64` are the dead-code authority for the lower layers.
- `build.rs` calls `tauri_build::build` only for a desktop target;
  `tauri-build` is an unconditional build dependency. Generated permission
  schemas in `synod/gen/` are ignored build products.
- `main.rs` runs `exit_if_re_exec_child` first, prepares credentials before
  starting threads, installs plugins and state, registers the `synod-live`
  scheme (`live::serve`) and registers the window commands. `open_main_window` builds
  the main window in `setup` (`"create": false` in `tauri.conf.json`); on macOS
  it hands the builder the sealed `WKWebViewConfiguration` from `seal.rs`, and
  live pages stay unserved until the `Sealed` state exists.
  Its navigation guard admits only the app origin, the live frame or a
  configured development origin; `is_live_frame` accepts WebKit's spelling
  because WebKit asks the guard about subframe loads. CSP and capabilities are
  in `tauri.conf.json` and `capabilities/`.
  The guard is a plugin so that it covers every webview, not only the main
  window; foreign navigation would expose the injected command bridge to model
  output.

### Folder and report

The account distinguishes **unseen changes from known absence**.

- `folder/grant.rs::Grant::open` resolves a root and refuses sensitive
  territory, with a temporary-directory carve-out. `clear_of` refuses a root
  equal to, inside or around a live one, under every spelling; `mint` names
  a folder by its leaf (at most 200 bytes, then ` 2`, ` 3` on collision);
  `label` is the root as the user knows it. The free `ceiling()` names
  guest `/work` and `/tmp`, the office toolbox, no editor, no GPU and no
  direct engine network authority.
  Settings can execute at sign-in; temp descendants hold documents without
  that authority. Bare toolbox names keep image additions from widening the
  grant; Python and `find -exec` mean this list is a job policy, not containment.
  Ral supplies shell composition; pip's user installs work under fresh guest
  UIDs where apt cannot. Empty deny paths preserve the folders the user shared.
- `folder/manifest.rs::Manifest::of_folder_via` walks through typed sites,
  recording paths, kinds, sizes, nanosecond mtimes and modes. It records
  empty folders and link targets without following links. `Stop` and a
  progress callback make the baseline observable and interruptible.
- A listed entry that vanishes becomes `Manifest::unread`; `covers` is the
  shared folder-prefix judgment. A missing or unentered root and a stopped
  walk are errors, never empty or partial accounts.
- `folder/changes.rs` compares manifests without I/O. Kind, size or mode
  changes are `Modified`; a timestamp alone is `Touched`. Matching
  `(size, mtime_ns)` pairs deletions with creations as `Renamed`, except
  when both sides have multiple candidates. Unread prefixes suppress claims
  beneath them.
- `changes::job_report` produces `JobReport { changes, unreadable }`.
  The folder layer has no serde representation. `wire::WindowReport::of`
  creates display cards; `Change::leaves_file` determines where Open/Reveal
  is possible, and `open_as` classifies a file by the extension allowlist.
- `ral_core::path::spelled` supplies the shared path-resolution judgment
  used by the folder layer.

### Assistant and guest seam

The conversation owns the machine's work and the baseline against which it
is judged; shared machinery stays with exarch and vm-manager.

- `assistant/accounts.rs` builds `Wallet::of(SYNOD, DECLARATIONS_FILE, LABEL)`
  and calls `Wallet::prepare`. Environment credentials are resolved and
  scrubbed once, before threads, above saved keys in the computer's vault.
  Endpoints live in synod's `providers.ral`; keys never do.
- `assistant/menu.rs` supplies the cached and refreshed model listings.
  `wire::Choice` names an account by id, model and optional effort.
  `exarch::provider::Tuning::for_model` applies the shared `Tuning::masked`
  law; absent effort and explicit `auto` retain their distinct meanings.
  Account selection and listing keep locks off boot, walks and network waits,
  so opening a conversation or fetching models cannot hold up sign-in.
- `assistant/signin.rs` drives the ChatGPT browser login, converts
  `LoginPhase` into `wire::SignInStep` and admits the credential through
  exarch's shared OAuth machinery. Shared `Holdings` make an admitted account
  available without a restart. Synod has no direct tokio dependency.
- `assistant/prompt.rs` and `data/*.md` supply the office persona, examples,
  toolbox and live-page rules (`data/live.md`).
  `exarch::prompt::{RAL_REFERENCE, EDIT_REPLACE}` supply shared text. The host
  section states only guest truths; no host folder path enters the prompt, and
  HOME is the guest scratch. The system prompt names no folder:
  `prompt::preface(told, shared)` writes the harness note listing the shared
  folders as `/work/<name>`, their access and what changed, whenever the
  shared map differs from what the agent was told.
  String replacement avoids line witnesses for mostly opaque office formats;
  optional house rules come from trusted config, and surface guidance then
  live-page guidance come last for recency. The host supplies only time,
  matching the guest's clock.
- `data/network.md` describes exact destination admission on port 443 to
  vetted public addresses, not an information-flow boundary
  ([[design/egress|egress]]). The opaque tunnel carries data both ways;
  disclosing folder content requires the user's authority. Provider-side
  search, if offered, is separate from guest routing and its destination list.
  Asking the user for unavailable web content is task guidance, not a claim
  that the network cannot send data.
- `assistant/conversation.rs::Conversation::begin` judges and names every
  chosen folder (at most `MAX_FOLDERS`), selects a machine and account, opens
  the network ledger and run log under `RunLock` (anchored to the first
  root), starts each writable folder's `Baseline`, boots with no folder, then
  starts `Guest`. `admit` then shares the chosen folders through the hot-add
  path; any refusal ends the start. Provider requests
  share a `provider::Pool` for the conversation, separate from the guest's
  ral engines. The ledger opens
  over `SYNOD.own(XdgKind::State)` as `netgate::LEDGER` and passes beside
  policy in `netgate::Config`. Networking must
  start successfully; the root cannot schedule itself or resume on reset,
  and may delegate with exarch's `SPAWN_FUEL`.
- `assistant/baseline.rs::Baseline` owns one opening walk's thread and stop
  switch. It starts alongside boot; `settle` joins it before its folder is
  shared. `Drop` stops and joins only an abandoned walk.
- `assistant/guest.rs::Guest::start` consumes `Booted { machine, wires }`.
  `RootEngine::guest` adopts control at `guest_abi::layout::{WORK, SCRATCH}`;
  `netgate::run` adopts net. `MachineFactory(Mutex<Box<dyn Machine>>)`
  implements exarch's `Factory` through `Machine::dial_engine`; the mutex
  supplies `Sync`, and `Guest::{mount, unmount}` reach the machine through
  it. `Guest::{hold, revoke}` call `Host::try_hold` and `Host::revoke`. `dial_failure` exhaustively projects the VM-owned error to
  core's portable `EngineFactoryFailure`, retaining native evidence and
  borrowing I/O causes through `ral_core::io::failure`. The dependency points
  from synod to both owners, never from vm-manager to ral-core.
  `exarch::app::SCRATCH_VAR` names the guest scratch variable.
- `Guest` holds `factory`, `host: Host` and `net`. `Host::found` launches
  the human's first child with `LaunchConfig { returns: false, admission:
  Admission::Gated, … }`. `Guest::root` reads `Host::children()[0]`; the host
  lists every adopted human child in birth order, joined or not, including
  `/new` and `/branch` births. `port` and `feed` expose frontend reach and
  signals. Launch types come from
  `exarch::host`; commands/signals come from `exarch::port`. Helper idle is
  `HELPER_IDLE`.
- `Conversation` holds an append-only `Vec<Tenure>`, one per sharing; a
  tenure's index is its `TenureId`. `Ledger::ReadOnly` keeps no account;
  `Ledger::Kept { baseline, latest }` holds the baseline settled before
  exposure and the latest walk; `Ledger::Void { why }` is an account the
  conversation's end left unknown. A change is prepared, then made:
  `Seat::ready` needs no hold and judges, clears, names and, for a writable
  folder only, walks a new folder; `Seat::change` runs under the hold and
  only exposes (`share`) or withdraws. `withdraw` unmounts, records
  `Withdrawn`, and takes the closing walk. A change that ends the machine
  records its `StopEvidence`. `Tenure::reachable` keeps a vacated tenure
  within the machine's reach until it is confirmed stopped, and `ready`
  refuses a root that `Grant::meets` it (Q3). `release` calls the guest's
  host release to admit one job. `Seat::invalidate` voids every account of
  a folder still shared and calls `Port::end(root)`, ending that root's
  subtree, not the whole fleet; a withdrawn folder's closing account stands.
  Scheduling and reset-resume are off by launch policy, not refused by host
  construction.
- Every agent records jobs. Root `JobOpened` announces the commit-number
  `JobId`; `JobSettled` follows an empty queue and no pending helper. Owed
  reports are heard and retirement announced before settlement is joined; resting
  helpers' engines may remain alive. Stop cancels only the latest exchange,
  recalls human text and leaves helpers working within the same marked job.
- `Conversation::settled` walks every shared writable tenure after
  settlement, replacing its account against its baseline. A failed walk is
  that tenure's unavailable account; a later success restores it. The next
  release follows the walks.
- `engine_lost` captures `EngineLost` into `engine.log` while the machine
  exists. `Guest::capture` reads the loss and run directory without borrowing
  the root. Capture failure is secondary to the original loss.
- `Guest::end` calls `Host::end`, ending and joining the human's children
  and their helpers before uniquely recovering `MachineFactory`. A retained port holds
  the registry, not the factory-bearing launch, so cannot prevent recovery
  ([[decisions/261029_a-frontend-holds-a-port|a-frontend-holds-a-port]]).
  It stops/joins netgate and shuts down the machine afterwards. `Conversation::end` drops
  any unsettled baselines after guest teardown. Wire `Detach → Ended` certifies engine
  and worker teardown; EOF alone does not. Teardown failures propagate from
  engines through thread joins.

### Narration and window

Publication and ownership agree at one generation boundary.

- `seam/narration.rs` folds durable and transient events by `Role::{Trunk,
  Helper}`. `Router` latches the first signaling agent id as root; helper
  prose is suppressed, helper cards become process cards, usage still counts,
  and plumbing faults remain visible. `SubagentDone` becomes `HelperDone`.
  A trunk `UserPrompt` or `Steering` with `Voice::Human` projects as
  `SynodEvent::Human { text }`, never its preface; helper prompts project
  nothing. Transcript
  position is uptake, not submission. A human item drawn just before
  cancellation is appended before the exchange scope is polled; it is recorded
  and projected once without starting a provider round.
- `Router::busy` is a `BTreeSet<AgentId>`: birth or a pending state inserts;
  ready or death removes. `SynodEvent::Helpers { busy }` is emitted only on
  a change. `Narrator<F>` implements `Sink` using a callback, independent
  of Tauri.
- `wire.rs` owns every `#[derive(TS)]`, including account/menu/sign-in types,
  narration, reports, highlighting and `ConversationEvent`. `seam/ipc.rs`
  owns the four event names. Serde tags use `snake_case`; exarch has no ts-rs
  dependency. Mark payloads remain open records of exarch's card vocabulary.
  `Record<string, any>` keeps fields readable without erasing the union tag;
  `Measure` uses `unknown` because `any` in its flattened intersection erases it.
  Raw marks become lossy text once at the seam, avoiding arrays of byte numbers.
- `window/state.rs` owns `Accounts`, `Running`, `Owner`, `Handle`, `Close`,
  `Review` and `SignIn`. `Owner::{Open, Closing}` admits one close owner;
  its five-second grace bounds the wait for teardown. `Handle` holds an
  `Inlet { root, held, preface }`, the one ordered ingress: `root` is `None`
  while the machine boots; `held` keeps, in order, every message and folder
  change from the oldest pending change on (while booting, everything); a
  message with nothing held goes straight to `Port::submit`. `Preface` is
  `Quiet`, `Due` or `Sent`: a due note rides the next submitted message, a
  recalled one is owed again, and uptake quiets it. Recall and Stop withdraw
  the mailbox's messages, then the held ones; changes stay queued. Ending
  the inlet calls `Port::end(agent)`. Supersession ends the old inlet and
  stops its baselines, then joins outside the owner lock before opening the
  next conversation. `Review` maps each `TenureId` to its held account.
- `window/conversation.rs::Emitter` publishes only while its generation owns
  the slot. `install(port, agent, preface)` forwards held messages through
  the port under the slot lock, the first carrying the preface. Every update
  carries the window's attempt. `registered` checks that attempt for
  `send_message`, `recall_queued` and `change_folder(attempt, request,
  change)`, which queues a numbered `FolderChange` behind everything sent
  before it. `choose_folders` opens a multi-folder picker.
  `stop_job(attempt, job)` is synchronous: under the slot lock it calls
  `Inlet::stop`, which stops through `Port::stop(agent, job)` and recalls,
  then publishes the queue.
  A missing/different attempt, booting inlet or stale id returns no prompts. Stop and recall
  withdraw human text oldest first. Job identity and Stop/close arbitration
  belong to exarch's root mailbox, not a second window state machine.
- **Queue snapshots are read and published under the same slot lock.**
  `ConversationUpdate::Queue { messages }` replaces the strip, oldest first.
  Commands, installation, human uptake and job completion refresh it;
  an older snapshot cannot publish after a newer one.
- `drive` admits the chosen folders, publishes `Folders`, installs the port
  and root id with the opening preface (`gate::opening`, against
  `gate::UNTOLD`) listing every folder, publishes Ready, and hands
  over to `assistant/gate.rs::run(seat, stage, sink)`, which releases and
  receives the host feed. `Seat` is what the loop needs of the conversation,
  `Stage` what it publishes to the window, so the loop is tested off-window
  (`window/` builds only where tauri does). Root `JobOpened` publishes `JobBegan`;
  root `JobSettled` is retained with its commit number until the root's inclusive
  `Signal::Synced` watermark covers it. Only then does it drain a finite pending
  snapshot, walk, drain another, publish `Folders` then `JobDone`, then
  release. Failure drains
  retain the root watermark; failed sync/death never certifies an unsynced job. Any `TeardownFailed` or nonempty
  `Died { failures }` is terminal; root `EngineSevered` captures/reports loss.
  Every ending that `run` explains goes through `gate::void`: invalidate
  (`Ledger::Void`), then republish `Folders`. The failure event also clears
  the generation-owned backend review. An
  ordinary walk error publishes that tenure's unavailable account, then
  releases for retry; post-walk certification is checked even when a walk
  fails. Signals also pass through narration.
- **The gate also makes folder changes in their turn (L7).** It tracks the
  root's release as `Release::{Shut, Open, Taken}`; only `Control::JobOpened`
  marks it `Taken`. A change heading the queue waits for a taken release's
  certified settlement, lets messages already in the mailbox go first, and
  revokes an open release; any answer but `Gate::Revoked` is retried at the
  next poll. It prepares the change (`Seat::ready`), keeping it while
  `Host::try_hold` is refused, then makes it under the hold
  (`Seat::change`). It publishes `Folders` and `FolderChanged`, then
  forwards the held messages up to the next change with a fresh preface. An
  `Ended` outcome ends the conversation through `gate::void`.
- **What the agent was told** (`told`) starts empty. It advances to the
  shared map only when a prefaced human prompt was recorded, the root's
  `Transient::ExchangeEnded` followed, and the job's settlement was
  certified.
- `wire::JobId` converts to/from `exarch::record::JobId`; its wire form stays
  numeric. `ConversationUpdate` carries `JobBegan`, `Queue`, `JobDone`,
  `Folders` and `FolderChanged`.
- `JobDone { job, stopped }` carries the backend Stop verdict with addressed
  completion; it follows the `Folders` that carry the job's accounts.
  `Folders { tenures }` replaces the window's list: each `TenureDto` has its
  id, name, label, path, access, `withdrawn: Option<Withdrawal>` and
  `account: Option<FolderAccount>` (`Kept { report }` or
  `Unavailable { why }`; `None` while read-only or before its first walk).
  `Withdrawal::of` words `Withdrawn` without overstating it: `Removed`, or
  `Vacated` after a `Confirmed` ending, is `Revoked`; otherwise `Vacated`
  says no program in the machine holds the folder and the machine cannot
  reach it afresh, and that while it runs macOS gives no confirmation that
  it has let go completely. An ordinary shutdown rewords nothing.
  `FolderChanged { request, outcome }` echoes the window's `RequestId`
  (at most 2⁵³ − 1), or `null` for a folder the conversation began with,
  whose refusal ends the start with the same confirmed or unconfirmed
  ending, with `FolderOutcome::{Added, Withdrawn, Refused, Busy { tenure,
  message }, Ended { confirmed, message }}`. `FolderOutcome::busy` frames
  the guest's list of commands once.
  `Emitter` replaces `Review` and publishes under the same generation lock,
  taking Running before Review. Registration clears Review inside its own
  critical section; a superseded worker cannot replace it.
- `Ended { explained }` terminates the attempt; `false` denotes unexplained
  termination. `drive` runs `attend` under `catch_unwind`, keeping a begun
  `Conversation` outside the unwind: after a panic it voids that
  conversation's accounts through `gate::void`, shuts its machine down,
  then publishes the failure and gives `explained: true`. `Held` retains
  each report's folder root after a worker ends so its cards remain
  openable.
- `window/files.rs::open_file` accepts `(tenure, index, shown name)` against
  that tenure's held report. Its descendant walk refuses symlinks, reparse points and
  non-plain files. Allowlisted documents open in the default application;
  other files are revealed. Windows applies Mark of the Web. `open_url`
  admits only web and email schemes.
  Provenance marking is best-effort because FAT and some shares lack alternate
  streams. HTML is revealed because browser scripts can reach other host files.
- `window/accounts.rs` owns account writes, endpoint writes, single-flight
  cancellable sign-in and menu refresh. Sign-in releases its slot before
  refreshing the menu and announcing completion. `window/highlight.rs`
  translates core's syntax spans to UTF-16 offsets.
- `window/live.rs` serves the `synod-live` scheme, the origin live pages run
  in ([[decisions/261027_live-pages-run-sealed|live-pages-run-sealed]]).
  `route` admits `/` (the shell), four prelude files and `vendor/`, by plain
  path segments only; `serve` refuses a resolver answer of type `text/html`,
  since a missing asset resolves to the app's own page. `sealed` builds every
  response with the frame's CSP (`sandbox allow-scripts`, no network source, no
  `'unsafe-eval'`), `nosniff`, a wildcard CORS origin and
  `X-DNS-Prefetch-Control: off`. The main CSP's `frame-src` names the one frame
  origin per platform, `tauri.windows.conf.json` overriding it.
- `window/seal.rs` (macOS only) seals the webview when it is created, through
  `WebviewWindowBuilder::with_webview_configuration`: the private
  `WKWebViewConfiguration.allowedNetworkHosts` set empty, the private
  `WKPreferences.peerConnectionEnabled` set false (both by key-value coding),
  and a `WKContentRuleList` blocking `^https?:` and `^wss?:`. Once all three are
  applied and the private two read back, it manages the zero-sized token
  `Sealed` as Tauri state; `live::serve` answers 503 for the frame shell until
  the state exists, so a selector a later macOS renames turns live pages off
  rather than leaving them unsealed. The main window is built in `setup` (`"create": false` in
  `tauri.conf.json`) so the hook exists. Windows is not sealed. Channels,
  measurements and the audit: [[design/live-page-egress|live-page-egress]].

### synod/ui/ — the static frontend

The frontend uses ES modules without a bundler or npm; `index.html` loads
`js/app.js`, which paints after the module graph is ready.

- `js/ipc.js` alone holds the Tauri bridge and spells command/event names,
  with one typed function per command or event. `dom.js` owns DOM lookup,
  screens, buttons and error display; `status.js` owns facts and status;
  `core.js` owns confirmation and transcript pinning. The conversation's
  choice, tenures and pending folder changes are `conversation.js`'s own.
  WebView2 disables native confirm; the dialog plugin is injected separately,
  and without it `confirmDialog` resolves `false`, so nothing is confirmed.
- Screens feed the projector, which feeds the chat document and renderers.
  `chat-document.js::onChange` registers the projector's render callback,
  removing its import back into the projector.
- `conversation.js` filters attempts before projection. Only backend
  `job_began` and `job_done` move job activity; accepted and
  ready attempts admit composition even while busy. Terminal attempts cannot
  revive. Sending queues text without drawing a transcript prompt.
- **Folders are shown and changed in the header.** The start screen's
  chooser picks several folders, each shared writable. `folders.js` is pure
  logic, tested by `tests/folders_test.ts`: `chips` lists the shared
  tenures, marked while a withdrawal waits, then the additions waiting, in
  request order; `kept(tenures, pending)` is what Start again shares; `accounted` drops
  read-only tenures; `notice` words a change made, taking a withdrawal's
  wording from its `TenureDto` and never strengthening it.
- A chip is keyed by tenure and shows a lock glyph when read-only; its ×
  withdraws with `spare`. The Add folder menu, shown only while composition
  is admitted, adds writable or read-only folders. Each change is sent at
  once through `changeFolder(attempt, request, change)` with a fresh,
  never-reused request number, and shows as a pending chip until the
  `folder_changed` carrying that number settles it; `withdrawals.js` does not
  serialise folder changes. `Folders` replaces the tenures. An `added` or
  `withdrawn` outcome draws a neutral `notice` block in the transcript;
  `refused` draws a system message; `busy` opens the survivor dialog, whose
  text is the shell's and which resends the withdrawal with `stop` on
  confirmation; `ended` shows the ending banner, styled apart when the stop
  was unconfirmed. A terminal attempt drops pending changes.
- Start again shares the folders still shared, less those with a pending
  withdrawal (before any `Folders`, the folders the conversation began
  with). With none left it opens the chooser from the conversation screen;
  a new start supersedes the old conversation, and a cancel keeps it.
- `Queue` replaces the dimmed, text-only queue strip; Edit or Up in an empty
  composer recalls it. `Human` closes open prose and work before drawing the
  recorded prompt. Failed sends restore their text ahead of the live draft.
  `withdrawals.js` serializes Stop and recall requests per attempt, accumulating
  overlapping withdrawals in gesture order before one restoration ahead of
  the current draft. Superseded attempts cannot restore or report into a new one.
- Stop and Esc capture the attempt and job ID **at gesture time**, then
  enqueue `stopJob(attempt, job)` through `withdrawals.js`; waiting behind
  recall never retargets Stop. Idempotence is decided at the root inbox, not
  by a frontend pending-Stop register. Only matching backend
  `JobDone { stopped: true, .. }` draws “Stopped.” after in-flight output,
  even if completion precedes command acknowledgement. Recalled text stays
  in the composer; text sent after Stop can continue the same job.
  Ending an attempt restores the last queue snapshot and clears the strip
  ([[decisions/261029_an-agent-is-a-thread|an-agent-is-a-thread]]).
- `change-report.js::showFolders` draws one section per writable tenure from
  `Folders`, without another command; read-only folders are omitted, and
  sections only grow. A withdrawn tenure's section says “no longer shared”
  with the shell's wording. An unavailable account displays its reason and
  no cards, never “Nothing has changed”; a tenure not yet walked says nothing
  has changed. An account the conversation's end voided arrives in `Folders`
  as `Unavailable`. Unread paths appear as a gap beside the account rather
  than claims about changes there. A card opens through
  `openFile(tenure, index, path)`.
- `SynodEvent::State` carries the typed `AgentStateDto`, never a label; the
  projector derives status text by an exhaustive switch. Window startup is not
  an agent state, so it rides `SynodEvent::Preparing { Preparation }`.
  `chat-document.js::thinking` holds true from `awaiting_model` until the
  step's first token, call or card; while it holds, the projector appends
  `armillary.js`'s element after the last block. It is an `AsciiEffect`
  armillary sphere, 16 by 7 glyphs, drawn as a pure function of the clock and
  looped only while shown; reduced motion draws one frame.
- `card-renderer.js::renderMarkCard` draws exarch's mark grammar
  ([[map/exarch/cards|cards]]). A `diff` card opens at its first
  `DIFF_PEEK_ROWS` rows, shared across its files; its header cycles the rung
  through `onCycle`, as exarch's dial does.
- The webview's own zoom hotkeys scale the window (`zoomHotkeysEnabled` in
  `tauri.conf.json`, `core:webview:allow-set-webview-zoom` in
  `capabilities/default.json`).
- `projector.js` and the helper dial display busy helpers. `prose.js`
  renders a settled markdown prefix once and rebuilds only its open tail;
  `Boundary` or bubble closure settles that tail.
  Rebuilding whole bubbles is quadratic and reflows settled math; only closed
  code is highlighted to avoid a fresh shell request for every streaming token.
- `live.js`, `live-frame.js` and `live-sizer.js` run a settled `live-html`
  fence as a page. `live.js` replaces the fence with a sandboxed iframe on the
  `synod-live` origin (a placeholder while the fence is open), answers the
  frame's `"ready"` with the page source and sets the frame's height from its
  clamped reports. `live-frame.js` is the inert shell: framed, it takes one
  page by message and writes it after a prelude; at top level it does nothing.
  `live-sizer.js` reports the page's root height. `prose.js` mounts frames
  from settled chunks and holds a placeholder for the open tail.
- `css/tokens.css` is custom properties and `color-scheme` only, and the live
  prelude loads it with `css/live-frame.css`. `css/base.css`, linked after it in
  `index.html`, holds the app page's base rules (box sizing, `html, body`
  height, paper and gradient); the prelude omits it because `height: 100%`
  would pin the root's border box to the viewport and blind the sizer.
- `math.js::renderAssistantMarkdown` lifts formulae before marked parses prose,
  inserts KaTeX nodes with trust disabled, then applies DOMPurify to the whole
  inert tree. The same module supplies the delimiter scan. Sanitized trees
  are appended as fragments, never serialized and reparsed.
  Lifting prevents markdown emphasis and line breaks from corrupting formulae;
  stripped private-use sentinels cannot be forged. Reparsing scrubbed markup
  risks mutation XSS. KaTeX accessibility tags survive; navigation and style
  tags do not. Code restores raw delimiters, and malformed TeX renders in place.
- `ral-highlight.js` asks `highlight_ral` for core's classifications, builds
  text nodes and caches by exact source text. Marked, DOMPurify, KaTeX,
  three.js (for the armillary), and Chart.js, D3 and Mermaid (for live pages)
  are vendored verbatim under `vendor/`, with
  versions and hashes there; hand-written `.d.ts` files type the three.js slice
  in use, since `deno check` cannot read the minified build.
- `just ui` exports Rust bindings into ignored `ui/js/bindings/` and
  runs `deno check` on every platform where the recipe runs, including Linux.
  Exhaustive `never` switches catch unhandled Rust variants.
  Test workshops use canonical target paths: symlinked temp paths confuse grant
  comparisons, and host `/tmp` overlaps the guest scratch allowance.

## vm-image/ — build and packaging

Boot compatibility is checked by the image tools before bundling.

- `common.sh` is the skeleton both builders source: host-derived architecture
  (no override, no cross-building), mirror, podman and emulation check,
  staging, and lock-then-swap publication.
- `build-rootfs.sh` constructs the office rootfs in a native arm64 or amd64
  container: Ubuntu userland, document tools, ext4 and bounded-window zstd,
  with a checksum and package manifest. `vm-image/README.md` records the
  pipeline and remaining image questions.
- `build-boot.sh` builds static musl `ral-guest` and exarch, packages PID 1
  as `/init`, and writes kernel, initramfs and `boot-manifest.txt`.
  It refuses kernels without `CONFIG_SECCOMP_FILTER` or `CONFIG_NET_NS`.
  It keeps a persistent cargo cache and, under WSL, builds from an ext4 copy of
  a drvfs checkout.
- `build-tools/src/manifest.rs` owns `read`, `check` and `lines`.
  `media-manifest` compiles `boot_contract` and `proto_version` from their
  defining constants; `check-media` compares them. Present media without
  a readable manifest is refused; absent media is left to bundling.
- `synod/tauri.bundle.conf.json` runs `check-media` before building the
  bundle; platform configurations carry media and entitlements, and
  `tauri.bundle.windows.conf.json` stages `openvmm.exe`, its licence and `THIRDPARTY-OPENVMM`; `tauri.bundle.conf.json` carries `THIRDPARTY-SYNOD`, which `just synod::bundle` generates. `synod/gen/` is regenerated for the build target.
  The check and resource map are selected by `cargo tauri build --config`;
  keeping them in the bundle configuration prevents `tauri-build` from
  probing guest media during ordinary compilation.

## Verification boundary and related reading

The source describes behavior; a successful build alone does not witness a
machine boot.

- The macOS path has prior end-to-end exercise of a boot-time folder. The
  Windows OpenVMM backend awaits native acceptance on a standard account: a
  boot, virtio-fs metadata on NTFS, host-to-guest dials, the named-pipe
  console and job containment. Live folder sharing awaits native acceptance
  on both platforms, VZ's `setShare` on a running machine above all
  ([[decisions/261125_hot-shared-folders|hot-shared-folders]]).
  `vm-manager/examples/boot-smoke.rs` boots empty and exercises sharing with
  two to eight folders.
- The image README holds build instructions.
- [[map/exarch/agent|exarch / agent]], [[map/exarch/frontend|exarch / frontend]]
  and [[design/engine-protocol|engine-protocol]] locate the reusable guest
  engine, conversation bus and wire semantics.
- [[decisions/260730_boot-contract-is-versioned|boot-contract-is-versioned]],
  [[decisions/260730_session-disk-outlives-its-machine|session-disk-outlives-its-machine]]
  and [[decisions/260730_guest-console-outlives-stdout|guest-console-outlives-stdout]]
  record the media, disk and diagnostic laws.
