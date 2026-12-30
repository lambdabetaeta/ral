//! Agent Skills from shared and exarch-specific directories, and those
//! compiled into exarch.
//!
//! Progressive disclosure: the prompt's Skills section carries only
//! `name: description`, baked once at startup by `prompt::assemble`, while the
//! `skill-list` and `skill` builtins rescan at call time — so a skill added or
//! edited mid-session is still found, and a body reaches the model only when
//! asked for.  Both scan [`roots`] from the engine's own cwd, so the
//! section lists nothing the builtins cannot load.

use crate::failure::one_line;
use crate::failure::{
    ExarchFailure, FrontmatterFailure, PodKind, SkillFailure, SkillField, SkillPlace,
};
use gray_matter::Matter;
use gray_matter::engine::YAML;
use ral_core::Shell;
use ral_core::authority::policy::LocateError;
use ral_core::authority::policy::{Baseline, GrantStack};
use ral_core::environ::EnvVars;
use ral_core::error::Error;
use ral_core::fact::{CodecFailure, InvalidCause, InvalidFailure, Reason, Utf8Subject};
use ral_core::path::{
    CwdPath, Dir, Kind, LeafMode, LexicalPath, Located, Reading, Resolver, Trace,
};
use std::collections::HashSet;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};

/// A skill's frontmatter — the `name: description` pair the prompt lists.
#[derive(Clone, Debug)]
pub struct Skill {
    pub name: String,
    pub description: String,
}

/// The skill roots seen from `cwd`: project roots before personal roots,
/// exarch's own winning within each scope. Shared project roots run from cwd
/// up to the working tree's root. Every root comes before [`BUILTIN`].
pub(crate) fn roots(cwd: &Path) -> Vec<PathBuf> {
    roots_in(
        cwd,
        crate::app::EXARCH
            .xdg_dir(ral_core::path::XdgKind::Config)
            .as_deref(),
        ral_core::host::layout_home().as_deref(),
    )
}

/// [`roots`] for exarch's config dir `config_dir` and the user's `home_dir`.
fn roots_in(cwd: &Path, config_dir: Option<&Path>, home_dir: Option<&Path>) -> Vec<PathBuf> {
    std::iter::once(cwd.join(".exarch").join("skills"))
        .chain(
            ral_core::path::git::instruction_chain(cwd)
                .into_iter()
                .rev()
                .map(|dir| dir.join(".agents").join("skills")),
        )
        .chain(config_dir.map(|dir| dir.join("skills")))
        .chain(home_dir.map(|dir| dir.join(".agents").join("skills")))
        .collect()
}

/// Who judges a skill read: a shell at call time, where a refusal is the
/// trail's, and at boot a stack and the baseline of the runtime the boot built.
pub(crate) trait Judge {
    /// `path` as the spelling the judge walks.
    fn anchor(&self, path: &Path) -> LexicalPath;
    /// The regular file `rp` names, held for reading; `None` where it is
    /// absent, not a file, or refused.
    fn file(&mut self, rp: &LexicalPath) -> Option<Located<Reading>>;
    /// The directory `rp` names, held for reading; `None` where it is absent
    /// or refused.
    fn dir(&mut self, rp: &LexicalPath) -> Option<Dir<Reading>>;
}

fn is_file(held: &Located<Reading>) -> bool {
    held.stat().is_some_and(|stat| stat.kind == Kind::File)
}

impl Judge for Shell {
    fn anchor(&self, path: &Path) -> LexicalPath {
        Self::anchor(self, path)
    }

    fn file(&mut self, rp: &LexicalPath) -> Option<Located<Reading>> {
        // A refusal is on the trail already; an absent file is no skill.
        let held = self.locate_existing::<Reading>(rp, LeafMode::Follow);
        held.ok().flatten().filter(is_file)
    }

    fn dir(&mut self, rp: &LexicalPath) -> Option<Dir<Reading>> {
        self.locate_dir::<Reading>(rp).ok()
    }
}

/// The boot's reader: no shell exists yet, so the stack this agent will run
/// under judges every read of the boot, with the baseline of the runtime the
/// boot built, and the two judges agree by construction.
pub(crate) struct Boot<'a> {
    grants: &'a GrantStack,
    baseline: &'a Baseline,
    resolver: Resolver<'a>,
}

impl<'a> Boot<'a> {
    /// `env` is empty at boot: discovery roots are already anchored, so the
    /// resolver's home is never consulted.
    pub(crate) fn new(
        grants: &'a GrantStack,
        baseline: &'a Baseline,
        env: &'a EnvVars,
        cwd: &'a CwdPath,
    ) -> Self {
        Self {
            grants,
            baseline,
            resolver: Resolver::at(env, cwd),
        }
    }

    /// The whole of the file `path` names.
    ///
    /// # Errors
    /// The walk's, the read's, or the stack's refusal.
    pub(crate) fn read(&self, path: &Path) -> Result<String, LocateError> {
        let held = self
            .grants
            .locate::<Reading, Located>(self.baseline, &self.resolver.anchor(path))?;
        (held.read().and_then(io::read_to_string)).map_err(LocateError::Io)
    }

    /// The text of the regular file `path`; if its walk met a link, only where `links` admits
    /// that walk.
    ///
    /// # Errors
    /// As [`Self::read`], and past [`ral_core::io::TEXT_LIMIT`]; `PermissionDenied` where `links` does not admit it.
    pub(crate) fn read_guidance(
        &self,
        path: &Path,
        links: impl FnOnce(&Trace) -> bool,
    ) -> Result<String, LocateError> {
        let held = self
            .grants
            .locate::<Reading, Located>(self.baseline, &self.resolver.anchor(path))?;
        let trace = held.trace();
        let file = if trace.passed().is_empty() || links(trace) {
            held.read_regular()
        } else {
            let why = format!(
                "a link leads to {}, which the agent may not read",
                trace.real()
            );
            Err(io::Error::new(io::ErrorKind::PermissionDenied, why))
        };
        file.and_then(ral_core::io::read_text)
            .map_err(LocateError::Io)
    }
}

impl Judge for Boot<'_> {
    fn anchor(&self, path: &Path) -> LexicalPath {
        self.resolver.anchor(path)
    }

    fn file(&mut self, rp: &LexicalPath) -> Option<Located<Reading>> {
        let held = self.grants.locate::<Reading, Located>(self.baseline, rp);
        held.ok().filter(is_file)
    }

    fn dir(&mut self, rp: &LexicalPath) -> Option<Dir<Reading>> {
        self.grants.locate::<Reading, Dir>(self.baseline, rp).ok()
    }
}

macro_rules! shipped {
    ($($name:literal),+ $(,)?) => {
        &[$(($name, include_str!(concat!("../data/skills/", $name, "/SKILL.md")))),+]
    };
}

/// The skills compiled into exarch, as `(name, SKILL.md)`. They stand behind
/// every root, so a project's or user's skill of the same name shadows one.
pub(crate) const BUILTIN: &[(&str, &str)] = shipped![
    "exarch-agents",
    "exarch-flags",
    "exarch-mcp",
    "exarch-models",
    "exarch-places",
    "exarch-running",
    "exarch-sandbox",
    "exarch-settings",
    "exarch-window",
];

/// A skill found: its name, and where its `SKILL.md` comes from.
pub(crate) struct SkillLocation {
    pub name: String,
    pub source: SkillSource,
}

pub(crate) enum SkillSource {
    /// A directory under a root, with its `SKILL.md` held for reading.
    Disk {
        dir: PathBuf,
        file: Box<Located<Reading>>,
    },
    /// A `SKILL.md` compiled into exarch.
    Builtin(&'static str),
}

impl SkillLocation {
    pub(crate) fn failure_place(&self) -> SkillPlace {
        match &self.source {
            SkillSource::Disk { dir, .. } => {
                SkillPlace::Disk(ral_core::text::quote_native(dir.as_os_str()))
            }
            SkillSource::Builtin(_) => SkillPlace::Builtin,
        }
    }

    /// Where the skill lives, as a reader is shown it.
    pub(crate) fn place(&self) -> String {
        match &self.source {
            SkillSource::Disk { dir, .. } => ral_core::path::shown(dir),
            SkillSource::Builtin(_) => "built into exarch".into(),
        }
    }
}

fn builtins() -> impl Iterator<Item = SkillLocation> {
    BUILTIN.iter().map(|&(name, text)| SkillLocation {
        name: name.to_owned(),
        source: SkillSource::Builtin(text),
    })
}

/// The built-in skill named `name`, if exarch ships one.
pub(crate) fn builtin(name: &str) -> Option<SkillLocation> {
    builtins().find(|found| found.name == name)
}

/// Every readable skill directory under `roots`, then the built-ins; the
/// first wins a name collision. Reads no file contents.
pub(crate) fn discover_all(roots: &[PathBuf], judge: &mut impl Judge) -> Vec<SkillLocation> {
    let mut seen = HashSet::new();
    roots
        .iter()
        .flat_map(|root| scan_dir(root, judge))
        .chain(builtins())
        .filter(|found| seen.insert(found.name.clone()))
        .collect()
}

/// Frontmatter for every readable skill, for the prompt's Skills section; one with a fault is told
/// to the person.
///
/// Runs once at boot, before a `Shell` exists, so it judges by the session's
/// whole grant stack ([`Boot`]), the one this agent will run under, as
/// `skill-list` and `skill` judge by the shell.
pub(crate) fn discover_metadata(roots: &[PathBuf], boot: &mut Boot<'_>) -> Vec<Skill> {
    let parsed = |found: &SkillLocation| {
        let parsed = parse_skill(found);
        parsed.inspect_err(|why| ral_core::errln!("exarch: {}", one_line(&why.plain())))
    };
    discover_all(roots, boot)
        .iter()
        .filter_map(|found| parsed(found).ok())
        .collect()
}

/// Frontmatter for the built-in skills alone, for a guest engine: no host
/// root is in the guest.
pub(crate) fn builtin_metadata() -> Vec<Skill> {
    builtins()
        .filter_map(|found| parse_skill(&found).ok())
        .collect()
}

/// Parse a `SKILL.md`'s frontmatter, accepting it only when the declared `name`
/// is valid and matches its directory.  I/O-free by design: callers do their own
/// read, keeping the startup judge and the surface turn-time one distinct
/// while sharing this parse.
fn skill_from_frontmatter(
    raw: &str,
    dir_name: &str,
    place: &SkillPlace,
) -> Result<Skill, SkillFailure> {
    let parsed = parse_frontmatter(raw, dir_name, place)?;
    let refused = |cause| SkillFailure::Frontmatter {
        name: dir_name.into(),
        place: place.clone(),
        cause,
    };
    let data = match parsed.data {
        Some(gray_matter::Pod::Hash(data)) => data,
        None => return Err(refused(FrontmatterFailure::Missing)),
        Some(other) => {
            return Err(refused(FrontmatterFailure::NotMapping(pod_kind(&other))));
        }
    };
    let field = |key, field| match data.get(key) {
        Some(gray_matter::Pod::String(value)) => Ok(value.clone()),
        Some(other) => Err(refused(FrontmatterFailure::FieldShape {
            field,
            found: pod_kind(other),
        })),
        None => Err(refused(FrontmatterFailure::MissingField(field))),
    };
    let (name, description) = (
        field("name", SkillField::Name)?,
        field("description", SkillField::Description)?,
    );
    if !valid_skill_name(&name) {
        return Err(refused(FrontmatterFailure::InvalidName(name)));
    }
    if name != dir_name {
        return Err(refused(FrontmatterFailure::DirectoryNameMismatch {
            declared: name,
            directory: dir_name.into(),
        }));
    }
    Ok(Skill { name, description })
}

fn pod_kind(value: &gray_matter::Pod) -> PodKind {
    match value {
        gray_matter::Pod::Null => PodKind::Null,
        gray_matter::Pod::String(_) => PodKind::String,
        gray_matter::Pod::Integer(_) => PodKind::Integer,
        gray_matter::Pod::Float(_) => PodKind::Float,
        gray_matter::Pod::Boolean(_) => PodKind::Boolean,
        gray_matter::Pod::Array(_) => PodKind::Array,
        gray_matter::Pod::Hash(_) => PodKind::Hash,
    }
}

fn parse_frontmatter(
    raw: &str,
    name: &str,
    place: &SkillPlace,
) -> Result<gray_matter::ParsedEntity<gray_matter::Pod>, SkillFailure> {
    Matter::<YAML>::new()
        .parse(raw)
        .map_err(|error| SkillFailure::Yaml {
            name: name.into(),
            place: place.clone(),
            detail: error.to_string(),
        })
}

/// The whole of a skill's `SKILL.md`, read through the handle that was judged.
fn read_skill_file(found: &SkillLocation) -> Result<String, Error> {
    let (dir, held) = match &found.source {
        SkillSource::Disk { dir, file } => (dir, file),
        SkillSource::Builtin(text) => return Ok((*text).to_owned()),
    };
    let failure = |error: std::io::Error| {
        refusal(SkillFailure::Read {
            name: found.name.clone(),
            place: found.failure_place(),
            cause: ral_core::io::failure(&error),
        })
    };
    let mut raw = Vec::new();
    let mut file = held.read().map_err(failure)?;
    file.read_to_end(&mut raw).map_err(failure)?;
    String::from_utf8(raw).map_err(|error| {
        Error::new(Reason::Invalid(Box::new(InvalidFailure::new(
            "skill".into(),
            InvalidCause::Codec(CodecFailure::Utf8 {
                subject: Utf8Subject::Path(ral_core::path::shown(dir.join("SKILL.md"))),
                cause: error.utf8_error().into(),
            }),
        ))))
        .with_hint("skills are loaded as UTF-8 text only")
    })
}

pub(crate) fn refusal(cause: SkillFailure) -> Error {
    Error::new(Reason::host(&ExarchFailure::Skill(cause)))
}

/// A skill's frontmatter, for the `skill-list` builtin and the boot.
pub(crate) fn parse_skill(found: &SkillLocation) -> Result<Skill, Error> {
    skill_from_frontmatter(
        &read_skill_file(found)?,
        &found.name,
        &found.failure_place(),
    )
    .map_err(refusal)
}

/// The Markdown after the frontmatter, for the `skill` builtin.
pub(crate) fn read_skill_body(found: &SkillLocation) -> Result<String, Error> {
    let raw = read_skill_file(found)?;
    Ok(parse_frontmatter(&raw, &found.name, &found.failure_place())
        .map_err(refusal)?
        .content)
}

/// The skills of `root`: each entry that is a directory holding a `SKILL.md`,
/// found by walking it as the entry's name says, so a link to one is one.
/// In name order, whatever order the directory keeps.
fn scan_dir(root: &Path, judge: &mut impl Judge) -> Vec<SkillLocation> {
    let Some(dir) = judge.dir(&judge.anchor(root)) else {
        return Vec::new();
    };
    let Ok(entries) = dir.read_dir() else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(|entry| entry.name().as_os_str().to_owned().into_string().ok())
        .filter(|name| !name.starts_with('.'))
        .collect();
    names.sort_unstable();
    names
        .into_iter()
        .filter_map(|name| {
            let dir = root.join(&name);
            let file = judge.file(&judge.anchor(&dir.join("SKILL.md")))?;
            Some(SkillLocation {
                name,
                source: SkillSource::Disk {
                    dir,
                    file: Box::new(file),
                },
            })
        })
        .collect()
}

/// An Agent Skills name: 1–64 characters, lowercase alphanumerics and lone
/// interior hyphens.  The charset excludes `/` and `.`, so `skill <name>` joins
/// a validated name onto a root and calls that its path-traversal guard.
pub(crate) fn valid_skill_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 64 {
        return false;
    }
    let bytes = name.as_bytes();
    if bytes[0] == b'-' || bytes[bytes.len() - 1] == b'-' {
        return false;
    }
    let mut prev_hyphen = false;
    for &b in bytes {
        match b {
            b'a'..=b'z' | b'0'..=b'9' => prev_hyphen = false,
            b'-' => {
                if prev_hyphen {
                    return false;
                }
                prev_hyphen = true;
            }
            _ => return false,
        }
    }
    true
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
