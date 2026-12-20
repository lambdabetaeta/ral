//! Binding patterns, shared by `let` and lambda parameters.

use super::Name;
use super::quote::quote_label;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fmt;

/// A binding pattern. A shape mismatch at bind time is an error.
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

    /// The first repeated name, if any. Bindings within a pattern are simultaneous.
    pub(crate) fn duplicate_name(&self) -> Option<&Name> {
        fn visit<'a>(pat: &'a Pattern, seen: &mut HashSet<&'a str>) -> Option<&'a Name> {
            match pat {
                Pattern::Wildcard => None,
                Pattern::Name(name) => (!seen.insert(name)).then_some(name),
                Pattern::List { elems, rest } => elems
                    .iter()
                    .find_map(|elem| visit(elem, seen))
                    .or_else(|| rest.as_ref().filter(|name| !seen.insert(name))),
                Pattern::Record(entries) => {
                    entries.iter().find_map(|entry| visit(&entry.pattern, seen))
                }
            }
        }
        visit(self, &mut HashSet::new())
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
