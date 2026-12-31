//! Reads a reply into a type of this program.
//!
//! ```console
//! cargo run -p lang-api --features schemars --example extract -- openai:gpt-4o-mini
//! ```

use lang_api::{Client, Request};
use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Deserialize, JsonSchema)]
struct Invoice {
    /// Who sent it.
    seller: String,
    /// In the currency of the invoice.
    total: f64,
    /// Three letters, such as EUR.
    currency: String,
    /// As YYYY-MM-DD, if the invoice says.
    due: Option<String>,
}

#[tokio::main]
async fn main() -> Result<(), lang_api::Error> {
    let model = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "openai:gpt-4o-mini".to_owned());
    let request = Request::new(model)
        .system("Read the invoice.")
        .user("Northwind Traders. 3 chairs at 40 euros each. Please pay by 15 January 2027.");
    let (invoice, response) = Client::from_env().extract::<Invoice>(&request).await?;
    let due = invoice.due.as_deref().unwrap_or("no date");
    println!("{}: {} {}, due {due}", invoice.seller, invoice.total, invoice.currency);
    println!("{} output tokens", response.usage.output_tokens);
    Ok(())
}
