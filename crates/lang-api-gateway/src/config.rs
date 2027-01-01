//! The file that names the gateway's providers, models, callers, budgets, cache, guardrails and metrics. Keys stay in the environment.

use std::collections::{BTreeMap, HashMap};
use std::num::NonZeroU64;
use std::path::PathBuf;
use std::time::Duration;

use lang_api::protocol::{Anthropic, Gemini, OpenAi, OpenAiChat, Protocol};
use lang_api::{Auth, Client};
use serde::Deserialize;

use crate::Setup;
use crate::access::{Access, Caller, Owner};
use crate::cache::Cache;
use crate::guard::{Guardrail, RedactSecrets};
use crate::routing::{COOLDOWN, Limits, Routing, Target};
use crate::spend::{Budget, Period, Price, Spend};

/// Room for replies, unless set otherwise.
const CACHE_MEGABYTES: usize = 64;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    providers: BTreeMap<String, Provider>,
    #[serde(default)]
    models: BTreeMap<String, Model>,
    #[serde(default)]
    routing: Settings,
    #[serde(default)]
    keys: BTreeMap<String, Key>,
    #[serde(default)]
    teams: BTreeMap<String, Team>,
    #[serde(default)]
    prices: BTreeMap<String, Cost>,
    #[serde(default)]
    limits: HashMap<String, Limits>,
    spend: Option<Store>,
    cache: Option<Keep>,
    #[serde(default)]
    guardrails: Guards,
    metrics: Option<Scrape>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Scrape {
    /// The names of the keys that may read them; needed if there are several keys.
    #[serde(default)]
    keys: Vec<String>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Guards {
    #[serde(default)]
    redact_secrets: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Keep {
    ttl_seconds: u64,
    max_megabytes: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Store {
    /// Where what was spent is kept.
    file: PathBuf,
}

/// Dollars per million tokens.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cost {
    input: f64,
    output: f64,
    cached_input: Option<f64>,
    cache_write: Option<f64>,
    cache_write_hour: Option<f64>,
    /// The input tokens above which a whole request costs more.
    long_prompt: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Limit {
    usd: f64,
    per: Period,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Key {
    /// The environment variable that holds the key.
    key_env: String,
    team: Option<String>,
    /// The model names it may ask for; any if not set.
    models: Option<Vec<String>>,
    requests_per_minute: Option<u32>,
    budget: Option<Limit>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Team {
    models: Option<Vec<String>>,
    requests_per_minute: Option<u32>,
    budget: Option<Limit>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Settings {
    cooldown_seconds: Option<u64>,
}

/// One target, or several.
#[derive(Deserialize)]
#[serde(
    untagged,
    expecting = "a provider:model string, or a list of them or of { model, weight }"
)]
enum Model {
    One(String),
    Many(Vec<Entry>),
}

#[derive(Deserialize)]
#[serde(untagged, expecting = "a provider:model string, or { model, weight }")]
enum Entry {
    Plain(String),
    Weighted(Weighted),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Weighted {
    model: String,
    weight: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Provider {
    api: Api,
    /// The environment variable that holds the key.
    key_env: Option<String>,
    /// How to log in, for a provider that takes no key.
    login: Option<Login>,
    base_url: Option<String>,
    /// Where in Amazon Bedrock. It also gives the address, unless there is a `base_url`.
    region: Option<String>,
    /// Fields of the provider's own that clients may set, beside the harmless ones.
    #[serde(default)]
    pass: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Api {
    Openai,
    OpenaiChat,
    Azure,
    AzureChat,
    Bedrock,
    BedrockChat,
    BedrockAnthropic,
    Anthropic,
    Gemini,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Login {
    Aws,
    GoogleCloud,
}

/// The providers, model names, gateway keys and budgets, cache, guardrails and metrics that a TOML file sets. `env` reads an environment variable.
///
/// # Errors
///
/// A message saying what is wrong with the file, or which variable it names is not set.
pub fn load(text: &str, env: impl Fn(&str) -> Option<String>) -> Result<Setup, String> {
    // The message alone: the full error quotes the line, which may hold a key put there by mistake.
    let file: File = toml::from_str(text).map_err(|error| {
        let line = error
            .span()
            .map_or(0, |span| text[..span.start].matches('\n').count() + 1);
        format!("line {line}: {}", error.message())
    })?;
    if file.providers.is_empty() {
        return Err("no providers".to_owned());
    }

    let mut client = Client::new();
    let mut passed = HashMap::new();
    for (name, provider) in file.providers {
        if name.is_empty() || name.contains(':') {
            return Err(format!("provider name {name:?} is empty or holds a colon"));
        }
        let bedrock = match provider.api {
            Api::Bedrock | Api::BedrockChat => Some("openai"),
            Api::BedrockAnthropic => Some("anthropic"),
            _ => None,
        };
        let url = match (&provider.region, bedrock) {
            (Some(_), None) => return Err(format!("provider {name:?} has a region, which only Bedrock takes")),
            (Some(region), Some(path)) if provider.base_url.is_none() => {
                Some(format!("https://bedrock-runtime.{region}.amazonaws.com/{path}/v1"))
            }
            (None, Some(_)) if provider.base_url.is_none() => {
                return Err(format!("provider {name:?} needs region, such as \"us-east-1\""));
            }
            _ => provider.base_url,
        };
        let url = url.as_deref();
        let key = match &provider.key_env {
            Some(_) if provider.login.is_some() => {
                return Err(format!("provider {name:?} has both key_env and login"));
            }
            Some(variable) => env(variable)
                .filter(|key| !key.is_empty())
                .ok_or_else(|| format!("provider {name:?} needs {variable}, which is not set"))?,
            // Local servers often need none.
            None if url.is_some() => String::new(),
            None if provider.login.is_some() => {
                return Err(format!("provider {name:?} needs base_url, the address in Google Cloud"));
            }
            None => return Err(format!("provider {name:?} needs key_env")),
        };
        passed.insert(name.clone(), provider.pass);
        let auth = match (&provider.api, provider.login) {
            (Api::Azure | Api::AzureChat, None) => Auth::header("api-key", own_key(&name, key, url)?),
            (_, None) if bedrock.is_some() => Auth::key(own_key(&name, key, url)?),
            (_, Some(Login::Aws)) if bedrock.is_some() => match provider.region {
                Some(region) => Auth::aws(region),
                None => return Err(format!("provider {name:?} needs region, for its login")),
            },
            (Api::Openai | Api::OpenaiChat | Api::Anthropic | Api::Gemini, Some(Login::GoogleCloud)) => {
                Auth::google_cloud()
            }
            (_, Some(_)) => return Err(format!("provider {name:?} cannot use this login")),
            (_, None) => Auth::key(key),
        };
        client = match provider.api {
            Api::Openai | Api::Azure | Api::Bedrock => add(client, name, OpenAi, auth, url),
            // Another server only takes the older form of the Chat Completions API.
            Api::OpenaiChat if url.is_some() => add(client, name, OpenAiChat::compatible(), auth, url),
            Api::OpenaiChat | Api::AzureChat | Api::BedrockChat => add(client, name, OpenAiChat::default(), auth, url),
            Api::Anthropic | Api::BedrockAnthropic => add(client, name, Anthropic, auth, url),
            Api::Gemini => add(client, name, Gemini, auth, url),
        };
    }

    let mut models = HashMap::new();
    for (name, model) in file.models {
        let targets = match model {
            Model::One(model) => vec![Target::new(model)],
            Model::Many(entries) => entries.into_iter().map(target).collect(),
        };
        if targets.is_empty() {
            return Err(format!("model {name:?} has no target"));
        }
        for target in &targets {
            if target.weight == Some(0) {
                return Err(format!("model {name:?}: a weight must be above 0"));
            }
            client
                .protocol_of(&target.model)
                .map_err(|error| format!("model {name:?}: {error}"))?;
        }
        models.insert(name, targets);
    }
    for (model, limits) in &file.limits {
        client
            .protocol_of(model)
            .map_err(|error| format!("limits of {model:?}: {error}"))?;
        if limits.context == 0 || limits.output == Some(0) {
            return Err(format!("limits of {model:?}: a limit must be above 0"));
        }
    }
    let cooldown = file.routing.cooldown_seconds.map_or(COOLDOWN, Duration::from_secs);
    let metrics = file.metrics.map(|scrape| scrape.keys);
    for name in metrics.iter().flatten() {
        if !file.keys.contains_key(name) && name != "LANG_API_GATEWAY_KEY" {
            return Err(format!("[metrics]: there is no key {name:?}"));
        }
    }
    if metrics.as_ref().is_some_and(Vec::is_empty) && file.keys.len() > 1 {
        return Err("[metrics]: name the keys that may read every key's usage, as in keys = [\"ops\"]".to_owned());
    }
    let lists = file
        .keys
        .iter()
        .map(|(name, key)| (Owner::Key(name.clone()), &key.models))
        .chain(
            file.teams
                .iter()
                .map(|(name, team)| (Owner::Team(name.clone()), &team.models)),
        );
    let mut allowed = Vec::new();
    for (owner, names) in lists {
        let Some(names) = names else { continue };
        if names.is_empty() {
            return Err(format!("{owner:?}: models names no model"));
        }
        for name in names {
            if !models.contains_key(name) {
                client
                    .protocol_of(name)
                    .map_err(|error| format!("{owner:?}: models: {name:?}: {error}"))?;
            }
        }
        allowed.push((owner, names.clone()));
    }
    let spend = spend(&client, file.prices, &file.keys, &file.teams, file.spend)?;
    let mut access = access(file.keys, file.teams, env)?;
    for (owner, names) in allowed {
        access.only_models(owner, names);
    }
    let cache = match file.cache {
        Some(keep) => {
            let megabytes = keep.max_megabytes.unwrap_or(CACHE_MEGABYTES);
            if keep.ttl_seconds == 0 || megabytes == 0 {
                return Err("[cache]: ttl_seconds and max_megabytes must be above 0".to_owned());
            }
            let ttl = Duration::from_secs(keep.ttl_seconds);
            Cache::new(ttl, megabytes.saturating_mul(1024 * 1024))
        }
        None => Cache::default(),
    };
    let mut guardrails: Vec<Box<dyn Guardrail>> = Vec::new();
    if file.guardrails.redact_secrets {
        guardrails.push(Box::new(RedactSecrets));
    }
    Ok(Setup {
        client,
        routing: Routing::new(models, cooldown).limits(file.limits),
        access,
        spend,
        cache,
        guardrails,
        metrics,
        passed,
        body_room: crate::BODY_ROOM,
        body_timeout: crate::BODY_TIMEOUT,
    })
}

fn spend(
    client: &Client,
    costs: BTreeMap<String, Cost>,
    keys: &BTreeMap<String, Key>,
    teams: &BTreeMap<String, Team>,
    store: Option<Store>,
) -> Result<Spend, String> {
    let mut prices = HashMap::new();
    for (model, cost) in costs {
        let protocol = client
            .protocol_of(&model)
            .map_err(|error| format!("price of {model:?}: {error}"))?;
        let each = [
            cost.input,
            cost.output,
            cost.cached_input.unwrap_or(0.0),
            cost.cache_write.unwrap_or(0.0),
            cost.cache_write_hour.unwrap_or(0.0),
        ];
        if !each.iter().all(|price| price.is_finite() && *price >= 0.0) {
            return Err(format!("price of {model:?}: a price must not be below 0"));
        }
        let long_prompt = cost
            .long_prompt
            .map(|limit| {
                NonZeroU64::new(limit).ok_or_else(|| format!("price of {model:?}: long_prompt must be above 0"))
            })
            .transpose()?;
        // What OpenAI charges to keep input for 12 hours; `Price` assumes Anthropic's hour.
        let kept_longer = (protocol == OpenAi.name()).then_some(2.5 * cost.input);
        let price = Price {
            input: cost.input,
            output: cost.output,
            cached_input: cost.cached_input,
            cache_write: cost.cache_write,
            cache_write_hour: cost.cache_write_hour.or(kept_longer),
            long_prompt,
        };
        prices.insert(model, price);
    }
    let keys = keys
        .iter()
        .filter_map(|(name, key)| Some((Owner::Key(name.clone()), key.budget.as_ref()?)));
    let teams = teams
        .iter()
        .filter_map(|(name, team)| Some((Owner::Team(name.clone()), team.budget.as_ref()?)));
    let mut budgets = HashMap::new();
    for (owner, limit) in keys.chain(teams) {
        if !limit.usd.is_finite() || limit.usd <= 0.0 {
            return Err(format!("{owner:?}: a budget must be above 0"));
        }
        // A budget that a restart gives back is not one.
        if store.is_none() {
            return Err(format!(
                "{owner:?}: a budget needs [spend] file, to remember what was spent"
            ));
        }
        let budget = Budget {
            usd: limit.usd,
            per: limit.per,
        };
        budgets.insert(owner, budget);
    }
    Ok(Spend::new(prices, budgets, store.map(|store| store.file)))
}

fn access(
    keys: BTreeMap<String, Key>,
    teams: BTreeMap<String, Team>,
    env: impl Fn(&str) -> Option<String>,
) -> Result<Access, String> {
    let mut limits = HashMap::new();
    for (name, team) in &teams {
        match team.requests_per_minute {
            Some(0) => return Err(format!("team {name:?}: requests_per_minute must be above 0")),
            Some(limit) => _ = limits.insert(name.clone(), limit),
            None => {}
        }
    }
    let mut callers: Vec<Caller> = Vec::new();
    for (name, key) in keys {
        if key.requests_per_minute == Some(0) {
            return Err(format!("key {name:?}: requests_per_minute must be above 0"));
        }
        if let Some(team) = &key.team
            && !teams.contains_key(team)
        {
            return Err(format!("key {name:?}: there is no team {team:?}"));
        }
        let variable = &key.key_env;
        let secret = env(variable)
            .filter(|secret| !secret.is_empty())
            .ok_or_else(|| format!("key {name:?} needs {variable}, which is not set"))?;
        if let Some(other) = callers.iter().find(|other| other.secret == secret) {
            return Err(format!("keys {:?} and {name:?} are the same", other.name));
        }
        callers.push(Caller {
            name,
            secret,
            team: key.team,
            requests_per_minute: key.requests_per_minute,
        });
    }
    Ok(Access::new(callers, limits))
}

fn target(entry: Entry) -> Target {
    match entry {
        Entry::Plain(model) => Target::new(model),
        Entry::Weighted(Weighted { model, weight }) => Target {
            model,
            weight: Some(weight),
        },
    }
}

fn add(
    client: Client,
    name: String,
    protocol: impl lang_api::protocol::Protocol + 'static,
    auth: Auth,
    url: Option<&str>,
) -> Client {
    let url = url.unwrap_or(protocol.default_base_url()).to_owned();
    client.provider_with(name, protocol, auth, url)
}

/// The key for a cloud platform, which has no address that is the same for all.
fn own_key(name: &str, key: String, url: Option<&str>) -> Result<String, String> {
    if url.is_none() {
        return Err(format!(
            "provider {name:?} needs base_url, the address of your resource or region"
        ));
    }
    if key.is_empty() {
        return Err(format!("provider {name:?} needs key_env"));
    }
    Ok(key)
}
