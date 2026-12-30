//! The file that names the gateway's providers and models. Keys stay in the environment.

use std::collections::{BTreeMap, HashMap};

use lang_api::Client;
use lang_api::protocol::{Anthropic, Gemini, OpenAi, OpenAiChat};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    providers: BTreeMap<String, Provider>,
    #[serde(default)]
    models: HashMap<String, String>,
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

/// The providers and model aliases that a TOML file sets. `env` reads an environment variable.
///
/// # Errors
///
/// A message saying what is wrong with the file, or which variable it names is not set.
pub fn load(text: &str, env: impl Fn(&str) -> Option<String>) -> Result<(Client, HashMap<String, String>), String> {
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

    for (alias, model) in &file.models {
        client
            .protocol_of(model)
            .map_err(|error| format!("model {alias:?}: {error}"))?;
    }
    Ok((client, file.models))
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
