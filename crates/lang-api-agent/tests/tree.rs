//! Subagents and handoffs.

#[path = "../../lang-api/tests/common/server.rs"]
mod server;

use lang_api::protocol::OpenAiChat;
use lang_api::{Client, Part, Request, Tool};
use lang_api_agent::{Agent, Decision, Price, Session, Stop};
use serde_json::json;
use server::serve_each;

/// A reply that calls a tool; each uses 10 input tokens.
fn call(tool: &str, arguments: &str) -> String {
    let arguments = json!(arguments);
    format!(
        r#"{{"id":"c","model":"m","choices":[{{"message":{{"tool_calls":[{{"id":"1","type":"function","function":{{"name":"{tool}","arguments":{arguments}}}}}]}},"finish_reason":"tool_calls"}}],"usage":{{"prompt_tokens":10,"completion_tokens":0}}}}"#
    )
}

/// A reply that answers, with 20 input tokens.
fn answer(text: &str) -> String {
    format!(
        r#"{{"id":"d","model":"m","choices":[{{"message":{{"content":"{text}"}},"finish_reason":"stop"}}],"usage":{{"prompt_tokens":20,"completion_tokens":0}}}}"#
    )
}

fn serve(replies: Vec<String>) -> (String, std::thread::JoinHandle<Vec<String>>) {
    // The server borrows its replies for as long as it runs.
    let replies = replies.into_iter().map(|reply| ("200 OK", "", &*reply.leak()));
    serve_each(replies.collect())
}

fn agent(url: &str) -> Agent {
    let client = Client::new()
        .provider_at("local", OpenAiChat::compatible(), "", url)
        .max_retries(0);
    Agent::new(client)
}

fn price(input: f64) -> Price {
    Price {
        input,
        output: 0.0,
        cached_input: None,
    }
}

fn request(system: &str) -> Request {
    Request::new("local:m").system(system)
}

fn results(session: &Session) -> Vec<&str> {
    let parts = session.messages.iter().flat_map(|message| &message.content);
    parts
        .filter_map(|part| match part {
            Part::ToolResult { content, .. } => Some(content.as_str()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_subagent_does_a_task_and_its_use_is_counted() {
    let (url, requests) = serve(vec![
        call("research", r#"{"task":"find the year"}"#),
        answer("1969"),
        answer("In 1969."),
    ]);
    let researcher = agent(&url).price(price(2e6));
    let lead =
        agent(&url)
            .price(price(1e6))
            .subagent("research", "Looks things up", researcher, request("You research."));

    let run = lead
        .run(request("You lead.").user("When was the landing?"))
        .await
        .unwrap();

    assert_eq!(run.text(), "In 1969.");
    assert_eq!(results(&run.session), ["1969"]);
    assert_eq!((run.session.steps, run.session.usage.input_tokens), (3, 50));
    // 10 and 20 tokens at the lead's price, 20 at the researcher's.
    assert_eq!(run.cost, Some(70.0));
    let requests = requests.join().unwrap();
    assert!(requests[1].contains("You research.") && requests[1].contains("find the year"));
    assert!(!requests[1].contains("When was the landing?"));
}

#[tokio::test]
async fn limits_apply_to_the_whole_tree() {
    for (limit, stop) in [(0, Stop::StepLimit), (1, Stop::TokenLimit), (2, Stop::CostLimit)] {
        // The worker asks for a tool it has no budget left to run.
        let (url, requests) = serve(vec![call("work", r#"{"task":"go"}"#), call("more", "{}")]);
        let lead = agent(&url).subagent("work", "Works", agent(&url), request("You work."));
        let lead = match limit {
            0 => lead.max_steps(2),
            1 => lead.max_tokens(20),
            _ => lead.max_cost(20.0, price(1e6)),
        };

        let run = lead.run(request("You lead.").user("go")).await.unwrap();

        assert_eq!((run.stop, run.session.steps), (stop, 2));
        assert!(results(&run.session)[0].contains("did not finish"));
        requests.join().unwrap();
    }
}

#[tokio::test]
async fn a_hook_sees_the_calls_of_a_subagent_that_has_none() {
    let (url, requests) = serve(vec![
        call("work", r#"{"task":"go"}"#),
        call("delete", "{}"),
        answer("done"),
        answer("done"),
    ]);
    let delete = Tool {
        name: "delete".into(),
        description: "Deletes".into(),
        parameters: json!({ "type": "object" }),
    };
    let worker = agent(&url).tool_with_approval(delete, async |_| Ok("deleted".into()));
    let lead = agent(&url)
        .subagent("work", "Works", worker, request("You work."))
        .hook(async |call| match call.name.as_str() {
            "delete" => Decision::Reject("keep it".into()),
            _ => Decision::Allow,
        });

    lead.run(request("You lead.").user("go")).await.unwrap();

    assert!(requests.join().unwrap()[2].contains("keep it"));
}

#[tokio::test]
async fn a_handoff_passes_the_conversation_on_for_good() {
    let (url, requests) = serve(vec![call("billing", ""), answer("Refunded."), answer("Yes.")]);
    let billing = agent(&url);
    let desk = agent(&url).handoff("billing", "Takes billing", billing, request("You bill."));

    let first = desk.run(request("You greet.").user("Refund me")).await.unwrap();
    assert_eq!(first.text(), "Refunded.");
    assert_eq!(first.session.handoffs, ["billing"]);
    assert!(first.session.messages[1].replay.is_none());
    let saved = first.session.clone();
    let next = desk
        .resume(first.session, request("You greet.").user("Sure?"))
        .await
        .unwrap();

    assert_eq!(next.text(), "Yes.");
    let requests = requests.join().unwrap();
    for later in &requests[1..] {
        assert!(later.contains("You bill.") && !later.contains("You greet."));
        assert!(later.contains("Refund me"));
        // It has no tools, so the one it was handed the conversation by stays defined.
        assert!(later.contains("Takes billing"));
    }
    // An agent without the handoff cannot go on with it.
    let error = agent(&url).resume(saved, request("You greet.")).await.unwrap_err();
    assert!(error.to_string().contains("billing"), "{error}");
}
