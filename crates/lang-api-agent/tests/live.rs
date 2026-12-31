//! The agent against the real APIs. These cost a little money, so they are ignored by default:
//!
//! ```text
//! cargo test -p lang-api-agent --test live openai -- --ignored
//! ```
//!
//! The keys, model variables and `OPENAI_CHAT_BASE_URL` are those of the live tests of `lang-api`.

use lang_api::{Client, Effort, Request, Tool};
use lang_api_agent::{Agent, Outcome};
use serde_json::json;

fn model(provider: &str, variable: &str, default: &str) -> String {
    let name = std::env::var(variable).unwrap_or_else(|_| default.to_owned());
    format!("{provider}:{name}")
}

fn request(model: &str, system: &str) -> Request {
    let mut request = Request::new(model).system(system);
    request.max_output_tokens = Some(1000);
    if model.starts_with("openai-chat:") && std::env::var("OPENAI_CHAT_BASE_URL").is_err() {
        // OpenAI's default model here takes tools in Chat Completions only without reasoning.
        request = request.effort(Effort::Off);
    }
    request
}

/// An agent that cannot run up a bill.
fn agent() -> Agent {
    Agent::new(Client::from_env()).max_steps(8).max_tokens(30_000)
}

/// An agent with a tool that knows the one thing the tests ask for.
fn clerk() -> Agent {
    let tool = Tool::new(
        "order_code",
        "The code of an order",
        json!({
            "type": "object",
            "properties": { "order": { "type": "string" } },
            "required": ["order"]
        }),
    );
    agent().tool(tool, async |_| Ok("The code is 7413.".into()))
}

fn assert_answers(run: &Outcome, expected: &str) {
    assert!(run.text().contains(expected), "{:?}: {}", run.stop, run.text());
}

const CLERK: &str = "You look up orders with your tool and answer with the code it gives.";
const QUESTION: &str = "What is the code of order 58? Look it up.";

/// The summary that replaces the conversation keeps what a tool said, and the provider takes it.
async fn compaction(model: &str) {
    let clerk = clerk().compact_at(1);

    let run = clerk.run(request(model, CLERK).user(QUESTION)).await.unwrap();
    assert_answers(&run, "7413");

    let next = request(model, CLERK).user("Say the code once more.");
    let again = clerk.resume(run.session, next).await.unwrap();
    assert_answers(&again, "7413");
}

async fn subagent(model: &str) {
    const LEAD: &str = "You cannot look up orders yourself. Give that task to the clerk.";
    let lead = agent().subagent("clerk", "Looks up orders", clerk(), request(model, CLERK));

    let run = lead.run(request(model, LEAD).user(QUESTION)).await.unwrap();

    assert_answers(&run, "7413");
}

/// The provider takes a history that another agent made, for an agent without tools.
async fn handoff(model: &str) {
    const DESK: &str = "Never answer billing questions yourself. Call the billing tool for them.";
    const BILLING: &str = "You handle billing. Answer in one sentence that names the order number.";
    let billing = request(model, BILLING);
    let desk = agent().handoff("billing", "Takes billing questions", agent(), billing);

    let question = "I want a refund for order 58.";
    let run = desk.run(request(model, DESK).user(question)).await.unwrap();
    assert_eq!(run.session.handoffs, ["billing"]);
    assert_answers(&run, "58");

    let next = request(model, DESK).user("Which order was that? Give the number.");
    let again = desk.resume(run.session, next).await.unwrap();
    assert_answers(&again, "58");
}

async fn smoke(model: &str) {
    compaction(model).await;
    subagent(model).await;
    handoff(model).await;
}

#[tokio::test]
#[ignore = "calls the real API"]
async fn openai() {
    smoke(&model("openai", "OPENAI_MODEL", "gpt-6-luna")).await;
}

#[tokio::test]
#[ignore = "calls the real API"]
async fn openai_chat() {
    smoke(&model("openai-chat", "OPENAI_CHAT_MODEL", "gpt-6-luna")).await;
}

#[tokio::test]
#[ignore = "calls the real API"]
async fn anthropic() {
    smoke(&model("anthropic", "ANTHROPIC_MODEL", "claude-haiku-5-5")).await;
}

#[tokio::test]
#[ignore = "calls the real API"]
async fn gemini() {
    smoke(&model("gemini", "GEMINI_MODEL", "gemini-3.6-flash")).await;
}
