use std::process::ExitCode;

use lang_api::openai::{Client, models::GPT_4O_MINI};

const USAGE: &str = "usage: lang-api models\n       lang-api prompt <text>...";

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
    let response = match args.split_first() {
        Some((command, [])) if command == "models" => Client::from_env()?.list_models().await?,
        Some((command, text)) if command == "prompt" && !text.is_empty() => {
            let request = serde_json::json!({ "model": GPT_4O_MINI, "input": text.join(" ") });
            Client::from_env()?.create_response(&request).await?
        }
        _ => return Err(USAGE.into()),
    };
    println!("{}", serde_json::to_string_pretty(&response)?);
    Ok(())
}
