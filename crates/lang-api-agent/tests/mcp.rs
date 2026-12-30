//! Tools from an MCP server, in the loop.
#![cfg(feature = "mcp")]

#[path = "../../lang-api/tests/common/server.rs"]
mod server;

use std::sync::Arc;

use lang_api::protocol::OpenAiChat;
use lang_api::{Client, Part, Request};
use lang_api_agent::{Agent, Decision, McpServer};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ListToolsResult, PaginatedRequestParams,
    ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::{ErrorData, ServerHandler, ServiceExt};
use serde_json::json;
use server::serve_each;

/// Has one tool, `add`.
struct Adder;

impl ServerHandler for Adder {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let schema = json!({ "type": "object", "properties": { "a": { "type": "integer" } } });
        let schema = Arc::new(schema.as_object().unwrap().clone());
        let tool = Tool::new("add", "Adds two numbers", schema);
        Ok(ListToolsResult::with_all_items(vec![tool]))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let arguments = request.arguments.unwrap_or_default();
        let number = |name: &str| arguments.get(name).and_then(serde_json::Value::as_i64);
        let result = match (number("a"), number("b")) {
            (Some(a), Some(b)) => CallToolResult::success(vec![ContentBlock::text((a + b).to_string())]),
            _ => CallToolResult::error(vec![ContentBlock::text("two numbers are needed")]),
        };
        Ok(result.into())
    }
}

/// A connection to an [`Adder`] in this process.
async fn adder() -> McpServer {
    let (here, there) = tokio::io::duplex(4096);
    tokio::spawn(async move { Adder.serve(there).await.unwrap().waiting().await });
    let (read, write) = tokio::io::split(here);
    McpServer::connect(read, write).await.unwrap()
}

/// Calls `calc_add` with two numbers and with one.
const CALLS: &str = r#"{"id":"c","model":"m","choices":[{"message":{"tool_calls":[
    {"id":"1","type":"function","function":{"name":"calc_add","arguments":"{\"a\":2,\"b\":3}"}},
    {"id":"2","type":"function","function":{"name":"calc_add","arguments":"{\"a\":2}"}}
]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":10,"completion_tokens":5}}"#;

const ANSWER: &str = r#"{"id":"d","model":"m","choices":[{"message":{"content":"five"},"finish_reason":"stop"}],"usage":{"prompt_tokens":20,"completion_tokens":1}}"#;

fn results(messages: &[lang_api::Message]) -> Vec<(&str, bool)> {
    let parts = messages.iter().flat_map(|message| &message.content);
    parts
        .filter_map(|part| match part {
            Part::ToolResult { content, is_error, .. } => Some((content.as_str(), *is_error)),
            _ => None,
        })
        .collect()
}

fn client(url: &str) -> Client {
    Client::new().provider_at("local", OpenAiChat::compatible(), "", url)
}

#[tokio::test]
async fn the_loop_calls_a_servers_tools() {
    let (url, requests) = serve_each(vec![("200 OK", "", CALLS), ("200 OK", "", ANSWER)]);
    // Nothing but the agent keeps the connection open.
    let agent = Agent::new(client(&url)).mcp(&adder().await.prefix("calc_"));

    let run = agent.run(Request::new("local:m").user("2 + 3?")).await.unwrap();

    assert_eq!(run.text(), "five");
    assert_eq!(
        results(&run.session.messages),
        [("5", false), ("Error: two numbers are needed", true)]
    );
    let requests = requests.join().unwrap();
    assert!(requests[0].contains("calc_add") && requests[0].contains("Adds two numbers"));
}

#[tokio::test]
async fn a_servers_tools_can_need_approval() {
    let (url, requests) = serve_each(vec![("200 OK", "", CALLS), ("200 OK", "", ANSWER)]);
    let agent = Agent::new(client(&url)).mcp_with_approval(&adder().await.prefix("calc_"));

    let run = agent.run(Request::new("local:m").user("2 + 3?")).await.unwrap();

    let refused = "Error: the call was rejected: there is no one to approve it";
    assert_eq!(results(&run.session.messages)[0], (refused, true));
    requests.join().unwrap();
}

/// A server in a few lines of shell, to see that a program is started and listened to.
#[cfg(unix)]
#[tokio::test]
async fn a_server_program_is_started() {
    const SCRIPT: &str = r#"
while read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"initialize"'*) result='{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"sh","version":"1"}}' ;;
    *'"tools/list"'*) result='{"tools":[{"name":"hello","inputSchema":{"type":"object"}}]}' ;;
    *) [ -n "$id" ] && printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"no"}}\n' "$id"; continue ;;
  esac
  printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$result"
done
"#;
    let mut command = tokio::process::Command::new("sh");
    command.args(["-c", SCRIPT]);

    let server = McpServer::spawn(command).await.unwrap();

    assert_eq!(server.tools()[0].name, "hello");
    let missing = tokio::process::Command::new("no-such-program-here");
    assert!(McpServer::spawn(missing).await.is_err());
}

/// Serves an agent with an `add` tool, and one that needs approval, to a client in this process.
async fn served(hooked: bool) -> rmcp::service::RunningService<rmcp::RoleClient, ()> {
    let tool = |name: &str| lang_api::Tool {
        name: name.into(),
        description: "Says what it got".into(),
        parameters: json!({ "type": "object" }),
    };
    let echo = async |arguments: serde_json::Value| Ok(arguments.to_string());
    let mut agent = Agent::new(Client::new())
        .tool(tool("echo"), echo)
        .tool_with_approval(tool("guarded"), echo);
    if hooked {
        agent = agent.hook(async |call| match call.needs_approval {
            true => Decision::Reject("not today".into()),
            false => Decision::Change(json!({ "changed": true })),
        });
    }
    let (here, there) = tokio::io::duplex(4096);
    let (read, write) = tokio::io::split(there);
    tokio::spawn(agent.serve_mcp_on(read, write));
    ().serve(tokio::io::split(here)).await.unwrap()
}

/// The text of a call's result, and whether it is an error.
async fn ask(client: &rmcp::service::RunningService<rmcp::RoleClient, ()>, name: &'static str) -> (String, bool) {
    let arguments = json!({ "a": 1 }).as_object().unwrap().clone();
    let params = CallToolRequestParams::new(name).with_arguments(arguments);
    let result = client.call_tool(params).await.unwrap();
    let text = result.content[0].as_text().unwrap().text.clone();
    (text, result.is_error == Some(true))
}

#[tokio::test]
async fn an_agents_tools_are_served() {
    let client = served(false).await;

    let names: Vec<_> = client
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .map(|tool| tool.name)
        .collect();
    assert_eq!(names, ["echo", "guarded"]);
    assert_eq!(ask(&client, "echo").await, (r#"{"a":1}"#.to_owned(), false));
    let (refused, is_error) = ask(&client, "guarded").await;
    assert!(refused.contains("no one to approve it") && is_error);
    assert!(client.call_tool(CallToolRequestParams::new("gone")).await.is_err());
}

#[tokio::test]
async fn the_hook_applies_to_served_tools() {
    let client = served(true).await;

    assert_eq!(ask(&client, "echo").await, (r#"{"changed":true}"#.to_owned(), false));
    assert_eq!(
        ask(&client, "guarded").await,
        ("the call was rejected: not today".to_owned(), true)
    );
}
