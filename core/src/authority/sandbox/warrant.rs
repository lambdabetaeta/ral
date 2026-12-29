//! The confined re-exec reads its confinement and program from an immutable
//! warrant parcel.
//!
//! The re-exec's argv starts with `ral --warrant <w> <r>`: the warrant's
//! slot, then the report socket's ([`crate::process::report`]). A bwrap
//! launch appends three payload stream slots; the trampoline installs them
//! before sweeping inherited descriptors. Guest trampolines inherit stdio.
//! The warrant itself is one [`Warrant`] as JSON, read strictly.

mod handoff;
mod trampoline;

pub(super) use handoff::{FdPlan, FdSlot, Slots, parcel, parcel_io};
pub(crate) use trampoline::serve_warrant;

use super::launch::ProgramImage;
#[cfg(target_os = "linux")]
use super::linux::landlock::Landlocked;
use crate::data::datum::Datum;
use crate::data::json::{from_datum_slice, to_datum_vec};
use crate::fact::{HandoffField, LaunchFailure, ParcelRole, WarrantFailure};
#[cfg(target_os = "linux")]
use crate::process::Ownership;
use handoff::{close_inherited, unwritable};
use std::borrow::Cow;
use std::ffi::OsString;
use std::io::Read;
use std::os::fd::OwnedFd;

/// Under macOS's default socket-buffer ceiling, far above either OS's `ARG_MAX`.
const CAP: usize = 8 << 20;

/// macOS: the Seatbelt profile the launch compiled.
#[cfg(target_os = "macos")]
#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub(super) struct KernelPolicy(pub(super) String);

/// Linux: the Landlock ruleset the launch promised, at the slot it names,
/// or none.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub(super) struct KernelPolicy(pub(super) Option<Landlocked>);

#[cfg(target_os = "macos")]
impl KernelPolicy {
    fn enter(&self, keep: FdSlot) -> Result<(), LaunchFailure> {
        close_inherited(keep)?;
        super::macos::apply_profile(&self.0).map_err(LaunchFailure::Seatbelt)
    }
}

#[cfg(target_os = "linux")]
impl KernelPolicy {
    fn enter(&self, keep: FdSlot) -> Result<(), LaunchFailure> {
        self.0
            .as_ref()
            .map_or(Ok(()), Landlocked::enter)
            .map_err(LaunchFailure::Ruleset)?;
        close_inherited(keep)
    }
}

/// The confinement, and the image to run inside it.
#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub(super) struct Warrant {
    confinement: KernelPolicy,
    #[cfg(target_os = "linux")]
    ownership: Ownership,
    image: ProgramImage,
    args: Vec<String>,
    env: Vec<(OsString, OsString)>,
}

/// A received warrant exposes the program only after entering confinement.
pub(super) struct Confined {
    #[cfg(target_os = "linux")]
    ownership: Ownership,
    image: ProgramImage,
    args: Vec<String>,
}

impl Warrant {
    pub(super) fn new(
        confinement: KernelPolicy,
        #[cfg(target_os = "linux")] ownership: Ownership,
        image: &ProgramImage,
        args: &[Cow<'_, str>],
        env: Vec<(OsString, OsString)>,
    ) -> Self {
        Self {
            confinement,
            #[cfg(target_os = "linux")]
            ownership,
            image: image.clone(),
            args: args.iter().map(ToString::to_string).collect(),
            env,
        }
    }

    /// This warrant, parcelled for a [`FdPlan`].
    pub(super) fn parcel(self) -> Result<OwnedFd, LaunchFailure> {
        let bytes = to_datum_vec(self);
        within_cap(&bytes).map_err(LaunchFailure::Warrant)?;
        parcel("ral-warrant", &bytes, &ParcelRole::Warrant).map_err(LaunchFailure::Parcel)
    }

    /// Decode and enter confinement before returning the program and taking on its
    /// environment. Sweep inherited descriptors above stderr, keeping the report.
    pub(super) fn confine(slots: Slots) -> Result<Confined, LaunchFailure> {
        let Self {
            confinement,
            #[cfg(target_os = "linux")]
            ownership,
            image,
            args,
            env,
        } = Self::receive(slots.warrant).map_err(LaunchFailure::Warrant)?;
        #[cfg(target_os = "linux")]
        slots.install_streams().map_err(LaunchFailure::Warrant)?;
        trampoline::take_terminal()?;
        confinement.enter(slots.report)?;
        for (name, value) in env {
            // SAFETY: the warrant role has one thread.
            unsafe { std::env::set_var(name, value) };
        }
        Ok(Confined {
            #[cfg(target_os = "linux")]
            ownership,
            image,
            args,
        })
    }

    /// The warrant the launch left at `at`, which this takes and closes.
    fn receive(at: FdSlot) -> Result<Self, WarrantFailure> {
        let fd = at.take().ok_or_else(|| WarrantFailure::MissingDescriptor {
            field: HandoffField::Warrant,
            fd: at.fd(),
        })?;
        Self::unparcel(fd)
    }

    fn unparcel(fd: OwnedFd) -> Result<Self, WarrantFailure> {
        unwritable(&fd)?;
        let mut bytes = Vec::new();
        std::fs::File::from(fd)
            .take((CAP + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|e| WarrantFailure::Read(Box::new(crate::io::failure(&e))))?;
        Self::decode(&bytes)
    }

    fn decode(bytes: &[u8]) -> Result<Self, WarrantFailure> {
        within_cap(bytes)?;
        let warrant: Self = from_datum_slice(bytes).map_err(WarrantFailure::Decode)?;
        match &warrant.image {
            ProgramImage::Tool(tool) if crate::uutils::bundled_name(tool.as_ref()).is_none() => {
                Err(WarrantFailure::UnknownBundledTool(tool.clone()))
            }
            _ => Ok(warrant),
        }
    }
}

fn within_cap(bytes: &[u8]) -> Result<(), WarrantFailure> {
    if bytes.len() > CAP {
        return Err(WarrantFailure::Size {
            actual: bytes.len().into(),
            limit: CAP.into(),
        });
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::data::FOValue;
    use crate::data::datum::tag;
    use crate::fact::{
        ActualValue, DecodeCause, DecodeFailure, Expected, JsonInputFailure, LexicalPathFailure,
    };
    use std::ffi::{OsStr, OsString};
    use std::os::unix::ffi::{OsStrExt, OsStringExt};

    fn confinement() -> KernelPolicy {
        #[cfg(target_os = "macos")]
        return KernelPolicy("(version 1)\n(deny default)".into());
        #[cfg(target_os = "linux")]
        KernelPolicy(Some(Landlocked {
            refer_root: true,
            at: FdSlot::parse("101", HandoffField::Report).expect("a slot"),
        }))
    }

    fn warrant(image: ProgramImage, args: &[&str]) -> Warrant {
        Warrant {
            confinement: confinement(),
            #[cfg(target_os = "linux")]
            ownership: Ownership::Kept,
            image,
            args: args.iter().map(ToString::to_string).collect(),
            env: vec![(OsString::from("NAME"), OsString::from_vec(b"\xff".to_vec()))],
        }
    }

    fn file(real: &[u8], arg0: &[u8], args: &[&str]) -> Warrant {
        let real = crate::path::RealPath::unwalked_for_test(OsStr::from_bytes(real));
        let arg0 = OsStr::from_bytes(arg0).into();
        warrant(ProgramImage::File { real, arg0 }, args)
    }

    /// `/bin/sh`'s warrant with `value` at `path`.
    fn forged(path: &[&str], value: FOValue) -> Result<Warrant, WarrantFailure> {
        fn put(at: &mut FOValue, path: &[&str], value: FOValue) {
            let Some((key, rest)) = path.split_first() else {
                *at = value;
                return;
            };
            match at {
                FOValue::Map { entries } => {
                    let entry = entries.iter_mut().find(|(k, _)| k == key);
                    put(&mut entry.expect("a field").1, rest, value);
                }
                FOValue::Variant { payload, .. } => {
                    put(payload.as_deref_mut().expect("a payload"), path, value);
                }
                _ => panic!("no field {key}"),
            }
        }
        let mut encoded = file(b"/bin/sh", b"sh", &["-c"]).encode();
        put(&mut encoded, path, value);
        Warrant::decode(&to_datum_vec(encoded))
    }

    fn refused(path: &str, cause: DecodeCause) -> Result<Warrant, WarrantFailure> {
        Err(WarrantFailure::Decode(JsonInputFailure::Decode(
            DecodeFailure {
                path: crate::test_helper::steps(path),
                cause: Box::new(cause),
            },
        )))
    }

    #[test]
    fn a_warrant_round_trips_bytes_that_are_not_utf8_and_arguments_of_any_shape() {
        let warrant = file(
            b"/opt/\xffbin/tool",
            b"tools/\xfeb",
            &["-c", "echo a  b\nc", "", "\u{1}é\"\\"],
        );
        let bytes = to_datum_vec(warrant.clone());
        assert_eq!(Warrant::decode(&bytes), Ok(warrant));
    }

    #[test]
    fn every_bundled_name_and_no_other_is_accepted() {
        let tool = |name: &str| {
            let warrant = warrant(ProgramImage::Tool(name.into()), &[]);
            (Warrant::decode(&to_datum_vec(warrant.clone())), warrant)
        };
        for name in crate::uutils::bundled_tools() {
            let (read, sent) = tool(name);
            assert_eq!(read, Ok(sent));
        }
        for name in ["", "ral-no-such-tool", "/bin/ls"] {
            let refusal = WarrantFailure::UnknownBundledTool(name.into());
            assert_eq!(tool(name).0, Err(refusal));
        }
    }

    #[test]
    fn a_damaged_warrant_is_refused_at_its_damage() {
        let whole = to_datum_vec(file(b"/bin/sh", b"sh", &["x"]));
        for end in 0..whole.len() {
            assert!(Warrant::decode(&whole[..end]).is_err(), "cut at {end}");
        }
        assert!(forged(&[], file(b"/bin/sh", b"sh", &[]).encode()).is_ok());

        let programs = [
            ("", LexicalPathFailure::Relative),
            ("./bin/sh", LexicalPathFailure::Relative),
            ("sh", LexicalPathFailure::Relative),
            ("/bin//sh", LexicalPathFailure::NonCanonicalPosition),
            ("/usr/../bin/sh", LexicalPathFailure::ParentInPosition),
        ];
        for (program, cause) in programs {
            let shown = crate::text::quote_native(program.as_ref());
            assert_eq!(
                forged(&["image", "real"], OsString::from(program).encode()),
                refused("image.`file.real", DecodeCause::Path { shown, cause }),
            );
        }
        let tags = |all: &[&str]| all.iter().map(|&tag| tag.to_owned()).collect::<Vec<_>>();
        let unknown = |tag: &str, all: &[&str]| DecodeCause::UnknownTag {
            tag: tag.into(),
            offered: tags(all),
        };
        assert_eq!(
            forged(&["image"], tag("exec", None)),
            refused("image", unknown("exec", &["file", "tool"])),
        );
        assert_eq!(
            forged(&["args"], FOValue::Unit),
            refused(
                "args",
                DecodeCause::Shape {
                    expected: Expected::Shape(crate::fact::ValueShape::List),
                    found: ActualValue::Unit,
                }
            ),
        );
        #[cfg(target_os = "linux")]
        {
            assert_eq!(
                forged(&["ownership"], tag("Kept", None)),
                refused("ownership", unknown("Kept", &["kept", "surrendered"])),
            );
            assert_eq!(
                forged(&["confinement", "at"], 97_i32.encode()),
                refused(
                    "confinement.`some.at",
                    DecodeCause::IntegerRange {
                        value: 97,
                        target: crate::fact::DecodeIntegerTarget::HandoffFd,
                    }
                ),
            );
        }
    }

    #[test]
    fn a_warrant_over_the_cap_is_neither_sent_nor_received() {
        let warrant = file(b"/bin/sh", b"sh", &[&"a".repeat(CAP)]);
        let bytes = to_datum_vec(warrant.clone());
        let size = WarrantFailure::Size {
            actual: bytes.len().into(),
            limit: CAP.into(),
        };
        assert_eq!(Warrant::decode(&bytes), Err(size.clone()));
        let sent = warrant.parcel().expect_err("too large to send");
        assert_eq!(sent, LaunchFailure::Warrant(size));
    }

    #[test]
    fn a_parcel_reads_back_whole_through_the_childs_check() {
        let warrant = file(b"/bin/sh", b"sh", &["-c", "true"]);
        let fd = warrant.clone().parcel().expect("parcels");
        assert_eq!(Warrant::unparcel(fd), Ok(warrant));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_warrant_near_the_socket_ceiling_arrives_or_refuses_before_spawn() {
        use super::super::{ExecProjection, SandboxProjection};
        use crate::test_helper::confinement::{Output, admitted, denied};
        use std::io;

        let proof = crate::require_confinement!();
        let mut bytes = [0_u8; 8];
        let mut size = bytes.len();
        // SAFETY: both outputs are writable; there is no new value.
        assert_eq!(
            unsafe {
                libc::sysctlbyname(
                    c"kern.ipc.maxsockbuf".as_ptr(),
                    bytes.as_mut_ptr().cast(),
                    &raw mut size,
                    std::ptr::null_mut(),
                    0,
                )
            },
            0,
            "kern.ipc.maxsockbuf: {}",
            io::Error::last_os_error()
        );
        let ceiling = match size {
            4 => usize::try_from(u32::from_ne_bytes(bytes[..4].try_into().unwrap())).unwrap(),
            8 => usize::try_from(u64::from_ne_bytes(bytes)).unwrap(),
            _ => panic!("kern.ipc.maxsockbuf returned an unexpected {size}-byte integer"),
        };

        let projection = SandboxProjection {
            fs: super::super::FsProjection::Unrestricted,
            exec: ExecProjection::default(),
            offline: true,
            gpu_withheld: false,
        };
        let mut warrant = file(b"/bin/echo", b"echo", &["warrant-arrived"]);
        warrant.confinement =
            KernelPolicy(super::super::macos::build_profile(&projection).unwrap());
        let prepare = |warrant: &Warrant| {
            let mut fds = FdPlan::default();
            let (slots, report) = super::super::launch::issue(warrant.clone(), &mut fds)?;
            let own = super::super::reexec::own().unwrap();
            let mut launch = super::super::launch::trampoline(own, fds, slots, report);
            launch.stdin(crate::process::StdioSpec::Null);
            Ok::<_, crate::error::Error>(launch)
        };
        let ran = |launch: crate::process::Launch| -> Output {
            launch.output().expect("the prepared warrant spawns").into()
        };
        let control = ran(prepare(&warrant).unwrap());
        admitted(&proof, &control, "warrant-arrived\n");
        let original = to_datum_vec(warrant.clone()).len();
        let target = ceiling.checked_sub(32 << 10).unwrap();
        assert!(
            target > original + 3,
            "the socket ceiling cannot hold the control warrant"
        );
        // The newline is written `\n`.
        warrant.confinement.0.push_str("\n;");
        warrant
            .confinement
            .0
            .extend(std::iter::repeat_n('x', target - original - 3));
        match prepare(&warrant) {
            Ok(launch) => admitted(&proof, &ran(launch), "warrant-arrived\n"),
            Err(error) => {
                let error = error.to_string();
                assert!(
                    error.contains("parcel") || error.contains("byte cap"),
                    "{error}"
                );
                let refused = Output {
                    status: 126,
                    stdout: String::new(),
                    stderr: error,
                };
                denied(&proof, &control, &refused, "warrant-arrived\n");
            }
        }
    }
}
