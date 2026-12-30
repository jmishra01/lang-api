use std::io::Write;
use std::process::ExitCode;

use lang_api::{Client, Event, FinishReason, Request};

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

async fn run(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    match args {
        [command, provider] if command == "models" => {
            let models = Client::from_env().list_models_raw(provider).await?;
            println!("{}", serde_json::to_string_pretty(&models)?);
        }
        [command, model, text @ ..] if command == "prompt" && !text.is_empty() => {
            let mut stream = Client::from_env()
                .stream(&Request::new(model).user(text.join(" ")))
                .await?;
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
