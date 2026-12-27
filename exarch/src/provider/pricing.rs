//! Per-token pricing and model capabilities from `OpenRouter`'s
//! `GET /api/v1/models`, read once per process and kept on disk for a day.
//!
//! OR republishes the upstream cards verbatim, so the one catalog prices
//! Anthropic, `OpenAI` and `OpenRouter` models alike. `DeepSeek` is the
//! exception: its entries there are third-party routes at their own rates,
//! and its own API bills by a clock, so native `DeepSeek` traffic prices off
//! `deepseek_price`.

use super::identity::Prices;
use super::models::CacheEntry;
use crate::site::{Silent, site};
use ral_core::own::OwnDir;
use ral_core::path::Visibility;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::Duration;
use tokio::sync::OnceCell;

const MODELS_URL: &str = "https://openrouter.ai/api/v1/models";

/// The kept catalog's file in the app's state directory, which no confined agent
/// may write.
const CACHE_FILE: &str = "catalog.json";

/// How long the kept catalog is served without asking again.
const TTL: Duration = Duration::from_hours(24);

/// Dollars per *token*, not the per-million figures the vendors publish.  A
/// `0.0` cache rate means the catalog carried none, and `dollars` bills those
/// tokens at `input` instead.
#[derive(Clone, Copy, Default, Debug)]
pub struct ModelPricing {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    /// For an entry that lives an hour.
    pub cache_write_1h: f64,
}

impl ModelPricing {
    /// Cost of one turn from the counts genai surfaces, `hourly` being part of
    /// `cache_creation`.  genai reports
    /// `prompt_tokens` as the *sum* of uncached, cache-creation and cache-read
    /// tokens, so the two cache counts come off `input` before it bills at the
    /// base rate; a provider that never caches passes zeros and the uncached
    /// term is unchanged.
    ///
    /// A provider whose counts violate that sum — cache tokens outnumbering
    /// `input` — is a provider bug, like the negative raw count
    /// [`super::usage::usage_from`] already clamps: `saturating_sub` floors the
    /// uncached term at `0` rather than panicking. The cache terms still bill
    /// at their own rates, so the turn undercounts rather than reads as free.
    pub fn dollars(
        &self,
        input: u64,
        output: u64,
        cache_creation: u64,
        hourly: u64,
        cache_read: u64,
    ) -> Option<f64> {
        let uncached_input = input
            .saturating_sub(cache_creation)
            .saturating_sub(cache_read);
        let cw = if self.cache_write > 0.0 {
            self.cache_write
        } else {
            self.input
        };
        // Twice the input rate is what Anthropic asks.
        let hour = if self.cache_write_1h > 0.0 {
            self.cache_write_1h
        } else {
            self.input * 2.0
        };
        let cr = if self.cache_read > 0.0 {
            self.cache_read
        } else {
            self.input
        };
        #[allow(
            clippy::cast_precision_loss,
            reason = "token counts are bounded far below 2^52; f64 represents them exactly"
        )]
        let cost = (uncached_input as f64).mul_add(
            self.input,
            (cache_creation.saturating_sub(hourly) as f64).mul_add(
                cw,
                (hourly as f64).mul_add(
                    hour,
                    (cache_read as f64).mul_add(cr, output as f64 * self.output),
                ),
            ),
        );
        // A log line holds no non-finite number; such a cost is unpriced.
        cost.is_finite().then_some(cost)
    }
}

/// What the catalog says a model can do.  A `None` or empty field means the
/// entry omitted it, or the catalog has not been fetched.
#[derive(Clone, Default, Debug)]
pub struct ModelCaps {
    pub context_window: Option<u64>,
    /// Request knobs the model accepts: `tools`, `reasoning`, `temperature`…
    pub supported_parameters: Vec<String>,
    /// What it reads: `text`, `image`, `file`…
    pub input_modalities: Vec<String>,
}

/// A request knob a model may or may not accept.
#[derive(Clone, Copy, Debug)]
pub enum Param {
    Reasoning,
    Temperature,
    TopP,
}

impl Param {
    /// The catalog's spelling.
    const fn key(self) -> &'static str {
        match self {
            Self::Reasoning => "reasoning",
            Self::Temperature => "temperature",
            Self::TopP => "top_p",
        }
    }
}

impl ModelCaps {
    /// Whether the model sees pictures. A catalog miss is no denial here either.
    pub fn sees(&self) -> bool {
        self.input_modalities.is_empty() || self.input_modalities.iter().any(|kind| kind == "image")
    }

    /// Does the model advertise `param`?  An empty list is a catalog miss, not
    /// a denial, so it answers `true` — the picker's knobs and synod's effort
    /// mask stay open on a model the catalog simply never listed.
    pub fn supports(&self, param: Param) -> bool {
        self.supported_parameters.is_empty()
            || self.supported_parameters.iter().any(|p| p == param.key())
    }
}

/// Prices and caps ride one payload, so one cell holds both maps: two cells
/// would fetch twice, and could tear with only one of them populated.
///
/// While it is empty every lookup is `None`: `Usage::parts` prints `—` for cost
/// and the status line drops its ctx segment.
static CATALOG: OnceLock<Snapshot> = OnceLock::new();
static ASKED: OnceCell<()> = OnceCell::const_new();

/// Count the catalog as asked for, so that this process never fetches it.
#[cfg(test)]
pub(super) fn never_ask() {
    let _ = ASKED.set(());
}

/// Ask for the catalog a first time in this process, or wait for whoever does.
/// It may fail, and nobody waits for a later one.
pub(super) async fn asked(dir: Option<&OwnDir>) {
    ASKED.get_or_init(|| ask(dir)).await;
}

async fn ask(dir: Option<&OwnDir>) {
    if let Some(models) = current(dir, async { fetch().await.ok() }).await {
        let _ = CATALOG.set(build_snapshot(models));
    }
}

/// The kept catalog while it is fresh; else what `fetch` brings, which is then
/// kept; failing that, the kept one however old.
async fn current(
    dir: Option<&OwnDir>,
    fetch: impl Future<Output = Option<Vec<ModelEntry>>>,
) -> Option<Vec<ModelEntry>> {
    let kept = dir
        .and_then(|dir| dir.load::<CacheEntry<ModelEntry>>(CACHE_FILE).ok()?)
        .filter(|kept| kept.endpoint == MODELS_URL);
    match kept {
        Some(kept) if kept.is_fresh(TTL) => Some(kept.models),
        kept => match fetch.await.filter(|models| !models.is_empty()) {
            Some(models) => {
                let entry = CacheEntry::now(MODELS_URL, models);
                // Best-effort, and replaced whole: exarchates starting together do no harm.
                if let Some(dir) = dir {
                    let _ = dir.store(CACHE_FILE, &entry, Visibility::Public);
                }
                Some(entry.models)
            }
            None => kept.map(|kept| kept.models),
        },
    }
}

/// Ask until there is a catalog: an exarchate may begin offline with none kept,
/// and live for days.
pub(super) async fn keep_asking(dir: Option<OwnDir>) {
    asked(dir.as_ref()).await;
    while CATALOG.get().is_none() {
        tokio::time::sleep(Duration::from_mins(5)).await;
        ask(dir.as_ref()).await;
    }
}

/// A `DeepSeek` rate card in dollars per 1M tokens, quoted off-peak; every
/// figure doubles inside a peak window.  `input` is the cache-miss rate, the
/// cache-hit tokens billing at `cache_read` instead.
#[derive(Clone, Copy)]
struct DeepSeekRates {
    input: f64,
    output: f64,
    cache_read: f64,
}

/// Is `at` inside a `DeepSeek` peak window — 01:00-04:00 and 06:00-10:00 UTC,
/// Monday to Friday, each end half-open?
///
/// `DeepSeek` also makes Chinese public holidays off-peak in full, which no
/// calendar here knows; such a turn bills at the peak rate, overstating its
/// cost rather than understating it.
fn is_peak(at: jiff::Timestamp) -> bool {
    let utc = at.to_zoned(jiff::tz::TimeZone::UTC);
    let weekday = utc.weekday().to_monday_zero_offset() < 5;
    let hour = utc.hour();
    weekday && ((1..4).contains(&hour) || (6..10).contains(&hour))
}

/// `DeepSeek`'s own API rates, as its pricing page states them.  The catalog
/// prices `DeepSeek` models as OR's third-party hosts charge for them, which
/// is neither the first-party rate nor sensitive to the clock below.
fn deepseek_price(model: &str) -> Option<ModelPricing> {
    const FLASH: DeepSeekRates = DeepSeekRates {
        input: 0.15,
        output: 0.6,
        cache_read: 0.003,
    };
    const PRO: DeepSeekRates = DeepSeekRates {
        input: 0.66,
        output: 1.98,
        cache_read: 0.022,
    };

    let rates = match model {
        // The retired flash names the API still accepts: both are served by
        // `deepseek-flash` and billed at its price.
        "deepseek-flash" | "deepseek-v4-flash" | "deepseek-v4-flash-vision-exp" => FLASH,
        "deepseek-v4-pro" => PRO,
        _ => return None,
    };
    let per_token = if is_peak(jiff::Timestamp::now()) {
        2.0 / 1_000_000.0
    } else {
        1.0 / 1_000_000.0
    };
    Some(ModelPricing {
        input: rates.input * per_token,
        output: rates.output * per_token,
        cache_read: rates.cache_read * per_token,
        // No cache-write charge: a cache miss is plain input.
        cache_write: 0.0,
        cache_write_1h: 0.0,
    })
}

/// What `model` costs where `prices` are stated; `None` if they don't say, or
/// before the catalog is there.
pub(super) fn price(model: &str, prices: Prices) -> Option<ModelPricing> {
    let catalog = || CATALOG.get()?.prices.get(model).copied();
    match prices {
        Prices::Catalog => catalog(),
        Prices::DeepSeek => deepseek_price(model).or_else(catalog),
        Prices::Unknown => None,
    }
}

/// Capabilities for `model`, cloned out of the catalog; none known on a miss —
/// an unlisted model, or a call before the catalog loads.
///
/// A native id is not a miss: `add_bare_aliases` bridges it to the
/// OR-fronted entry for the same model, which carries the same card.
pub fn caps_or_default(model: &str) -> ModelCaps {
    let listed = CATALOG.get().and_then(|catalog| catalog.caps.get(model));
    listed.cloned().unwrap_or_default()
}

/// The context window for `model`, skipping the [`ModelCaps`] clone
/// [`caps_or_default`] makes.
///
/// The deliberation loop reads this one field at every turn boundary to decide
/// whether to fold, and falls back to its byte heuristic on `None`.
pub fn context_window(model: &str) -> Option<u64> {
    CATALOG.get()?.caps.get(model)?.context_window
}

#[derive(Default)]
struct Snapshot {
    prices: HashMap<String, ModelPricing>,
    caps: HashMap<String, ModelCaps>,
}

async fn fetch() -> Result<Vec<ModelEntry>, reqwest::Error> {
    let client = site!(Silent::PricingClient, reqwest::Client::builder())
        .use_preconfigured_tls(crate::provider::tls::config())
        .timeout(Duration::from_secs(10))
        .build()?;
    let resp = client.get(MODELS_URL).send().await?.error_for_status()?;
    let resp: ModelsResponse = resp.json().await?;
    Ok(resp.data)
}

fn build_snapshot(data: Vec<ModelEntry>) -> Snapshot {
    let mut prices = HashMap::with_capacity(data.len());
    let mut caps = HashMap::with_capacity(data.len());
    for entry in data {
        let Pricing {
            prompt,
            completion,
            input_cache_read,
            input_cache_write,
            input_cache_write_1h,
        } = entry.pricing;
        let cache_rate = |rate: Option<String>| rate.as_deref().and_then(parse_price);
        // Without both base rates the model is a miss, for a free one states `0`.
        if let (Some(input), Some(output)) = (parse_price(&prompt), parse_price(&completion)) {
            let rates = ModelPricing {
                input,
                output,
                cache_read: cache_rate(input_cache_read).unwrap_or_default(),
                cache_write: cache_rate(input_cache_write).unwrap_or_default(),
                cache_write_1h: cache_rate(input_cache_write_1h).unwrap_or_default(),
            };
            prices.insert(entry.id.clone(), rates);
        }
        // Caps outlive a failed pricing parse — the window is still usable.
        let context_window = entry.context_length;
        let supported_parameters = entry.supported_parameters.clone();
        let input_modalities = entry.architecture.input_modalities;
        let any = context_window.is_some()
            || !supported_parameters.is_empty()
            || !input_modalities.is_empty();
        if any {
            caps.insert(
                entry.id,
                ModelCaps {
                    context_window,
                    supported_parameters,
                    input_modalities,
                },
            );
        }
    }
    add_bare_aliases(&mut prices);
    add_bare_aliases(&mut caps);
    Snapshot { prices, caps }
}

/// Index each entry under its bare suffix too (`inception/mercury-2` →
/// `mercury-2`), the second spelling `OpenRouter` accepts in requests, and — for
/// a dotted suffix — under its dash form (`anthropic/claude-opus-4.8` →
/// `claude-opus-4-8`), the name the native Anthropic provider gives the same
/// model.  An alias lands only when nothing else can claim its key: the source
/// suffix must be unique across the catalog, a dash key must not tie any other
/// alias, and a literal catalog key always wins.  Binding to the wrong
/// vendor's rate is worse than the miss.
fn add_bare_aliases<V: Clone>(map: &mut HashMap<String, V>) {
    let mut suffix_count: HashMap<&str, usize> = HashMap::new();
    for key in map.keys() {
        if let Some((_, suffix)) = key.split_once('/') {
            *suffix_count.entry(suffix).or_default() += 1;
        }
    }
    let unique_suffix = |suffix: &str| suffix_count.get(suffix).copied() == Some(1);

    // Both sources a dash key can come from: every plain bare suffix, and the
    // normalized form of every dotted one.  A dash key that ties is dropped.
    let mut dash_count: HashMap<String, usize> = HashMap::new();
    for key in map.keys() {
        if let Some((_, suffix)) = key.split_once('/')
            && unique_suffix(suffix)
        {
            *dash_count.entry(suffix.to_string()).or_default() += 1;
            if suffix.contains('.') {
                *dash_count.entry(suffix.replace('.', "-")).or_default() += 1;
            }
        }
    }

    let aliases: Vec<(String, V)> = map
        .iter()
        .flat_map(|(key, value)| {
            let suffix = match key.split_once('/') {
                Some((_, suffix)) if unique_suffix(suffix) => suffix,
                _ => return Vec::new(),
            };
            let mut out = Vec::new();
            if !map.contains_key(suffix) {
                out.push((suffix.to_string(), value.clone()));
            }
            if suffix.contains('.') {
                let dash = suffix.replace('.', "-");
                if dash_count.get(&dash).copied() == Some(1) && !map.contains_key(&dash) {
                    out.push((dash, value.clone()));
                }
            }
            out
        })
        .collect();
    map.extend(aliases);
}

/// `OpenRouter` posts prices as decimal strings in $/token, and `-1` for a
/// model whose price depends on where it is routed.
fn parse_price(s: &str) -> Option<f64> {
    s.parse().ok().filter(|rate| *rate >= 0.0)
}

#[derive(Deserialize)]
struct ModelsResponse {
    data: Vec<ModelEntry>,
}

#[derive(Serialize, Deserialize)]
struct ModelEntry {
    id: String,
    pricing: Pricing,
    #[serde(default)]
    context_length: Option<u64>,
    #[serde(default)]
    supported_parameters: Vec<String>,
    #[serde(default)]
    architecture: Architecture,
}

#[derive(Default, Serialize, Deserialize)]
struct Architecture {
    #[serde(default)]
    input_modalities: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct Pricing {
    prompt: String,
    completion: String,
    #[serde(default)]
    input_cache_read: Option<String>,
    #[serde(default)]
    input_cache_write: Option<String>,
    #[serde(default)]
    input_cache_write_1h: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::Account;
    use crate::provider::usage::usage_from;

    /// One entry, told apart by its id.
    fn entries(id: &str) -> Vec<ModelEntry> {
        let entry = serde_json::json!({"id": id, "pricing": {"prompt": "1", "completion": "1"}});
        vec![serde_json::from_value(entry).unwrap()]
    }

    #[test]
    fn the_catalog_is_fetched_only_when_the_kept_one_is_old_or_unreadable() {
        let dir = OwnDir::for_test("kept-catalog").unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        // The id served, `fetched` being what the service would answer with.
        let served = |fetched: Option<&str>| {
            let fetch = async { fetched.map(entries) };
            let models = runtime.block_on(current(Some(&dir), fetch))?;
            Some(models[0].id.clone())
        };
        let age = || {
            let mut kept: CacheEntry<ModelEntry> = dir.load(CACHE_FILE).unwrap().unwrap();
            kept.fetched_at -= TTL.as_secs();
            dir.store(CACHE_FILE, &kept, Visibility::Public).unwrap();
        };

        assert_eq!(served(None), None);
        assert_eq!(served(Some("first")).as_deref(), Some("first"));
        let unasked = async { panic!("a fresh catalog is not asked for") };
        assert!(runtime.block_on(current(Some(&dir), unasked)).is_some());
        age();
        let nothing = runtime.block_on(current(Some(&dir), async { Some(Vec::new()) }));
        assert_eq!(nothing.map(|models| models.len()), Some(1));
        assert_eq!(served(None).as_deref(), Some("first"));
        assert_eq!(served(Some("second")).as_deref(), Some("second"));
        assert_eq!(served(None).as_deref(), Some("second"));

        dir.replace(CACHE_FILE, br#"{"endpoint": "#, Visibility::Public)
            .unwrap();
        assert_eq!(served(None), None);
        assert_eq!(served(Some("third")).as_deref(), Some("third"));
        assert_eq!(served(None).as_deref(), Some("third"));
    }

    /// A declared endpoint may serve a model the catalog prices for others.
    #[test]
    fn a_declared_endpoint_has_no_price() {
        ral_core::isolated!(a_declared_endpoint_has_no_price, || {
            let listing = serde_json::json!({"data": [
                {"id": "m", "pricing": {"prompt": "1", "completion": "1"}},
            ]});
            let listing: ModelsResponse = serde_json::from_value(listing).unwrap();
            assert!(CATALOG.set(build_snapshot(listing.data)).is_ok());
            for (account, priced) in [
                (Account::built_in("anthropic"), true),
                (Account::declared("local"), false),
            ] {
                let raw = genai::chat::Usage::default();
                let usage = usage_from("m", &raw, account.service.billing, false);
                assert_eq!(usage.unpriced == 0, priced, "{}", account.id);
            }
        });
    }

    #[test]
    fn a_model_that_lists_no_picture_input_is_blind() {
        let listing = serde_json::json!({"data": [
            {"id": "a/sees", "pricing": {"prompt": "1", "completion": "1"},
             "architecture": {"input_modalities": ["text", "image"]}},
            {"id": "a/blind", "pricing": {"prompt": "1", "completion": "1"},
             "architecture": {"input_modalities": ["text"]}},
            {"id": "a/silent", "pricing": {"prompt": "1", "completion": "1"}},
        ]});
        let listing: ModelsResponse = serde_json::from_value(listing).unwrap();
        let caps = build_snapshot(listing.data).caps;
        let sees = |id| caps.get(id).is_none_or(ModelCaps::sees);
        assert_eq!(
            ["sees", "blind", "a/silent", "unlisted"].map(sees),
            [true, false, true, true]
        );
    }

    #[test]
    fn a_listing_yields_each_models_rates() {
        let listing = serde_json::json!({"data": [
            {"id": "openai/gpt", "pricing": {"prompt": "0.0000005", "completion": "0.0000015"}},
            {"id": "anthropic/opus", "pricing": {
                "prompt": "0.000015", "completion": "0.000075",
                "input_cache_read": "0.0000015", "input_cache_write": "0.00001875"
            }},
        ]});
        let listing: ModelsResponse = serde_json::from_value(listing).unwrap();
        assert_eq!(listing.data[0].id, "openai/gpt");
        assert!(listing.data[0].pricing.input_cache_read.is_none());
        assert!(listing.data[1].pricing.input_cache_read.is_some());
    }

    /// 1000 input tokens, of which 300 wrote the cache, some for an hour, and 500
    /// read it. A rate the listing omits is the input rate, twice it for an hour,
    /// never nothing.
    #[test]
    fn cache_tokens_bill_at_their_own_rate_or_as_input() {
        for (cache_write, cache_write_1h, cache_read, hourly, expected) in [
            (
                18.75e-6,
                30e-6,
                1.5e-6,
                0,
                0.003 + 0.005_625 + 0.000_75 + 0.0075,
            ),
            (
                18.75e-6,
                31e-6,
                1.5e-6,
                300,
                0.003 + 0.0093 + 0.000_75 + 0.0075,
            ),
            (
                18.75e-6,
                0.0,
                1.5e-6,
                100,
                0.003 + 0.00675 + 0.000_75 + 0.0075,
            ),
            (0.0, 0.0, 0.0, 0, 0.015 + 0.0075),
        ] {
            let pricing = ModelPricing {
                input: 15e-6,
                output: 75e-6,
                cache_read,
                cache_write,
                cache_write_1h,
            };
            let dollars = pricing.dollars(1000, 100, 300, hourly, 500).unwrap();
            assert!((dollars - expected).abs() < 1e-12, "{dollars}");
        }
    }

    /// A cost that is not finite is no price, and the run log cannot hold it.
    #[test]
    fn a_model_is_free_only_where_the_catalog_says_so() {
        for (rate, cost) in [
            ("0", Some(0.0)),
            ("0.5", Some(500.0)),
            ("-1", None),
            ("ask us", None),
            ("inf", None),
            ("NaN", None),
            ("1e999", None),
        ] {
            let listing = serde_json::json!({"data": [
                {"id": "m", "pricing": {"prompt": rate, "completion": "0"}},
            ]});
            let listing: ModelsResponse = serde_json::from_value(listing).unwrap();
            let snapshot = build_snapshot(listing.data);
            let priced = snapshot.prices.get("m");
            assert_eq!(
                priced.and_then(|p| p.dollars(1000, 0, 0, 0, 0)),
                cost,
                "{rate}"
            );
        }
    }

    /// A model is also priced under its bare name, and that with dashes for
    /// dots, where nothing else claims the name.
    #[test]
    fn an_alias_names_a_model_only_where_it_is_unambiguous() {
        for (listed, aliases) in [
            (
                &["a/opus-4.8"][..],
                &[
                    ("a/opus-4.8", Some(0)),
                    ("opus-4.8", Some(0)),
                    ("opus-4-8", Some(0)),
                ][..],
            ),
            (
                &["a/m-4.5", "b/m-4.5"],
                &[("m-4.5", None), ("m-4-5", None), ("b/m-4.5", Some(1))],
            ),
            (
                &["opus-4-8", "a/opus-4.8"],
                &[("opus-4-8", Some(0)), ("opus-4.8", Some(1))],
            ),
            (
                &["a/opus-4.8", "b/opus-4-8"],
                &[("opus-4-8", Some(1)), ("opus-4.8", Some(0))],
            ),
            (
                &["v/m-1.0", "v/m.1-0"],
                &[("m-1-0", None), ("m-1.0", Some(0)), ("m.1-0", Some(1))],
            ),
        ] {
            let rates = listed
                .iter()
                .zip(0..)
                .map(|(id, rate)| ((*id).to_owned(), rate));
            let mut rates: HashMap<String, u32> = rates.collect();
            add_bare_aliases(&mut rates);
            for (alias, rate) in aliases {
                assert_eq!(rates.get(*alias).copied(), *rate, "{alias} of {listed:?}");
            }
        }
    }
}
