//! The words of a config file, how the statements of several hold together, and
//! one environment knob the binary reads at boot.
//!
//! A file is source, not data: it runs as a closed unit under the default
//! [`Layer`], with what it prints thrown away, since an agent may have written
//! it. A key is never in it: one comes from the environment or the vault
//! ([`crate::provider::credential`]).

use crate::app::App;
use crate::exarchate::IdleLimit;
use crate::library;
use crate::mcp::Address;
use crate::place::Place;
use crate::policy::CapabilityFile;
use crate::provider::identity::{adapter_for_protocol, key_var};
use crate::provider::{Service, ServiceName};
use ral_core::authority::grant::value::{Grant, Item, Server};
use ral_core::authority::policy::Layer;
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::error::Error;
use ral_core::fact::{DecodeCause, DecodeFailure, Projection};
use ral_core::io::terminal::TerminalState;
use ral_core::own::UserFile;
use ral_core::path::{CwdPath, RemotePath, shown};
use ral_core::process::Scope;
use ral_core::shell::load::{LoadError, unheard_shell};
use ral_core::shell::runtime::{Break, Escape, Mooring};
use ral_core::source::{SourceFile, SourceOrigin};
use ral_core::syntax::{in_sentence, printable};
use ral_core::{Runtime, Value, View};
use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::time::Duration;
use strum::{EnumString, IntoStaticStr, VariantArray};

pub(crate) mod change;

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

/// What one config file says. Sets and maps, so that order and repeats never count.
#[derive(Clone, Debug, Default, PartialEq, Eq, Datum)]
pub struct Config {
    pub grant: Grant,
    pub settings: Settings,
}

/// The statements beside the grant; those of several files hold together ([`Settings::join`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Datum)]
pub struct Settings {
    pub providers: BTreeMap<String, Endpoint>,
    pub places: BTreeMap<String, Place>,
    pub agent_idle: Option<IdleLimit>,
    pub exarchate_idle: Option<IdleLimit>,
}

/// Where a declared service lives and how it speaks.
#[derive(Clone, Debug, PartialEq, Eq, Datum)]
pub struct Endpoint {
    pub endpoint: String,
    pub protocol: String,
}

/// A config file that holds, and what it says.
#[derive(Clone)]
pub struct Stated {
    pub path: PathBuf,
    pub says: Config,
    /// As [`CapabilityFile::before`].
    pub before: Vec<PathBuf>,
}

impl Stated {
    /// Its grant, unless it gives none and never did.
    pub(crate) fn granted(&self) -> Option<CapabilityFile> {
        let (grant, before) = (self.says.grant.clone(), self.before.clone());
        (grant != Grant::default() || !before.is_empty()).then(|| CapabilityFile {
            path: self.path.clone(),
            uses: vec![],
            grant,
            before,
        })
    }
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { endpoint, protocol } = self;
        write!(f, "{}, by {}", in_sentence(endpoint), in_sentence(protocol))
    }
}

impl Settings {
    /// What both say together.
    ///
    /// # Errors
    /// A name of which they say two different things, or two providers that would send one key to
    /// two addresses.
    pub fn join(self, other: Self) -> Result<Self, String> {
        // `Never` is the greatest, so the smaller limit is the minimum.
        let smaller = |a: Option<IdleLimit>, b| a.into_iter().chain(b).min();
        let providers = union("provider", self.providers, other.providers)?;
        let mut keyed = BTreeMap::new();
        for (name, said) in &providers {
            let var = key_var(&ServiceName::declared(name)?);
            if let Some((one, held)) = keyed.insert(var.clone(), (name, said))
                && held.endpoint != said.endpoint
            {
                return Err(format!(
                    "the key in {var} would go to two addresses, since the providers '{}' and \
                     '{}' both read it",
                    printable(one),
                    printable(name)
                ));
            }
        }
        Ok(Self {
            providers,
            places: union("place", self.places, other.places)?,
            agent_idle: smaller(self.agent_idle, other.agent_idle),
            exarchate_idle: smaller(self.exarchate_idle, other.exarchate_idle),
        })
    }

    /// The place `name`, which only a config file declares: it names a program to run.
    ///
    /// # Errors
    /// A `name` that is not declared, which names the files `read`; on Windows, always.
    pub(crate) fn place(&self, name: &str, read: &[Stated]) -> Result<Place, String> {
        if cfg!(windows) {
            return Err(format!(
                "--at {name} is unavailable: exarch reaches no place from Windows yet"
            ));
        }
        self.places.get(name).cloned().ok_or_else(|| {
            let known: Vec<_> = (self.places.keys())
                .map(|known| format!("'{}'", printable(known)))
                .collect();
            let known = if known.is_empty() {
                "none is declared".to_owned()
            } else {
                format!("there are {}", known.join(", "))
            };
            let read: Vec<_> = read.iter().map(|file| shown(&file.path)).collect();
            let read = if read.is_empty() {
                "there is none".to_owned()
            } else {
                read.join(", ")
            };
            format!(
                "--at '{name}': no config file has such a place ({read}); {known}. {PLACE_ENTRY}"
            )
        })
    }
}

fn union<T: PartialEq + fmt::Display>(
    kind: &str,
    mut all: BTreeMap<String, T>,
    more: BTreeMap<String, T>,
) -> Result<BTreeMap<String, T>, String> {
    for (name, said) in more {
        if let Some(held) = all.get(&name).filter(|held| **held != said) {
            let name = printable(&name);
            return Err(format!("the {kind} '{name}' is both {held} and {said}"));
        }
        all.insert(name, said);
    }
    Ok(all)
}

/// The settings of all `files`, each with where it stands.
///
/// # Errors
/// Two of them contradict each other, or one, not read by [`read`] now, declares what is no service.
pub(crate) fn joined(files: &[(String, &Settings)]) -> Result<Settings, String> {
    for (at, says) in files {
        for (name, endpoint) in &says.providers {
            (endpoint.service(name))
                .map_err(|why| format!("{at}: provider '{}': {why}", printable(name)))?;
        }
    }
    let all = (files.iter()).try_fold(Settings::default(), |all, (_, says)| {
        all.join((*says).clone())
    });
    all.map_err(|what| {
        let files: Vec<_> = files.iter().map(|(at, _)| at.as_str()).collect();
        format!(
            "{what}, as one says and another: {}. Change one.",
            files.join(", ")
        )
    })
}

const PROVIDER_ENTRY: &str = "\
A provider looks like `providers: [work: [endpoint: 'https://...', protocol: 'responses']]`. Leave \
its key out: that is read from NAME_API_KEY, else from the saved keys.";

const PLACE_ENTRY: &str = "\
A place looks like `places: [jail: [run: [podman, exec, '-i', jail, exarch], cwd: '/work']]`: \
`run` starts exarch there, and `cwd` is where the agent begins. With `replica: true`, a window on an \
exarchate there keeps its log on this machine, all that its agents read, which goes into backups.";

/// What a config file may say.
#[derive(Clone, Copy, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub(crate) enum Word {
    Allow,
    Deny,
    Providers,
    Places,
    AgentIdle,
    ExarchateIdle,
}

impl Word {
    pub(crate) fn names() -> Vec<&'static str> {
        Self::VARIANTS.iter().map(Into::into).collect()
    }
}

/// The folder that the program runs in.
pub(crate) fn here(label: &str) -> Result<CwdPath, String> {
    ral_core::host::cwd()
        .ok_or_else(|| format!("{label} cannot load: the working directory is unavailable"))
}

/// The global file of `app`, `None` where there is none.
///
/// # Errors
/// A present file that cannot be read, raises, or does not say what a config says: a mistyped
/// endpoint is a misdirected agent, not a recoverable default.
pub(crate) fn global(run: Run, app: App, label: &str) -> Result<Option<Stated>, String> {
    let file = change::global_file(app).map_err(|e| format!("{label}: {e}"))?;
    let Some(source) = read_optional_file(&file, label)? else {
        return Ok(None);
    };
    let path = file.path().to_owned();
    let origin = SourceOrigin::File(SourceFile::new(&path).map_err(|e| format!("{label} {e}"))?);
    let says = read(run, &source, &origin, label, &here(label)?)?;
    Ok(Some(Stated {
        path,
        says,
        before: Vec::new(),
    }))
}

/// How a text is run.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Run {
    /// The person's own, at a start: for as long as it takes.
    Starting,
    /// In an exarchate that lives, which waits [`PATIENCE`] for it.
    Living,
    /// As that, without a single builtin, not even `env`.
    Bare,
}

const PATIENCE: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 5 });

/// What `source`, run in `cwd`, says. A key may be written anywhere in it by
/// mistake, so a refusal quotes entry and field names, and no other text of it.
pub(crate) fn read(
    run: Run,
    source: &str,
    origin: &SourceOrigin,
    label: &str,
    cwd: &CwdPath,
) -> Result<Config, String> {
    let value = evaluate_trusted(run, source, origin, label, cwd, |why| {
        format!("{}\n{UNQUOTED}", why.unquoted())
    })?;
    decode(&value, &format!("{label} {origin}"))
}

const UNQUOTED: &str = "\
The line itself is not shown, in case it holds a key. \
A key is read from NAME_API_KEY, else from the saved keys, and never from this file.";

/// Read a trusted `.ral` config or policy file, `Ok(None)` when it is absent. A
/// present-but-unreadable file is an error, never silently treated as absent.
/// Shared with [`crate::net_policy::load`].
pub(crate) fn read_optional_file(file: &UserFile, label: &str) -> Result<Option<String>, String> {
    file.read().map_err(|e| format!("{label}: {e}"))
}

/// What a trusted `source` returns, evaluated in `cwd` under the default [`Layer`]
/// in a throwaway shell: a value to compute, with no effect to reach and no
/// binding to leak. `words` says what went wrong. Shared with
/// [`crate::net_policy::load`].
pub(crate) fn evaluate_trusted(
    run: Run,
    source: &str,
    origin: &SourceOrigin,
    label: &str,
    cwd: &CwdPath,
    words: impl FnOnce(&LoadError) -> String,
) -> Result<Value, String> {
    let failed = |e: Error| e.with_context(format!("{label} cannot load")).plain();
    // An agent may have written the text: nothing of it reaches the terminal.
    let mut shell = match run {
        Run::Starting | Run::Living => library::reader(cwd),
        Run::Bare => Runtime::bare(TerminalState::default())
            .and_then(|runtime| unheard_shell(runtime, cwd.clone())),
    }
    .map_err(failed)?;
    let limit = (run != Run::Starting).then(|| shell.cancel_handle().child_for(PATIENCE));
    if let Some(limit) = &limit {
        shell = shell.held_to(Scope::clone(limit)).map_err(failed)?;
    }
    // No run is in hand, so nothing is installed: no surface, no enquiries.
    let mooring = Mooring::adrift();
    shell
        .with_layer(Layer::default(), |sh| {
            ral_core::shell::load::evaluate_closed(&mooring, sh, source, origin, None)
        })
        .map_err(|e| match e {
            _ if limit.is_some_and(|limit| limit.is_cancelled()) => {
                format!("{label} {origin}: it is not read in {PATIENCE:?}")
            }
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
        let holder = field.map_or_else(
            || "the value".into(),
            |(name, _)| format!("'{}'", printable(name)),
        );
        format!(
            "{where_}: expected plain data, but {holder} holds {}",
            why.leaf
        )
    })?;
    T::decode(&data).map_err(|why| format!("{where_}: {why}"))
}

/// `why` without any value of the file: where it stands, and which name is wrong.
fn unquoted(why: &DecodeFailure) -> String {
    let at: Vec<_> = (why.path.iter())
        .map(|step| match step {
            Projection::Field(name) | Projection::Payload(name) => printable(name),
            Projection::Index(index) => format!("element {index}"),
        })
        .collect();
    let what = match &*why.cause {
        DecodeCause::MissingField(name) => format!("'{name}' is missing"),
        DecodeCause::UnknownField { field, offered } => format!(
            "unknown field '{}'; there are {}",
            printable(field),
            offered.join(", ")
        ),
        DecodeCause::Shape { expected, .. } => format!("expected {expected}"),
        DecodeCause::UnknownTag { offered, .. } => {
            format!("unknown tag; there are {}", offered.join(", "))
        }
        _ => "what stands there cannot be read".into(),
    };
    if at.is_empty() {
        what
    } else {
        format!("{}: {what}", at.join("."))
    }
}

/// A grant's side with each list in one order and each entry once; an empty one says nothing.
fn settled(side: FOValue) -> FOValue {
    let FOValue::Map { entries } = side else {
        return side;
    };
    let one = |(subject, list)| {
        let FOValue::List { items } = list else {
            return Some((subject, list));
        };
        let mut items = items.into_inner();
        items.sort_by_cached_key(|item| format!("{item:?}"));
        items.dedup();
        let items = (!items.is_empty()).then(|| items.into())?;
        Some((subject, FOValue::List { items }))
    };
    let entries = entries.into_iter().filter_map(one).collect();
    FOValue::Map { entries }
}

/// What the file's terminal map says.
fn decode(value: &Value, at: &str) -> Result<Config, String> {
    let FOValue::Map { entries } = decode_data(value, at)? else {
        return Err(format!(
            "{at}: expected a map with the words {}, got {}",
            Word::names().join(", "),
            value.type_name()
        ));
    };
    let mut settings = Settings::default();
    let mut grant = Vec::new();
    for (word, said) in entries {
        let idle = || {
            // Its value is not shown: it may be a key.
            IdleLimit::decode(&said).map(Some).map_err(|_| {
                format!("{at}: '{word}' must be a string such as '5m', '7d' or 'never'")
            })
        };
        match word.parse() {
            Ok(Word::Allow | Word::Deny) => grant.push((word, settled(said))),
            Ok(Word::AgentIdle) => settings.agent_idle = idle()?,
            Ok(Word::ExarchateIdle) => settings.exarchate_idle = idle()?,
            Ok(Word::Providers) => settings.providers = named(said, at, "provider", provider)?,
            Ok(Word::Places) => settings.places = named(said, at, "place", place)?,
            Err(strum::ParseError::VariantNotFound) => {
                return Err(format!(
                    "{at}: unknown word '{}'; the words are {}. A provider goes under \
                     `providers`, and an MCP server under `allow: [net: [`mcp ADDRESS]]`.",
                    printable(&word),
                    Word::names().join(", ")
                ));
            }
        }
    }
    let grant = Grant::decode(&FOValue::Map {
        entries: grant.into(),
    })
    .map_err(|why| format!("{at}: {}", unquoted(&why)))?;
    let mut servers = grant.allow.net.iter().flatten();
    if servers.any(
        |item| matches!(item, Item::One(Server::Mcp(server)) if server.parse::<Address>().is_err()),
    ) {
        return Err(format!(
            "{at}: allow.net names an MCP server by what is no address; write it as \
             `exarch login ADDRESS` takes it, such as `mcp 'https://mcp.example.com/mcp'"
        ));
    }
    Ok(Config { grant, settings })
}

/// The entries of a map by name, each read by `entry`.
fn named<T>(
    said: FOValue,
    at: &str,
    kind: &str,
    entry: fn(&str, &FOValue) -> Result<T, String>,
) -> Result<BTreeMap<String, T>, String> {
    let FOValue::Map { entries } = said else {
        return Err(format!("{at}: '{kind}s' must be a map of {kind}s by name"));
    };
    let one = |(name, said): (String, _)| match entry(&name, &said) {
        Ok(one) => Ok((name, one)),
        Err(why) => Err(format!("{at}: {kind} '{}': {why}", printable(&name))),
    };
    entries.into_iter().map(one).collect()
}

fn place(_: &str, said: &FOValue) -> Result<Place, String> {
    let place = Place::decode(said).map_err(|why| unquoted(&why));
    let fault = match &place {
        Err(why) => why,
        Ok(place) if place.run.is_empty() => "'run' names no program",
        Ok(place) if !RemotePath::new(place.cwd.clone()).is_absolute() => {
            "'cwd' must be an absolute path there"
        }
        Ok(_) => return place,
    };
    Err(format!("{fault}. {PLACE_ENTRY}"))
}

/// Its address is kept as [`Service::declared`] spells it, so that the same is the same.
fn provider(name: &str, said: &FOValue) -> Result<Endpoint, String> {
    let said =
        Endpoint::decode(said).map_err(|why| format!("{}. {PROVIDER_ENTRY}", unquoted(&why)))?;
    let endpoint = said.service(name)?.endpoint;
    Ok(Endpoint { endpoint, ..said })
}

impl Endpoint {
    /// The service `name` that this declares.
    pub(crate) fn service(&self, name: &str) -> Result<Service, String> {
        let name = ServiceName::declared(name).map_err(|why| printable(&why))?;
        let adapter = adapter_for_protocol(&self.protocol, "'protocol'")?;
        Service::declared(name, &self.endpoint, adapter)
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use genai::adapter::AdapterKind;

    fn read(source: &str) -> Result<Config, String> {
        let origin = SourceOrigin::named("<test:config>");
        super::read(Run::Starting, source, &origin, LABEL, &here(LABEL)?)
    }

    fn drawn(rng: &mut fastrand::Rng) -> Settings {
        let endpoint = |rng: &mut fastrand::Rng| Endpoint {
            endpoint: format!("https://{}/", rng.u8(0..2)),
            protocol: "responses".into(),
        };
        let idle = |rng: &mut fastrand::Rng| {
            let secs = std::time::Duration::from_secs(rng.u64(1..4));
            rng.choice([None, Some(IdleLimit::Never), Some(IdleLimit::After(secs))])
                .unwrap()
        };
        let providers = (0..rng.usize(0..3))
            .map(|_| (format!("p{}", rng.u8(0..3)), endpoint(rng)))
            .collect();
        Settings {
            providers,
            places: BTreeMap::new(),
            agent_idle: idle(rng),
            exarchate_idle: idle(rng),
        }
    }

    #[test]
    fn a_text_that_recurses_without_end_is_refused_in_time() {
        let origin = SourceOrigin::named("<test:config>");
        let endless = "let f = { |x| f $x }\nf 1\nreturn [:]";
        let why = super::read(Run::Living, endless, &origin, LABEL, &here(LABEL).unwrap());
        let why = why.unwrap_err();
        assert!(why.contains("is not read in"), "{why}");
    }

    #[test]
    fn a_file_has_the_prelude_and_a_refusal_spells_out_what_would_act_on_a_terminal() {
        let mapped = "return [allow: [read: !{map { |name| return `cwd $name } [src]}]]";
        assert!(read(mapped).unwrap().grant.allow.read.is_some());
        let why = read(r#"return ["\e[2J": { echo }]"#).unwrap_err();
        assert!(!why.contains('\x1b') && why.contains("[2J"), "{why}");
    }

    #[test]
    fn settings_join_as_a_set_of_statements_that_all_hold() {
        let mut rng = fastrand::Rng::with_seed(2);
        let join = |a: &Settings, b: &Settings| a.clone().join(b.clone()).ok();
        for _ in 0..500 {
            let [a, b, c] = [(); 3].map(|()| drawn(&mut rng));
            assert_eq!(join(&a, &b), join(&b, &a));
            let left = join(&a, &b).and_then(|ab| join(&ab, &c));
            let right = join(&b, &c).and_then(|bc| join(&a, &bc));
            assert_eq!(left, right);
            assert_eq!(join(&a, &a), Some(a.clone()));
            assert_eq!(join(&a, &Settings::default()), Some(a));
        }
    }

    #[test]
    fn no_two_addresses_have_one_key_variable() {
        let at = |name: &str, end: &str| {
            read(&format!(
                "return [providers: ['{name}': [endpoint: '{end}', protocol: 'responses']]]"
            ))
        };
        for name in ["anthropic", "Anthropic", "OPENAI", "opencode", "dashscope"] {
            let why = at(name, "https://a/").unwrap_err();
            assert!(why.contains(name) && why.contains("built-in"), "{why}");
        }
        let settings = |name, end| at(name, end).unwrap().settings;
        let work = settings("my-work", "https://a/");
        let both = |other: &Settings| joined(&[("F".into(), &work), ("G".into(), other)]);
        let why = both(&settings("My_Work", "https://b/")).unwrap_err();
        for part in ["'my-work'", "'My_Work'", "MY_WORK_API_KEY", "F, G"] {
            assert!(why.contains(part), "{part}: {why}");
        }
        assert!(both(&settings("My_Work", "https://a/")).is_ok());
    }

    #[test]
    fn a_contradiction_names_each_file_and_what_it_says() {
        let at = |end: &str| {
            let source =
                format!("return [providers: [w: [endpoint: '{end}', protocol: 'responses']]]");
            read(&source).unwrap().settings
        };
        let (a, b) = (at("https://a/"), at("https://b/"));
        let why = joined(&[("F".into(), &a), ("G".into(), &b)]).unwrap_err();
        for part in ["'w'", "https://a/", "https://b/", "F, G", "Change one"] {
            assert!(why.contains(part), "{why}");
        }
    }

    #[test]
    fn a_misspelt_word_is_told_by_name() {
        let error = read("return [alow: [env: [A]]]").unwrap_err();
        assert!(
            error.contains("'alow'") && error.contains(&Word::names().join(", ")),
            "{error}"
        );
    }

    #[test]
    fn a_place_that_cannot_be_reached_is_refused_with_an_example() {
        for (places, refusal) in [
            ("jail", "must be a map of places"),
            ("[jail: podman]", "place 'jail'"),
            ("[jail: [run: [podman]]]", "cwd"),
            ("[jail: [run: [], cwd: '/work']]", "names no program"),
            (
                "[jail: [run: [podman], cwd: sk-secret]]",
                "must be an absolute path there",
            ),
            (
                "[jail: [run: [podman], cwd: '/w', replica: 'sk-secret']]",
                "replica",
            ),
        ] {
            let error = read(&format!("return [places: {places}]")).unwrap_err();
            assert!(error.contains(refusal), "{places}: {error}");
            assert!(!error.contains("sk-secret"), "{error}");
        }
    }

    #[test]
    fn what_is_no_grant_or_address_is_refused_unrepeated() {
        for allow in [
            "[net: [`mcp 'sk-secret']]",
            "[net: [`mcp 'https://sk-secret@mcp.example.com/mcp']]",
            "[net: 'sk-secret']",
            "[read: ['sk-secret']]",
            "[read: [`sk-secret]]",
        ] {
            let error = read(&format!("return [allow: {allow}]")).unwrap_err();
            assert!(!error.contains("sk-secret"), "{allow}: {error}");
        }
    }

    #[test]
    fn a_declaration_names_its_address_and_protocol() {
        let services = read(
            "let c = 'https://c.example/v1'
             return [providers: [
               a: [endpoint: 'https://a.example/', protocol: 'anthropic'],
               b: [endpoint: 'https://b.example/v1/', protocol: 'completions'],
               c: [endpoint: $c, protocol: 'responses'],
             ]]",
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
        let declared: Vec<_> = (services.unwrap().settings.providers.iter())
            .map(|(name, one)| one.service(name).unwrap())
            .collect();
        assert_eq!(declared, expected);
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
            ("x: [protocol: 'completions']", "'endpoint' is missing"),
            ("x: 'sk-secret'", "provider 'x': "),
            (
                "x: [endpoint: {|_| echo}, protocol: 'completions']",
                "holds a block",
            ),
            (
                "x: [endpoint: `sk-secret, protocol: 'completions']",
                "provider 'x': endpoint: expected",
            ),
            (
                "x: [endpoint: 'sk-secret', protocol: 'completions']",
                "provider 'x': 'endpoint' must be an address",
            ),
            (
                "x: [endpoint: 'https://api.example@sk-secret/', protocol: 'completions']",
                "holds no user name",
            ),
            (
                "x: [endpoint: 'https://x/?sk-secret', protocol: 'completions']",
                "no user name, `?` or `#`",
            ),
            (
                "x: [endpoint: 'https://x/#sk-secret', protocol: 'completions']",
                "no user name, `?` or `#`",
            ),
            (
                "x: [endpoint: 'https://x/', protocol: 'sk-secret']",
                "unknown protocol; expected",
            ),
            (
                "x: [endpoint: 'https://x/', key: 'sk-secret', protocol: 'completions']",
                "unknown field 'key'",
            ),
            (
                "x: [endpoint: 'https://x/', key: `none, protocol: 'completions']",
                "unknown field 'key'",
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
            let error = read(&format!("return [providers: [{declaration}]]")).unwrap_err();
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
            let err = read(source).unwrap_err();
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
            let error = read(&format!("{call}\nreturn []")).unwrap_err();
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
                let error = read("return [agent-idle: !{env}[EXARCH_TEST_HELD]]").unwrap_err();
                assert!(
                    error.contains("'EXARCH_TEST_HELD' is set outside"),
                    "{error}"
                );
                assert!(!error.contains("hunter2"), "{error}");
            }
        );
    }
}
