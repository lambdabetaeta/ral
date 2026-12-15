//! Binding patterns, shared by `let` and lambda parameters.

use super::Name;
use crate::syntax::quote::quote_label;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fmt;

/// Binding pattern. There is no alternative to fall through to, so a shape
/// mismatch at bind time is an error rather than a failure to match.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Pattern {
    /// `_` — discard the value.
    Wildcard,
    Name(Name),
    /// `[a, b, ...rest]`, where `rest` takes the tail as a new list.
    List {
        elems: Vec<Self>,
        rest: Option<Name>,
    },
    /// `[key: pat, …]`
    Record(Vec<FieldPattern>),
}

/// A record field and the sub-pattern it binds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FieldPattern {
    pub(crate) key: String,
    pub(crate) pattern: Pattern,
}

impl Pattern {
    /// Every name this pattern binds, in pattern order.
    pub(crate) fn names(&self) -> Vec<&Name> {
        fn walk<'a>(pat: &'a Pattern, out: &mut Vec<&'a Name>) {
            match pat {
                Pattern::Wildcard => {}
                Pattern::Name(n) => out.push(n),
                Pattern::List { elems, rest } => {
                    for e in elems {
                        walk(e, out);
                    }
                    out.extend(rest);
                }
                Pattern::Record(entries) => {
                    for e in entries {
                        walk(&e.pattern, out);
                    }
                }
            }
        }
        let mut out = Vec::new();
        walk(self, &mut out);
        out
    }

    /// The first name this pattern binds twice, if any. A pattern binds all
    /// its names at once, so a repeat is an ambiguity, not a shadow — the
    /// parser rejects it at both binder sites (`let` and lambda parameter).
    pub(crate) fn duplicate_name(&self) -> Option<&Name> {
        let mut seen = HashSet::new();
        self.names().into_iter().find(|n| !seen.insert(*n))
    }
}

/// The pattern as written: `_`, `x`, `[a, b, ...rest]`, `[host: h, port: p]`.
impl fmt::Display for Pattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let items: Vec<String> = match self {
            Self::Wildcard => return f.write_str("_"),
            Self::Name(n) => return f.write_str(n),
            Self::List { elems, rest } => elems
                .iter()
                .map(ToString::to_string)
                .chain(rest.iter().map(|r| format!("...{r}")))
                .collect(),
            Self::Record(entries) => entries
                .iter()
                .map(|e| format!("{}: {}", quote_label(&e.key, 0), e.pattern))
                .collect(),
        };
        write!(f, "[{}]", items.join(", "))
    }
}
