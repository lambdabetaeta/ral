//! The unusual-provider config (`$XDG_CONFIG_HOME/exarch/config.ral`), plus one
//! environment knob the binary reads at boot.
//!
//! Built-in services need no declaration; a self-hosted or non-built-in
//! endpoint is the one thing exarch cannot know, so it is declared here: where
//! it lives and how it speaks. Never the key itself,
//! which comes from the environment or the vault
//! ([`crate::provider::credential`]). The file is source, not data: it runs
//! through the same
//! [`ral_core::shell::load::evaluate_closed`] core as any other closed unit,
//! and its terminal map decodes into [`Service`]s.
//!
//! A redirected `endpoint` aims the agent's own traffic at an arbitrary server, so
//! the file is an exfiltration channel to whoever can write it. Hence two defences:
//! it lives at the XDG config home, never the working tree the sandboxed agent can
//! write, and it evaluates under the default [`Layer`] — with `exec` denied
//! there is no route to the network, so the in-process guard suffices.

use crate::bus::IdleLimit;
use crate::mcp::Address;
use crate::place::Place;
use crate::provider::identity::{adapter_for_protocol, key_var, protocols};
use crate::provider::{Service, ServiceName, built_in};
use ral_core::authority::policy::Layer;
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::data::print::{PrintParams, pretty_print};
use ral_core::own::UserFile;
use ral_core::path::RemotePath;
use ral_core::shell::load::LoadError;
use ral_core::shell::runtime::{Break, Escape, Mooring};
use ral_core::source::{SourceFile, SourceOrigin};
use ral_core::{Value, View};
use std::collections::BTreeSet;
use std::fmt::Write as _;

pub(crate) const CONFIG_FILE: &str = "config.ral";

/// Error-message prefix.
pub(crate) const LABEL: &str = "exarch config";

/// The operator-set disk-warn ceiling in bytes, read once at boot — there is
/// deliberately no live reload. Absent means the log and scratch dirs are never
/// walked at all.
///
/// # Errors
/// A present but unparseable value is a hard error, not a silent disable.
pub fn disk_warn_bytes() -> Result<Option<u64>, String> {
    match ral_core::host::var("EXARCH_DISK_WARN_BYTES") {
        Some(s) => s
            .parse()
            .map(Some)
            .map_err(|e| format!("EXARCH_DISK_WARN_BYTES: '{s}' is not a byte count: {e}")),
        None => Ok(None),
    }
}

/// What a config file declares.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Declared {
    pub(crate) services: Vec<Service>,
    pub(crate) places: Vec<(String, Place)>,
    pub(crate) agent_idle: Option<IdleLimit>,
    pub(crate) exarchate_idle: Option<IdleLimit>,
    /// The MCP servers that a token was saved for, since a vault cannot be listed.
    pub(crate) mcp: BTreeSet<Address>,
}

const PLACES: &str = "places";
const AGENT_IDLE: &str = "agent-idle";
const EXARCHATE_IDLE: &str = "exarchate-idle";
const MCP: &str = "mcp";
/// The entries that are no services, so no service can have their names.
const SETTINGS: [&str; 4] = [PLACES, AGENT_IDLE, EXARCHATE_IDLE, MCP];

fn config_file() -> Result<UserFile, String> {
    UserFile::xdg(
        crate::app::EXARCH.name(),
        ral_core::path::XdgKind::Config,
        CONFIG_FILE,
    )
    .map_err(|e| format!("{LABEL}: {e}"))
}

/// The names of the places that can be reached from here.
///
/// # Errors
/// [`load_declared`]'s.
pub fn places() -> Result<Vec<String>, String> {
    if cfg!(windows) {
        return Ok(Vec::new());
    }
    let places = load_declared(&config_file()?, LABEL)?.places;
    Ok(places.into_iter().map(|(name, _)| name).collect())
}

/// The place `name` of the user's own `config.ral`: it names a program to run, so no other
/// file declares one.
///
/// # Errors
/// [`load_declared`]'s, or a `name` that is not declared; on Windows, always.
pub(crate) fn place(name: &str) -> Result<Place, String> {
    if cfg!(windows) {
        return Err(format!(
            "--at {name} is unavailable: exarch reaches no place from Windows yet"
        ));
    }
    let file = config_file()?;
    let places = load_declared(&file, LABEL)?.places;
    let known: Vec<String> = places.iter().map(|(name, _)| format!("'{name}'")).collect();
    (places.into_iter())
        .find_map(|(known, place)| (known == name).then_some(place))
        .ok_or_else(|| {
            let known = if known.is_empty() {
                "it declares none".to_owned()
            } else {
                format!("it declares {}", known.join(", "))
            };
            format!(
                "--at '{name}': {} has no such place; {known}. {PLACE_ENTRY}",
                ral_core::path::shown(file.path())
            )
        })
}

const PLACE_ENTRY: &str = "\
A place looks like `places: [jail: [run: [podman, exec, '-i', jail, exarch], cwd: '/work']]`: \
`run` starts exarch there, and `cwd` is where the agent begins. With `replica: true`, a window on an \
exarchate there keeps its log on this machine, all that its agents read, which goes into backups.";

/// The declarations in `file`, an absent file being none.
///
/// `label` opens every complaint, so the file says what it is ("exarch
/// config", "provider settings") before it says what is wrong.
///
/// # Errors
/// A present file that is unreadable, whose path is not UTF-8, that raises,
/// or that fails to decode is a hard error: a mistyped endpoint is a
/// misdirected agent, not a recoverable default.
pub(crate) fn load_declared(file: &UserFile, label: &str) -> Result<Declared, String> {
    let Some(source) = read_optional_file(file, label)? else {
        return Ok(Declared::default());
    };
    let origin =
        SourceOrigin::File(SourceFile::new(file.path()).map_err(|e| format!("{label} {e}"))?);
    read_declared(&source, &origin, label)
}

/// What `source` declares. A key may be written anywhere in it by
/// mistake, so a refusal quotes entry and field names, and no other text of it.
fn read_declared(source: &str, origin: &SourceOrigin, label: &str) -> Result<Declared, String> {
    let value = evaluate_trusted(source, origin, label, |why| {
        format!("{}\n{UNQUOTED}", why.unquoted())
    })?;
    decode(&value, &origin.to_string(), label)
}

const UNQUOTED: &str = "\
The line itself is not shown, in case it holds a key. \
A key is read from NAME_API_KEY, else from the saved keys, and never from this file. \
An entry looks like `name: [endpoint: 'https://...', protocol: 'completions']`.";

/// Write `declared` back to `file` as the very source [`load_declared`]
/// reads — a file a program wrote and a person can still edit.
///
/// This file carries no secret and needs no special permissions.  It is
/// replaced whole,
/// through any link a dotfiles manager keeps it by.
///
/// # Errors
/// Returns a plain sentence if a name or endpoint could not be written as a
/// quoted string without lying about its contents, or if the file could not
/// be replaced.
pub(crate) fn save_declared(
    file: &UserFile,
    declared: Declared,
    label: &str,
) -> Result<(), String> {
    file.replace(&declarations_source(declared, label)?)
        .map_err(|error| error.to_string())
}

/// `declared` as the source [`load_declared`] reads back.
fn declarations_source(declared: Declared, label: &str) -> Result<String, String> {
    let Declared {
        services,
        places,
        agent_idle,
        exarchate_idle,
        mcp,
    } = declared;
    if let Some(service) = (services.iter()).find(|one| SETTINGS.contains(&one.name.as_str())) {
        return Err(format!(
            "A service cannot be called {}: {label} has a setting by that name. \
             Is there another name for it?",
            service.name
        ));
    }
    let mut declarations: String = services
        .iter()
        .map(|service| -> Result<String, String> {
            let name = quoted(service.name.as_str(), "name", label)?;
            let endpoint = quoted(&service.endpoint, "address", label)?;
            let protocol = service
                .model_protocol
                .declaration_protocol()
                .ok_or_else(|| {
                    format!(
                        "{label}: '{}' speaks a protocol this file has no name for; \
                     it can only hold one of {}.",
                        service.name,
                        protocols().join(", ")
                    )
                })?;
            Ok(format!(
                "  {name}: [endpoint: {endpoint}, protocol: '{protocol}'],\n"
            ))
        })
        .collect::<Result<_, _>>()?;
    if !places.is_empty() {
        let places = places
            .into_iter()
            .map(|(name, place)| (name, place.encode()));
        let whole = PrintParams {
            max_width: 100,
            max_string: 0,
            max_depth: usize::MAX,
            min_quote_hashes: 1,
            quote_bytes: true,
            max_bytes: usize::MAX,
        };
        let places = pretty_print(
            &FOValue::Map {
                entries: places.collect(),
            },
            &whole,
        );
        let _ = writeln!(declarations, "  {PLACES}: {places},");
    }
    for (name, idle) in [(AGENT_IDLE, agent_idle), (EXARCHATE_IDLE, exarchate_idle)] {
        if let Some(idle) = idle {
            let _ = writeln!(declarations, "  {name}: '{idle}',");
        }
    }
    if !mcp.is_empty() {
        let addresses = (mcp.iter()).map(|at| ral_core::syntax::quoted(&at.to_string(), 0));
        let addresses: Vec<_> = addresses.collect();
        let _ = writeln!(declarations, "  {MCP}: [{}],", addresses.join(", "));
    }
    if declarations.is_empty() {
        // `[]` would be a list.
        declarations.push(':');
    }
    Ok(format!("{PREAMBLE}return [\n{declarations}]\n"))
}

const PREAMBLE: &str = "\
# Written by the accounts screen, and safe to edit by hand.
# Each entry is one service to talk to: where it lives, and how it speaks.
# Never a key: one is read from NAME_API_KEY, else the saved keys.
# `places` holds the places that `exarch --at NAME` reaches.
# `mcp` lists the MCP servers that `exarch login ADDRESS` saved a token for.
";

/// `text` as a single-quoted ral string — refused outright if it holds a
/// quote, a backslash, or a control character.  Escaping them would be easy
/// and wrong: these are names and addresses a person typed into a window, and
/// a service whose name contains a quote is a typo to ask about, not a string
/// to encode.
fn quoted(text: &str, field: &str, label: &str) -> Result<String, String> {
    if text.is_empty() {
        return Err(format!("{label}: the {field} is empty; what should it be?"));
    }
    if text
        .bytes()
        .any(|b| b == b'\'' || b == b'\\' || b < 0x20 || b == 0x7f)
    {
        return Err(format!(
            "{label}: the {field} '{text}' contains a quote, a backslash, or a control \
             character: is that really part of it?"
        ));
    }
    Ok(format!("'{text}'"))
}

/// Read a trusted `.ral` config or policy file, `Ok(None)` when it is absent. A
/// present-but-unreadable file is an error, never silently treated as absent.
/// Shared with [`crate::net_policy::load`].
pub(crate) fn read_optional_file(file: &UserFile, label: &str) -> Result<Option<String>, String> {
    file.read().map_err(|e| format!("{label}: {e}"))
}

/// What a trusted `source` returns, evaluated under a the default [`Layer`] layer
/// in a throwaway shell: a value to compute, with no effect to reach and no
/// binding to leak. `words` says what went wrong. Shared with
/// [`crate::net_policy::load`].
pub(crate) fn evaluate_trusted(
    source: &str,
    origin: &SourceOrigin,
    label: &str,
    words: impl FnOnce(&LoadError) -> String,
) -> Result<Value, String> {
    let cwd = ral_core::host::cwd()
        .ok_or_else(|| format!("{label} cannot load: the working directory is unavailable"))?;
    let mut shell = ral_core::Builtins::default()
        .shell(ral_core::io::terminal::TerminalState::default(), cwd)
        .map_err(|e| e.with_context(format!("{label} cannot load")).plain())?;
    // No run is in hand, so nothing is installed: no surface, no enquiries.
    let mooring = Mooring::adrift();
    shell
        .with_layer(Layer::default(), |sh| {
            ral_core::shell::load::evaluate_closed(&mooring, sh, source, origin, None)
        })
        .map_err(|e| match e {
            LoadError::Run(Break::Escape(Escape::Exit(code))) => format!(
                "{label} {origin}: the config called exit {code}, but a config file is \
                 read for its declarations, not run to completion: is that really what it \
                 should do?"
            ),
            LoadError::Run(Break::Escape(stop)) => format!("{label} {origin}: {stop}"),
            other => format!("{label} {origin}: {}", words(&other)),
        })
}

/// `value` decoded from its first-order data; a refusal opens with `where_`. Shared with
/// [`crate::net_policy::load`].
pub(crate) fn decode_data<T: Datum>(value: &Value, where_: &str) -> Result<T, String> {
    let data = FOValue::try_from(value).map_err(|why| {
        let field = match value.view() {
            View::Map(map) => map
                .iter()
                .find(|(_, held)| FOValue::try_from(*held).is_err()),
            _ => None,
        };
        let holder = field.map_or_else(|| "the value".into(), |(name, _)| format!("'{name}'"));
        format!(
            "{where_}: expected plain data, but {holder} holds {}",
            why.leaf
        )
    })?;
    T::decode(&data).map_err(|why| format!("{where_}: {why}"))
}

/// Decode the config's terminal map: `name → declaration` for each [`Service`], and the places.
fn decode(value: &Value, display: &str, label: &str) -> Result<Declared, String> {
    let View::Map(map) = value.view() else {
        return Err(format!(
            "{label} {display}: expected a map of provider declarations \
             (`[name: [endpoint: ..., protocol: ...]]`), got {}",
            value.type_name()
        ));
    };
    let services = (map.iter())
        .filter(|(name, _)| !SETTINGS.contains(&&**name))
        .map(|(name, declaration)| decode_one(name, declaration, display, label))
        .collect::<Result<_, _>>()?;
    let places = match map.get(PLACES) {
        Some(places) => decode_places(places, &format!("{label} {display}"))?,
        None => Vec::new(),
    };
    let idle = |name: &str| {
        let Some(value) = map.get(name) else {
            return Ok(None);
        };
        let idle = match value.view() {
            View::String(text) => text.parse().ok(),
            _ => None,
        };
        // Its value is not shown: it may be a key.
        idle.map(Some).ok_or_else(|| {
            format!("{label} {display}: '{name}' must be a string such as '5m', '7d' or 'never'")
        })
    };
    Ok(Declared {
        services,
        places,
        agent_idle: idle(AGENT_IDLE)?,
        exarchate_idle: idle(EXARCHATE_IDLE)?,
        mcp: match map.get(MCP) {
            // Nor is what is written here shown.
            Some(servers) => decode_data(servers, "").map_err(|_| {
                format!(
                    "{label} {display}: '{MCP}' must be a list of servers' addresses, each as \
                     `exarch login ADDRESS` takes it, such as ['https://mcp.example.com/mcp']"
                )
            })?,
            None => BTreeSet::new(),
        },
    })
}

fn decode_places(value: &Value, where_: &str) -> Result<Vec<(String, Place)>, String> {
    let View::Map(map) = value.view() else {
        return Err(format!(
            "{where_}: '{PLACES}' must be a map of places, got {}. {PLACE_ENTRY}",
            value.type_name()
        ));
    };
    map.iter()
        .map(|(name, declaration)| {
            let where_ = format!("{where_}: place '{name}'");
            let place: Place =
                decode_data(declaration, &where_).map_err(|why| format!("{why}. {PLACE_ENTRY}"))?;
            if name.contains(char::is_control) {
                return Err(format!("{where_}: a name holds no control character"));
            }
            if place.run.is_empty() {
                return Err(format!("{where_}: 'run' names no program. {PLACE_ENTRY}"));
            }
            if !RemotePath::new(place.cwd.clone()).is_absolute() {
                return Err(format!(
                    "{where_}: 'cwd' must be an absolute path there, got '{}'",
                    place.cwd
                ));
            }
            Ok((name.to_string(), place))
        })
        .collect()
}

fn decode_one(
    name: &str,
    declaration: &Value,
    display: &str,
    label: &str,
) -> Result<Service, String> {
    let where_ = format!("{label} {display}: provider '{name}'");
    // Refused by type alone: what was written may be a key.
    let View::Map(fields) = declaration.view() else {
        return Err(format!(
            "{where_}: expected a map [endpoint: ..., protocol: ...], got {}",
            declaration.type_name()
        ));
    };
    let name = ServiceName::declared(name).map_err(|e| format!("{label} {display}: {e}"))?;
    if built_in(&name).is_some() {
        return Err(format!(
            "{where_}: '{name}' is already a built-in service; a declared \
             provider cannot reuse its name."
        ));
    }
    // Fields are named, never their values: one may be a key.
    if let Some((unknown, _)) =
        (fields.iter()).find(|(field, _)| !["endpoint", "protocol"].contains(&&**field))
    {
        return Err(format!(
            "{where_}: unknown field '{unknown}': leave it out. A provider has 'endpoint' and \
             'protocol'; its key, if it needs one, is read from {}, else from the saved keys",
            key_var(&name)
        ));
    }
    let text = |field: &str| match fields.get(field).map(|value| (value.view(), value)) {
        Some((View::String(text), _)) => Ok(text.to_string()),
        Some((_, other)) => Err(format!(
            "{where_}: '{field}' must be a string, got {}",
            other.type_name()
        )),
        None => Err(format!("{where_}: missing required field '{field}'")),
    };
    let endpoint = text("endpoint")?;
    let adapter = adapter_for_protocol(&text("protocol")?, &where_)?;
    Service::declared(name, &endpoint, adapter).ok_or_else(|| {
        format!(
            "{where_}: 'endpoint' must be an address that begins with http:// or https://. \
             What was written is not shown, in case it is a key"
        )
    })
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use genai::adapter::AdapterKind;

    /// Evaluate and decode a config source the way [`load_declared`] does.
    fn parse(source: &str) -> Result<Vec<Service>, String> {
        read(source).map(|declared| declared.services)
    }

    fn read(source: &str) -> Result<Declared, String> {
        read_declared(source, &SourceOrigin::named("<test:config>"), LABEL)
    }

    /// What a window writes, the decoder reads back — the same three fields,
    /// the same protocol, and the places untouched.
    #[test]
    fn declarations_round_trip_through_the_source() {
        let services = vec![
            Service::declared(
                ServiceName::declared("house-llm").unwrap(),
                "https://llm.house.example/v1/",
                AdapterKind::OpenAIResp,
            )
            .unwrap(),
            Service::declared(
                ServiceName::declared("ollama").unwrap(),
                "http://localhost:11434/v1/",
                AdapterKind::OpenAI,
            )
            .unwrap(),
        ];
        let jail = Place {
            run: ["podman", "exec", "-i", "it's a \\ jail", "007"]
                .map(String::from)
                .into(),
            cwd: "/work".into(),
            replica: Some(true),
        };
        let written = || Declared {
            services: services.clone(),
            places: vec![("a jail".to_owned(), jail.clone())],
            mcp: ["https://mcp.example.com/o'brien", "http://localhost:8931/"]
                .map(|address| address.parse().unwrap())
                .into(),
            ..Declared::default()
        };
        let source = declarations_source(written(), LABEL).expect("write");
        assert_eq!(read(&source), Ok(written()));
        let none = declarations_source(Declared::default(), LABEL).unwrap();
        assert_eq!(read(&none), Ok(Declared::default()));
    }

    #[test]
    fn a_place_that_cannot_be_reached_is_refused_with_an_example() {
        for (places, refusal) in [
            ("jail", "must be a map of places, got String"),
            ("[jail: podman]", "place 'jail'"),
            ("[jail: [run: [podman]]]", "cwd"),
            ("[jail: [run: [], cwd: '/work']]", "names no program"),
            (
                "[jail: [run: [podman], cwd: work]]",
                "must be an absolute path there",
            ),
            (
                "[jail: [run: [podman], cwd: '/w', replica: 'yes']]",
                "replica",
            ),
        ] {
            let error = read(&format!("return [places: {places}]")).unwrap_err();
            assert!(error.contains(refusal), "{places}: {error}");
        }
    }

    #[test]
    fn what_is_no_address_is_refused_unrepeated() {
        for servers in [
            "'sk-secret'",
            "['sk-secret']",
            "['https://sk-secret@mcp.example.com/mcp']",
            "[`sk-secret]",
        ] {
            let error = read(&format!("return [mcp: {servers}]")).unwrap_err();
            assert!(error.contains("'mcp'"), "{error}");
            assert!(!error.to_lowercase().contains("sk-secret"), "{error}");
        }
    }

    #[test]
    fn a_service_the_file_cannot_spell_is_refused() {
        let service = |name: &str| {
            let name = ServiceName::declared(name).unwrap();
            let endpoint = "https://x.example/v1/";
            Service::declared(name, endpoint, AdapterKind::OpenAI).unwrap()
        };
        let unnamed = Service {
            model_protocol: crate::provider::ModelProtocol::OpenAI,
            ..service("house-llm")
        };
        for (service, refusal) in [
            (service("places"), "cannot be called places"),
            (unnamed, "protocol this file has no name for"),
            (service("it's-llm"), "is that really part of it?"),
        ] {
            let error = declarations_source(
                Declared {
                    services: vec![service],
                    ..Declared::default()
                },
                LABEL,
            )
            .unwrap_err();
            assert!(error.contains(refusal), "{error}");
        }
    }

    #[test]
    fn a_declaration_names_its_address_and_protocol() {
        let services = parse(
            "let c = 'https://c.example/v1'
             return [
               a: [endpoint: 'https://a.example/', protocol: 'anthropic'],
               b: [endpoint: 'https://b.example/v1/', protocol: 'completions'],
               c: [endpoint: $c, protocol: 'responses'],
             ]",
        );
        let expected = [
            ("a", "https://a.example/", AdapterKind::Anthropic),
            ("b", "https://b.example/v1/", AdapterKind::OpenAI),
            ("c", "https://c.example/v1/", AdapterKind::OpenAIResp),
        ]
        .map(|(name, endpoint, adapter)| {
            let name = ServiceName::declared(name).unwrap();
            Service::declared(name, endpoint, adapter).unwrap()
        });
        assert_eq!(services.unwrap(), expected);
    }

    /// What stands where a key would may be the key itself, so it is never
    /// echoed; and a built-in's name would be an identity collision.
    #[test]
    fn a_bad_declaration_is_refused_by_what_is_wrong() {
        for (declaration, refusal) in [
            (
                "w: [endpoint: 'https://w/', protocol: 'grpc']",
                "unknown protocol; expected",
            ),
            (
                "x: [endpoint: 'https://x/', protocol: 'completions', model: 'm']",
                "provider 'x': unknown field 'model'",
            ),
            (
                "x: [protocol: 'completions']",
                "missing required field 'endpoint'",
            ),
            ("x: 'sk-secret'", "provider 'x': expected a map"),
            (
                "x: [endpoint: {|_| echo}, protocol: 'completions']",
                "provider 'x': 'endpoint' must be a string, got",
            ),
            (
                "x: [endpoint: `sk-secret, protocol: 'completions']",
                "provider 'x': 'endpoint' must be a string, got",
            ),
            (
                "x: [endpoint: 'sk-secret', protocol: 'completions']",
                "provider 'x': 'endpoint' must be an address",
            ),
            (
                "x: [endpoint: 'https://x/', protocol: 'sk-secret']",
                "unknown protocol; expected",
            ),
            (
                "x: [endpoint: 'https://x/', key: 'sk-secret', protocol: 'completions']",
                "unknown field 'key': leave it out",
            ),
            (
                "x: [endpoint: 'https://x/', key: `none, protocol: 'completions']",
                "unknown field 'key': leave it out",
            ),
            (
                "'anthropic': [endpoint: 'https://x/', protocol: 'anthropic']",
                "built-in",
            ),
            (
                "'openai-codex': [endpoint: 'https://x/', protocol: 'anthropic']",
                "built-in",
            ),
        ] {
            let error = parse(&format!("return [{declaration}]")).unwrap_err();
            assert!(error.contains(refusal), "{error}");
            assert!(!error.contains("sk-secret"), "{error}");
        }
    }

    /// A broken config says where and what, and shows none of its text: the key
    /// may stand on any line of a file that does not parse.
    #[test]
    fn a_broken_config_is_placed_and_never_quoted() {
        for (source, place) in [
            ("let = 'sk-FAKE'", "line 1, column 5: [P0001]"),
            (
                "return [\n x: [key: sk-FAKE'x']]",
                "line 2, column 18: [P0002]",
            ),
            (
                "return [\n x: [key: sk-FAKE sk-FAKE]]",
                "line 2, column 11: [P0003]",
            ),
            (
                "return [\n x: [key: sk-FAKE)]]",
                "line 2, column 18: [P0001]",
            ),
            (
                "return [\n x: [key: 'sk-FAKE]]\n",
                "line 2, column 11: [L0001]",
            ),
            (
                "return [\n x: [key:\n 'one\n sk-FAKE\n three'",
                "line 2, column 5: [L0002]",
            ),
            (
                "return [\n x: [key: { let k = 'sk-FAKE'\n return $kk }]]",
                "line 3, column 9: [T0071]",
            ),
            (
                "return [\n x: [key: $[1 + 'sk-FAKE']]]",
                "line 2, column 17: [T0074]",
            ),
            (
                "return [\n x: [key: $sk-FAKE]]",
                "line 2, column 11: [T0071]",
            ),
            (
                "let k = `sk-FAKE\ncase $k [`none: { |_| return 1 }]",
                "line 2, column 1: [T0030]",
            ),
            ("use 'sk-FAKE.ral'", "line 1, column 5: [U0001]"),
            (
                "\nfail [status: 1, message: 'sk-FAKE']",
                "line 2, column 1: [R0001]",
            ),
            ("\nint 'sk-FAKE'", "line 2, column 1: [R0001]"),
            ("\nsk-FAKE", "line 2, column 1: [R0001]"),
        ] {
            let err = parse(source).unwrap_err();
            assert!(err.starts_with("exarch config <test:config>: "), "{err}");
            assert!(err.contains(place), "{source}: {err}");
            assert!(
                !err.contains("FAKE") && !err.contains('\x1b'),
                "{source}: {err:?}"
            );
        }
    }

    /// A command is the whole way out: ral's own binary is refused too, by path
    /// and as the bundled-tool frame that would otherwise run in its image.
    #[cfg(unix)]
    #[test]
    fn a_config_runs_no_program() {
        let own = ral_core::path::shown(std::env::current_exe().unwrap());
        for call in [
            "/bin/echo pwned",
            &own,
            &format!("{own} --ral-bundled-tool echo"),
        ] {
            let error = parse(&format!("{call}\nreturn []")).unwrap_err();
            assert!(error.contains("denied by active grant"), "{call}: {error}");
        }
    }

    #[test]
    fn a_config_that_reads_a_variable_that_is_not_given_is_told_its_name() {
        ral_core::isolated!(
            a_config_that_reads_a_variable_that_is_not_given_is_told_its_name,
            || {
                // SAFETY: the only test of its process, before any engine starts.
                unsafe { std::env::set_var("EXARCH_TEST_HELD", "hunter2") };
                let error = parse("return [agent-idle: !{env}[EXARCH_TEST_HELD]]").unwrap_err();
                assert!(
                    error.contains("'EXARCH_TEST_HELD' is set outside"),
                    "{error}"
                );
                assert!(!error.contains("hunter2"), "{error}");
            }
        );
    }

    #[test]
    fn the_idle_settings_are_read_outlive_a_rewrite_and_are_no_services() {
        let declared = read("return [agent-idle: 'never', exarchate-idle: '48h']").unwrap();
        let two_days = IdleLimit::After(std::time::Duration::from_hours(48));
        assert_eq!(declared.agent_idle, Some(IdleLimit::Never));
        assert_eq!(declared.exarchate_idle, Some(two_days));
        assert_eq!(declared.services, []);
        let again = read(&declarations_source(declared, LABEL).unwrap()).unwrap();
        assert_eq!(
            (again.agent_idle, again.exarchate_idle),
            (Some(IdleLimit::Never), Some(two_days))
        );
        for wrong in ["'2 weeks'", "5"] {
            let error = read(&format!("return [exarchate-idle: {wrong}]")).unwrap_err();
            assert!(error.contains("'exarchate-idle'"), "{error}");
        }
    }
}
