//! How a grant's axes become the layer they denote.

use super::freeze::{
    GrantResolver, Placed, WrittenPath, at_field, at_index, at_payload, grant_error, root_program,
};
use super::paths::Polar;
use super::value::{ExecTable, FsTable, Grant, Target};
use crate::authority::policy::{
    ExecAllow, ExecDeny, ExecRules, Extension, Extent, FsLayer, GrantPath, Resolved, Rule, Veto,
};
use crate::error::Error;
use crate::fact::GrantFailure;
use crate::path::{
    self, Excluded, GrantSpelling, Kind, PathRules, SigilHead, Trace, has_drive, names_a_path_for,
};

impl Grant {
    /// Resolve this grant against the receiving environment. An omitted axis
    /// inherits. Foreign absolute paths add no rules; an unmatched exec name
    /// adds no allowance but can still be vetoed.
    ///
    /// # Errors
    /// A spelling that will not resolve, or whose walk fails, at the path
    /// of the value that wrote it and in the context of its axis.
    pub fn resolve(
        &self,
        err_prefix: &str,
        resolver: &GrantResolver,
    ) -> Result<Grant<Resolved>, Error> {
        let within = |axis: &'static str| {
            move |error| at_field(error, axis).with_context(format!("{err_prefix} {axis}"))
        };
        self.try_map(
            |exec| exec.rules(resolver).map_err(within("exec")),
            |fs| fs.layer(resolver).map_err(within("fs")),
        )
    }

    /// Resolve this grant for use as an extension. An omitted axis adds nothing.
    ///
    /// # Errors
    /// As [`Self::resolve`].
    pub fn resolve_extension(
        &self,
        err_prefix: &str,
        resolver: &GrantResolver,
    ) -> Result<Extension, Error> {
        self.resolve(err_prefix, resolver).map(Extension::of)
    }
}

impl ExecTable {
    fn rules(&self, resolver: &GrantResolver) -> Result<ExecRules, Error> {
        let allow = targets::<Trace>(&self.allow, resolver).map_err(|e| at_field(e, "allow"))?;
        let deny = targets::<Excluded>(&self.deny, resolver).map_err(|e| at_field(e, "deny"))?;
        Ok(allow.into_iter().chain(deny).collect())
    }
}

impl FsTable {
    fn layer(&self, resolver: &GrantResolver) -> Result<FsLayer, Error> {
        let read = paths::<Trace>(&self.read, resolver).map_err(|e| at_field(e, "read"))?;
        let write = paths::<Trace>(&self.write, resolver).map_err(|e| at_field(e, "write"))?;
        let deny = paths::<Excluded>(&self.deny, resolver).map_err(|e| at_field(e, "deny"))?;
        Ok(FsLayer::new(read, write, deny))
    }
}

fn paths<W: Polar>(
    list: &[WrittenPath],
    resolver: &GrantResolver,
) -> Result<Vec<GrantPath<W::Grant>>, Error> {
    (list.iter().enumerate())
        .filter_map(|(index, path)| {
            granted::<W>(path, resolver)
                .map_err(|e| at_index(e, index))
                .transpose()
        })
        .collect()
}

fn granted<W: Polar>(
    path: &WrittenPath,
    resolver: &GrantResolver,
) -> Result<Option<GrantPath<W::Grant>>, Error> {
    resolver
        .walked::<W>(path)
        .and_then(|placed| placed.map(Placed::grant).transpose())
        .map_err(|e| at_payload(e, &path.base.tag()))
}

fn targets<W: Keyed>(list: &[Target], resolver: &GrantResolver) -> Result<Vec<Rule>, Error> {
    let rules = (list.iter().enumerate())
        .map(|(index, target)| target.rules::<W>(resolver).map_err(|e| at_index(e, index)))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rules.into_iter().flatten().collect())
}

impl Target {
    fn rules<W: Keyed>(&self, resolver: &GrantResolver) -> Result<Vec<Rule>, Error> {
        match self {
            Self::Name(name) => bare_name(name)
                .and_then(|()| name_rules::<W>(name, resolver.var("PATH").as_deref(), cfg!(unix)))
                .map_err(|e| at_payload(e, "name")),
            Self::File(path) => file_rules::<W>(path, resolver),
            Self::Dir(path) => dir_rules::<W>(granted::<W>(path, resolver).map(Vec::from_iter)),
            Self::Select(selector) => dir_rules::<W>(resolver.selector::<W>(*selector)),
        }
    }
}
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

fn file_rules<W: Keyed>(path: &WrittenPath, resolver: &GrantResolver) -> Result<Vec<Rule>, Error> {
    let rules = || {
        let Some(placed) = resolver.walked::<W>(path)? else {
            return Ok(vec![]);
        };
        if let Placed::Walked(walked) = &placed
            && walked.real.followed().kind() == Some(Kind::Dir)
        {
            return Err(grant_error(GrantFailure::ProgramIsDirectory(Target::File(
                path.clone(),
            ))));
        }
        Ok(vec![W::file(placed.grant()?)?])
    };
    rules().map_err(|e| at_payload(e, &path.base.tag()))
}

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
            GrantSpelling::from_path(&hit).map_err(|why| {
                Error::invalid(
                    "grant",
                    crate::fact::InvalidCause::Path(crate::fact::PathFailure::from(&why)),
                )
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
