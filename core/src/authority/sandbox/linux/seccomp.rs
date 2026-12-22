//! The x86-64 and aarch64 seccomp deny-set compiles to BPF and names what it kills
//! for `diag`. It applies independently of the grant. `seccompiler` takes one
//! match action per filter; the kernel combines filters by the most severe result.
//!
//! x32 shares x86-64's audit architecture and needs its own syscall-number
//! check. `seccompiler`'s architecture check rejects `ia32` and `AArch32`.

#[cfg(seccomp)]
use crate::fact::FilterFailure;
#[cfg(seccomp)]
use crate::process::seccomp::Programs;

/// A syscall number paired with its diagnostic name.
#[derive(Clone, Copy, Debug)]
struct Syscall {
    nr: i64,
    name: &'static str,
}

impl Syscall {
    const fn new(nr: i64, name: &'static str) -> Self {
        Self { nr, name }
    }
}

/// Derive the syscall's number and diagnostic name from its libc identifier.
macro_rules! syscall {
    ($constant:ident) => {
        Syscall::new(libc::$constant, without_sys(stringify!($constant)))
    };
}

const fn without_sys(constant: &'static str) -> &'static str {
    assert!(
        matches!(constant.as_bytes(), [b'S', b'Y', b'S', b'_', _, ..]),
        "a syscall constant is spelled `SYS_<name>`"
    );
    constant.split_at("SYS_".len()).1
}

/// The asm-generic syscall number, needed on musl/aarch64.
#[cfg(all(target_arch = "aarch64", target_env = "musl"))]
const SYS_KEXEC_FILE_LOAD: i64 = 294;
#[cfg(not(all(target_arch = "aarch64", target_env = "musl")))]
const SYS_KEXEC_FILE_LOAD: i64 = libc::SYS_kexec_file_load;

#[allow(clippy::cast_sign_loss, reason = "a single positive flag bit")]
const CLONE_NEWUSER: u32 = libc::CLONE_NEWUSER as u32;
/// `0x5412` and `0x541C` on both x86-64 and aarch64.
#[allow(clippy::cast_possible_truncation, reason = "0x5412 fits a u32")]
const TIOCSTI: u32 = libc::TIOCSTI as u32;
#[allow(clippy::cast_possible_truncation, reason = "0x541C fits a u32")]
const TIOCLINUX: u32 = libc::TIOCLINUX as u32;

/// Compare the low `Dword`: the kernel reads these arguments as `int`.
enum Cond {
    /// `arg & mask != 0`
    FlagSet { arg: u8, mask: u32 },
    /// `arg == value`
    ArgEq { arg: u8, value: u32 },
    /// `arg ∉ values`
    ArgNotIn { arg: u8, values: &'static [u32] },
}

/// `Always` is seccompiler's empty chain; `Any` has one rule per conjunction.
enum When {
    Always,
    Any(&'static [&'static [Cond]]),
}

/// What a rule does to the syscalls it names. `Errno` holds a `libc::E*`
/// value; render casts it to the `u32` seccomp wants.
#[derive(Clone, Copy)]
enum Verdict {
    Kill(&'static str),
    Errno(i32),
}

/// Every syscall in `calls`, under `when`, gets `verdict`.
struct Rule {
    calls: &'static [Syscall],
    when: When,
    verdict: Verdict,
}

/// Static deny rules, independent of kernel probes.
const DENY_RULES: &[Rule] = &[
    Rule {
        calls: &[
            syscall!(SYS_ptrace),
            syscall!(SYS_process_vm_readv),
            syscall!(SYS_process_vm_writev),
            syscall!(SYS_pidfd_getfd),
            syscall!(SYS_process_madvise),
            syscall!(SYS_process_mrelease),
            syscall!(SYS_kcmp),
        ],
        when: When::Always,
        verdict: Verdict::Kill("These calls inspect or act on another process directly."),
    },
    Rule {
        calls: &[
            syscall!(SYS_perf_event_open),
            syscall!(SYS_bpf),
            #[cfg(target_arch = "x86_64")]
            syscall!(SYS_modify_ldt),
        ],
        when: When::Always,
        verdict: Verdict::Kill(
            "These calls reach kernel BPF, performance monitoring, or CPU descriptor state.",
        ),
    },
    Rule {
        calls: &[
            syscall!(SYS_kexec_load),
            Syscall::new(SYS_KEXEC_FILE_LOAD, "kexec_file_load"),
            syscall!(SYS_reboot),
            syscall!(SYS_swapon),
            syscall!(SYS_swapoff),
        ],
        when: When::Always,
        verdict: Verdict::Kill("These calls control system boot, shutdown, or swap."),
    },
    Rule {
        calls: &[
            syscall!(SYS_init_module),
            syscall!(SYS_finit_module),
            syscall!(SYS_delete_module),
        ],
        when: When::Always,
        verdict: Verdict::Kill("These calls load or unload kernel code."),
    },
    Rule {
        calls: &[
            syscall!(SYS_keyctl),
            syscall!(SYS_add_key),
            syscall!(SYS_request_key),
        ],
        when: When::Always,
        verdict: Verdict::Kill(
            "These calls reach keyring state that can be shared across processes.",
        ),
    },
    Rule {
        calls: &[syscall!(SYS_userfaultfd)],
        when: When::Always,
        verdict: Verdict::Kill("This call delegates handling of memory faults to userspace."),
    },
    Rule {
        calls: &[syscall!(SYS_open_by_handle_at)],
        when: When::Always,
        verdict: Verdict::Kill("This call opens a file by handle rather than by path."),
    },
    Rule {
        calls: &[
            syscall!(SYS_mount),
            syscall!(SYS_umount2),
            syscall!(SYS_pivot_root),
            syscall!(SYS_move_mount),
            syscall!(SYS_open_tree),
            syscall!(SYS_fsopen),
            syscall!(SYS_fsmount),
            syscall!(SYS_fsconfig),
            syscall!(SYS_fspick),
            syscall!(SYS_mount_setattr),
        ],
        when: When::Always,
        verdict: Verdict::Kill("These calls manipulate mounts and how filesystem paths resolve."),
    },
    Rule {
        calls: &[syscall!(SYS_unshare), syscall!(SYS_clone)],
        when: When::Any(&[&[Cond::FlagSet {
            arg: 0,
            mask: CLONE_NEWUSER,
        }]]),
        // A user namespace is root over a fresh mount tree: a container inside the
        // grant, which the envelope forbids.
        verdict: Verdict::Errno(libc::EPERM),
    },
    Rule {
        calls: &[syscall!(SYS_setns)],
        when: When::Always,
        // Joining another namespace is leaving this one.
        verdict: Verdict::Errno(libc::EPERM),
    },
    Rule {
        calls: &[syscall!(SYS_clone3)],
        when: When::Always,
        // Its flags live in a struct seccomp cannot read; ENOSYS makes glibc and Rust
        // std fall back to `clone`, which the rule above inspects (Docker's default
        // profile does the same).
        verdict: Verdict::Errno(libc::ENOSYS),
    },
    Rule {
        calls: &[syscall!(SYS_ioctl)],
        when: When::Any(&[
            &[Cond::ArgEq {
                arg: 1,
                value: TIOCSTI,
            }],
            &[Cond::ArgEq {
                arg: 1,
                value: TIOCLINUX,
            }],
        ]),
        // Terminal input injection (CVE-2017-5226); `--new-session` closes it, and this
        // is the seccomp half the namespace ADR deferred to the terminal trampoline,
        // independent of it.
        verdict: Verdict::Errno(libc::EPERM),
    },
    Rule {
        calls: &[syscall!(SYS_socket)],
        when: When::Any(&[
            &[Cond::ArgNotIn {
                arg: 0,
                values: &[
                    libc::AF_UNIX.cast_unsigned(),
                    libc::AF_INET.cast_unsigned(),
                    libc::AF_INET6.cast_unsigned(),
                    libc::AF_NETLINK.cast_unsigned(),
                ],
            }],
            &[
                Cond::ArgEq {
                    arg: 0,
                    value: libc::AF_NETLINK.cast_unsigned(),
                },
                Cond::ArgNotIn {
                    arg: 2,
                    values: &[libc::NETLINK_ROUTE.cast_unsigned()],
                },
            ],
        ]),
        // No grant models these families: VSOCK reaches a hypervisor's host, netlink
        // beyond routing reaches audit, device events and every socket's diagnostics,
        // and the rest is hardware or kernel surface.
        verdict: Verdict::Errno(libc::EPERM),
    },
    Rule {
        calls: &[syscall!(SYS_socketpair)],
        when: When::Any(&[&[Cond::ArgNotIn {
            arg: 0,
            values: &[libc::AF_UNIX.cast_unsigned()],
        }]]),
        // A pair outside the Unix family is that family's kernel surface.
        verdict: Verdict::Errno(libc::EPERM),
    },
    Rule {
        calls: &[
            syscall!(SYS_io_uring_setup),
            syscall!(SYS_io_uring_enter),
            syscall!(SYS_io_uring_register),
        ],
        when: When::Always,
        // Creates and connects sockets with no syscall this filter sees.
        verdict: Verdict::Errno(libc::EPERM),
    },
];

const fn check(rules: &[Rule]) {
    let mut i = 0;
    while i < rules.len() {
        let rule = &rules[i];
        let mut j = 0;
        while j < rule.calls.len() {
            let mut k = i;
            while k < rules.len() {
                let mut l = if k == i { j + 1 } else { 0 };
                while l < rules[k].calls.len() {
                    assert!(
                        rule.calls[j].nr != rules[k].calls[l].nr,
                        "a syscall is named twice in the deny-set"
                    );
                    l += 1;
                }
                k += 1;
            }
            j += 1;
        }
        if let When::Any(alternatives) = &rule.when {
            assert!(!alternatives.is_empty(), "a rule needs an alternative");
            let mut j = 0;
            while j < alternatives.len() {
                let conjunction = alternatives[j];
                assert!(!conjunction.is_empty(), "a conjunction needs a condition");
                let mut k = 0;
                while k < conjunction.len() {
                    if let Cond::ArgNotIn { values, .. } = &conjunction[k] {
                        assert!(!values.is_empty(), "ArgNotIn needs a value");
                    }
                    k += 1;
                }
                j += 1;
            }
        }
        i += 1;
    }
}

const _: () = check(DENY_RULES);

/// One diagnostic line per rule that kills, naming its calls and reason.
#[cfg(seccomp)]
pub(crate) fn killed() -> impl Iterator<Item = String> {
    DENY_RULES.iter().filter_map(|rule| {
        let Verdict::Kill(reason) = rule.verdict else {
            return None;
        };
        let calls = rule
            .calls
            .iter()
            .map(|call| crate::text::code(call.name))
            .collect::<Vec<_>>()
            .join(", ");
        Some(format!("{calls}: {reason}"))
    })
}

#[cfg(test)]
pub(crate) use probe::in_child;
#[cfg(all(test, seccomp))]
use probe::status_of;

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod probe {
    use std::io;
    use std::os::unix::process::CommandExt;

    /// The end of a forked child that runs `pre` and execs `/bin/true`.
    pub(super) fn status_of(
        pre: impl FnMut() -> io::Result<()> + Send + Sync + 'static,
    ) -> io::Result<std::process::ExitStatus> {
        let mut command = std::process::Command::new("/bin/true");
        // SAFETY: callers use only fork-safe operations in `pre`.
        unsafe { command.pre_exec(pre) };
        command.spawn()?.wait()
    }

    /// Runs `pre` in a forked child before it execs `/bin/true`.
    pub(crate) fn in_child(
        pre: impl FnMut() -> io::Result<()> + Send + Sync + 'static,
    ) -> io::Result<()> {
        let status = status_of(pre)?;
        assert!(
            status.success(),
            "the seccomp probe's /bin/true failed: {status}"
        );
        Ok(())
    }
}

#[cfg(seccomp)]
fn compile_failure(e: &seccompiler::BackendError) -> FilterFailure {
    FilterFailure::Compile(e.to_string())
}

#[cfg(seccomp)]
impl Cond {
    fn compile(&self) -> Result<Vec<seccompiler::SeccompCondition>, FilterFailure> {
        use seccompiler::{SeccompCmpArgLen::Dword, SeccompCmpOp, SeccompCondition};
        match *self {
            Self::FlagSet { arg, mask } => SeccompCondition::new(
                arg,
                Dword,
                SeccompCmpOp::MaskedEq(u64::from(mask)),
                u64::from(mask),
            )
            .map(|condition| vec![condition])
            .map_err(|e| compile_failure(&e)),
            Self::ArgEq { arg, value } => {
                SeccompCondition::new(arg, Dword, SeccompCmpOp::Eq, u64::from(value))
                    .map(|condition| vec![condition])
                    .map_err(|e| compile_failure(&e))
            }
            Self::ArgNotIn { arg, values } => values
                .iter()
                .map(|&value| SeccompCondition::new(arg, Dword, SeccompCmpOp::Ne, u64::from(value)))
                .collect::<Result<_, _>>()
                .map_err(|e| compile_failure(&e)),
        }
    }
}

#[cfg(seccomp)]
impl When {
    fn compile(&self) -> Result<Vec<seccompiler::SeccompRule>, FilterFailure> {
        match self {
            Self::Always => Ok(Vec::new()),
            Self::Any(alternatives) => alternatives
                .iter()
                .map(|conjunction| {
                    let conditions = conjunction
                        .iter()
                        .map(Cond::compile)
                        .collect::<Result<Vec<_>, _>>()?
                        .into_iter()
                        .flatten()
                        .collect();
                    seccompiler::SeccompRule::new(conditions).map_err(|e| compile_failure(&e))
                })
                .collect(),
        }
    }
}

#[cfg(seccomp)]
impl Verdict {
    fn action(self) -> seccompiler::SeccompAction {
        match self {
            Self::Kill(_) => seccompiler::SeccompAction::KillThread,
            #[allow(
                clippy::cast_sign_loss,
                reason = "libc errno constants are small positive values"
            )]
            Self::Errno(code) => seccompiler::SeccompAction::Errno(code as u32),
        }
    }
}

/// One program per distinct filter action, with an x32 guard on x86-64.
#[cfg(seccomp)]
pub(crate) fn confinement_programs() -> Result<&'static Programs, FilterFailure> {
    static PROGRAMS: std::sync::OnceLock<Programs> = std::sync::OnceLock::new();
    if let Some(programs) = PROGRAMS.get() {
        return Ok(programs);
    }
    let compiled = compile(DENY_RULES)?;
    Ok(PROGRAMS.get_or_init(|| compiled))
}

#[cfg(seccomp)]
fn compile(rules: &[Rule]) -> Result<Programs, FilterFailure> {
    let arch = seccompiler::TargetArch::try_from(std::env::consts::ARCH).map_err(|e| {
        FilterFailure::Arch {
            architecture: std::env::consts::ARCH.into(),
            detail: e.to_string(),
        }
    })?;

    use std::collections::BTreeMap;
    let mut grouped = BTreeMap::new();
    for rule in rules {
        let action = rule.verdict.action();
        let (_, rules) = grouped
            .entry(u32::from(action.clone()))
            .or_insert_with(|| (action, BTreeMap::new()));
        for call in rule.calls {
            rules.insert(call.nr, rule.when.compile()?);
        }
    }

    let programs = grouped.into_values().map(|(action, rules)| {
        seccompiler::SeccompFilter::new(rules, seccompiler::SeccompAction::Allow, action, arch)
            .and_then(seccompiler::BpfProgram::try_from)
            .map_err(|e| compile_failure(&e))
    });
    #[cfg(target_arch = "x86_64")]
    let programs = programs.chain(std::iter::once(Ok(x32_guard_program().to_vec())));
    programs.collect::<Result<_, _>>().map(Programs::new)
}

/// Check the architecture here too: the kernel evaluates filters independently.
#[cfg(target_arch = "x86_64")]
fn x32_guard_program() -> [seccompiler::sock_filter; 7] {
    use seccompiler::sock_filter;
    const LD_W_ABS: u16 = 0x20; // BPF_LD | BPF_W | BPF_ABS
    const JEQ_K: u16 = 0x15; // BPF_JMP | BPF_JEQ | BPF_K
    const JGE_K: u16 = 0x35; // BPF_JMP | BPF_JGE | BPF_K
    const RET_K: u16 = 0x06; // BPF_RET | BPF_K
    // Offsets into the kernel's seccomp_data struct.
    const NR_OFFSET: u32 = 0;
    const ARCH_OFFSET: u32 = 4;
    const AUDIT_ARCH_X86_64: u32 = 0xC000_003E;
    const X32_SYSCALL_BIT: u32 = 0x4000_0000;
    [
        sock_filter {
            code: LD_W_ABS,
            jt: 0,
            jf: 0,
            k: ARCH_OFFSET,
        },
        sock_filter {
            code: JEQ_K,
            jt: 1,
            jf: 0,
            k: AUDIT_ARCH_X86_64,
        },
        sock_filter {
            code: RET_K,
            jt: 0,
            jf: 0,
            k: libc::SECCOMP_RET_KILL_THREAD,
        },
        sock_filter {
            code: LD_W_ABS,
            jt: 0,
            jf: 0,
            k: NR_OFFSET,
        },
        sock_filter {
            code: JGE_K,
            jt: 0,
            jf: 1,
            k: X32_SYSCALL_BIT,
        },
        sock_filter {
            code: RET_K,
            jt: 0,
            jf: 0,
            k: libc::SECCOMP_RET_KILL_THREAD,
        },
        sock_filter {
            code: RET_K,
            jt: 0,
            jf: 0,
            k: libc::SECCOMP_RET_ALLOW,
        },
    ]
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
