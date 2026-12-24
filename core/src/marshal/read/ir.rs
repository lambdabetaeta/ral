//! Admit a decoded term in place: check what its types cannot say.

use crate::data::json::on_json_stack;
use crate::fact::{DecodeCause, DecodeFailure};
use crate::ir::{CompKind, DefineSchemes, Part, Val};
use crate::source::Spanned;
use crate::syntax::{NESTING_DEPTH_LIMIT, Name, Pattern};
use crate::typecheck::table::{Form, declared};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::HashSet;
use std::sync::Arc;

/// A term or scheme as it arrived; [`Self::admit`] is the only way out.
#[derive(Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Unadmitted<T>(Arc<T>);

impl<T> From<Arc<T>> for Unadmitted<T> {
    fn from(sent: Arc<T>) -> Self {
        Self(sent)
    }
}

impl<T> Unadmitted<T>
where
    for<'a> &'a T: Into<Part<'a>>,
{
    /// # Errors
    /// The first part that is not what the term says, and the way to it.
    pub(crate) fn admit(&self) -> Result<Arc<T>, DecodeFailure> {
        admit((&*self.0).into(), 0).map(|()| Arc::clone(&self.0))
    }
}

/// `depth` counts the positive values around `part`: `Value::close` recurses
/// through them, so the parser's own nesting cap holds here too.
fn admit(part: Part<'_>, depth: usize) -> Result<(), DecodeFailure> {
    on_json_stack(|| {
        let depth = match part {
            Part::Val(Val::List(_) | Val::Record(_) | Val::Map(_) | Val::Variant { .. }) => {
                depth + 1
            }
            Part::Val(_) | Part::Fields(_) => depth,
            _ => 0,
        };
        if let Part::Val(value) = part
            && depth > NESTING_DEPTH_LIMIT
        {
            let cause = DecodeCause::TooDeep(NESTING_DEPTH_LIMIT.into());
            return Err(DecodeFailure::new(cause).payload(<&str>::from(value)));
        }
        check(part)?;
        part.each(&mut |way, part| admit(part, depth).map_err(|error| way.locate(error)))
    })
}

/// What `part` itself must say, its own parts aside.
fn check(part: Part<'_>) -> Result<(), DecodeFailure> {
    match part {
        Part::Comp(Spanned {
            item: CompKind::Within { opts, .. },
            ..
        }) => {
            let table = declared(Form::Within);
            let mut keys = opts.shape().keys();
            keys.find(|key| table.holds(key).is_none())
                .map_or(Ok(()), |key| {
                    let unknown = DecodeFailure::new(table.unknown_key(key));
                    Err(unknown.field("opts").payload("Within").field("item"))
                })
        }
        Part::Fields(node) => check_sorted_keys(node.shape().keys()),
        Part::Update(entries) => {
            let mut seen = HashSet::with_capacity(entries.len());
            let repeat = entries.iter().position(|(key, _)| !seen.insert(key));
            repeat.map_or(Ok(()), |at| Err(misplaced(&entries[at].0, at, true)))
        }
        Part::Member(index, group) => {
            let members = group.shape().len();
            if index < members {
                return Ok(());
            }
            Err(DecodeFailure::new(DecodeCause::RecIndex {
                index: index.into(),
                members: members.into(),
            }))
        }
        Part::Site(site) => site.graph.check().map_err(|error| error.field("graph")),
        Part::Scheme(scheme) => scheme.check(),
        Part::Definition(pattern, schemes) => bind_exactly(pattern, schemes),
        Part::Comp(_)
        | Part::Val(_)
        | Part::Thunk(_)
        | Part::Group(_)
        | Part::Head(_)
        | Part::Unit(_) => Ok(()),
    }
}

/// Strictly ascending, distinct keys, as a search by key needs: a record's
/// fields, or a `Row::Map`'s.
pub(super) fn check_sorted_keys<K: AsRef<str>>(
    keys: impl Iterator<Item = K> + Clone,
) -> Result<(), DecodeFailure> {
    for (index, (before, key)) in keys.clone().zip(keys.skip(1)).enumerate() {
        match before.as_ref().cmp(key.as_ref()) {
            Ordering::Less => {}
            order => return Err(misplaced(key.as_ref(), index + 1, order.is_eq())),
        }
    }
    Ok(())
}

/// The key of the entry at `index`, given twice or out of order.
fn misplaced(key: &str, index: usize, twice: bool) -> DecodeFailure {
    let cause = if twice {
        DecodeCause::DuplicateField
    } else {
        DecodeCause::UnorderedField
    };
    DecodeFailure::new(cause(key.to_owned()))
        .index(0usize.into())
        .index(index.into())
}

/// A module's exports are read off its schemes and looked up in the
/// environment its patterns bind.
fn bind_exactly(pattern: &Pattern, schemes: &DefineSchemes) -> Result<(), DecodeFailure> {
    let bound = pattern.names();
    let schemed: Vec<_> = schemes.iter().map(|(name, _)| name).collect();
    let [mut one, mut other] = [bound.clone(), schemed.clone()];
    one.sort_unstable();
    other.sort_unstable();
    if one == other {
        return Ok(());
    }
    let text = |names: Vec<&Name>| names.into_iter().map(ToString::to_string).collect();
    Err(DecodeFailure::new(DecodeCause::SchemeNames {
        bound: text(bound),
        schemed: text(schemed),
    }))
}
