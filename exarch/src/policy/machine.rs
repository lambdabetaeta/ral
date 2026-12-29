//! What the config files mean for shells in another folder, or in a machine.

use super::{CapabilityFile, Ceiling, Profile};
use ral_core::authority::grant::freeze::{GrantResolver, WrittenPath};
use ral_core::authority::grant::value::{Grant, Item, Side, Target};
use ral_core::environ::EnvVars;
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
        let there = GrantResolver::at(EnvVars::new(), folder.clone());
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
        let Side {
            read, write, run, ..
        } = &self.grant.deny;
        let file = |item: &Item<WrittenPath>| match item {
            Item::Any => Item::Any,
            Item::One(place) => Item::One(Target::File(place.clone())),
        };
        let denials = (read.iter().flatten().map(|item| ("read", file(item))))
            .chain(
                (write.iter().flatten().filter(|_| !read_only)).map(|item| ("write", file(item))),
            )
            .chain(run.iter().flatten().cloned().map(|item| ("run", item)));
        let cwd = CwdPath::new(root.as_path().into()).expect("a real path is absolute");
        let at = GrantResolver::at(EnvVars::new(), cwd);
        for (what, item) in denials {
            let (told, place) = match &item {
                Item::Any if what == "run" => continue,
                Item::Any => ("`any".into(), None),
                Item::One(target @ (Target::File(place) | Target::Dir(place))) => {
                    (target.to_string(), Some(place))
                }
                Item::One(_) => continue,
            };
            let meets = match place.map(|place| at.resolve_path(place)).transpose()? {
                None => true,
                Some(None) => false,
                Some(Some(place)) => path::whereabouts(place.as_str().as_ref())
                    .map_or(true, |place| place.meets(root)),
            };
            if meets {
                return Ok(Some(format!("`{what}: [{told}]`")));
            }
        }
        Ok(None)
    }
}
