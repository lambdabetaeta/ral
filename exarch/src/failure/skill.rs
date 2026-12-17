//! Skill loading and frontmatter failure facts.

use ral_core::fact::IoCause;
use strum::IntoStaticStr;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SkillFailure {
    InvalidName(String),
    Missing(String),
    Read {
        name: String,
        place: SkillPlace,
        cause: IoCause,
    },
    Yaml {
        name: String,
        place: SkillPlace,
        detail: String,
    },
    Frontmatter {
        name: String,
        place: SkillPlace,
        cause: FrontmatterFailure,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SkillPlace {
    Disk(String),
    Builtin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FrontmatterFailure {
    Missing,
    NotMapping(PodKind),
    MissingField(SkillField),
    FieldShape { field: SkillField, found: PodKind },
    InvalidName(String),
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
    pub(super) fn describe(&self) -> String {
        match self {
            Self::InvalidName(name) => describe_invalid_skill_name(name),
            Self::Missing(name) => format!("no skill named '{}'", name.escape_debug()),
            Self::Read { name, place, cause } => format!(
                "could not read skill '{}' from {}: {}",
                name.escape_debug(),
                place.describe(),
                cause.describe()
            ),
            Self::Yaml {
                name,
                place,
                detail,
            } => format!(
                "could not load skill '{}' from {}: invalid YAML frontmatter: {detail}",
                name.escape_debug(),
                place.describe()
            ),
            Self::Frontmatter { name, place, cause } => format!(
                "could not load skill '{}' from {}: {}",
                name.escape_debug(),
                place.describe(),
                cause.describe()
            ),
        }
    }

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

impl SkillPlace {
    fn describe(&self) -> &str {
        match self {
            Self::Disk(path) => path,
            Self::Builtin => "built into exarch",
        }
    }
}

impl FrontmatterFailure {
    fn describe(&self) -> String {
        match self {
            Self::Missing => "missing YAML frontmatter".into(),
            Self::NotMapping(found) => {
                format!(
                    "YAML frontmatter must be a mapping, got {}",
                    <&str>::from(*found)
                )
            }
            Self::MissingField(field) => {
                format!(
                    "frontmatter must contain a String {} field",
                    <&str>::from(*field)
                )
            }
            Self::FieldShape { field, found } => format!(
                "frontmatter field {} must be a String, got {}",
                <&str>::from(*field),
                <&str>::from(*found)
            ),
            Self::InvalidName(name) => describe_invalid_skill_name(name),
            Self::DirectoryNameMismatch {
                declared,
                directory,
            } => format!(
                "frontmatter name '{}' must match directory name '{}'",
                declared.escape_debug(),
                directory.escape_debug()
            ),
        }
    }
}
