//! What the config files mean for shells in another folder, or in a machine.

use super::{CapabilityFile, Ceiling, Profile, without_session};
use ral_core::authority::grant::freeze::WrittenPath;
use ral_core::authority::grant::value::{Grant, Item, Side, Target};
use ral_core::error::Error;
use ral_core::path::{self, CwdPath};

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

    /// Each denial of files or of programs by their place: its key, that place, `None` for any
    /// file, and how it is written.
    pub(crate) fn placed_denials(
        &self,
    ) -> impl Iterator<Item = (&'static str, Option<&WrittenPath>, String)> {
        let Side {
            read, write, run, ..
        } = &self.grant.deny;
        let files = [("read", read), ("write", write)]
            .into_iter()
            .flat_map(|(key, items)| {
                items.iter().flatten().map(move |item| match item {
                    Item::Any => (key, None, "`any".into()),
                    Item::One(place) => (key, Some(place), Target::File(place.clone()).to_string()),
                })
            });
        let programs = run.iter().flatten().filter_map(|item| match item {
            Item::One(target @ (Target::File(place) | Target::Dir(place))) => {
                Some(("run", Some(place), target.to_string()))
            }
            _ => None,
        });
        (files.chain(programs)).map(|(key, place, told)| (key, place, format!("`{key}: [{told}]`")))
    }
}
