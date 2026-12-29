//! Grant polarity and the walks that construct resolved paths.

use super::freeze::{root_exclusion, unwalkable};
use crate::authority::policy::{Extent, GrantPath};
use crate::error::Error;
use crate::path::{Excluded, GrantSpelling, Trace, Walked};

/// Converts a walk to an allowance's extent or an exclusion's evidence.
pub trait Polar: Walked {
    type Grant;

    /// Whether a place counts though it is not seen: an exclusion holds the name of a
    /// folder that a selector chose, for what may yet stand there, and is refused
    /// where a `gitdir` may not be looked up.
    const HOLDS_UNSEEN: bool;

    /// The grant of the root spelling `/`, which names everywhere on every
    /// host and which no host walks.
    ///
    /// # Errors
    /// What the polarity refuses of the root.
    fn root(written: GrantSpelling) -> Result<GrantPath<Self::Grant>, Error>;

    /// The grant of a spelling walked, which may have reached the root.
    ///
    /// # Errors
    /// What the polarity refuses of a walk that reached the root.
    fn grant(walked: GrantPath<Self>) -> Result<GrantPath<Self::Grant>, Error>;
}

impl Polar for Trace {
    type Grant = Extent;
    const HOLDS_UNSEEN: bool = false;

    fn root(written: GrantSpelling) -> Result<GrantPath<Extent>, Error> {
        Ok(GrantPath {
            written,
            real: Extent::default(),
        })
    }

    fn grant(walked: GrantPath<Self>) -> Result<GrantPath<Extent>, Error> {
        Ok(walked.extent())
    }
}

impl Polar for Excluded {
    type Grant = Self;
    const HOLDS_UNSEEN: bool = true;

    /// The root holds no object to name and means `deny_all`.
    fn root(written: GrantSpelling) -> Result<GrantPath<Self>, Error> {
        Err(root_exclusion(&written))
    }

    /// A link to the root is the root under another name.
    fn grant(walked: GrantPath<Self>) -> Result<GrantPath<Self>, Error> {
        if walked.real.followed().real().is_universal() {
            return Err(root_exclusion(&walked.written));
        }
        Ok(walked)
    }
}

impl<W: Polar> GrantPath<W> {
    /// `written` resolved as the decoder resolves an `absolute` place: a
    /// test fixture.
    ///
    /// # Errors
    /// What the decoder refuses of the place.
    ///
    /// # Panics
    /// On a spelling absolute only on another platform.
    #[cfg(test)]
    pub(crate) fn walk(written: GrantSpelling) -> Result<GrantPath<W::Grant>, Error> {
        super::freeze::Placed::<W>::absolute(&written.into_string())?
            .expect("a fixture's rule is absolute under this platform's rules")
            .grant()
    }

    /// Walk `written`, including absent tails, before applying grant polarity.
    pub(crate) fn walked(written: GrantSpelling) -> Result<Self, Error> {
        let real = W::walk(&written.lexical()).map_err(|e| unwalkable(&written, &e))?;
        Ok(Self { written, real })
    }
}
