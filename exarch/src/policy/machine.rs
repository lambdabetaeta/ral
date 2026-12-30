//! What the config files mean for shells in another folder, or in a machine.

use super::{CapabilityFile, Ceiling, Profile, without_session};
use ral_core::authority::grant::freeze::{PathBase, WrittenPath};
use ral_core::authority::grant::value::{Grant, Item, Side, Target};
use ral_core::error::Error;
use ral_core::path::{self, CwdPath, RealPath};

/// A machine's ceiling: `base` alone says what is allowed there, for the config files speak of this
/// computer. Their denials hold there too, but those of files, which
/// [`crate::folders::holds_in_a_machine`] looks at.
pub(crate) fn machine_ceiling(profile: Profile, base: Grant, config: &[CapabilityFile]) -> Ceiling {
    let denials = config.iter().map(|read| Grant {
        deny: read.machine_denials(),
        ..Grant::default()
    });
    let named = |grant| ("the machine's grant".into(), grant);
    let held = denials.filter(|_| profile != Profile::Dangerous).map(named);
    vec![(named(base), held.collect())]
}

impl CapabilityFile {
    /// This file for shells that start elsewhere: its `cwd` is `folder`.
    ///
    /// # Errors
    /// A place of `folder` that cannot be found.
    pub(crate) fn moored(self, folder: &CwdPath) -> Result<Self, Error> {
        let there = without_session(folder);
        let grant =
            (self.grant.moored(&there)).map_err(|e| e.with_context(path::shown(&self.path)))?;
        Ok(Self { grant, ..self })
    }

    /// What it denies that a machine can hold: all but files.
    pub(crate) fn machine_denials(&self) -> Side {
        Side {
            read: None,
            write: None,
            ..self.grant.deny.clone()
        }
    }

    /// The first denial of a file or program of which `breaks` holds, given its key and its place,
    /// `None` for any.
    fn denial(
        &self,
        breaks: impl Fn(&str, Option<&WrittenPath>) -> Result<bool, Error>,
    ) -> Result<Option<String>, Error> {
        let Side {
            read, write, run, ..
        } = &self.grant.deny;
        let file = |item: &Item<WrittenPath>| match item {
            Item::Any => Item::Any,
            Item::One(place) => Item::One(Target::File(place.clone())),
        };
        let denials = (read.iter().flatten().map(|item| ("read", file(item))))
            .chain(write.iter().flatten().map(|item| ("write", file(item))))
            .chain(run.iter().flatten().cloned().map(|item| ("run", item)));
        for (what, item) in denials {
            let (told, place) = match &item {
                Item::Any if what == "run" => continue,
                Item::Any => ("`any".into(), None),
                Item::One(target @ (Target::File(place) | Target::Dir(place))) => {
                    (target.to_string(), Some(place))
                }
                Item::One(_) => continue,
            };
            if breaks(what, place)? {
                return Ok(Some(format!("`{what}: [{told}]`")));
            }
        }
        Ok(None)
    }

    /// The first denial of a place in the scratch, all of which a machine's programs reach.
    pub(crate) fn denied_in_scratch(&self) -> Result<Option<String>, Error> {
        self.denial(|_, place| Ok(place.is_some_and(in_scratch)))
    }

    /// The first denial, `moored`, of what lies in the folder `root` or around it, which is not to
    /// be written at all if `read_only`.
    ///
    /// # Errors
    /// A place that cannot be found.
    pub(crate) fn denied_in(
        &self,
        root: &RealPath,
        read_only: bool,
    ) -> Result<Option<String>, Error> {
        let cwd = CwdPath::new(root.as_path().into()).expect("a real path is absolute");
        let at = without_session(&cwd);
        self.denial(|what, place| match place {
            _ if read_only && what == "write" => Ok(false),
            Some(place) if !in_scratch(place) => Ok(at.resolve_path(place)?.is_some_and(|place| {
                path::whereabouts(place.as_str().as_ref()).map_or(true, |place| place.meets(root))
            })),
            // Where a machine has its scratch, this computer cannot tell.
            _ => Ok(true),
        })
    }
}

fn in_scratch(place: &WrittenPath) -> bool {
    place.base == PathBase::Scratch
}
