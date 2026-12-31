//! The loop against a local server that stands in for a provider.

#[path = "../../lang-api/tests/common/server.rs"]
mod server;

use lang_api::protocol::OpenAiChat;
use lang_api::{Client, FinishReason, Part, Request, Tool};
use lang_api_agent::{Agent, Decision, Price, Session, Stop};
use serde_json::json;
use server::serve_each;
use std::sync::{Arc, Mutex};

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
    let add = Tool::new("add", "Adds two numbers", json!({ "type": "object" }));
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
    assert_eq!((run.text().as_str(), run.session.steps), ("five", 2));
    assert_eq!(
        (run.session.usage.input_tokens, run.session.usage.output_tokens),
        (30, 6)
    );
    let results = results(&run.session.messages);
    assert_eq!(results[0], ("5", false));
    assert_eq!(results[1], ("Error: there is no tool \"gone\"", true));
    assert!(results[2].0.contains("not JSON") && results[2].1, "{results:?}");
    let requests = requests.join().unwrap();
    assert!(requests[0].contains("\"add\"") && requests[1].contains("there is no tool"));
}

#[tokio::test]
async fn cache_writes_are_charged_at_their_own_price() {
    let details = r#""prompt_tokens_details":{"cached_tokens":4,"cache_write_tokens":8}"#;
    let answer = ANSWER.replace("\"completion_tokens\"", &format!("{details},\"completion_tokens\""));
    let answer: &'static str = answer.leak();
    let mut set = Price::new(1e6, 0.0);
    (set.cached_input, set.cache_write) = (Some(0.5e6), Some(2e6));

    // Of 20 tokens, 8 are neither read nor written.
    for (price, cost) in [(Price::new(1e6, 0.0), 22.0), (set, 26.0)] {
        let (url, requests) = serve_each(vec![("200 OK", "", answer)]);
        let agent = agent(&url).price(price);
        let run = agent.run(Request::new("local:m").user("2 + 3?")).await.unwrap();
        assert_eq!(run.cost, Some(cost));
        requests.join().unwrap();
    }
}

#[tokio::test]
async fn each_limit_stops_the_run_without_running_more_tools() {
    let price = Price::new(1e6, 0.0);
    for (limit, stop) in [(0, Stop::StepLimit), (1, Stop::TokenLimit), (2, Stop::CostLimit)] {
        let (url, requests) = serve_each(vec![("200 OK", "", CALLS)]);
        let agent = match limit {
            0 => agent(&url).max_steps(1),
            1 => agent(&url).max_tokens(15),
            _ => agent(&url).max_cost(10.0, price),
        };

        let run = agent.run(Request::new("local:m").user("2 + 3?")).await.unwrap();

        assert_eq!((run.stop, run.session.steps), (stop, 1));
        // Every call still has a result, so the conversation can go on.
        let results = results(&run.session.messages);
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
    assert_eq!(results(&error.session.messages)[0], ("5", false));
    assert_eq!(error.session.usage.input_tokens, 10);
    requests.join().unwrap();
}

/// An agent whose `add` needs approval, and the number of times it ran.
fn guarded(url: &str) -> (Agent, Arc<Mutex<u32>>) {
    let ran = Arc::new(Mutex::new(0));
    let count = ran.clone();
    let add = Tool::new("add", "Adds two numbers", json!({ "type": "object" }));
    let client = Client::new().provider_at("local", OpenAiChat::compatible(), "", url);
    let agent = Agent::new(client).tool_with_approval(add, move |arguments| {
        *count.lock().unwrap() += 1;
        async move { Ok(arguments.to_string()) }
    });
    (agent, ran)
}

#[tokio::test]
async fn a_tool_that_needs_approval_runs_only_with_it() {
    let cases: [(Option<Decision>, &str, u32); 4] = [
        (None, "Error: the call was rejected: there is no one to approve it", 0),
        (
            Some(Decision::Reject("not today".into())),
            "Error: the call was rejected: not today",
            0,
        ),
        (Some(Decision::Allow), r#"{"a":2,"b":3}"#, 1),
        (Some(Decision::Change(json!({ "a": 1 }))), r#"{"a":1}"#, 1),
    ];
    for (decision, result, runs) in cases {
        let (url, requests) = serve_each(vec![("200 OK", "", CALLS), ("200 OK", "", ANSWER)]);
        let (mut agent, ran) = guarded(&url);
        let seen = Arc::new(Mutex::new(Vec::new()));
        if let Some(decision) = decision {
            let kept = seen.clone();
            agent = agent.hook(move |call| {
                kept.lock().unwrap().push((call.id, call.name, call.needs_approval));
                let decision = decision.clone();
                async move { decision }
            });
            let run = agent.run(Request::new("local:m").user("2 + 3?")).await.unwrap();
            // Not asked about the missing tool or the broken arguments.
            assert_eq!(*seen.lock().unwrap(), [("1".to_owned(), "add".to_owned(), true)]);
            assert_eq!(results(&run.session.messages)[0].0, result);
        } else {
            let run = agent.run(Request::new("local:m").user("2 + 3?")).await.unwrap();
            assert_eq!(results(&run.session.messages)[0], (result, true));
        }
        assert_eq!(*ran.lock().unwrap(), runs, "{result}");
        requests.join().unwrap();
    }
}

#[tokio::test]
async fn a_saved_session_goes_on_where_it_stopped() {
    let (url, requests) = serve_each(vec![("200 OK", "", CALLS), ("200 OK", "", ANSWER)]);
    let first = agent(&url)
        .max_steps(1)
        .run(Request::new("local:m").user("2 + 3?"))
        .await
        .unwrap();
    let saved = serde_json::to_string(&first.session).unwrap();
    let load = || serde_json::from_str::<Session>(&saved).unwrap();

    // At its limit it is returned as it was, without asking the model.
    let held = agent(&url)
        .max_steps(1)
        .resume(load(), Request::new("local:m"))
        .await
        .unwrap();
    let on = agent(&url)
        .resume(load(), Request::new("local:m").user("try again"))
        .await
        .unwrap();

    assert_eq!((held.stop, held.response), (Stop::StepLimit, None));
    assert_eq!(held.session.messages, first.session.messages);
    assert_eq!((on.text().as_str(), on.session.steps), ("five", 2));
    assert_eq!((on.session.usage.input_tokens, on.session.messages.len()), (30, 5));
    let requests = requests.join().unwrap();
    assert!(requests[1].contains("2 + 3?") && requests[1].contains("try again"));
}

const SUMMARY: &str = r#"{"id":"s","model":"m","choices":[{"message":{"content":"Asked for a sum; it is 5."},"finish_reason":"stop"}],"usage":{"prompt_tokens":30,"completion_tokens":4}}"#;

#[tokio::test]
async fn a_full_conversation_is_replaced_by_a_summary() {
    let (url, requests) = serve_each(vec![
        ("200 OK", "", CALLS),
        ("200 OK", "", SUMMARY),
        ("200 OK", "", ANSWER),
    ]);

    // The first reply holds 15 tokens.
    let run = agent(&url)
        .compact_at(15)
        .max_steps(2)
        .run(Request::new("local:m").user("2 + 3?"))
        .await
        .unwrap();

    // The summary is not a step, but its tokens count.
    assert_eq!((run.stop, run.session.steps), (Stop::Answered(FinishReason::Stop), 2));
    assert_eq!(run.session.usage.input_tokens, 60);
    assert_eq!(run.session.context_tokens, 21);
    assert_eq!(run.session.messages.len(), 2);
    let requests = requests.join().unwrap();
    assert!(requests[1].contains("Write that summary") && requests[1].contains("there is no tool"));
    assert!(requests[2].contains("it is 5") && !requests[2].contains("2 + 3?"));
}

#[tokio::test]
async fn a_resumed_session_is_compacted_without_the_new_message() {
    let (url, requests) = serve_each(vec![
        ("200 OK", "", ANSWER),
        ("200 OK", "", SUMMARY),
        ("200 OK", "", ANSWER),
    ]);
    let agent = agent(&url).compact_at(21);
    let first = agent.run(Request::new("local:m").user("2 + 3?")).await.unwrap();

    let next = agent
        .resume(first.session, Request::new("local:m").user("and doubled?"))
        .await
        .unwrap();

    assert_eq!(next.session.messages.len(), 3);
    let requests = requests.join().unwrap();
    assert!(requests[1].contains("2 + 3?") && !requests[1].contains("and doubled?"));
    assert!(requests[2].contains("it is 5") && requests[2].contains("and doubled?"));
    assert!(!requests[2].contains("2 + 3?"));
}

#[tokio::test]
async fn a_summary_that_was_cut_off_is_not_used() {
    const CUT: &str = r#"{"id":"s","model":"m","choices":[{"message":{"content":"Asked"},"finish_reason":"length"}],"usage":{"prompt_tokens":30,"completion_tokens":4}}"#;
    let (url, requests) = serve_each(vec![("200 OK", "", CALLS), ("200 OK", "", CUT), ("200 OK", "", ANSWER)]);

    let run = agent(&url)
        .compact_at(15)
        .run(Request::new("local:m").user("2 + 3?"))
        .await
        .unwrap();

    assert_eq!(run.session.messages.len(), 4);
    assert!(requests.join().unwrap()[2].contains("2 + 3?"));
}
