//! Raw policy mirrors validate paths without resolving or reholding them.

use super::exec::{ExecAllow, ExecDeny, Veto};
use super::fs::{FsLayer, FsWire};
use super::lattice::{
    EditorVerb, Extent, Gpu, GrantLayer, GrantPath, GrantStack, Meet, Net, ShellVerb,
};
use super::table::Table;
use crate::data::json::{
    JsonDecode, JsonEncode, JsonFormat, JsonRef, decode_structural, serialize_structural,
};
use crate::fact::{DecodeFailure, JsonEncodeFailure};
use crate::path::{Excluded, FrozenPath};
use crate::path::{RawExcluded, RawOsString};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct RawGrantStack(Vec<Vec<RawGrantLayer>>);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGrantLayer {
    exec: Option<RawTable<RawExecAllow, RawExecDeny>>,
    fs: Option<RawFsLayer>,
    net: Option<Net>,
    gpu: Option<Gpu>,
    editor: Option<BTreeSet<EditorVerb>>,
    shell: Option<BTreeSet<ShellVerb>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTable<A, D> {
    allows: Vec<A>,
    denies: Vec<D>,
}
type RawFsLayer = FsWire<RawGrantPath<RawExtent>, RawGrantPath<RawExcluded>>;
#[derive(Debug, Clone, Serialize, Deserialize)]
struct RawGrantPath<R> {
    written: FrozenPath,
    real: R,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
enum RawExtent {
    Everywhere,
    Under {
        position: RawOsString,
        passed: Vec<RawOsString>,
    },
}
#[derive(Debug, Clone, Serialize, Deserialize)]
enum RawExecAllow {
    Any,
    Dir(RawGrantPath<RawExtent>),
    File {
        written: FrozenPath,
        real: RawOsString,
        found_as: Option<String>,
    },
    Tool(String),
}
#[derive(Debug, Clone, Serialize, Deserialize)]
enum RawExecDeny {
    Name(Veto),
    Dir(RawGrantPath<RawExcluded>),
    File(RawGrantPath<RawExcluded>),
}

fn validate_list<A, B>(
    items: Vec<A>,
    field: &'static str,
    validate: impl Fn(A) -> Result<B, DecodeFailure>,
) -> Result<Vec<B>, DecodeFailure> {
    items
        .into_iter()
        .enumerate()
        .map(|(i, item)| validate(item).map_err(|e| e.index(i.into()).field(field)))
        .collect()
}

impl RawExtent {
    fn validate(self) -> Result<Extent, DecodeFailure> {
        match self {
            Self::Everywhere => Ok(Extent::Everywhere),
            Self::Under { position, passed } => Ok(Extent::Under {
                position: position
                    .real()
                    .map_err(|e| e.field("position").payload("Under"))?,
                passed: validate_list(passed, "passed", RawOsString::real)
                    .map_err(|e| e.payload("Under"))?,
            }),
        }
    }
}
impl From<&Extent> for RawExtent {
    fn from(value: &Extent) -> Self {
        match value {
            Extent::Everywhere => Self::Everywhere,
            Extent::Under { position, passed } => Self::Under {
                position: position.as_path().as_os_str().into(),
                passed: passed
                    .iter()
                    .map(|p| p.as_path().as_os_str().into())
                    .collect(),
            },
        }
    }
}
impl<R> RawGrantPath<R> {
    fn validate<T>(
        self,
        validate: impl FnOnce(R) -> Result<T, DecodeFailure>,
    ) -> Result<GrantPath<T>, DecodeFailure> {
        Ok(GrantPath {
            written: self.written,
            real: validate(self.real).map_err(|e| e.field("real"))?,
        })
    }
}
fn extent(value: &GrantPath<Extent>) -> RawGrantPath<RawExtent> {
    RawGrantPath {
        written: value.written.clone(),
        real: (&value.real).into(),
    }
}
fn excluded(value: &GrantPath<Excluded>) -> RawGrantPath<RawExcluded> {
    RawGrantPath {
        written: value.written.clone(),
        real: (&value.real).into(),
    }
}
impl RawExecAllow {
    fn validate(self) -> Result<ExecAllow, DecodeFailure> {
        Ok(match self {
            Self::Any => ExecAllow::Any,
            Self::Tool(name) => ExecAllow::Tool(name),
            Self::Dir(path) => ExecAllow::Dir(
                path.validate(RawExtent::validate)
                    .map_err(|e| e.payload("Dir"))?,
            ),
            Self::File {
                written,
                real,
                found_as,
            } => ExecAllow::File {
                written,
                real: real.real().map_err(|e| e.field("real").payload("File"))?,
                found_as,
            },
        })
    }
}
impl From<&ExecAllow> for RawExecAllow {
    fn from(value: &ExecAllow) -> Self {
        match value {
            ExecAllow::Any => Self::Any,
            ExecAllow::Tool(name) => Self::Tool(name.clone()),
            ExecAllow::Dir(path) => Self::Dir(extent(path)),
            ExecAllow::File {
                written,
                real,
                found_as,
            } => Self::File {
                written: written.clone(),
                real: real.as_path().as_os_str().into(),
                found_as: found_as.clone(),
            },
        }
    }
}
impl RawExecDeny {
    fn validate(self) -> Result<ExecDeny, DecodeFailure> {
        Ok(match self {
            Self::Name(veto) => ExecDeny::Name(veto),
            Self::Dir(path) => ExecDeny::Dir(
                path.validate(RawExcluded::validate)
                    .map_err(|e| e.payload("Dir"))?,
            ),
            Self::File(path) => ExecDeny::File(
                path.validate(RawExcluded::validate)
                    .map_err(|e| e.payload("File"))?,
            ),
        })
    }
}
impl From<&ExecDeny> for RawExecDeny {
    fn from(value: &ExecDeny) -> Self {
        match value {
            ExecDeny::Name(veto) => Self::Name(veto.clone()),
            ExecDeny::Dir(path) => Self::Dir(excluded(path)),
            ExecDeny::File(path) => Self::File(excluded(path)),
        }
    }
}
impl<A, D> RawTable<A, D> {
    fn validate<B: Ord, E: Ord>(
        self,
        allow: impl Fn(A) -> Result<B, DecodeFailure>,
        deny: impl Fn(D) -> Result<E, DecodeFailure>,
    ) -> Result<Table<B, E>, DecodeFailure> {
        Ok(Table::new(
            validate_list(self.allows, "allows", allow)?,
            validate_list(self.denies, "denies", deny)?,
        ))
    }
}
fn table<'a, A: Ord + 'a, D: Ord + 'a, B, E>(
    value: &'a Table<A, D>,
    allow: impl Fn(&'a A) -> B,
    deny: impl Fn(&'a D) -> E,
) -> RawTable<B, E> {
    RawTable {
        allows: value.allows().map(allow).collect(),
        denies: value.denies().map(deny).collect(),
    }
}
fn fs_layer(
    FsWire {
        read,
        write,
        denies,
    }: RawFsLayer,
) -> Result<FsLayer, DecodeFailure> {
    let prefix = |p: RawGrantPath<RawExtent>| p.validate(RawExtent::validate);
    Ok(FsLayer::new(
        validate_list(read, "read", prefix)?,
        validate_list(write, "write", prefix)?,
        validate_list(denies, "denies", |p| p.validate(RawExcluded::validate))?,
    ))
}
fn raw_fs_layer(value: &FsLayer) -> RawFsLayer {
    let FsWire {
        read,
        write,
        denies,
    } = value.wire();
    FsWire {
        read: read.into_iter().map(extent).collect(),
        write: write.into_iter().map(extent).collect(),
        denies: denies.into_iter().map(excluded).collect(),
    }
}
impl RawGrantLayer {
    fn validate(self) -> Result<GrantLayer, DecodeFailure> {
        Ok(GrantLayer {
            exec: self
                .exec
                .map(|t| t.validate(RawExecAllow::validate, RawExecDeny::validate))
                .transpose()
                .map_err(|e| e.field("exec"))?,
            fs: self
                .fs
                .map(fs_layer)
                .transpose()
                .map_err(|e| e.field("fs"))?,
            net: self.net,
            gpu: self.gpu,
            editor: self.editor,
            shell: self.shell,
        })
    }
}
impl From<&GrantLayer> for RawGrantLayer {
    fn from(value: &GrantLayer) -> Self {
        Self {
            exec: value
                .exec
                .as_ref()
                .map(|t| table(t, RawExecAllow::from, RawExecDeny::from)),
            fs: value.fs.as_ref().map(raw_fs_layer),
            net: value.net,
            gpu: value.gpu,
            editor: value.editor.clone(),
            shell: value.shell.clone(),
        }
    }
}
impl RawGrantStack {
    pub(crate) fn validate(self) -> Result<GrantStack, DecodeFailure> {
        self.0
            .into_iter()
            .enumerate()
            .try_fold(GrantStack::default(), |stack, (i, chain)| {
                let layers = chain
                    .into_iter()
                    .enumerate()
                    .map(|(j, l)| l.validate().map_err(|e| e.index(j.into()).index(i.into())))
                    .collect::<Result<_, _>>()?;
                Ok(stack.meet(GrantStack::of_chain(layers)))
            })
    }
}
impl From<&GrantStack> for RawGrantStack {
    fn from(value: &GrantStack) -> Self {
        Self(
            value
                .chains()
                .map(|chain| chain.iter().map(Into::into).collect())
                .collect(),
        )
    }
}
impl JsonDecode for GrantStack {
    fn decode_json(value: JsonRef<'_, '_>) -> Result<Self, DecodeFailure> {
        decode_structural::<RawGrantStack>(value)?.validate()
    }
}
impl JsonEncode for GrantStack {
    fn encode_json(&self, format: JsonFormat) -> Result<Vec<u8>, JsonEncodeFailure> {
        Ok(serialize_structural(&RawGrantStack::from(self), format))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::json;

    fn layer(fs: RawFsLayer) -> RawGrantStack {
        RawGrantStack(vec![vec![RawGrantLayer {
            exec: None,
            fs: Some(fs),
            net: None,
            gpu: None,
            editor: None,
            shell: None,
        }]])
    }

    fn walked(p: &str) -> GrantPath<Extent> {
        let nowhere = crate::test_helper::Tree::nowhere();
        GrantPath::<crate::path::Trace>::walk(FrozenPath::from_surface(&nowhere.at(p))).unwrap()
    }

    #[test]
    fn a_grant_stack_round_trips() {
        use super::super::lattice::Meet as _;
        let nowhere = crate::test_helper::Tree::nowhere();
        let secret = FrozenPath::from_surface(&nowhere.at("/both/secret"));
        let populated = GrantStack::of_chain(vec![GrantLayer {
            fs: Some(FsLayer::new(
                [walked("/read-only"), walked("/both")],
                [walked("/both")],
                [GrantPath::<Excluded>::walk(secret).unwrap()],
            )),
            ..GrantLayer::root()
        }]);
        let multi_chain = populated
            .clone()
            .meet(GrantStack::of_chain(vec![GrantLayer {
                net: Some(Net::Offline),
                ..GrantLayer::root()
            }]));
        for stack in [
            GrantStack::default(),
            GrantStack::root(),
            populated,
            multi_chain,
        ] {
            assert_eq!(
                json::from_slice::<GrantStack>(&json::to_vec(&stack).unwrap()).unwrap(),
                stack
            );
        }
    }

    #[test]
    fn a_prefix_both_read_and_written_decodes_as_written() {
        let prefix = walked("/work");
        let bytes = serde_json::to_vec(&layer(FsWire {
            read: vec![extent(&prefix)],
            write: vec![extent(&prefix)],
            denies: vec![],
        }))
        .unwrap();
        let written = GrantStack::of_chain(vec![GrantLayer {
            fs: Some(FsLayer::new([], [prefix], [])),
            ..GrantLayer::root()
        }]);
        assert_eq!(json::from_slice::<GrantStack>(&bytes).unwrap(), written);
    }

    #[test]
    fn raw_fs_layer_validates_paths_with_the_logical_field_path() {
        let failure = layer(FsWire {
            read: vec![],
            write: vec![RawGrantPath {
                written: FrozenPath::from_surface("relative"),
                real: RawExtent::Under {
                    position: std::ffi::OsStr::new("relative").into(),
                    passed: vec![],
                },
            }],
            denies: vec![],
        })
        .validate()
        .unwrap_err();
        assert_eq!(
            failure.path,
            vec![
                crate::fact::DataStep::Index(0usize.into()),
                crate::fact::DataStep::Index(0usize.into()),
                crate::fact::DataStep::Field("fs".into()),
                crate::fact::DataStep::Field("write".into()),
                crate::fact::DataStep::Index(0usize.into()),
                crate::fact::DataStep::Field("real".into()),
                crate::fact::DataStep::Payload("Under".into()),
                crate::fact::DataStep::Field("position".into()),
            ]
        );
        assert!(matches!(
            *failure.cause,
            crate::fact::DecodeCause::Path { .. }
        ));
    }

    #[test]
    fn an_unknown_field_is_refused_on_a_layer_and_on_each_axis() {
        for unknown in [
            &br#"[[{"unknown":true}]]"#[..],
            br#"[[{"exec":{"allows":[],"denies":[],"unknown":true}}]]"#,
            br#"[[{"fs":{"read":[],"write":[],"denies":[],"unknown":true}}]]"#,
        ] {
            assert!(
                matches!(
                    json::from_slice::<GrantStack>(unknown),
                    Err(crate::fact::JsonInputFailure::Decode(crate::fact::DecodeFailure {
                        cause,
                        ..
                    })) if matches!(
                        cause.as_ref(),
                        crate::fact::DecodeCause::UnknownField(field) if field.field == "unknown"
                    )
                ),
                "{}",
                String::from_utf8_lossy(unknown)
            );
        }
    }

    #[test]
    fn raw_grant_stack_validates_nested_paths_with_the_logical_field_path() {
        let raw = RawGrantStack(vec![vec![RawGrantLayer {
            exec: Some(RawTable {
                allows: vec![RawExecAllow::File {
                    written: FrozenPath::from_surface("relative"),
                    real: std::ffi::OsStr::new("relative").into(),
                    found_as: None,
                }],
                denies: vec![],
            }),
            fs: None,
            net: None,
            gpu: None,
            editor: None,
            shell: None,
        }]]);
        let failure = raw.validate().unwrap_err();
        assert_eq!(
            failure.path,
            vec![
                crate::fact::DataStep::Index(0usize.into()),
                crate::fact::DataStep::Index(0usize.into()),
                crate::fact::DataStep::Field("exec".into()),
                crate::fact::DataStep::Field("allows".into()),
                crate::fact::DataStep::Index(0usize.into()),
                crate::fact::DataStep::Payload("File".into()),
                crate::fact::DataStep::Field("real".into()),
            ]
        );
        assert!(matches!(
            *failure.cause,
            crate::fact::DecodeCause::Path { .. }
        ));
    }

    #[test]
    fn raw_grant_stack_accepts_positional_layers_and_refuses_duplicate_fields() {
        let positional = br"[[[null,null,null,null,null,null]]]";
        assert_eq!(
            json::from_slice::<GrantStack>(positional).unwrap(),
            GrantStack::root()
        );
        let duplicate = br#"[[{"exec":null,"exec":null}]]"#;
        assert!(matches!(
            json::from_slice::<GrantStack>(duplicate),
            Err(crate::fact::JsonInputFailure::Decode(
                crate::fact::DecodeFailure {
                    cause,
                    ..
                }
            )) if matches!(cause.as_ref(), crate::fact::DecodeCause::DuplicateField(_))
        ));
    }
}
