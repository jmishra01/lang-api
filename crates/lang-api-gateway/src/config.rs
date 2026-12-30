//! The file that names the gateway's providers, models and callers. Keys stay in the environment.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use lang_api::Client;
use lang_api::protocol::{Anthropic, Gemini, OpenAi, OpenAiChat};
use serde::Deserialize;

use crate::access::{Access, Caller};
use crate::routing::{COOLDOWN, Routing, Target};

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
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Key {
    /// The environment variable that holds the key.
    key_env: String,
    team: Option<String>,
    requests_per_minute: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Team {
    requests_per_minute: Option<u32>,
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
    base_url: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Api {
    Openai,
    OpenaiChat,
    Anthropic,
    Gemini,
}

/// The providers, model names and gateway keys that a TOML file sets. `env` reads an environment variable.
///
/// # Errors
///
/// A message saying what is wrong with the file, or which variable it names is not set.
pub fn load(text: &str, env: impl Fn(&str) -> Option<String>) -> Result<(Client, Routing, Access), String> {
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
    for (name, provider) in file.providers {
        if name.is_empty() || name.contains(':') {
            return Err(format!("provider name {name:?} is empty or holds a colon"));
        }
        let key = match &provider.key_env {
            Some(variable) => env(variable)
                .filter(|key| !key.is_empty())
                .ok_or_else(|| format!("provider {name:?} needs {variable}, which is not set"))?,
            // Local servers often need none.
            None if provider.base_url.is_some() => String::new(),
            None => return Err(format!("provider {name:?} needs key_env")),
        };
        let url = provider.base_url.as_deref();
        client = match provider.api {
            Api::Openai => add(client, name, OpenAi, key, url),
            // Another server only takes the older form of the Chat Completions API.
            Api::OpenaiChat if url.is_some() => add(client, name, OpenAiChat::compatible(), key, url),
            Api::OpenaiChat => add(client, name, OpenAiChat::default(), key, url),
            Api::Anthropic => add(client, name, Anthropic, key, url),
            Api::Gemini => add(client, name, Gemini, key, url),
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
    let cooldown = file.routing.cooldown_seconds.map_or(COOLDOWN, Duration::from_secs);
    let access = access(file.keys, file.teams, env)?;
    Ok((client, Routing::new(models, cooldown), access))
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
    key: String,
    url: Option<&str>,
) -> Client {
    match url {
        Some(url) => client.provider_at(name, protocol, key, url),
        None => client.provider(name, protocol, key),
    }
}
