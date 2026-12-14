---
verified_at_commit: 5068104a
verified_at_date: 2026-12-14
anchors: [Shown::of, Binds::open, bwrap_argv, bwrap_command, Layer, DenyMask, HostEnvelope, Envelope::of_process, render_dev, GpuNodes, cgroup_tree, Landlocked, payload_pids]
---

# The Linux envelope

**On Linux each confined command runs in a per-command bwrap envelope that binds only objects ral opened, describes itself rather than the host, and refuses a launch whose names have moved.** The envelope is the child's whole world on every projection, whatever the grant restricts. Handing the child its warrant is [[internals/confined-launch|confined-launch]]; the exec layer is [[internals/exec-judgment|exec-judgment]]; the denies are [[internals/holding-a-deny|holding-a-deny]].

## Plan: what the envelope shows

**`Shown::of` plans the view from the rendered projection before anything is opened,** so the Landlock ruleset can be built against the same plan.

- **The read region.** Every read scope of the fs projection, run places and live support among them, written prefixes included, plus every write prefix: each frozen object at its real name and at the name it was granted by, less what another bind already shows. Binds are ordered read-only before writable and by name, so a parent precedes its children and a writable prefix inside a read-only one wins.
- **Under an unrestricted fs** the plan is `--dev-bind / /` and a fresh `/proc` over it; there is no deny to read.
- **Each deny is read once** into its mask ([[invariants/a-deny-is-read-once|a-deny-is-read-once]]); a name that does not exist gets none ([[invariants/a-sandbox-never-creates-a-host-name|a-sandbox-never-creates-a-host-name]]). Each directory that holds a deny in place is planned as a spine bind ([[invariants/a-denys-ancestors-cannot-move|a-denys-ancestors-cannot-move]]).
- **Missing objects are dropped, changed ones refused.** An absent object drops its binds. A system default this user may not reach drops too: the projection marks which reads the baseline supplied (`FsLists::tolerated`). A name that now reaches another object refuses the launch and says which.

## Bind: by handle, in layer order

**`Binds::open` opens every object once, without following a symlink, and lends a copy per bind;** `bwrap_argv` renders `--ro-bind-fd` and `--bind-fd` from the same vector ([[decisions/261006_the-envelope-mounts-by-handle|the-envelope-mounts-by-handle]]). A symlink anywhere on a frozen allowance's path refuses the launch, naming it. Under a restricted fs the argv is laid out so that the last mount wins where it should:

1. a `--tmpfs /tmp`, and for a cwd the grant does not cover an empty `0555` stand-in, before the binds, which may hide it;
2. `Layer::Shown`, the read region;
3. `Layer::Spine`, after the binds it pins and before every mask: a bind shows the host's tree, so a pin laid later would bury the mounts above it;
4. `--proc /proc`, then `/dev` (by hand where the host refuses `--dev`, below), then the GPU nodes;
5. `Layer::Over`, the cgroup tree and the two pinned binaries, read-only over everything ([[invariants/the-envelope-binary-is-pinned-at-boot|the-envelope-binary-is-pinned-at-boot]]);
6. the deny masks, at every name a bind shows each denied path, then one `--add-seccomp-fd` per seccomp program.

A deny that would hide `/proc`, through which bwrap execs the trampoline, is refused, as is a working directory at or beneath a deny, which no mask lets bwrap enter. A bwrap that builds no envelope refuses every confined launch in its own words.

## Describe: the envelope, not the host

**A pseudo-filesystem inside the envelope must describe the envelope; one that cannot is a host bind like any other, present only where something needs it** ([[decisions/260906_the-envelope-is-a-process-namespace|the-envelope-is-a-process-namespace]]).

- **Namespaces.** Every projection gets its own ipc and uts namespaces. Wherever the host can build them it also gets a pid namespace with a fresh `/proc`, so the child sees and can signal nothing of the host, and a cgroup namespace. ``net: `offline`` adds `--unshare-net`.
- **Environment.** Under a restrictive grant no loader variable reaches the child ([[invariants/no-loader-variable-reaches-a-confined-child|no-loader-variable-reaches-a-confined-child]]).
- **Working directory.** The context's absolute cwd goes in as `--chdir`; a narrower grant still runs commands, and a relative write in a stand-in is refused.
- **`/sys`** describes the host, so the Linux baseline narrows it to what sizes a program (`devices/system/cpu`, `kernel/mm/transparent_hugepage`); a grant that wants the rest reads `/sys` by name.
- **`/sys/fs/cgroup`** is re-rooted on ral's own cgroup, the namespace's root (`cgroup_tree`), since under the namespace `/proc/self/cgroup` reads `0::/` and a runtime joining that to the host's tree reads the root's limits. Where the host builds no cgroup namespace the host's tree is true and is bound as it is. The tree is read-only, which stops a move but not a birth into a writable cgroup; only the seccomp deny-set closes that, on x86-64 and aarch64 ([[decisions/260906_seccomp-is-a-typed-deny-set|seccomp-is-a-typed-deny-set]]).
- **The GPU is shown or masked by name** (`GpuNodes::discover`, at each launch, since `nvidia-uvm` appears on a host's first CUDA call). A frame that leaves it on and fs restricted shows the render nodes (never `card*`), NVIDIA's, AMD's `kfd` and WSL's `dxg`, with the sysfs a driver discovers them by; withheld over an unrestricted fs, `/dev/dri` is emptied and the other nodes made unopenable. These are bound by name, the one exception to mounting by handle: `/dev` and `/sys` are kernel-owned trees no unprivileged process renames into. No Landlock right governs a device, so the mounts alone decide.

## Where the host refuses a mount

**Some hosts refuse bwrap a mount it needs. The envelope then builds the same result by hand, or states what it cannot build.** `HostEnvelope` learns each with one probe spawn per process, in `Envelope::of_process`, from the boot pins.

- **A fresh devpts.** A rootless container's mount layer refuses it, so `--dev` fails; `render_dev` lays out the same shape by hand: a tmpfs, the device nodes bound in and a fresh `/dev/shm`, with no devpts. The child keeps the terminals it inherits as descriptors and allocates none, since the host's devpts is shared and any view of it leaks host terminals.
- **A fresh procfs.** A runtime that masks `/proc` makes the kernel refuse the procfs a pid namespace needs; `--unshare-pid` is emitted only where the table can be hidden.
- **What cannot be rebuilt is stated, not refused:** neither is a restriction a grant names, so the launch runs and the child sees the container's own process table ([[design/sandbox-limits|sandbox-limits]]). Such hosts also refuse the read-only rebind of their locked `/etc/hosts` and `/etc/resolv.conf`, by descriptor as by name, so no restricted envelope launches there.
- **The render takes the probed host as data,** so the argv tests assert both shapes from literals.

## Enter: Landlock and seccomp inside the envelope

**The payload is ral's own trampoline, which enters the Landlock ruleset the parent built and only then runs the program;** the order is forced, since a domain handling any fs right forbids the `mount(2)` bwrap opens with.

- **The parent builds one ruleset** against the `Shown` it already planned, opening every admission without following a symlink, and lends its descriptor in the warrant. It handles `Execute` where exec is restricted ([[internals/exec-judgment|exec-judgment]]) and `RESOLVE_UNIX` from ABI 9, admitting only stated writes ([[invariants/a-unix-socket-needs-a-stated-write|a-unix-socket-needs-a-stated-write]]). The trampoline adds `REFER` on the envelope's own root before entering, because handling any fs right otherwise forbids cross-directory hard links, which cargo needs.
- **From ABI 6 the domain also scopes** abstract Unix sockets and signals to the envelope, so a child can signal no outside process even where no pid namespace could be built.
- **seccomp** is one typed deny-set compiled to a program per verdict, stacked by bwrap, on x86-64 and aarch64; it kills the mount family and refuses user-namespace creation.
- **An exec restriction is refused** on a kernel without Landlock; a grant that restricts no exec runs with no ruleset.

## Report: what the envelope says of the launch

- **Refusals are worded from the envelope's own stderr.** bwrap writes to an anonymous diagnostics file the parent reads once, at most 4096 bytes from offset zero, when the report ends before the trampoline speaks; the payload's stderr is separate.
- **A deny line names a host pid,** which no process inside the pid namespace can name. So a confined start claims the processes beneath the envelope, read from the host's `/proc/<pid>/task/*/children` once the trampoline has said `started` (`payload_pids`); the monitor, which no deny-set confines, is not claimed, and a program dead within microseconds goes unclaimed ([[internals/an-external-end-to-end|an-external-end-to-end]]).
- **The report is final once bwrap is reaped.** bwrap is reaped only after the supervisor: the monitor and pid 1 close their extra descriptors, the supervisor's writer closes in the kernel's `exit_files` before `exit_notify`, a dying namespace init reaps every member before it is reaped, and without a pid namespace the monitor waits for the supervisor. A writer still open is a stray close-on-exec copy that a concurrent fork in ral took between `issue` and `Report::forked`, in a child not yet at its `execve`; it never writes. So the reaper reads what is buffered as all that was told, without waiting ([[invariants/the-ending-is-amended-where-it-is-reaped|the-ending-is-amended-where-it-is-reaped]]).
- **The group handover and the first word** are [[internals/confined-launch|confined-launch]]'s.

## Pinned by

`linux/tests/render.rs`: `every_bind_is_a_handle_by_slot_in_layer_order`, `a_bind_is_opened_for_each_name_no_other_bind_shows`, `a_write_through_a_link_is_masked_at_both_its_names`, `a_host_that_refuses_dev_gets_the_same_shape_by_hand`, `a_restricted_envelope_shows_the_gpu_only_where_left_on`, `sys_is_narrowed_to_what_sizes_a_program_and_the_cgroup_tree_is_the_payloads`; spawning (`linux/tests/spawn.rs`): `a_confined_program_reads_its_own_cgroup_and_none_of_the_hosts_interfaces`, `the_by_hand_dev_reaches_no_host_terminal`.

See also [[map/core/sandbox|sandbox]], [[design/two-enforcers|two-enforcers]].
