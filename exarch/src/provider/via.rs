//! The upstreams a model is served via.
//!
//! A routing service fronts many upstreams of one model and, left alone,
//! chooses among them per request by its own lights. A [`Via`] is the human's
//! choice instead: endpoint tags in order of preference, sent with fallbacks
//! off.

use super::models::ProviderEndpoint;
use crate::failure::ViaFailure;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Endpoint tags, most preferred first: never empty, none empty, none twice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<String>", into = "Vec<String>")]
pub struct Via(Vec<String>);

impl Via {
    /// Comma-separated tags, as `--via` takes them.
    ///
    /// # Errors
    /// As [`TryFrom`].
    pub fn parse(s: &str) -> Result<Self, String> {
        Self::try_from(s.split(',').map(str::to_owned).collect::<Vec<_>>())
    }

    /// `tags` as a via: the one constructor, so every via is checked.
    ///
    /// # Errors
    /// As [`Self::check`].
    pub(crate) fn new(tags: Vec<String>) -> Result<Self, ViaFailure> {
        Self::check(&tags).map(|()| Self(tags))
    }

    /// Refuses no tags, an empty tag, and a tag given twice, the first that
    /// applies. Tags are taken as given: one with spaces is simply not listed.
    ///
    /// # Errors
    /// The rule `tags` breaks.
    pub(crate) fn check(tags: &[String]) -> Result<(), ViaFailure> {
        if tags.is_empty() {
            return Err(ViaFailure::Empty);
        }
        if tags.iter().any(String::is_empty) {
            return Err(ViaFailure::EmptyTag);
        }
        let mut seen = BTreeSet::new();
        match tags.iter().find(|tag| !seen.insert(*tag)) {
            Some(tag) => Err(ViaFailure::DuplicateTag(tag.clone())),
            None => Ok(()),
        }
    }

    /// The tags, most preferred first.
    pub fn tags(&self) -> &[String] {
        &self.0
    }

    /// The window every upstream holds: the least of the tags' endpoint
    /// windows, an endpoint listing none counting as `listed` (the model's own
    /// window); unknown when any is unknown.
    ///
    /// # Errors
    /// If `endpoints` does not list a tag, naming it and the tags listed.
    pub(crate) fn window(
        &self,
        endpoints: &[ProviderEndpoint],
        listed: Option<u64>,
    ) -> Result<Option<u64>, String> {
        let windows = self
            .0
            .iter()
            .map(|tag| {
                endpoints
                    .iter()
                    .find(|endpoint| &endpoint.tag == tag)
                    .map(|endpoint| endpoint.context_length.or(listed))
                    .ok_or_else(|| unlisted(tag, endpoints))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(windows
            .into_iter()
            .collect::<Option<Vec<u64>>>()
            .and_then(|windows| windows.into_iter().min()))
    }
}

/// The refusal of `tag`, which `endpoints` does not list, naming those it
/// does; every tag escaped, as [`ViaFailure`] shows one.
fn unlisted(tag: &str, endpoints: &[ProviderEndpoint]) -> String {
    if endpoints.is_empty() {
        return format!("{tag:?} is not a listed upstream; none are listed");
    }
    let tags: Vec<_> = endpoints.iter().map(|e| format!("{:?}", e.tag)).collect();
    format!(
        "{tag:?} is not a listed upstream; the listed ones are {}",
        tags.join(", ")
    )
}

impl TryFrom<Vec<String>> for Via {
    type Error = String;

    /// As [`Via::check`], in its words.
    fn try_from(tags: Vec<String>) -> Result<Self, String> {
        Self::new(tags).map_err(|failure| failure.describe())
    }
}

impl From<Via> for Vec<String> {
    fn from(via: Via) -> Self {
        via.0
    }
}

/// The tags joined with `,`, as `--via` takes them.
impl std::fmt::Display for Via {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0.join(","))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_via_is_a_nonempty_list_of_distinct_tags() {
        let via = Via::parse("a,b").unwrap();
        let json = serde_json::to_value(&via).unwrap();
        assert_eq!(json, serde_json::json!(["a", "b"]));
        assert_eq!(serde_json::from_value::<Via>(json).unwrap(), via);
        for (tags, refusal) in [
            ("", "an upstream tag is empty"),
            ("a,,b", "an upstream tag is empty"),
            ("a,b,a", "upstream \"a\" is given twice"),
        ] {
            assert_eq!(Via::parse(tags), Err(refusal.into()));
        }
        let none = Err("a via names at least one upstream".into());
        assert_eq!(Via::try_from(Vec::new()), none);
        let hostile = "a\n\u{1b}[2J";
        let refusal = Via::parse(&format!("{hostile},{hostile}")).unwrap_err();
        assert!(!refusal.contains(['\n', '\u{1b}']), "{refusal:?}");
    }

    #[test]
    fn a_window_is_the_least_its_listed_upstreams_hold() {
        let endpoints = [("a", Some(200)), ("b", Some(100)), ("bare", None)];
        let endpoints = endpoints.map(|(tag, context_length)| ProviderEndpoint {
            provider_name: tag.into(),
            tag: tag.into(),
            context_length,
            quantization: None,
        });
        for (tags, model, window) in [
            ("a,b", Some(150), Ok(Some(100))),
            ("a,bare", Some(150), Ok(Some(150))),
            ("a,bare", None, Ok(None)),
            (
                "a,c",
                None,
                Err(r#""c" is not a listed upstream; the listed ones are "a", "b", "bare""#),
            ),
        ] {
            let held = Via::parse(tags).unwrap().window(&endpoints, model);
            assert_eq!(held, window.map_err(str::to_owned), "{tags}");
        }
    }
}
