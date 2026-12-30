//! [`exarch::policy::for_invocation`] over profiles on disk, judged by the
//! guards a session meets.

use exarch::app::{EXARCH, SYNOD, Scratch};
use exarch::policy::{CapabilityFile, Profile, Sandbox, for_invocation};
use ral_core::authority::grant::freeze::WrittenPath;
use ral_core::authority::grant::value::Item;
use ral_core::authority::policy::GrantStack;
use ral_core::environ::EnvVars;
use ral_core::path::{LeafMode, Reading, Resolver, Writing, XdgKind, locate, shown};
use ral_core::shell::load::LoadError;
use ral_core::shell::runtime::{Break, Settled, Shell};
use ral_core::test_access::check_file;
use std::path::{Path, PathBuf};
use strum::VariantArray;

const HERE: &str = "return [allow: [read: [`cwd .], write: [`cwd .]]]\n";

fn dir(name: &str) -> Scratch {
    Scratch::for_test(EXARCH, name).unwrap()
}

/// Writes `source` as `name` in `dir`.
fn file(dir: &Scratch, name: &str, source: &str) -> PathBuf {
    let path = dir.path().join(name);
    std::fs::write(&path, source).unwrap();
    path
}

/// The real path of this test binary, standing for exarch's own.
fn own_binary() -> String {
    shown(std::fs::canonicalize(std::env::current_exe().unwrap()).unwrap())
}

/// A session's authority, and a shell under it.
struct Session {
    stack: GrantStack,
    shell: Shell,
}

fn compose(
    dir: &Scratch,
    profile: &str,
    extension: Option<&Path>,
    restricts: &[PathBuf],
) -> Result<Session, LoadError> {
    let cwd = ral_core::path::CwdPath::new(dir.path().to_path_buf()).unwrap();
    let own = own_binary();
    let own = Some(Path::new(&own));
    let stop = ral_core::process::until_a_signal();
    let sandbox = Sandbox {
        base: profile.into(),
        extend: CapabilityFile::all(
            extension.map(PathBuf::from).as_slice(),
            "--extend",
            &cwd,
            &stop,
        )?
        .pop()
        .map(Box::new),
        restrict: CapabilityFile::all(restricts, "--restrict", &cwd, &stop)?,
        cwd,
    };
    let stack = for_invocation(dir.spelling(), &sandbox, &[], own)?;
    let mut shell = ral_core::test_helper::core_shell();
    shell.push_session_stack(stack.clone());
    Ok(Session { stack, shell })
}

fn dangerous(dir: &Scratch, extension: Option<&Path>, restricts: &[PathBuf]) -> Session {
    compose(dir, "dangerous", extension, restricts).unwrap()
}

/// `Err` holds the grant's refusal.
fn judged<T>(verdict: Settled<T>) -> Result<(), String> {
    match verdict {
        Ok(_) => Ok(()),
        Err(Break::Error(error)) => Err(error.describe()),
        Err(other) => panic!("expected a grant's refusal, got {other:?}"),
    }
}

impl Session {
    fn runs(&mut self, real: &str) -> Result<(), String> {
        judged(check_file(&mut self.shell, real))
    }

    fn reads(&mut self, path: &Path) -> Result<(), String> {
        let path = self.shell.anchor(path);
        judged(self.shell.locate::<Reading>(&path))
    }

    fn writes(&mut self, path: &Path) -> Result<(), String> {
        let path = self.shell.anchor(path);
        judged(self.shell.locate::<Writing>(&path))
    }

    /// How many layers exclude `path`, or a folder that holds it.
    fn vetoes(&self, path: &Path) -> usize {
        let layers = self.stack.layers();
        let names =
            |at: &Item<WrittenPath>| matches!(at, Item::One(at) if path.starts_with(&at.payload));
        let denies = layers.filter_map(|layer| layer.written().deny.read);
        denies.filter(|deny| deny.iter().any(names)).count()
    }
}

/// The real path of what `PATH` finds for `name`: what a bare name denotes.
fn on_path(name: &str) -> String {
    let path = std::env::var("PATH").unwrap();
    let hit = locate(name, Some(&path), None).unwrap_or_else(|| panic!("no `{name}` on {path}"));
    let cwd = ral_core::test_helper::process_cwd();
    let real = ral_core::path::RealPath::of(&Resolver::at(&EnvVars::new(), &cwd).anchor(&hit));
    shown(real.unwrap().as_path())
}

fn state_file(app: exarch::app::App, name: &str) -> PathBuf {
    app.xdg_dir(XdgKind::State).unwrap().join(name)
}

/// The union comes before the meet, or `--extend` would escape `--restrict`.
#[test]
fn an_extension_adds_to_the_profile_but_never_survives_a_restriction() {
    let dir = dir("extend-then-restrict");
    let source = "return [allow: [run: [`name rustc, `name ls]]]\n";
    let extend = file(&dir, "ext.ral", source);
    let restrict = file(&dir, "restrict.ral", "return [allow: [run: [`name ls]]]\n");
    let [rustc, ls] = ["rustc", "ls"].map(on_path);

    let mut restricted = compose(&dir, "minimal", Some(&extend), &[restrict]).unwrap();
    restricted.runs(&rustc).unwrap_err();
    restricted.runs(&ls).unwrap();

    let mut plain = compose(&dir, "reasonable", None, &[]).unwrap();
    let mut extended = compose(&dir, "reasonable", Some(&extend), &[]).unwrap();
    extended.runs(&rustc).unwrap();
    let cat = on_path("cat");
    if plain.runs(&cat).is_ok() {
        extended.runs(&cat).unwrap();
    }
}

/// `cargo` may be a link into a package's own folder: whatever a system command
/// links to beneath `/usr` runs, and `/usr/local` is not the system's. A profile speaks of folders,
/// so one file of each is judged.
#[cfg(target_os = "linux")]
#[test]
fn a_command_that_links_into_its_package_runs() {
    let dir = dir("system-links");
    let commands = ["/usr/bin", "/usr/sbin", "/usr/local"];
    let installed: std::collections::BTreeMap<_, _> = (["/usr/bin", "/usr/sbin"].iter())
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flatten()
        .filter_map(|entry| std::fs::canonicalize(entry.unwrap().path()).ok())
        .filter(|real| real.starts_with("/usr") && !commands.iter().any(|c| real.starts_with(c)))
        .map(|real| (real.parent().unwrap().to_owned(), real))
        .collect();
    for profile in ["read-only", "edit-only"] {
        let mut session = compose(&dir, profile, None, &[]).unwrap();
        for real in installed.values() {
            let refusal = session.runs(&shown(real)).err();
            let named = refusal.as_ref().is_some_and(|why| why.contains("`name "));
            assert!(
                refusal.is_none() || named,
                "{profile}: {real:?}: {refusal:?}"
            );
        }
        session.runs("/usr/local/lib/tool").unwrap_err();
    }
}

#[test]
fn two_restrictions_meet_in_either_order() {
    let dir = dir("restrict-commutes");
    let a = "return [allow: [read: [`cwd .], write: [`cwd .], run: [`name git, `name ls]]]\n";
    let a = file(&dir, "a.ral", a);
    // `rustc`, not `cat`: an all-in-one coreutils makes `cat` and `ls` one file.
    let b = "return [allow: [run: [`name ls, `name rustc]], deny: [net: [`any]]]\n";
    let b = file(&dir, "b.ral", b);
    let [ls, git, rustc] = ["ls", "git", "rustc"].map(on_path);
    for files in [[a.clone(), b.clone()], [b.clone(), a.clone()]] {
        let mut session = dangerous(&dir, None, &files);
        session.runs(&ls).unwrap();
        for one_sided in [&git, &rustc] {
            let refusal = session.runs(one_sided).unwrap_err();
            assert!(refusal.contains(one_sided), "{refusal}");
        }
        assert!(session.stack.offline());
        assert_eq!([&a, &b].map(|file| session.vetoes(file)), [1, 1]);
    }
}

/// Each restriction reads the programs that the ceiling beneath them all runs,
/// and none that only another restriction names.
#[test]
fn restrictions_mean_the_same_in_every_order() {
    let dir = dir("restrict-order");
    let bin = tempfile::tempdir().unwrap();
    let [kept, dropped] = ["kept", "dropped"].map(|name| {
        let program = bin.path().join(name);
        std::fs::write(&program, "#!/bin/sh\n").unwrap();
        shown(std::fs::canonicalize(program).unwrap())
    });
    let exec = |name, programs: &[&String]| {
        let allow: Vec<_> = programs
            .iter()
            .map(|p| format!("`absolute '{p}'"))
            .collect();
        let source = format!("return [allow: [run: [{}]]]\n", allow.join(", "));
        file(&dir, name, &source)
    };
    let extend = exec("extend.ral", &[&kept, &dropped]);
    let runs = exec("runs.ral", &[&kept]);
    let blind = file(&dir, "blind.ral", "return [allow: [read: []]]\n");
    let offline = file(&dir, "offline.ral", "return [deny: [net: [`any]]]\n");
    for order in [
        [&runs, &blind, &offline],
        [&runs, &offline, &blind],
        [&blind, &runs, &offline],
        [&blind, &offline, &runs],
        [&offline, &runs, &blind],
        [&offline, &blind, &runs],
    ] {
        let files = order.map(PathBuf::clone);
        let mut session = compose(&dir, "minimal", Some(&extend), &files).unwrap();
        session.runs(&kept).unwrap();
        session.runs(&dropped).unwrap_err();
        session.reads(Path::new(&dropped)).unwrap();

        let mut session = dangerous(&dir, None, &files);
        session.runs(&kept).unwrap_err();
        session.reads(Path::new(&kept)).unwrap_err();
    }
}

/// The file lies in the directory it opens, so only its own exclusion can
/// refuse it; an exec-only file leaves fs unconfined.
#[test]
fn only_a_restriction_of_fs_puts_its_own_file_out_of_reach() {
    let dir = dir("restrict-unwritable");
    let restrict = file(&dir, "restrict.ral", HERE);
    let sibling = file(&dir, "scratch.txt", "ordinary work\n");
    let canonical = std::fs::canonicalize(&restrict).unwrap();
    let mut session = dangerous(&dir, None, std::slice::from_ref(&restrict));
    for spelling in [&restrict, &canonical] {
        let refusal = session.writes(spelling).unwrap_err();
        assert!(refusal.contains("denied by grant"), "{refusal}");
    }
    session.writes(&sibling).unwrap();

    // So too the file of an extension, though it opens the folder.
    let mut session = compose(&dir, "minimal", Some(&restrict), &[]).unwrap();
    session.writes(&restrict).unwrap_err();
    session.writes(&sibling).unwrap();

    let exec_only = file(&dir, "exec.ral", "return [allow: [run: [`name ls]]]\n");
    assert!(dangerous(&dir, None, &[exec_only]).stack.fs_is_top());
}

/// `reasonable` and its like read the state directory whole, so the keys that
/// pay for a turn need a veto: merely ungranted, they would be one widening
/// from readable.
#[test]
fn no_attenuated_profile_can_read_a_credential_file() {
    let dir = dir("credential-deny");
    let secrets = [
        state_file(EXARCH, "credentials/keys.json"),
        state_file(SYNOD, "credentials/keys.json"),
        state_file(EXARCH, "credentials/oauth.json"),
        // Where an earlier version keeps it.
        state_file(EXARCH, "oauth.json"),
        state_file(SYNOD, "machines/1-2-a/session.img"),
    ];
    for profile in Profile::VARIANTS {
        if *profile == Profile::Dangerous {
            continue;
        }
        let mut session = compose(&dir, &profile.to_string(), None, &[]).unwrap();
        for secret in &secrets {
            assert_ne!(session.vetoes(secret), 0, "{profile}: {}", shown(secret));
            let path = session.shell.anchor(secret);
            let read = session
                .shell
                .locate_existing::<Reading>(&path, LeafMode::Follow);
            let refusal = judged(read).unwrap_err();
            assert!(refusal.contains("denied by grant"), "{profile}: {refusal}");
        }
    }
}

/// Each axis brings its own exclusion once restricted: exec, exarch's binary;
/// fs, the credential files. An allowance restricts nothing.
#[test]
fn dangerous_stays_ambient_until_something_restricts_it() {
    let dir = dir("extend-dangerous");
    let own = own_binary();
    let secret = state_file(EXARCH, "credentials/oauth.json");
    let [ls, rustc] = ["ls", "rustc"].map(on_path);
    assert!(!dangerous(&dir, None, &[]).stack.is_restrictive());

    let parent = shown(Path::new(&own).parent().unwrap());
    let admits_own = format!("return [allow: [run: [`dir `absolute {parent}]]]\n");
    for (extends, source, confines_exec, confines_fs) in [
        (true, "return [allow: [run: [`name ls]]]\n", false, false),
        (true, "return [allow: [read: [`cwd .]]]\n", false, false),
        (true, "return [deny: [run: [`name rustc]]]\n", true, false),
        (true, "return [deny: [read: [`cwd secret]]]\n", false, true),
        (false, &admits_own, true, false),
        (false, HERE, false, true),
    ] {
        let file = file(&dir, "policy.ral", source);
        let mut session = if extends {
            dangerous(&dir, Some(&file), &[])
        } else {
            dangerous(&dir, None, &[file])
        };
        assert_eq!(session.stack.exec_is_top(), !confines_exec, "{source}");
        assert!(!confines_exec || session.runs(&own).is_err(), "{source}");
        assert_eq!(session.vetoes(&secret) > 0, confines_fs, "{source}");
        if extends {
            session.runs(&ls).unwrap();
            assert_eq!(session.runs(&own).is_err(), confines_exec, "{source}");
            assert_eq!(session.runs(&rustc).is_err(), confines_exec, "{source}");
        }
    }
}

#[test]
fn an_unknown_profile_names_every_profile_that_exists() {
    let dir = dir("unknown-profile");
    let refused = compose(&dir, "resonable", None, &[]).err().unwrap();
    let names: Vec<_> = Profile::VARIANTS.iter().map(Profile::to_string).collect();
    let expected = format!(
        "exarch: policy: unknown profile 'resonable'; expected one of: {}",
        names.join(", ")
    );
    assert_eq!(refused.to_string(), expected);
}

#[test]
fn a_missing_restrict_file_is_reported_by_its_absolute_path() {
    let dir = dir("missing-restrict");
    let missing = [PathBuf::from("no-such-file.ral")];
    let error = compose(&dir, "reasonable", None, &missing).err().unwrap();
    let looked = dir.path().join("no-such-file.ral");
    assert_eq!(
        error.to_string(),
        format!(
            "--restrict: capability file: could not open {}: no such file or directory",
            ral_core::text::quote_native(looked.as_os_str())
        )
    );
}
