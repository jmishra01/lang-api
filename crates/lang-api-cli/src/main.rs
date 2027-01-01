use std::io::Write;
use std::process::ExitCode;

use lang_api::{Auth, Client, Event, FinishReason, Request};

const USAGE: &str = "usage: lang-api models <provider>\n       lang-api prompt <provider:model> <text>...";

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Those of `Client::from_env`, and Bedrock with an AWS login if a region is set and a key is not.
fn client() -> Client {
    let client = Client::from_env();
    let region = ["AWS_REGION", "AWS_DEFAULT_REGION"]
        .into_iter()
        .find_map(|name| std::env::var(name).ok().filter(|region| !region.is_empty()));
    match region {
        Some(region) if client.protocol_of("bedrock:any").is_err() => client.bedrock(&region, Auth::aws(&*region)),
        _ => client,
    }
}

async fn run(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    match args {
        [command, provider] if command == "models" => {
            let models = client().list_models_raw(provider).await?;
            println!("{}", serde_json::to_string_pretty(&models)?);
        }
        [command, model, text @ ..] if command == "prompt" && !text.is_empty() => {
            let mut stream = client().stream(&Request::new(model).user(text.join(" "))).await?;
            let mut stdout = std::io::stdout();
            while let Some(event) = stream.next().await? {
                match event {
                    Event::Text(delta) => {
                        write!(stdout, "{delta}")?;
                        stdout.flush()?;
                    }
                    Event::Done(response) => {
                        writeln!(stdout)?;
                        if response.finish != FinishReason::Stop {
                            eprintln!("stopped early: {:?}", response.finish);
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => return Err(USAGE.into()),
    }
    Ok(())
}
