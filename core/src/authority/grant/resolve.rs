//! How a grant's axes become the layer they denote.

use super::freeze::{
    FreezeCtx, Place, Placed, at_field, at_index, at_payload, grant_error, root_program,
};
use super::paths::Polar;
use super::value::{Axes, ExecTable, FsTable, Target};
use crate::authority::policy::{
    ExecAllow, ExecDeny, ExecRules, Extent, Fragment, FsLayer, GrantLayer, GrantPath, Rule, Veto,
};
use crate::error::Error;
use crate::fact::GrantFailure;
use crate::path::{
    self, Excluded, FrozenPath, Kind, PathRules, SigilHead, Trace, has_drive, names_a_path_for,
};

impl Axes {
    /// The layer these axes denote, every spelling walked against `ctx`:
    /// the one freeze, whoever wrote them.  An axis left out inherits.
    ///
    /// Two spellings are dropped as dead rather than refused: a path rooted
    /// under a foreign platform's convention, which can never match an access
    /// here, and a bare exec name that finds nothing here, neither a file on
    /// the `PATH` nor a tool this platform bundles.
    ///
    /// # Errors
    /// A spelling that will not resolve, or whose walk fails, at the path
    /// of the value that wrote it and in the context of its axis.
    pub fn freeze(&self, err_prefix: &str, ctx: &FreezeCtx) -> Result<GrantLayer, Error> {
        let within = |axis: &'static str| {
            move |error| at_field(error, axis).with_context(format!("{err_prefix} {axis}"))
        };
        Ok(GrantLayer {
            exec: (self.exec.as_ref().map(|exec| exec.rules(ctx)))
                .transpose()
                .map_err(within("exec"))?,
            fs: (self.fs.as_ref().map(|fs| fs.layer(ctx)))
                .transpose()
                .map_err(within("fs"))?,
            net: self.net,
            gpu: self.gpu,
            editor: self.editor.clone(),
            shell: self.shell.clone(),
        })
    }

    /// As [`freeze`](Self::freeze), read as an extension: an axis left out
    /// states nothing.
    ///
    /// # Errors
    /// As [`freeze`](Self::freeze).
    pub fn fragment(&self, err_prefix: &str, ctx: &FreezeCtx) -> Result<Fragment, Error> {
        self.freeze(err_prefix, ctx).map(Fragment::of)
    }
}

impl ExecTable {
    /// `allow` walked as allowances, `deny` as exclusions.
    fn rules(&self, ctx: &FreezeCtx) -> Result<ExecRules, Error> {
        let allow = targets::<Trace>(&self.allow, ctx).map_err(|e| at_field(e, "allow"))?;
        let deny = targets::<Excluded>(&self.deny, ctx).map_err(|e| at_field(e, "deny"))?;
        Ok(allow.into_iter().chain(deny).collect())
    }
}

impl FsTable {
    /// `read` and `write` walked as allowances, `deny` as exclusions.
    fn layer(&self, ctx: &FreezeCtx) -> Result<FsLayer, Error> {
        let read = places::<Trace>(&self.read, ctx).map_err(|e| at_field(e, "read"))?;
        let write = places::<Trace>(&self.write, ctx).map_err(|e| at_field(e, "write"))?;
        let deny = places::<Excluded>(&self.deny, ctx).map_err(|e| at_field(e, "deny"))?;
        Ok(FsLayer::new(read, write, deny))
    }
}

/// The places of an fs list, each walked as polarity `W` walks; a dead one
/// is dropped.
fn places<W: Polar>(list: &[Place], ctx: &FreezeCtx) -> Result<Vec<GrantPath<W::Grant>>, Error> {
    (list.iter().enumerate())
        .filter_map(|(index, place)| {
            granted::<W>(place, ctx)
                .map_err(|e| at_index(e, index))
                .transpose()
        })
        .collect()
}

/// `place` walked and granted as polarity `W` makes it, `None` for the dead
/// grant; a refusal stands under its tag.
fn granted<W: Polar>(place: &Place, ctx: &FreezeCtx) -> Result<Option<GrantPath<W::Grant>>, Error> {
    ctx.walked::<W>(place)
        .and_then(|placed| placed.map(Placed::grant).transpose())
        .map_err(|e| at_payload(e, &place.anchor.tag()))
}

/// The rules of an `allow` or `deny` list at polarity `W`, a refusal at its
/// index.
fn targets<W: Keyed>(list: &[Target], ctx: &FreezeCtx) -> Result<Vec<Rule>, Error> {
    let rules = (list.iter().enumerate())
        .map(|(index, target)| target.rules::<W>(ctx).map_err(|e| at_index(e, index)))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rules.into_iter().flatten().collect())
}

impl Target {
    /// The rules polarity `W` makes of this target, a refusal under the
    /// payload that wrote it.
    fn rules<W: Keyed>(&self, ctx: &FreezeCtx) -> Result<Vec<Rule>, Error> {
        match self {
            Self::Name(name) => bare_name(name)
                .and_then(|()| name_rules::<W>(name, ctx.var("PATH").as_deref(), cfg!(unix)))
                .map_err(|e| at_payload(e, "name")),
            Self::File(place) => file_rules::<W>(place, ctx),
            Self::Dir(place) => dir_rules::<W>(granted::<W>(place, ctx).map(Vec::from_iter)),
            Self::Select(selector) => dir_rules::<W>(ctx.selector::<W>(*selector)),
        }
    }
}

/// A name is a bare command name; a path is a place, which is judged by its
/// own rules.
fn bare_name(name: &str) -> Result<(), Error> {
    if !path_shaped(name) {
        return Ok(());
    }
    Err(grant_error(GrantFailure::BareNameRequired(name.into())))
}

/// Whether `name` reads as a place rather than a command name: empty,
/// drive-headed, a path by [`names_a_path_for`], a dot directory, or
/// sigil-headed.  A name is judged under Windows rules on every host, the
/// stricter reading, so a profile refuses alike everywhere: `a\b` is a bare
/// filename under Posix rules, but a profile that loaded on Linux must not
/// fail on Windows.
fn path_shaped(name: &str) -> bool {
    name.is_empty()
        || has_drive(name)
        || names_a_path_for(name, PathRules::Windows)
        || matches!(name, "." | "..")
        || SigilHead::of_for(name, PathRules::Windows).is_some()
}

/// An unwrapped place names one executable; a directory there is a mistake
/// the author can fix by wrapping it in `dir`.  A refusal stands under the
/// place's tag.
fn file_rules<W: Keyed>(place: &Place, ctx: &FreezeCtx) -> Result<Vec<Rule>, Error> {
    let rules = || {
        let Some(placed) = ctx.walked::<W>(place)? else {
            return Ok(vec![]);
        };
        if let Placed::Walked(walked) = &placed
            && walked.real.followed().kind() == Some(Kind::Dir)
        {
            return Err(grant_error(GrantFailure::ProgramIsDirectory(Target::File(
                place.clone(),
            ))));
        }
        Ok(vec![W::file(placed.grant()?)?])
    };
    rules().map_err(|e| at_payload(e, &place.anchor.tag()))
}

/// `dir D`: every directory `D`, a place or a selector, resolved to; a
/// refusal stands under `dir`.
fn dir_rules<W: Keyed>(dirs: Result<Vec<GrantPath<W::Grant>>, Error>) -> Result<Vec<Rule>, Error> {
    dirs.map(|dirs| dirs.into_iter().map(W::dir).collect())
        .map_err(|e| at_payload(e, "dir"))
}

/// How a walked key becomes a rule, by the polarity that walked it: an
/// allowance keeps the position, an exclusion the holds.
pub(crate) trait Keyed: Polar {
    /// # Errors
    /// A file key naming the root (the root is a directory, not a program),
    /// or what the polarity refuses of the root.
    fn file(path: GrantPath<Self::Grant>) -> Result<Rule, Error>;
    fn dir(path: GrantPath<Self::Grant>) -> Rule;
    /// A bare name: the tool bundled under it and the file the `PATH` found,
    /// never the root; for an exclusion the veto on the name everywhere.
    ///
    /// # Errors
    /// What the polarity refuses of the found file.
    fn name(name: &str, bundled: bool, found: Option<GrantPath<Self>>) -> Result<Vec<Rule>, Error>;
}

impl Keyed for Trace {
    fn file(path: GrantPath<Extent>) -> Result<Rule, Error> {
        match path.real {
            Extent::Under { position: real, .. } => Ok(Rule::Allow(ExecAllow::File {
                real,
                written: path.written,
                found_as: None,
            })),
            Extent::Everywhere => Err(root_program(&path.written)),
        }
    }

    fn dir(path: GrantPath<Extent>) -> Rule {
        Rule::Allow(ExecAllow::Dir(path))
    }

    fn name(name: &str, bundled: bool, found: Option<GrantPath<Self>>) -> Result<Vec<Rule>, Error> {
        let tool = bundled.then(|| Rule::Allow(ExecAllow::Tool(name.into())));
        let file = found.map(|path| {
            Rule::Allow(ExecAllow::File {
                real: path.real.real().clone(),
                written: path.written,
                found_as: Some(name.into()),
            })
        });
        Ok(tool.into_iter().chain(file).collect())
    }
}

impl Keyed for Excluded {
    fn file(path: GrantPath<Self>) -> Result<Rule, Error> {
        Ok(Rule::Deny(Box::new(ExecDeny::File(path))))
    }

    fn dir(path: GrantPath<Self>) -> Rule {
        Rule::Deny(Box::new(ExecDeny::Dir(path)))
    }

    fn name(name: &str, _: bool, found: Option<GrantPath<Self>>) -> Result<Vec<Rule>, Error> {
        let file = found
            .map(Self::grant)
            .transpose()?
            .map(|path| Rule::Deny(Box::new(ExecDeny::File(path))));
        let veto = Rule::Deny(Box::new(ExecDeny::Name(Veto::of(name))));
        Ok(file.into_iter().chain([veto]).collect())
    }
}

/// The rules a bare `name` makes on `path`: the bundled tool, where this
/// platform bundles it (`unix_available` says whether it counts the Unix-only
/// ones), and the file the `PATH` finds, walked as its polarity walks; a name
/// found nowhere makes no allowance and keeps its veto.  The `PATH` is read
/// on its absolute entries: a relative entry is the environment's, not a
/// grant's.
///
/// # Errors
/// A found file that no grant can hold (not UTF-8) or whose walk fails, named.
pub(crate) fn name_rules<W: Keyed>(
    name: &str,
    path: Option<&str>,
    unix_available: bool,
) -> Result<Vec<Rule>, Error> {
    let found = path::locate(name, path, None)
        .map(|hit| {
            FrozenPath::freeze(&hit).map_err(|why| {
                super::freeze::invalid_error(crate::fact::InvalidCause::Path(
                    crate::fact::PathFailure::from(&why),
                ))
                .with_context(format!(
                    "{} is found at '{}' on the PATH",
                    crate::text::code(&format!("`name {name}")),
                    path::shown(&hit),
                ))
            })
        })
        .transpose()?
        .map(GrantPath::<W>::walked)
        .transpose()?;
    W::name(name, crate::uutils::bundled(name, unix_available), found)
}
