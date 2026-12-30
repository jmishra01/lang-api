//! The loop against a local server that stands in for a provider.

#[path = "../../lang-api/tests/common/server.rs"]
mod server;

use lang_api::protocol::OpenAiChat;
use lang_api::{Client, FinishReason, Part, Request, Tool};
use lang_api_agent::{Agent, Price, Stop};
use serde_json::json;
use server::serve_each;

/// Calls `add` with good arguments, a tool that is not there and `add` with broken arguments.
const CALLS: &str = r#"{"id":"c","model":"m","choices":[{"message":{"tool_calls":[
    {"id":"1","type":"function","function":{"name":"add","arguments":"{\"a\":2,\"b\":3}"}},
    {"id":"2","type":"function","function":{"name":"gone","arguments":"{}"}},
    {"id":"3","type":"function","function":{"name":"add","arguments":"{\"a\":"}}
]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":10,"completion_tokens":5}}"#;

const ANSWER: &str = r#"{"id":"d","model":"m","choices":[{"message":{"content":"five"},"finish_reason":"stop"}],"usage":{"prompt_tokens":20,"completion_tokens":1}}"#;

fn agent(url: &str) -> Agent {
    let client = Client::new()
        .provider_at("local", OpenAiChat::compatible(), "", url)
        .max_retries(0);
    let add = Tool {
        name: "add".into(),
        description: "Adds two numbers".into(),
        parameters: json!({ "type": "object" }),
    };
    Agent::new(client).tool(add, async |arguments| {
        let number = |name: &str| arguments[name].as_i64().ok_or("not a number");
        Ok((number("a")? + number("b")?).to_string())
    })
}

/// The content and error flag of each tool result in the conversation.
fn results(messages: &[lang_api::Message]) -> Vec<(&str, bool)> {
    let parts = messages.iter().flat_map(|message| &message.content);
    parts
        .filter_map(|part| match part {
            Part::ToolResult { content, is_error, .. } => Some((content.as_str(), *is_error)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn tools_run_and_their_errors_go_back_to_the_model() {
    let (url, requests) = serve_each(vec![("200 OK", "", CALLS), ("200 OK", "", ANSWER)]);

    let run = agent(&url).run(Request::new("local:m").user("2 + 3?")).await.unwrap();

    assert_eq!(run.stop, Stop::Answered(FinishReason::Stop));
    assert_eq!((run.response.text().as_str(), run.steps), ("five", 2));
    assert_eq!((run.usage.input_tokens, run.usage.output_tokens), (30, 6));
    let results = results(&run.messages);
    assert_eq!(results[0], ("5", false));
    assert_eq!(results[1], ("Error: there is no tool \"gone\"", true));
    assert!(results[2].0.contains("not JSON") && results[2].1, "{results:?}");
    let requests = requests.join().unwrap();
    assert!(requests[0].contains("\"add\"") && requests[1].contains("there is no tool"));
}

#[tokio::test]
async fn each_limit_stops_the_run_without_running_more_tools() {
    let price = Price {
        input: 1e6,
        output: 0.0,
        cached_input: None,
    };
    for (limit, stop) in [(0, Stop::StepLimit), (1, Stop::TokenLimit), (2, Stop::CostLimit)] {
        let (url, requests) = serve_each(vec![("200 OK", "", CALLS)]);
        let agent = match limit {
            0 => agent(&url).max_steps(1),
            1 => agent(&url).max_tokens(15),
            _ => agent(&url).max_cost(10.0, price),
        };

        let run = agent.run(Request::new("local:m").user("2 + 3?")).await.unwrap();

        assert_eq!((run.stop, run.steps), (stop, 1));
        // Every call still has a result, so the conversation can go on.
        let results = results(&run.messages);
        assert_eq!(results.len(), 3);
        assert!(
            results
                .iter()
                .all(|&(content, is_error)| is_error && content.contains("not run"))
        );
        assert_eq!(run.cost, (limit == 2).then_some(10.0));
        requests.join().unwrap();
    }
}

#[tokio::test]
async fn a_failed_call_keeps_what_had_happened() {
    let (url, requests) = serve_each(vec![("200 OK", "", CALLS), ("500 Internal Server Error", "", "{}")]);

    let error = agent(&url)
        .run(Request::new("local:m").user("2 + 3?"))
        .await
        .unwrap_err();

    assert!(matches!(error.source, lang_api::Error::Api { status: 500, .. }));
    assert_eq!(results(&error.messages)[0], ("5", false));
    assert_eq!(error.usage.input_tokens, 10);
    requests.join().unwrap();
}
