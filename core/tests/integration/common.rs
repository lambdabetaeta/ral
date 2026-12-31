//! Scaffolding shared by core's integration tests: the prelude, baked once
//! per binary, recording sinks, and evaluation helpers.

// The Unix tests use every helper.
#![cfg_attr(not(unix), allow(dead_code))]

use ral_core::protocol::Run;
use ral_core::shell::boot::{BakedPrelude, Builtins};
use ral_core::shell::run::RunRequest;
use ral_core::shell::runtime::{Observation, Settled, Shell};
use ral_core::source::SourceOrigin;
use ral_core::{EventSink, SurfaceSink, Surfaced, Value, View};
use std::sync::{Arc, Mutex};

pub fn prelude() -> &'static BakedPrelude {
    BakedPrelude::runtime()
}

/// One top-level run of `source` through the public `run` entry, settled.
/// Callers pick source that compiles: a static diagnostic is a test bug.
pub fn top_level(shell: &mut Shell, source: &str) -> Settled<Value> {
    shell
        .run(Run::foreground(source, SourceOrigin::named("<test>")))
        .expect_ran()
        .into_settled()
}

/// The checker's seed for these builtins: the baked prelude's schemes over their Σ.
pub fn schemes_for(builtins: &Builtins) -> ral_core::SessionSchemes {
    ral_core::SessionSchemes::from_prelude(prelude().comp(), builtins.manifest())
}

/// Refuse module loading in compile-only fixtures that have no shell.
pub fn no_modules(
    _: ral_core::source::Span,
    _: ral_core::elaborator::UsePath<'_>,
    _: Option<&std::path::Path>,
) -> Result<Arc<ral_core::ir::Module>, ral_core::compile::UseRefusal> {
    Err(ral_core::compile::UseRefusal::Unavailable {
        reason: "compile-only fixture has no shell",
    })
}

/// A sink that records every surfaced observation as the record a trail
/// carries.
pub struct Recorder(pub Arc<Mutex<Vec<Value>>>);

impl EventSink for Recorder {
    fn emit(&self, ev: Surfaced, _: &ral_core::process::Scope) {
        if let Surfaced::Observed(obs) = ev {
            self.0.lock().unwrap().push(Value::from_datum(*obs));
        }
    }
}

/// Run `source` on `shell`, with a recording surface sink installed or not,
/// returning the settled value and whatever reached the sink.
pub fn run_recorded(shell: &mut Shell, source: &str, sink: bool) -> (Settled<Value>, Vec<Value>) {
    let log: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let recorder: SurfaceSink = Arc::new(Recorder(Arc::clone(&log)));
    let result = shell
        .run(RunRequest {
            surface: sink.then_some(recorder),
            ..RunRequest::from(Run::foreground(source, SourceOrigin::named("<test>")))
        })
        .expect_ran()
        .into_settled();
    let events = log.lock().unwrap().clone();
    (result, events)
}

/// The field `key` of the record or map `value`, owned; `None` when `value`
/// is not a record or lacks the field.
pub fn field(value: &Value, key: &str) -> Option<Value> {
    match value.view() {
        View::Map(m) => m.get(key).cloned(),
        _ => None,
    }
}

/// The `label` facts among a stream of observation records, in order, each
/// with the site its observation carries.
pub fn facts(observations: &[Value], label: &str) -> Vec<(Value, Option<Value>)> {
    observations
        .iter()
        .filter_map(|v| {
            let what = field(v, "what")?;
            let View::Variant {
                label: kind,
                payload: fact,
            } = what.view()
            else {
                return None;
            };
            (kind.as_ref() == label && matches!(fact.view(), View::Map(_)))
                .then(|| (fact.clone(), field(v, "site")))
        })
        .collect()
}

/// The `Command` facts among a stream of observation records, in order.
pub fn commands(observations: &[Value]) -> Vec<ral_core::fact::Command> {
    use ral_core::data::FOValue;
    use ral_core::data::datum::Datum as _;
    observations
        .iter()
        .map(|v| Observation::decode(&FOValue::try_from(v).unwrap()).unwrap())
        .filter_map(|obs| match obs.what {
            ral_core::fact::Observed::Command(command) => Some(command),
            _ => None,
        })
        .collect()
}

/// The `fields` of a check fact's payload, `{resource, decision, fields}`.
pub fn check_fields(payload: &Value) -> Value {
    match field(payload, "fields") {
        Some(fields) if matches!(fields.view(), View::Map(_)) => fields,
        other => panic!("a check fact carries a fields map, got {other:?}"),
    }
}

/// `body` under a grant that runs `/bin/cat` alone.
pub fn under_grant(body: &str) -> String {
    format!("grant [allow: [run: [`absolute /bin/cat]]] {{ {body} }}")
}
