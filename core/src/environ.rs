//! Environment variables in a ral session, and the environment an external
//! command is launched with.
//!
//! [`EnvVars::get_or_host`] checks the session overlay, then the host environment.
//!
//! `PWD` and `OLDPWD` are [`Reserved`]. ral keeps its working directory in
//! the shell, since `cd` never calls `chdir`, and keeps no previous directory.
//! So `EnvVars` refuses to bind either name, and a lookup never returns the
//! process's stale value. It also refuses what no program can be given, so a
//! launch has nothing left to check.
//!
//! [`EnvVars::visible`] is what the `env` builtin returns.
//! [`EnvVars::for_child`] gives the [`ChildEnv`] for launching an external
//! command:
//! - the overrides are set;
//! - `PWD` is set to the launch directory;
//! - `OLDPWD` is removed;
//! - if a grant is active, the dynamic-loader variables (`LD_PRELOAD`,
//!   `LD_AUDIT`, `LD_LIBRARY_PATH`, `DYLD_*`) are removed. Any of them could
//!   make the admitted program load code the grant never admitted;
//! - what the grants do not give ([`GrantStack::gives`]) is removed, unless an
//!   override sets it.

use crate::authority::grant::toolchains;
use crate::authority::policy::GrantStack;
use crate::data::FOValue;
use crate::data::datum::Datum;
use crate::fact::{DecodeCause, DecodeFailure};
use crate::host::{self, HOME_VARS, TEMP_VARS, USER_VARS, first_bound};
use crate::path::{CwdPath, XdgKind};
use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
#[cfg(unix)]
use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;
use strum::{IntoStaticStr, VariantArray};

/// How the host orders two names: Windows ignores case, by its own table.
#[cfg(windows)]
pub(crate) fn name_order(a: &OsStr, b: &OsStr) -> Ordering {
    use std::os::windows::ffi::OsStrExt as _;
    use windows_sys::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};
    let [a, b] = [a, b].map(|name| name.encode_wide().collect::<Vec<_>>());
    let len = |name: &[u16]| i32::try_from(name.len()).expect("no name is so long");
    // SAFETY: each pointer is to as many units as the length beside it says.
    let order = unsafe { CompareStringOrdinal(a.as_ptr(), len(&a), b.as_ptr(), len(&b), 1) };
    assert_ne!(
        order,
        0,
        "names compare: {}",
        std::io::Error::last_os_error()
    );
    order.cmp(&CSTR_EQUAL)
}

#[cfg(not(windows))]
fn name_order(a: &OsStr, b: &OsStr) -> Ordering {
    a.cmp(b)
}

/// A variable's name, equal and ordered as the host compares names.
#[derive(Debug, Clone, Datum)]
pub struct VarName<T = String>(pub T);

impl From<&str> for VarName {
    fn from(name: &str) -> Self {
        Self(name.to_owned())
    }
}

impl<T: AsRef<OsStr>> PartialEq for VarName<T> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl<T: AsRef<OsStr>> Eq for VarName<T> {}

impl<T: AsRef<OsStr>> Ord for VarName<T> {
    fn cmp(&self, other: &Self) -> Ordering {
        name_order(self.0.as_ref(), other.0.as_ref())
    }
}

impl<T: AsRef<OsStr>> PartialOrd for VarName<T> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Variables that every grant gives: each says where something is, who works or
/// how to show text, and none is a place for a secret. Windows' own are listed
/// on every host.
#[rustfmt::skip]
const COMMON: &[&str] = &[
    "HOME", "USER", "LOGNAME", "USERNAME", "SHELL", "PATH", "TERM", "TERMINFO", "TERMINFO_DIRS",
    "COLORTERM", "TERM_PROGRAM", "TERM_PROGRAM_VERSION", "TMUX", "TMUX_PANE", "STY", "NO_COLOR",
    "LANG", "LANGUAGE", "LOCALE_ARCHIVE", "LC_ALL", "LC_ADDRESS", "LC_COLLATE", "LC_CTYPE",
    "LC_IDENTIFICATION", "LC_MEASUREMENT", "LC_MESSAGES", "LC_MONETARY", "LC_NAME",
    "LC_NUMERIC", "LC_PAPER", "LC_TELEPHONE", "LC_TIME",
    "TZ", "TMPDIR", "TMP", "TEMP",
    "XDG_RUNTIME_DIR", "XDG_CONFIG_DIRS", "XDG_DATA_DIRS",
    "SSL_CERT_FILE", "SSL_CERT_DIR", "NIX_SSL_CERT_FILE", "CURL_CA_BUNDLE",
    "REQUESTS_CA_BUNDLE", "NODE_EXTRA_CA_CERTS", "GIT_SSL_CAINFO", "NO_PROXY", "no_proxy",
    "SSH_AUTH_SOCK", "DISPLAY", "XAUTHORITY", "WAYLAND_DISPLAY", "DBUS_SESSION_BUS_ADDRESS",
    "VIRTUAL_ENV", "CONDA_PREFIX", "PKG_CONFIG_PATH", "PYTHONPATH", "NODE_PATH", "CLASSPATH",
    "GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_AUTHOR_NAME", "GIT_AUTHOR_EMAIL",
    "GIT_COMMITTER_NAME", "GIT_COMMITTER_EMAIL", "DEVELOPER_DIR", "SDKROOT", "EDITOR", "VISUAL",
    // Shells set it to the path of the program that they start.
    "_",
    "SystemRoot", "SystemDrive", "windir", "ComSpec", "PATHEXT", "USERPROFILE", "HOMEDRIVE",
    "HOMEPATH", "APPDATA", "LOCALAPPDATA", "PROGRAMDATA", "ALLUSERSPROFILE", "PUBLIC",
    "ProgramFiles", "ProgramFiles(x86)", "ProgramW6432", "CommonProgramFiles",
    "CommonProgramFiles(x86)", "CommonProgramW6432", "COMPUTERNAME", "USERDOMAIN",
    "NUMBER_OF_PROCESSORS", "PROCESSOR_ARCHITECTURE", "PROCESSOR_ARCHITEW6432",
    "PROCESSOR_IDENTIFIER", "PROCESSOR_LEVEL", "PROCESSOR_REVISION", "OS", "PSModulePath",
];

/// Whether every grant gives `name`.
pub(crate) fn is_common(name: &VarName) -> bool {
    // Windows keeps each drive's directory under a name such as `=C:`.
    (cfg!(windows) && name.0.starts_with('='))
        || (COMMON.iter().copied())
            .chain(XdgKind::VARIANTS.iter().map(|kind| kind.env_var()))
            .chain(Reserved::VARIANTS.iter().map(|reserved| reserved.name()))
            .chain(toolchains::variables())
            .any(|common| VarName(common) == VarName(name.0.as_str()))
}

/// A variable ral manages itself, so no overlay may bind it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum Reserved {
    Pwd,
    Oldpwd,
}

impl Reserved {
    /// `name`, if it is reserved, compared as [`VarName`].
    pub fn of(name: &str) -> Option<Self> {
        (Self::VARIANTS.iter().copied()).find(|reserved| VarName(reserved.name()) == VarName(name))
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Pwd => "PWD",
            Self::Oldpwd => "OLDPWD",
        }
    }

    const fn why(self) -> &'static str {
        match self {
            Self::Pwd => {
                "is the shell's working directory; use `cd` or `within [dir: …]` to change it"
            }
            Self::Oldpwd => {
                "is never passed to commands: ral keeps no previous directory for `cd -`"
            }
        }
    }
}

impl fmt::Display for Reserved {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "`{}` {}", self.name(), self.why())
    }
}

impl std::error::Error for Reserved {}

const LOADER_VARS: [&str; 3] = ["LD_PRELOAD", "LD_AUDIT", "LD_LIBRARY_PATH"];

/// Every `DYLD_` variable belongs to the macOS loader.
const LOADER_PREFIX: &str = "DYLD_";

fn is_loader_var(name: &OsStr) -> bool {
    LOADER_VARS.iter().any(|var| name == *var)
        || name
            .as_encoded_bytes()
            .starts_with(LOADER_PREFIX.as_bytes())
}

/// Why no overlay may bind `name` to `value`, if none may: the name is
/// [`Reserved`], or a program's environment cannot hold the pair.
fn unbindable(name: &str, value: &str) -> Option<DecodeCause> {
    if let Some(reserved) = Reserved::of(name) {
        let name = name.into();
        Some(DecodeCause::ReservedEnvironment { name, reserved })
    } else if name.is_empty() || name.contains(['=', '\0']) {
        Some(DecodeCause::EnvironmentName(name.into()))
    } else {
        (value.contains('\0')).then(|| DecodeCause::EnvironmentValue(name.into()))
    }
}

/// Env-var overrides over the host environment. Cheap to clone; every pair is
/// one a program can be given, under no [`Reserved`] name, decoding included.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvVars(imbl::OrdMap<VarName, String>);

impl EnvVars {
    pub fn new() -> Self {
        Self(imbl::OrdMap::new())
    }

    /// # Errors
    /// A pair cannot be bound.
    pub fn from_pairs<K, V>(pairs: impl IntoIterator<Item = (K, V)>) -> Result<Self, DecodeCause>
    where
        K: Into<String>,
        V: Into<String>,
    {
        let mut env = Self::new();
        for (key, value) in pairs {
            env.insert(key.into(), value.into())?;
        }
        Ok(env)
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.0.get(&VarName::from(key)).map(String::as_str)
    }

    /// `key` from the overlay, else from the host. A non-UTF-8 host value
    /// and a [`Reserved`] name read as unbound.
    ///
    /// No grant is asked: ral reads only common names ([`is_common`]) here, and
    /// [`Shell::env_var`](crate::shell::runtime::Shell::env_var) asks first.
    pub(crate) fn get_or_host(&self, key: &str) -> Option<String> {
        if Reserved::of(key).is_some() {
            return None;
        }
        (self.get(key).map(str::to_owned)).or_else(|| host::var(key))
    }

    /// `HOME`, on Windows then `USERPROFILE`: each key overlay first, then the
    /// host.
    pub fn home(&self) -> Option<String> {
        first_bound(HOME_VARS, |k| self.get_or_host(k))
    }

    /// The temp directory: [`TEMP_VARS`] as [`Self::home`], else the OS's
    /// default.
    pub(crate) fn temp_dir(&self) -> PathBuf {
        first_bound(TEMP_VARS, |k| self.get_or_host(k)).map_or_else(host::temp_dir, PathBuf::from)
    }

    /// `USER`, then `USERNAME`, as [`Self::home`].
    pub fn user(&self) -> Option<String> {
        first_bound(&USER_VARS, |k| self.get_or_host(k))
    }

    /// # Errors
    /// The pair cannot be bound.
    pub(crate) fn insert(&mut self, key: String, value: String) -> Result<(), DecodeCause> {
        if let Some(cause) = unbindable(&key, &value) {
            return Err(cause);
        }
        self.0.insert(VarName(key), value);
        Ok(())
    }

    /// Merge `over` in; its bindings win.
    pub fn overlay(&mut self, over: &Self) {
        self.0.extend(over.0.clone());
    }

    pub fn iter(&self) -> impl Iterator<Item = (&VarName, &String)> {
        self.0.iter()
    }

    /// The host's UTF-8 variables that `grants` give, without the [`Reserved`]
    /// ones, under this overlay.
    pub fn visible<'a>(
        &'a self,
        grants: &'a GrantStack,
    ) -> impl Iterator<Item = (String, String)> + 'a {
        let inherited = host::vars_os()
            .filter(|(k, _)| grants.gives(k))
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
            .filter(|(k, _)| Reserved::of(k).is_none() && self.get(k).is_none());
        inherited.chain(self.iter().map(|(k, v)| (k.0.clone(), v.clone())))
    }

    /// The host's names that this overlay does not set and `grants` do not
    /// give, sorted.
    pub fn not_given(&self, grants: &GrantStack) -> Vec<String> {
        let held = host::vars_os().filter(|(k, _)| !grants.gives(k));
        let names = held.map(|(k, _)| String::from_utf8_lossy(k.as_encoded_bytes()).into_owned());
        let names: BTreeSet<_> = names.filter(|k| self.get(k).is_none()).collect();
        names.into_iter().collect()
    }

    /// The environment of a child launched in `cwd` under `grants`. A
    /// restricting one strips the loader variables.
    pub(crate) fn for_child<'a>(&'a self, cwd: &'a CwdPath, grants: &GrantStack) -> ChildEnv<'a> {
        let restricted = grants.is_restrictive();
        let mut set: Vec<(&OsStr, &OsStr)> = self
            .iter()
            .map(|(k, v)| (OsStr::new(&k.0), OsStr::new(v)))
            .filter(|(k, _)| !(restricted && is_loader_var(k)))
            .collect();
        set.push((OsStr::new(Reserved::Pwd.name()), cwd.as_path().as_os_str()));
        // These would be inherited.
        let mut unset = vec![Cow::Borrowed(OsStr::new(Reserved::Oldpwd.name()))];
        unset.extend(
            host::vars_os()
                .map(|(k, _)| k)
                .filter(|k| restricted && is_loader_var(k) || !grants.gives(k))
                .map(Cow::Owned),
        );
        ChildEnv { cwd, set, unset }
    }
}

/// The child's cwd (also `PWD`), and what is `unset` before the rest is `set`.
#[derive(Debug)]
pub(crate) struct ChildEnv<'a> {
    cwd: &'a CwdPath,
    set: Vec<(&'a OsStr, &'a OsStr)>,
    unset: Vec<Cow<'a, OsStr>>,
}

impl<'a> ChildEnv<'a> {
    pub(crate) fn cwd(&self) -> &'a CwdPath {
        self.cwd
    }

    /// Every variable of the child, the host's among them, but one with an `=` in
    /// its name, which no program can ask for.
    #[cfg(unix)]
    pub(crate) fn vars(&self) -> Vec<(OsString, OsString)> {
        let inherited = host::vars_os().filter(|(name, _)| {
            !name.as_encoded_bytes().contains(&b'=') && !self.unset().any(|unset| unset == name)
        });
        let set = (self.set()).map(|(name, value)| (name.to_owned(), value.to_owned()));
        BTreeMap::from_iter(inherited.chain(set))
            .into_iter()
            .collect()
    }

    pub(crate) fn set(&self) -> impl Iterator<Item = (&'a OsStr, &'a OsStr)> {
        self.set.iter().copied()
    }

    pub(crate) fn unset(&self) -> impl Iterator<Item = &OsStr> {
        self.unset.iter().map(AsRef::as_ref)
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::authority::grant::value::{Grant, Side, listed};
    use crate::host::test_support::{with_var, with_vars_cleared};
    use crate::test_helper::process_cwd;

    fn env_of(pairs: &[(&str, &str)]) -> EnvVars {
        EnvVars::from_pairs(pairs.iter().copied()).unwrap()
    }

    #[test]
    fn overlays_shadow_the_host_without_mutating_it_or_other_clones() {
        with_var("RAL_ENV_TEST_VAR", Some("host"), || {
            let mut env = EnvVars::new();
            assert_eq!(env.get("RAL_ENV_TEST_VAR"), None);
            assert_eq!(env.get_or_host("RAL_ENV_TEST_VAR").as_deref(), Some("host"));
            env.insert("RAL_ENV_TEST_VAR".into(), "overlay".into())
                .unwrap();

            let mut child = env.clone();
            child.overlay(&env_of(&[
                ("RAL_ENV_TEST_VAR", "first"),
                ("RAL_ENV_TEST_VAR", "last"),
            ]));
            assert_eq!(
                child.get_or_host("RAL_ENV_TEST_VAR").as_deref(),
                Some("last")
            );
            child
                .insert("RAL_ENV_TEST_VAR".into(), String::new())
                .unwrap();
            assert_eq!(child.get_or_host("RAL_ENV_TEST_VAR").as_deref(), Some(""));
            assert_eq!(
                env.get_or_host("RAL_ENV_TEST_VAR").as_deref(),
                Some("overlay")
            );
            assert_eq!(host::var("RAL_ENV_TEST_VAR").as_deref(), Some("host"));
        });
    }

    #[test]
    fn no_overlay_holds_a_reserved_name() {
        let mut overlay = env_of(&[("A", "kept")]);
        for &reserved in Reserved::VARIANTS {
            let name = reserved.name();
            assert_eq!(Reserved::of(name), Some(reserved));
            let refusal = DecodeCause::ReservedEnvironment {
                name: name.into(),
                reserved,
            };
            assert_eq!(
                overlay.insert(name.into(), "x".into()),
                Err(refusal.clone())
            );
            assert_eq!(
                EnvVars::from_pairs([("B", "x"), (name, "x")]).err(),
                Some(refusal)
            );
        }
        assert_eq!(overlay, env_of(&[("A", "kept")]));
        assert_eq!(Reserved::of("pwd").is_some(), cfg!(windows));
    }

    #[test]
    fn a_reserved_name_reads_as_unbound_whatever_the_host_binds() {
        with_var("OLDPWD", Some("/launcher/previous"), || {
            let overlay = EnvVars::new();
            assert_eq!(overlay.get_or_host("OLDPWD"), None);
            assert_eq!(overlay.get_or_host("PWD"), None);
            let grants = GrantStack::root();
            assert!(
                overlay
                    .visible(&grants)
                    .all(|(k, _)| Reserved::of(&k).is_none())
            );
        });
    }

    #[test]
    fn the_visible_environment_names_each_variable_once_overlay_winning() {
        with_var("RAL_ENV_TEST_VISIBLE", Some("host"), || {
            let overlay = env_of(&[("RAL_ENV_TEST_VISIBLE", "overlay")]);
            let shown: Vec<_> = overlay
                .visible(&GrantStack::root())
                .filter(|(k, _)| k == "RAL_ENV_TEST_VISIBLE")
                .collect();
            assert_eq!(shown, [("RAL_ENV_TEST_VISIBLE".into(), "overlay".into())]);
        });
    }

    #[test]
    fn a_variable_that_is_not_given_is_not_seen_and_not_passed_on_unless_set() {
        const NAMED: &str = "RAL_ENV_TEST_NAMED";
        const HELD: &str = "RAL_ENV_TEST_HELD";
        const SET: &str = "RAL_ENV_TEST_SET";
        with_var(NAMED, Some("host"), || {
            // SAFETY: the outer helper holds the environment guard.
            unsafe {
                std::env::set_var(HELD, "host");
                std::env::set_var(SET, "host");
            }
            let grants = giving(&[NAMED]);
            let (cwd, overlay) = (process_cwd(), env_of(&[(SET, "mine")]));
            let seen: BTreeMap<_, _> = overlay.visible(&grants).collect();
            assert_eq!(seen.get(NAMED).map(String::as_str), Some("host"));
            assert_eq!(seen.get(SET).map(String::as_str), Some("mine"));
            assert_eq!(seen.get(HELD), None);
            let child = overlay.for_child(&cwd, &grants);
            assert!(unsets(&child, HELD) && !unsets(&child, NAMED));
            assert_eq!(sets(&child, SET), Some(OsStr::new("mine")));
            let not_given = overlay.not_given(&grants);
            assert!(not_given.iter().any(|name| name == HELD));
            assert!(!not_given.iter().any(|name| name == NAMED || name == SET));
            // SAFETY: as above.
            unsafe {
                std::env::remove_var(HELD);
                std::env::remove_var(SET);
            }
        });
    }

    #[test]
    fn every_variable_of_the_toolchain_table_is_common() {
        assert!(toolchains::variables().all(|name| is_common(&name.into())));
        assert!(toolchains::variables().any(|name| name == "CARGO_HOME"));
    }

    #[test]
    fn a_name_is_one_whatever_its_case_on_windows_alone() {
        assert_eq!(
            VarName::from("path") == VarName::from("PATH"),
            cfg!(windows)
        );
        assert_eq!(VarName::from("é") == VarName::from("É"), cfg!(windows));
        let mut env = env_of(&[("Path", "a")]);
        env.insert("PATH".into(), "b".into()).unwrap();
        assert_eq!(env.get("Path"), Some(if cfg!(windows) { "b" } else { "a" }));
        let spelled: Vec<_> = env.iter().map(|(name, _)| &*name.0).collect();
        assert_eq!(spelled.len(), if cfg!(windows) { 1 } else { 2 });
        assert!(spelled.contains(&"PATH"), "the newest spelling is kept");
    }

    /// The ambient root under a grant that gives only `names` beside the common.
    fn giving(names: &[&str]) -> GrantStack {
        crate::test_helper::stack([crate::test_helper::layer(Grant {
            allow: Side {
                env: listed(names.iter().map(|&name| name.into())),
                ..Side::default()
            },
            ..Grant::default()
        })])
    }

    fn sets<'a>(child: &ChildEnv<'a>, name: &str) -> Option<&'a OsStr> {
        let found = child.set.iter().find(|(k, _)| *k == name);
        found.map(|(_, v)| *v)
    }

    fn unsets(child: &ChildEnv<'_>, name: &str) -> bool {
        child.unset.iter().any(|k| *k == OsStr::new(name))
    }

    #[test]
    fn a_child_is_told_its_directory_and_no_previous_one() {
        let (cwd, overlay) = (process_cwd(), env_of(&[("A", "a")]));
        let child = overlay.for_child(&cwd, &GrantStack::root());
        assert_eq!(child.cwd, &cwd);
        assert_eq!(sets(&child, "PWD"), Some(cwd.as_path().as_os_str()));
        assert_eq!(sets(&child, "A"), Some(OsStr::new("a")));
        assert!(unsets(&child, "OLDPWD"));
    }

    #[test]
    fn a_restricted_child_receives_no_loader_variable_from_host_or_overlay() {
        // Concurrent tests' children inherit the host variable: no loader reads it.
        const HOST: &str = "DYLD_RAL_TEST_OPTION";
        with_var(HOST, Some("v"), || {
            let cwd = process_cwd();
            let overlay = env_of(&[
                ("LD_PRELOAD", "overlay.so"),
                ("DYLD_FUTURE_OPTION", "v"),
                ("OTHER_OPTION", "v"),
            ]);

            let ambient = overlay.for_child(&cwd, &GrantStack::root());
            assert_eq!(sets(&ambient, "LD_PRELOAD"), Some(OsStr::new("overlay.so")));
            assert!(!unsets(&ambient, HOST));

            let restricted = overlay.for_child(&cwd, &giving(&["OTHER_OPTION"]));
            for loader in ["LD_PRELOAD", "DYLD_FUTURE_OPTION", HOST] {
                assert_eq!(sets(&restricted, loader), None, "{loader} is not set");
            }
            assert!(unsets(&restricted, HOST));
            assert_eq!(sets(&restricted, "OTHER_OPTION"), Some(OsStr::new("v")));
            assert!(
                restricted
                    .unset
                    .iter()
                    .all(|k| restricted.set.iter().all(|(s, _)| *s != &**k)),
                "no name is both set and unset"
            );
        });
    }

    #[test]
    fn home_checks_each_key_overlay_then_host_and_skips_empty_bindings() {
        with_vars_cleared(&["HOME", "USERPROFILE"], || {
            let mut env = EnvVars::new();
            assert_eq!(env.home(), None);
            // SAFETY: the helper holds the environment guard and restores both keys.
            unsafe { std::env::set_var("USERPROFILE", "host-profile") };
            let windows = |v: &str| cfg!(windows).then(|| v.to_owned());
            assert_eq!(env.home(), windows("host-profile"));
            env.insert("USERPROFILE".into(), "overlay-profile".into())
                .unwrap();
            assert_eq!(env.home(), windows("overlay-profile"));
            // SAFETY: the same guard covers HOME.
            unsafe { std::env::set_var("HOME", "host-home") };
            assert_eq!(env.home().as_deref(), Some("host-home"));
            env.insert("HOME".into(), "overlay-home".into()).unwrap();
            assert_eq!(env.home().as_deref(), Some("overlay-home"));
            env.insert("HOME".into(), String::new()).unwrap();
            assert_eq!(env.home(), windows("overlay-profile"));
            env.insert("USERPROFILE".into(), String::new()).unwrap();
            assert_eq!(env.home(), None);
        });
    }
}

/// Decoding rejects repeated keys and pairs that cannot be bound.
impl Datum for EnvVars {
    fn encode(self) -> FOValue {
        let entries = self.0.into_iter().map(|(name, value)| (name.0, value));
        entries.collect::<BTreeMap<_, _>>().encode()
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let map = BTreeMap::<String, String>::decode(v)?;
        if let Some((name, cause)) =
            (map.iter()).find_map(|(name, value)| Some((name, unbindable(name, value)?)))
        {
            return Err(DecodeFailure::new(cause).field(name));
        }
        Ok(Self(
            map.into_iter().map(|(k, v)| (VarName(k), v)).collect(),
        ))
    }
}

#[cfg(test)]
mod datum_tests {
    use super::*;

    #[test]
    fn an_environment_crosses_but_a_repeated_or_unbindable_pair_is_refused() {
        let decode = |pairs: &[(&str, &str)]| {
            let pair = |&(k, v): &(&str, &str)| (k.to_owned(), v.to_owned().encode());
            EnvVars::decode(&FOValue::Map {
                entries: pairs.iter().map(pair).collect(),
            })
        };
        let env = EnvVars::from_pairs([("A", "value"), ("EMPTY", "")]).unwrap();
        assert_eq!(EnvVars::decode(&env.clone().encode()), Ok(env));
        assert_eq!(
            decode(&[("A", "first"), ("A", "last")]),
            Err(DecodeFailure::new(DecodeCause::DuplicateField("A".into())))
        );
        for &reserved in Reserved::VARIANTS {
            let name = reserved.name();
            let cause = DecodeCause::ReservedEnvironment {
                name: name.into(),
                reserved,
            };
            let refusal = DecodeFailure::new(cause).field(name);
            assert_eq!(decode(&[(name, "x")]), Err(refusal));
        }
        assert_eq!(decode(&[("pwd", "x")]).is_err(), cfg!(windows));
        let name = |name: &str| DecodeCause::EnvironmentName(name.into());
        for (pair, cause) in [
            (("", "x"), name("")),
            (("A=B", "x"), name("A=B")),
            (("=C:", "x"), name("=C:")),
            (("A\0", "x"), name("A\0")),
            (("A", "x\0"), DecodeCause::EnvironmentValue("A".into())),
        ] {
            let refusal = DecodeFailure::new(cause).field(pair.0);
            assert_eq!(decode(&[pair]), Err(refusal), "{pair:?}");
        }
    }
}
