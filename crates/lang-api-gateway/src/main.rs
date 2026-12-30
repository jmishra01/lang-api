use std::process::ExitCode;
use std::time::Duration;

use lang_api::Client;
use lang_api_gateway::{Setup, config};
use tokio::net::TcpListener;

const DEFAULT_ADDRESS: &str = "127.0.0.1:4000";
/// How long a connection may wait to send the headers of a request.
const HEADERS_WITHIN: Duration = Duration::from_secs(30);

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

    // Kept for as long as the server runs, which sends spans from a thread of its own.
    let _traces = traces()?;

    let listener = TcpListener::bind(&address).await?;
    let address = listener.local_addr()?;
    if setup.access.is_open() && !address.ip().is_loopback() {
        return Err(format!(
            "set LANG_API_GATEWAY_KEY, or name keys in the config file, to listen on {address}, which others can reach"
        )
        .into());
    }
    eprintln!("listening on http://{address}");
    lang_api_gateway::serve(listener, lang_api_gateway::router(setup), HEADERS_WITHIN).await;
    Ok(())
}

/// Sends spans over OTLP when the standard variables say where to.
fn traces() -> Result<Option<Traces>, Box<dyn std::error::Error>> {
    let set = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    if !set("OTEL_EXPORTER_OTLP_ENDPOINT") && !set("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT") {
        return Ok(None);
    }
    #[cfg(feature = "otel")]
    {
        use opentelemetry_sdk::Resource;
        use opentelemetry_sdk::trace::SdkTracerProvider;

        let exporter = opentelemetry_otlp::SpanExporter::builder().with_http().build()?;
        let mut resource = Resource::builder();
        if !set("OTEL_SERVICE_NAME") {
            resource = resource.with_service_name("lang-api-gateway");
        }
        let provider = SdkTracerProvider::builder()
            .with_batch_exporter(exporter)
            .with_resource(resource.build())
            .build();
        opentelemetry::global::set_tracer_provider(provider.clone());
        eprintln!("sending traces over OTLP");
        Ok(Some(provider))
    }
    #[cfg(not(feature = "otel"))]
    {
        eprintln!("no traces are sent: this gateway was built without the otel feature");
        Ok(None)
    }
}

#[cfg(feature = "otel")]
type Traces = opentelemetry_sdk::trace::SdkTracerProvider;
#[cfg(not(feature = "otel"))]
type Traces = ();
