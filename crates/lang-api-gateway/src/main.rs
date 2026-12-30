use std::process::ExitCode;

use lang_api::Client;
use lang_api_gateway::{Setup, config};
use tokio::net::TcpListener;

const DEFAULT_ADDRESS: &str = "127.0.0.1:4000";

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let value = |name| std::env::var(name).ok().filter(|value: &String| !value.is_empty());
    let address = value("LANG_API_GATEWAY_ADDRESS").unwrap_or_else(|| DEFAULT_ADDRESS.to_owned());
    let key = value("LANG_API_GATEWAY_KEY");

    let mut setup = match value("LANG_API_GATEWAY_CONFIG") {
        Some(path) => {
            let text = std::fs::read_to_string(&path).map_err(|error| format!("{path}: {error}"))?;
            config::load(&text, |name| std::env::var(name).ok()).map_err(|error| format!("{path}: {error}"))?
        }
        None => Setup::new(Client::from_env()),
    };

    // One more key, with no limit, beside any in the file.
    if let Some(key) = key {
        setup.access.allow("LANG_API_GATEWAY_KEY", key);
    }

    setup.spend.restore()?;

    let listener = TcpListener::bind(&address).await?;
    let address = listener.local_addr()?;
    if setup.access.is_open() && !address.ip().is_loopback() {
        return Err(format!(
            "set LANG_API_GATEWAY_KEY, or name keys in the config file, to listen on {address}, which others can reach"
        )
        .into());
    }
    eprintln!("listening on http://{address}");
    axum::serve(listener, lang_api_gateway::router(setup)).await?;
    Ok(())
}
