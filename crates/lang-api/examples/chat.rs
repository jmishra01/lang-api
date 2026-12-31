//! A conversation in the terminal, with each reply shown as it is written.
//!
//! ```console
//! cargo run -p lang-api --example chat -- openai:gpt-4o-mini
//! ```

use std::io::{BufRead, Write};

use lang_api::{Client, Event, Request};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let model = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "openai:gpt-4o-mini".to_owned());
    let client = Client::from_env();
    let mut request = Request::new(model).system("Answer in a sentence or two.");

    let mut lines = std::io::stdin().lock().lines();
    loop {
        print!("> ");
        std::io::stdout().flush()?;
        let Some(line) = lines.next().transpose()? else {
            return Ok(());
        };
        request = request.user(line);
        let mut stream = client.stream(&request).await?;
        while let Some(event) = stream.next().await? {
            match event {
                Event::Text(text) => {
                    print!("{text}");
                    std::io::stdout().flush()?;
                }
                // The whole reply, which the next question follows.
                Event::Done(response) => {
                    println!();
                    request = request.message(response.message);
                }
                _ => {}
            }
        }
    }
}
