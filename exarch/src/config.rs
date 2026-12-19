//! The unusual-provider config (`$XDG_CONFIG_HOME/exarch/config.ral`), plus one
//! environment knob the binary reads at boot.
//!
//! Built-in services need no declaration; a self-hosted or non-built-in
//! endpoint is the one thing exarch cannot know, so it is declared here: where
//! it lives, how it speaks, and whether it checks a key. Never the key itself,
//! which comes from the environment or the vault
//! ([`crate::provider::credential`]). The file is source, not data: it runs
//! through the same
//! [`ral_core::shell::load::evaluate_closed`] core as any other closed unit,
//! and its terminal map decodes into [`Service`]s.
//!
//! A redirected `endpoint` aims the agent's own traffic at an arbitrary server, so
//! the file is an exfiltration channel to whoever can write it. Hence two defences:
//! it lives at the XDG config home, never the working tree the sandboxed agent can
//! write, and it evaluates under [`Grant::deny_all`] — with `exec` denied
//! there is no route to the network, so the in-process guard suffices.

use crate::provider::identity::{adapter_for_protocol, key_var, protocols};
use crate::provider::{Auth, Service, ServiceName, built_in};
use ral_core::Shell;
use ral_core::authority::grant::value::Grant;
use ral_core::own::UserFile;
use ral_core::shell::load::LoadError;
use ral_core::shell::runtime::{Break, Escape, Mooring};
use ral_core::source::{SourceFile, SourceOrigin};
use ral_core::{Value, View};

pub(crate) const CONFIG_FILE: &str = "config.ral";

/// Error-message prefix; `net_policy` passes its own to the shared helpers below.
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

/// The service declarations in `file`, an absent file being the empty list.
///
/// It evaluates in a throwaway shell, never the session shell: a value to
/// compute, not bindings to leak into the agent's scope — as
/// `crate::policy::base` does for the built-in capability profiles. `label`
/// opens every complaint, so the file says what it is ("exarch config",
/// "provider settings") before it says what is wrong.
///
/// # Errors
/// A present file that is unreadable, whose path is not UTF-8, that raises,
/// or that fails to decode is a hard error: a mistyped endpoint is a
/// misdirected agent, not a recoverable default.
pub(crate) fn load_declared(file: &UserFile, label: &str) -> Result<Vec<Service>, String> {
    let Some(source) = read_optional_file(file, label)? else {
        return Ok(Vec::new());
    };
    let source = ral_core::source::normalize_source_text(source);
    let origin =
        SourceOrigin::File(SourceFile::new(file.path()).map_err(|e| format!("{label} {e}"))?);
    let cwd = ral_core::host::cwd()
        .ok_or_else(|| format!("{label} cannot load: the working directory is unavailable"))?;
    let mut shell = ral_core::HostSurface::default()
        .shell(ral_core::io::terminal::TerminalState::default(), cwd)
        .map_err(|e| e.with_context(format!("{label} cannot load")).plain())?;
    decode(
        &evaluate_no_authority(&mut shell, &source, &origin, label)?,
        &origin.to_string(),
        label,
    )
}

/// Write `services` back to `file` as the very source [`load_declared`]
/// reads — a file a program wrote and a person can still edit.
///
/// A `key` field is written only for a server that checks none; this file
/// carries no secret and needs no special permissions.  It is replaced whole,
/// through any link a dotfiles manager keeps it by.
///
/// # Errors
/// Returns a plain sentence if a name or endpoint could not be written as a
/// quoted string without lying about its contents, or if the file could not
/// be replaced.
pub fn save_declared(file: &UserFile, services: &[Service], label: &str) -> Result<(), String> {
    file.replace(&declarations_source(services, label)?)
        .map_err(|error| error.to_string())
}

/// `services` as the source [`load_declared`] reads back.
fn declarations_source(services: &[Service], label: &str) -> Result<String, String> {
    let declarations: String = services
        .iter()
        .map(|service| -> Result<String, String> {
            let name = quoted(service.name.as_str(), "name", label)?;
            let endpoint = service.endpoint.as_deref().ok_or_else(|| {
                format!(
                    "{label}: '{}' names no address to write; a declared endpoint \
                     always has one; is this really a declared service?",
                    service.name
                )
            })?;
            let endpoint = quoted(endpoint, "address", label)?;
            let key = match service.auth {
                Auth::Keyless => ", key: `none",
                Auth::Key(_) | Auth::OAuth(_) => "",
            };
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
                "  {name}: [endpoint: {endpoint}{key}, protocol: '{protocol}'],\n"
            ))
        })
        .collect::<Result<_, _>>()?;
    Ok(format!("{PREAMBLE}return [\n{declarations}]\n"))
}

const PREAMBLE: &str = "\
# Written by the accounts screen, and safe to edit by hand.
# Each entry is one service to talk to: where it lives, and how it speaks.
# Never a key: one is read from NAME_API_KEY, else the saved keys.
# key: `none marks a server that checks none.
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

/// Evaluate `source` under a [`Grant::deny_all`] layer, so the config can
/// compute a value but reach no effect. Shared with [`crate::net_policy::load`].
pub(crate) fn evaluate_no_authority(
    shell: &mut Shell,
    source: &str,
    origin: &SourceOrigin,
    label: &str,
) -> Result<Value, String> {
    // No run is in hand — a throwaway shell computing a value — so nothing is
    // installed: no surface, no enquiries.
    let mooring = Mooring::adrift();
    let nothing = shell
        .resolve_grant(&Grant::deny_all(), "deny_all")
        .map_err(|e| e.with_context(format!("{label} {origin}")).plain())?;
    shell
        .with_layer(nothing, |sh| {
            ral_core::shell::load::evaluate_closed(&mooring, sh, source, origin, None)
        })
        .map_err(|e| match e {
            LoadError::Run(Break::Escape(Escape::Exit(code))) => format!(
                "{label} {origin}: the config called exit {code}, but a config file is \
                 read for its declarations, not run to completion: is that really what it \
                 should do?"
            ),
            LoadError::Run(Break::Escape(stop)) => format!("{label} {origin}: {stop}"),
            other => other.with_context(format!("{label} {origin}")).plain(),
        })
}

/// Decode the config's terminal map of `name → declaration` into [`Service`]s.
fn decode(value: &Value, display: &str, label: &str) -> Result<Vec<Service>, String> {
    let View::Map(map) = value.view() else {
        return Err(format!(
            "{label} {display}: expected a map of provider declarations \
             (`[name: [endpoint: ..., protocol: ...]]`), got {}",
            value.type_name()
        ));
    };
    let mut services = Vec::with_capacity(map.len());
    for (name, decl) in map.iter() {
        services.push(decode_one(name, decl, display, label)?);
    }
    Ok(services)
}

fn decode_one(name: &str, decl: &Value, display: &str, label: &str) -> Result<Service, String> {
    let where_ = format!("{label} {display}: provider '{name}'");
    let View::Map(fields) = decl.view() else {
        return Err(format!(
            "{where_}: expected a map [endpoint: ..., protocol: ...], got {}",
            decl.type_name()
        ));
    };
    for key in fields.keys() {
        if !matches!(key, "endpoint" | "key" | "protocol") {
            return Err(format!(
                "{where_}: unknown key '{key}'; expected endpoint, key, protocol"
            ));
        }
    }
    let endpoint = string_field(fields.get("endpoint"), "endpoint", &where_)?;
    let protocol = string_field(fields.get("protocol"), "protocol", &where_)?;

    let name = ServiceName::declared(name).map_err(|e| format!("{label} {display}: {e}"))?;
    if built_in(&name).is_some() {
        return Err(format!(
            "{where_}: '{name}' is already a built-in service; a declared \
             provider cannot reuse its name."
        ));
    }
    let auth = match fields.get("key").map(Value::view) {
        None => Auth::Key(key_var(&name)),
        Some(View::Variant { label, payload }) if &**label == "none" && payload.is_unit() => {
            Auth::Keyless
        }
        // Never echoed: what was written may be the key itself.
        Some(_) => {
            return Err(format!(
                "{where_}: 'key' can only be `none, for a server that checks no key. \
                 A key is read from {}, else from the saved keys, and never from \
                 this file: drop the field?",
                key_var(&name)
            ));
        }
    };

    Ok(Service::declared(
        name,
        endpoint,
        adapter_for_protocol(&protocol, &where_)?,
        auth,
    ))
}

fn string_field(value: Option<&Value>, field: &str, where_: &str) -> Result<String, String> {
    match value {
        Some(value) => match value.view() {
            View::String(s) => Ok(s.to_string()),
            _ => Err(format!(
                "{where_}: '{field}' must be a string, got {}",
                value.type_name()
            )),
        },
        None => Err(format!("{where_}: missing '{field}'")),
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use genai::adapter::AdapterKind;

    /// Evaluate and decode a config source the way [`load_declared`] does.
    fn parse(source: &str) -> Result<Vec<Service>, String> {
        let mut shell = ral_core::test_helper::core_shell();
        let source = ral_core::source::normalize_source_text(source.to_string());
        decode(
            &evaluate_no_authority(
                &mut shell,
                &source,
                &SourceOrigin::named("<test:config>"),
                LABEL,
            )?,
            "<test:config>",
            LABEL,
        )
    }

    #[test]
    fn a_config_neither_reads_nor_installs_session_bindings() {
        let mut shell = ral_core::test_helper::core_shell();
        let origin = SourceOrigin::named("<test:config-scope>");
        ral_core::shell::load::extend_session(
            &Mooring::adrift(),
            &mut shell,
            "let session_only = 7",
            &origin,
            None,
        )
        .expect("seed a checked session binding");
        assert!(evaluate_no_authority(&mut shell, "return $session_only", &origin, LABEL).is_err());
        let value = evaluate_no_authority(
            &mut shell,
            "let config_only = 'closed'\nreturn $config_only",
            &origin,
            LABEL,
        )
        .expect("a config sees its own bindings");
        assert_eq!(value, Value::string("closed"));
        assert!(shell.scope_lookup("session_only").is_some());
        assert!(shell.scope_lookup("config_only").is_none());
    }

    /// What a window writes, the decoder reads back — the same three fields,
    /// the same protocol, and a keyless entry still keyless.
    #[test]
    fn declarations_round_trip_through_the_source() {
        let written = vec![
            Service::declared(
                ServiceName::declared("house-llm").unwrap(),
                "https://llm.house.example/v1/".into(),
                AdapterKind::OpenAIResp,
                Auth::Key("HOUSE_LLM_API_KEY".into()),
            ),
            Service::declared(
                ServiceName::declared("ollama").unwrap(),
                "http://localhost:11434/v1/".into(),
                AdapterKind::OpenAI,
                Auth::Keyless,
            ),
        ];
        let source = declarations_source(&written, LABEL).expect("write");
        assert_eq!(parse(&source), Ok(written));
    }

    #[test]
    fn model_dependent_protocol_is_not_written_as_a_fixed_protocol() {
        let mut service = Service::declared(
            ServiceName::declared("house-llm").unwrap(),
            "https://llm.house.example/v1/".into(),
            AdapterKind::OpenAIResp,
            Auth::Keyless,
        );
        service.model_protocol = crate::provider::ModelProtocol::OpenAI;
        let error = declarations_source(&[service], LABEL).unwrap_err();
        assert!(
            error.contains("protocol this file has no name for"),
            "{error}"
        );
    }

    /// A name with a quote in it is asked about, not escaped into the file.
    #[test]
    fn a_quote_in_a_name_is_refused_with_a_question() {
        let err = declarations_source(
            &[Service::declared(
                ServiceName::declared("it's-llm").unwrap(),
                "https://x.example/v1/".into(),
                AdapterKind::OpenAI,
                Auth::Keyless,
            )],
            LABEL,
        )
        .unwrap_err();
        assert!(err.contains("is that really part of it?"), "got: {err}");
    }

    /// Map iteration is sorted by key, so the providers come back in name order.
    #[test]
    fn three_protocols_map_to_adapters() {
        let services = parse(
            "return [
               a-anthropic: [endpoint: 'https://a.example/', protocol: 'anthropic'],
               b-completions: [endpoint: 'https://b.example/v1/', protocol: 'completions'],
               c-responses: [endpoint: 'https://c.example/v1/', protocol: 'responses'],
             ]",
        )
        .expect("valid config should parse");
        assert_eq!(services.len(), 3);
        assert_eq!(services[0].name.as_str(), "a-anthropic");
        assert_eq!(
            services[0].model_protocol.default_adapter(),
            AdapterKind::Anthropic
        );
        assert_eq!(services[0].auth, Auth::Key("A_ANTHROPIC_API_KEY".into()));
        assert_eq!(services[0].endpoint.as_deref(), Some("https://a.example/"));
        assert_eq!(
            services[1].model_protocol.default_adapter(),
            AdapterKind::OpenAI
        );
        assert_eq!(
            services[2].model_protocol.default_adapter(),
            AdapterKind::OpenAIResp
        );
    }

    #[test]
    fn unknown_protocol_errors() {
        let err = parse("return [weird: [endpoint: 'https://w/', protocol: 'grpc']]").unwrap_err();
        assert!(err.contains("unknown protocol 'grpc'"), "got: {err}");
        assert!(err.contains("weird"), "should name the provider: {err}");
    }

    #[test]
    fn key_none_declares_a_server_that_checks_no_key() {
        let services = parse(
            "return [ollama: [endpoint: 'http://localhost:11434/v1/', protocol: 'completions', key: `none]]",
        )
        .expect("a keyless declared service should decode");
        assert_eq!(services[0].auth, Auth::Keyless);
    }

    /// The file never holds a key, nor names where one is: what was written
    /// in its place may be the key itself, so it is refused without an echo.
    #[test]
    fn a_key_written_into_the_file_is_refused_unechoed() {
        for key in ["'sk-secret'", "7", "`some 'sk-secret'"] {
            let err = parse(&format!(
                "return [x: [endpoint: 'https://x/', key: {key}, protocol: 'completions']]"
            ))
            .unwrap_err();
            assert!(err.contains("X_API_KEY"), "got: {err}");
            assert!(!err.contains("sk-secret"), "got: {err}");
        }
    }

    /// A declared name cannot shadow a built-in: once an account id is a
    /// service name, a shadow would be an identity collision.
    #[test]
    fn a_declared_name_colliding_with_a_built_in_is_refused() {
        for name in ["anthropic", "openai-chatgpt", "openai-codex", "xai-grok"] {
            let err = parse(&format!(
                "return ['{name}': [endpoint: 'https://x.example/', protocol: 'anthropic']]"
            ))
            .unwrap_err();
            assert!(err.contains(name), "{err}");
            assert!(err.contains("built-in"), "{err}");
        }
    }

    /// Rejected, rather than silently dropped.
    #[test]
    fn unknown_field_errors() {
        let err =
            parse("return [x: [endpoint: 'https://x/', protocol: 'completions', model: 'm']]")
                .unwrap_err();
        assert!(err.contains("unknown key 'model'"), "got: {err}");
    }

    /// A broken config keeps its parse or type diagnostic through `.plain()`,
    /// with ANSI styling stripped.
    #[test]
    fn broken_config_preserves_compiler_diagnostics_without_ansi() {
        for (source, code) in [("let = ", "P0001"), ("$[1 + true]", "T0010")] {
            let err = parse(source).unwrap_err();
            assert!(err.starts_with("exarch config <test:config>: "), "{err}");
            assert!(err.contains(code), "{err}");
            assert!(!err.contains('\x1b'), "{err:?}");
        }
    }

    /// A bare command statement is ral's surface for an external invocation, so
    /// this is the whole exfiltration route: stopped at the in-process exec guard.
    #[cfg(unix)]
    #[test]
    fn no_authority_grant_denies_exec() {
        let err = parse("/bin/echo pwned\nreturn []").unwrap_err();
        assert!(
            err.contains("denied by active grant"),
            "exec must be denied under the no-authority grant; got: {err}"
        );
    }

    /// An empty exec grant runs nothing, ral's own binary included: by path,
    /// and as the bundled-tool frame that would otherwise run in its image.
    #[cfg(unix)]
    #[test]
    fn no_authority_grant_denies_the_current_executable() {
        let exe = std::env::current_exe().expect("the test binary has a path");
        for call in [
            ral_core::path::shown(&exe),
            format!("{} --ral-bundled-tool echo", ral_core::path::shown(&exe)),
        ] {
            let err = parse(&format!("{call}\nreturn []")).unwrap_err();
            assert!(
                err.contains("denied by active grant"),
                "`{call}` must be denied under the no-authority grant; got: {err}"
            );
        }
    }
}
