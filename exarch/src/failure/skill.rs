//! Skill loading and frontmatter failure facts.

use ral_core::fact::IoCause;
use strum::IntoStaticStr;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub(crate) enum SkillFailure {
    #[error("{}", describe_invalid_skill_name(.0))]
    InvalidName(String),
    #[error("no skill named '{}'", .0.escape_debug())]
    Missing(String),
    #[error("could not read skill '{}' from {place}: {cause}", .name.escape_debug())]
    Read {
        name: String,
        place: SkillPlace,
        cause: IoCause,
    },
    #[error(
        "could not load skill '{}' from {place}: invalid YAML frontmatter: {detail}",
        .name.escape_debug()
    )]
    Yaml {
        name: String,
        place: SkillPlace,
        detail: String,
    },
    #[error("could not load skill '{}' from {place}: {cause}", .name.escape_debug())]
    Frontmatter {
        name: String,
        place: SkillPlace,
        cause: FrontmatterFailure,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub(crate) enum SkillPlace {
    #[error("{0}")]
    Disk(String),
    #[error("built into exarch")]
    Builtin,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub(crate) enum FrontmatterFailure {
    #[error("missing YAML frontmatter")]
    Missing,
    #[error("YAML frontmatter must be a mapping, got {}", <&str>::from(*.0))]
    NotMapping(PodKind),
    #[error("frontmatter must contain a String {} field", <&str>::from(*.0))]
    MissingField(SkillField),
    #[error(
        "frontmatter field {} must be a String, got {}",
        <&str>::from(*.field),
        <&str>::from(*.found)
    )]
    FieldShape { field: SkillField, found: PodKind },
    #[error("{}", describe_invalid_skill_name(.0))]
    InvalidName(String),
    #[error(
        "frontmatter name '{}' must match directory name '{}'",
        .declared.escape_debug(),
        .directory.escape_debug()
    )]
    DirectoryNameMismatch { declared: String, directory: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr)]
#[strum(serialize_all = "kebab-case")]
pub(crate) enum SkillField {
    Name,
    Description,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr)]
#[strum(serialize_all = "kebab-case")]
pub(crate) enum PodKind {
    Null,
    String,
    Integer,
    Float,
    Boolean,
    Array,
    Hash,
}

fn describe_invalid_skill_name(name: &str) -> String {
    format!(
        "'{}' is not a skill name; use 1–64 lowercase ASCII letters or digits, with single interior hyphens",
        name.escape_debug()
    )
}

impl SkillFailure {
    pub(super) fn advice(&self) -> Vec<String> {
        match self {
            Self::Missing(_) => vec!["did you mean one that skill-list shows?".into()],
            Self::InvalidName(_)
            | Self::Read { .. }
            | Self::Yaml { .. }
            | Self::Frontmatter { .. } => Vec::new(),
        }
    }
}
