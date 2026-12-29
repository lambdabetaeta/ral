//! How a grant becomes the layer that it denotes.

use super::freeze::{
    GrantResolver, PathBase, Placed, Selector, WrittenPath, grant_error, root_program,
};
use super::paths::Polar;
use super::toolchains::{LIBRARIES, Toolchain};
use super::value::{Grant, Item, Target};
use crate::authority::policy::{
    ExecAllow, ExecDeny, ExecRules, Extension, Extent, FsAllow, FsLayer, GrantPath, Join, Layer,
    Privilege, Rewritable, Rule, Veto, refuse_led, replaceable,
};
use crate::environ::is_common;
use crate::error::Error;
use crate::fact::{GrantFailure, Projection};
use crate::path::{
    self, Abbrev, Excluded, GrantSpelling, Kind, LexicalPath, PathRules, Trace, has_drive,
    names_a_path_for,
};
use std::ops::ControlFlow;

/// A grant, after its prefix in errors.
type Part<'a> = (&'a str, &'a Grant);

impl Grant {
    /// Resolve this grant against the receiving environment. A subject that
    /// `allow` does not name is `any`. Foreign absolute paths add no rules; an
    /// unmatched `run` name adds no allowance but can still be vetoed.
    ///
    /// # Errors
    /// A spelling that will not resolve, or whose walk fails, at the path
    /// of the value that wrote it, after the prefix; a path that [`refuse_led`]
    /// refuses.
    pub fn resolve(&self, err_prefix: &str, resolver: &GrantResolver) -> Result<Layer, Error> {
        resolved(&[(err_prefix, &self.filled())], resolver)
    }

    /// Resolve this grant for use as an extension: a subject that it does not
    /// name gains nothing.
    ///
    /// # Errors
    /// As [`Self::resolve`].
    pub fn resolve_extension(
        &self,
        err_prefix: &str,
        resolver: &GrantResolver,
    ) -> Result<Extension, Error> {
        resolved(&[(err_prefix, self)], resolver).map(Extension::of)
    }

    /// [`resolve`](Self::resolve) this grant with what extends it, as one: each
    /// is held against what all together let be written.
    ///
    /// # Errors
    /// As [`Self::resolve`].
    pub fn resolve_extended<'a>(
        &self,
        err_prefix: &str,
        extensions: impl IntoIterator<Item = (&'a str, &'a Self)>,
        resolver: &GrantResolver,
    ) -> Result<Layer, Error> {
        let base = self.filled();
        let mut parts = vec![(err_prefix, &base)];
        for extension in extensions {
            parts.push(extension);
        }
        resolved(&parts, resolver)
    }

    /// This grant for shells that start elsewhere: what it says of `cwd` and `gitdir` it says of
    /// those of `there`.
    ///
    /// # Errors
    /// Such a place that will not resolve.
    pub fn moored(mut self, there: &GrantResolver) -> Result<Self, Error> {
        let moor = |place: &mut WrittenPath| {
            let moves = matches!(place.base, PathBase::Cwd | PathBase::Gitdir);
            let at = moves.then(|| there.resolve_path(place)).transpose()?;
            if let Some(Some(at)) = &at {
                *place = WrittenPath::from(at);
            }
            // A folder in no repository has no `gitdir`.
            Ok(!matches!(at, Some(None)))
        };
        for side in [&mut self.allow, &mut self.deny] {
            keep(&mut side.read, moor)?;
            keep(&mut side.write, moor)?;
            keep(&mut side.run, |target| match target {
                Target::File(place) | Target::Dir(place) => moor(place),
                Target::Name(_) | Target::Bundled | Target::Select(_) => Ok(true),
            })?;
        }
        Ok(self)
    }

    /// Whether [`resolve_extended`](Self::resolve_extended) would withhold the network; no path is
    /// resolved.
    pub fn offline_extended<'a>(&self, extensions: impl IntoIterator<Item = &'a Self>) -> bool {
        let extensions = extensions.into_iter().map(Self::powers);
        let powers = extensions.fold(self.filled().powers(), Join::join);
        powers.withheld(&Privilege::Net).is_some()
    }

    fn files(&self, resolver: &GrantResolver) -> Result<FsLayer, Error> {
        let allow = |key, list| {
            entries(["allow", key], list, Some(&FsAllow::Any), |path| {
                Ok(granted::<Trace>(path, resolver)?.map(FsAllow::Prefix))
            })
        };
        let deny = |key, list| {
            entries(["deny", key], list, None, |path| {
                granted::<Excluded>(path, resolver)
            })
        };
        Ok(FsLayer::new(
            allow("read", self.allow.read.as_deref())?,
            allow("write", self.allow.write.as_deref())?,
            deny("read", self.deny.read.as_deref())?,
            deny("write", self.deny.write.as_deref())?,
        ))
    }

    fn programs(
        &self,
        resolver: &GrantResolver,
        rewritable: &Rewritable,
    ) -> Result<ExecRules, Error> {
        let any = Rule::Allow(ExecAllow::Any);
        let allow = entries(
            ["allow", "run"],
            self.allow.run.as_deref(),
            Some(&any),
            |target| target.rules::<Trace>(resolver, rewritable),
        )?;
        Ok(allow.into_iter().collect())
    }

    fn denied(
        &self,
        resolver: &GrantResolver,
        rewritable: &Rewritable,
    ) -> Result<ExecRules, Error> {
        let deny = entries(["deny", "run"], self.deny.run.as_deref(), None, |target| {
            target.rules::<Excluded>(resolver, rewritable)
        })?;
        Ok(deny.into_iter().collect())
    }
}

/// Change each entry of `list`, and leave out those of which `change` says no.
fn keep<T>(
    list: &mut Option<Vec<Item<T>>>,
    change: impl Fn(&mut T) -> Result<bool, Error>,
) -> Result<(), Error> {
    let Some(items) = list else { return Ok(()) };
    for mut item in std::mem::take(items) {
        if let Item::One(entry) = &mut item
            && !change(entry)?
        {
            continue;
        }
        items.push(item);
    }
    Ok(())
}

/// The union of `parts` on every list.
fn resolved(parts: &[Part], resolver: &GrantResolver) -> Result<Layer, Error> {
    let files = union(parts, |grant| grant.files(resolver))?;
    let rewritable = resolver.rewritable(&files);
    let allowed = union(parts, |grant| grant.programs(resolver, &rewritable))?;
    let denied = |rewritable: &_| union(parts, |grant| grant.denied(resolver, rewritable));
    let mut layer = Layer {
        files,
        run: allowed.join(denied(&rewritable)?),
        powers: union(parts, |grant| {
            entries(
                ["deny", "env"],
                grant.deny.env.as_deref(),
                Some(&()),
                |name| {
                    let common = || grant_error(GrantFailure::CommonDenied(name.0.clone()));
                    (!is_common(name)).then_some([()]).ok_or_else(common)
                },
            )?;
            Ok(grant.powers())
        })?,
    };
    refuse_led(&layer, &rewritable).map_err(|(side, why)| {
        let whole: Vec<_> = parts.iter().map(|(prefix, _)| *prefix).collect();
        (grant_error(why).at(Projection::Field(side.into()))).of(&whole.join(" with "))
    })?;
    // A denied name denies all that the `PATH` finds. What was passed over refuses nothing: it
    // only takes away.
    layer.run = layer.run.join(denied(&Rewritable::default())?);
    Ok(layer)
}

fn union<T: Join + Default>(
    parts: &[Part],
    of: impl Fn(&Grant) -> Result<T, Error>,
) -> Result<T, Error> {
    (parts.iter()).try_fold(T::default(), |all, (prefix, grant)| {
        Ok(all.join(of(grant).map_err(|e| e.of(prefix))?))
    })
}

/// What the entries of the list at `[side, key]` resolve to, `any` to `any`,
/// which is refused where that is `None`.
fn entries<T, R: Clone, I: IntoIterator<Item = R>>(
    [side, key]: [&str; 2],
    list: Option<&[Item<T>]>,
    any: Option<&R>,
    one: impl Fn(&T) -> Result<I, Error>,
) -> Result<Vec<R>, Error> {
    let mut all = Vec::new();
    for (index, item) in list.unwrap_or_default().iter().enumerate() {
        let entry = match item {
            Item::Any => (any.map(|any| vec![any.clone()]))
                .ok_or_else(|| grant_error(GrantFailure::AnyExcluded)),
            Item::One(item) => one(item).map(|entry| entry.into_iter().collect()),
        };
        all.extend(entry.map_err(|e| {
            (e.at(Projection::Index(index.into())))
                .at(Projection::Field(key.into()))
                .at(Projection::Field(side.into()))
        })?);
    }
    Ok(all)
}

fn granted<W: Polar>(
    path: &WrittenPath,
    resolver: &GrantResolver,
) -> Result<Option<GrantPath<W::Grant>>, Error> {
    resolver
        .walked::<W>(path)
        .and_then(|placed| placed.map(Placed::grant).transpose())
        .map_err(|e| e.at(Projection::Payload(path.base.tag().to_owned())))
}

impl Target {
    fn rules<W: Keyed>(
        &self,
        resolver: &GrantResolver,
        rewritable: &Rewritable,
    ) -> Result<Vec<Rule>, Error> {
        match self {
            Self::Name(name) => bare_name(name)
                .and_then(|()| {
                    let path = resolver.var("PATH");
                    name_rules::<W>(name, path.as_deref(), cfg!(unix), rewritable)
                })
                .map_err(|e| e.at(Projection::Payload("name".into()))),
            Self::Bundled => Ok(vec![W::bundled()]),
            Self::File(path) => file_rules::<W>(path, resolver),
            Self::Dir(path) => dir_rules::<W>(granted::<W>(path, resolver).map(Vec::from_iter)),
            Self::Select(selector) => {
                let system = *selector == Selector::Toolchain(Toolchain::System);
                let library = |dir: &GrantPath<_>| LIBRARIES.contains(&dir.written.as_str());
                let rules = dir_rules::<W>(resolver.selector::<W>(*selector))?.into_iter();
                let marked = rules.map(|rule| match rule {
                    Rule::Allow(ExecAllow::Dir(dir)) if system && library(&dir) => {
                        Rule::Allow(ExecAllow::Library(dir))
                    }
                    rule => rule,
                });
                Ok(marked.collect())
            }
        }
    }
}
fn bare_name(name: &str) -> Result<(), Error> {
    if !path_shaped(name) {
        return Ok(());
    }
    Err(grant_error(GrantFailure::BareNameRequired(name.into())))
}

/// Use Windows path syntax on every host so bare-name validation is portable.
fn path_shaped(name: &str) -> bool {
    name.is_empty()
        || has_drive(name)
        || names_a_path_for(name, PathRules::Windows)
        || matches!(name, "." | "..")
        || name.starts_with("xdg:")
        || Abbrev::parse_for(name, PathRules::Windows).is_some()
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
    rules().map_err(|e: Error| e.at(Projection::Payload(path.base.tag().to_owned())))
}

fn dir_rules<W: Keyed>(dirs: Result<Vec<GrantPath<W::Grant>>, Error>) -> Result<Vec<Rule>, Error> {
    dirs.map(|dirs| dirs.into_iter().map(W::dir).collect())
        .map_err(|e| e.at(Projection::Payload("dir".into())))
}

/// How a walked key becomes a rule, by the polarity that walked it: an
/// allowance keeps the position, an exclusion the holds.
pub(crate) trait Keyed: Polar {
    /// # Errors
    /// A file key naming the root (the root is a directory, not a program),
    /// or what the polarity refuses of the root.
    fn file(path: GrantPath<Self::Grant>) -> Result<Rule, Error>;
    fn dir(path: GrantPath<Self::Grant>) -> Rule;
    /// Every bundled tool, and no file.
    fn bundled() -> Rule;
    /// Whether a bare name means every file that the `PATH` finds, or the first.
    const EVERY_FOUND: bool;
    /// A bare name: the tool bundled under it and the files the `PATH` found,
    /// never the root; for an exclusion the veto on the name everywhere.
    ///
    /// # Errors
    /// What the polarity refuses of a found file.
    fn name(name: &str, bundled: bool, found: Vec<GrantPath<Self>>) -> Result<Vec<Rule>, Error>;
}

impl Keyed for Trace {
    fn file(path: GrantPath<Extent>) -> Result<Rule, Error> {
        if path.real.position.is_none() {
            return Err(root_program(&path.written));
        }
        let (file, found_as) = (path, None);
        Ok(Rule::Allow(ExecAllow::File { file, found_as }))
    }

    fn dir(path: GrantPath<Extent>) -> Rule {
        Rule::Allow(ExecAllow::Dir(path))
    }

    fn bundled() -> Rule {
        Rule::Allow(ExecAllow::Bundled)
    }

    const EVERY_FOUND: bool = false;

    fn name(name: &str, bundled: bool, found: Vec<GrantPath<Self>>) -> Result<Vec<Rule>, Error> {
        let tool = bundled.then(|| Rule::Allow(ExecAllow::Tool(name.into())));
        let files = found.into_iter().map(|path| {
            Rule::Allow(ExecAllow::File {
                file: path.extent(),
                found_as: Some(name.into()),
            })
        });
        Ok(tool.into_iter().chain(files).collect())
    }
}

impl Keyed for Excluded {
    fn file(path: GrantPath<Self>) -> Result<Rule, Error> {
        Ok(Rule::Deny(Box::new(ExecDeny::File(path))))
    }

    fn dir(path: GrantPath<Self>) -> Rule {
        Rule::Deny(Box::new(ExecDeny::Dir(path)))
    }

    fn bundled() -> Rule {
        Rule::Deny(Box::new(ExecDeny::Bundled))
    }

    const EVERY_FOUND: bool = true;

    fn name(name: &str, _: bool, found: Vec<GrantPath<Self>>) -> Result<Vec<Rule>, Error> {
        let veto = ExecDeny::Name(Veto::of(name));
        let files = (found.into_iter()).map(|path| Self::grant(path).map(ExecDeny::File));
        (files.chain([Ok(veto)]))
            .map(|deny| Ok(Rule::Deny(Box::new(deny?))))
            .collect()
    }
}

/// Resolve a bundled tool and search absolute `PATH` entries for the files of
/// its name, passing over any that is, or was reached by way of something,
/// [`replaceable`] by any; an exclusion takes the first even so.
/// Exclusions veto the bare name even when nothing is found.
///
/// # Errors
/// A found file that no grant can hold (not UTF-8) or whose walk fails, named.
pub(crate) fn name_rules<W: Keyed>(
    name: &str,
    path: Option<&str>,
    unix_available: bool,
    rewritable: &Rewritable,
) -> Result<Vec<Rule>, Error> {
    let mut found: Vec<LexicalPath> = Vec::new();
    let _: Result<(), _> = path::search(name, path, None, |candidate| {
        if let Some(at) = candidate.program() {
            let route = at.passed().iter().chain([at.real()]);
            let first = W::EVERY_FOUND && found.is_empty();
            if first || replaceable(route, &rewritable.by_any).is_none() {
                found.push(candidate.spelled.clone());
            }
        }
        if W::EVERY_FOUND || found.is_empty() {
            ControlFlow::Continue(())
        } else {
            ControlFlow::Break(())
        }
    });
    let held = |hit: LexicalPath| {
        let spelled = GrantSpelling::from_path(hit.as_path()).map_err(|why| {
            Error::invalid(
                "grant",
                crate::fact::InvalidCause::Path(crate::fact::PathFailure::from(&why)),
            )
            .with_context(format!(
                "{} is found at '{}' on the PATH",
                crate::text::code(&format!("`name {name}")),
                path::shown(hit.as_path()),
            ))
        })?;
        GrantPath::<W>::walked(spelled)
    };
    let found = found.into_iter().map(held).collect::<Result<_, _>>()?;
    W::name(name, crate::uutils::bundled(name, unix_available), found)
}
