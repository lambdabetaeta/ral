# The guest machine

**Synod runs the shell in a guest machine that the host boots from versioned media, shares folders into while it runs, lets out only through a host `CONNECT` gate, and leaves behind only named, bounded, swept files.** The machine is the outer ceiling and the [[design/grant|grant]] the inner one. Crates: [[map/vm|vm]]; inside the guest: [[internals/the-guest|the-guest]]; why synod is its own product: [[decisions/260721_synod-is-a-second-product|synod-is-a-second-product]].

## Why a machine

- A grant narrows what a program may ask the host kernel ([[design/two-enforcers|two-enforcers]]); a machine gives the program a kernel of its own. What an agent's commands can reach is then fixed by the machine's mounts, its one unprivileged uid and its network, whatever the commands do. No list of programs adds to that: the office ceiling names none, and the engine installs Ubuntu's packages by name ([[decisions/261224_a-guest-install-is-the-engines|a-guest-install-is-the-engines]]). This is the shipped form of the reimplementation-strength isolation that [[related/gvisor|gvisor]] reaches with a userspace kernel.
- Synod always runs in a machine; exarch runs in one on request. Both drive the same host harness.
- Only real machines exist: Virtualization.framework on macOS arm64, and an unprivileged OpenVMM on the Windows Hypervisor Platform on Windows x86_64 ([[decisions/261124_windows-runs-openvmm|windows-runs-openvmm]]). A host with neither refuses; nothing is emulated and nothing weaker is substituted.

## The boot contract

- **Media.** A kernel, an initramfs whose `/init` is `ral-guest`, and a read-only ext4 rootfs of one flavour: office for synod, dev for the exarch products. Media is located without being read: in a macOS bundle, beside the installed executable, then in the checkout that built the running binary. An installed rootfs ships compressed with its checksum and is inflated once into a cache, which every start marks, and from which a start removes the images that nobody has asked for in 30 days ([[invariants/a-boot-image-is-published-only-verified|a-boot-image-is-published-only-verified]]).
- **The kernel command line is the whole session configuration.** Its `ral.` words carry the control port, the host's clock (the guest has none it can trust) and the engine path; never a folder. One function writes the words and one reads them, and the guest refuses an unknown or valueless `ral.` key: a setting the guest cannot interpret is authority nobody granted.
- **Skew is caught when packaging, never at boot** ([[invariants/boot-media-skew-fails-packaging|boot-media-skew-fails-packaging]]).
- **One size.** `SIZE` is 4 vCPUs (clamped to the host's) and 6144 MiB. The rootfs is attached read-only; the session disk, a sparse raw file of `SESSION_BYTES` (8 GiB), is formatted by the guest on every boot as the upper layer of an overlay root. Nothing the guest writes outlives the machine except inside a shared folder.
- **Connections.** The guest dials the host's control port, and its net port once for each tunnel; the host dials the guest's factory port for each further engine, its mounts port for folder requests, and its init port to reap an engine or halt the machine. A boot yields a machine only once the control connection is accepted within `BOOT_TIMEOUT` (60 s); otherwise it refuses, quoting the guest's console.
- **Guest paths follow POSIX on every host** ([[invariants/a-remote-path-is-spelled-by-its-machine|a-remote-path-is-spelled-by-its-machine]]).

## Folders

- The machine boots with none. Each folder is exposed on the host and mounted at `/work/<name>` while the machine runs, at most `MAX_FOLDERS` (8) at once; `/work` itself is a read-only directory of mountpoints.
- A withdrawal is certified by the guest's non-lazy unmount before the host takes the folder away, and a change that cannot be confirmed ends the machine: [[decisions/261125_hot-shared-folders|hot-shared-folders]], [[invariants/shared-folders-are-disjoint|shared-folders-are-disjoint]], [[invariants/an-unconfirmed-sharing-change-ends-the-machine|an-unconfirmed-sharing-change-ends-the-machine]].
- **What belongs in no folder is handed over, not shared.** The file is read inside the machine with the agent's own rights and crosses whole as an enquiry ([[design/engine-protocol|engine-protocol]]). The exarchate judges its name and its size, keeps it beside its log, and writes the row that an app's Save stands on. So the agent never writes on the host's disk, and there is no mount and no list to refresh. Once the machine is gone the agent cannot read again what it gave.

## Network

- The machine has no network adapter. The guest's one interface is loopback, where PID 1 carries each connection to the proxy's port over a vsock stream to the host, which tunnels only a vetted `CONNECT` ([[design/egress|egress]], [[invariants/the-guest-reaches-only-vetted-public-addresses|the-guest-reaches-only-vetted-public-addresses]]).

## What the host leaves behind

**Everything the machine layer leaves on the host is leased or aged, named by shape, removed with bounded retry, and swept at the next start.**

- A cleanup failure is reported once on stderr, never raised as a machine failure: teardown runs in a destructor, where an error has no caller, and a stale file must never read as a claim about the user's work.
- **The session directory** `<epoch>-<pid>-<suffix>` lies in the app's own `machines` folder in its state directory (`App::machines`), which every grant that restricts files denies ([[invariants/the-agent-cannot-reach-what-shapes-its-authority|the-agent-cannot-reach-what-shapes-its-authority]]), and is private from creation (mode `0700`; a protected DACL on Windows). It holds a `lease` file locked exclusively for the machine's life, `session.img`, OpenVMM's `AF_UNIX` sockets on Windows, and the idle share on macOS, where no socket has a path. `Vz::new` tells Time Machine to skip `machines`, since a disk may grow to 8 GiB.
- **Removal** of the disk retries every `REMOVE_PULSE` (100 ms) for `REMOVE_GRACE` (2 s), always attempting at least once; a disk that will not go is named on stderr with its size and its fate.
- **The sweep** runs when a backend is constructed, the one moment it owns no session. It admits only directories of that exact shape older than `ORPHAN_AGE` (1 h), with age read from the epoch in the name, which the creating process wrote, never from a modification time, which is whatever the filesystem last did. It skips links and reparse points, requires the lease's exclusive lock, so a live sibling machine is untouched, and deletes only recognised contents; a directory holding anything else stays.
- **The guest's console** (OpenVMM) is teed to stdout, to a log and to a ring of the last `RETAINED_LINES` (6) lines of at most `LINE_LIMIT` (512) characters; a failing stdout drops only its own sink. The log, in the user's local application data, holds at most `LOG_LIMIT` (256 KiB) and keeps the head, because a boot explains itself at its beginning; it says where it stopped. OpenVMM's stderr is a sibling log under the same rules.
- **A failed boot quotes the ring and names the log**, oldest line first; it says so when the guest said nothing, and says so when no console could be opened. A refusal keeps both logs, since it named them for a reader still to come; a clean stop discards them. Logs older than `LOG_LIFETIME` (24 h) are swept by name whenever a log is opened.
- The macOS backend sends the console to stdout and keeps no copy, and its refusals say so.
