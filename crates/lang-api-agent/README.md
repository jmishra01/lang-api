# lang-api-agent

A tool loop for any provider of [`lang-api`](https://github.com/jmishra01/lang-api): it asks the
model, runs the tools it calls and asks again, until the model answers or a limit is reached. An
early release.

```rust,ignore
use lang_api::{Client, Request, Tool};
use lang_api_agent::Agent;
use serde_json::json;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let weather = Tool::new(
        "weather",
        "Current weather in a city",
        json!({
            "type": "object",
            "properties": { "city": { "type": "string" } },
            "required": ["city"]
        }),
    );
    let agent = Agent::new(Client::from_env())
        .tool(weather, async |arguments| Ok(format!("Sunny in {}", arguments["city"])))
        .max_steps(5)
        .max_tokens(20_000);

    let run = agent
        .run(Request::new("anthropic:claude-opus-5-6").user("Umbrella in Pune?"))
        .await?;
    println!("{:?}: {}", run.stop, run.text());
    Ok(())
}
```

```toml
[dependencies]
lang-api = "0.3"
lang-api-agent = "0.3"   # features = ["mcp"] for MCP
serde_json = "1"
tokio = { version = "1", features = ["full"] }
```

## Limits

| Limit | Default |
|---|---|
| `max_steps`: times the model is asked | 10 |
| `max_tokens`: input and output tokens of all steps | none |
| `max_cost`: dollars for all steps, at a price you give | none |

A step's usage is known only when its reply arrives, so the last step can go past a token or cost
limit. Tools the model asks for at a limit are not run; each gets a result saying so, and the
conversation can be sent again to go on.

## Sessions

A run's `session` holds the conversation, the usage and the number of steps. Save it, as JSON for
example, and go on with it later:

```rust,ignore
let saved = serde_json::to_string(&run.session)?;
// Later, perhaps in another process:
let session = serde_json::from_str(&saved)?;
let next = agent.resume(session, Request::new("anthropic:claude-opus-5-6").user("And tomorrow?")).await?;
```

The request gives the model, system prompt and settings again; a session does not keep them. Claude
models with thinking may refuse a saved conversation whose system prompt or tools have changed, so
keep them as they were. The
limits count the whole session. A session holds everything that was said, tool results and
attached files included, so keep it as carefully as you would those. A run that fails also hands
back its session.

Saving happens between runs: a run that is waiting for approval cannot be saved and left.

## Long conversations

With `compact_at`, a conversation that has grown to that many tokens is replaced by a summary that
the model writes, before it is asked anything else:

```rust,ignore
let agent = Agent::new(client).compact_at(150_000);
```

The library has no list of context limits, so choose a number well below your model's, to leave
room for the next tool results and the summary. The whole conversation becomes one message: exact
wording, attached files and images are lost, and the session holds only the summary. A message you
add when resuming is kept as it is. Asking for the summary counts towards the token and cost
limits, not the steps.

## MCP servers

With the `mcp` feature, the tools of a [Model Context Protocol](https://modelcontextprotocol.io)
server can be used like your own. `McpServer::spawn` starts a server program and talks to it over
its input and output, and `McpServer::connect` uses a stream that is already open:

```rust,ignore
let mut command = tokio::process::Command::new("my-mcp-server");
command.env_clear();
let files = McpServer::spawn(command).await?;

let agent = Agent::new(client)
    .mcp_with_approval(&files.prefix("files_"))
    .hook(approve);
```

A server you did not write is someone else's code. It runs with your rights, and it gets your
environment, API keys included, unless you clear it. Its tool descriptions and results go to the
model, so they can try to steer it: add such tools with `mcp_with_approval`. `prefix` keeps two
servers' tools of the same name apart.

Only tools are used, not resources or prompts, and only the tools the server had when it was
connected. Text comes through; images and audio are named to the model but not passed on. A call
that never returns holds the run, as any tool would.

### Serving your tools

`serve_mcp` offers an agent's tools to other programs that speak MCP, over the program's input and
output, and `serve_mcp_on` over any stream. No model is asked, so the limits do not apply. The hook
sees each call, and a tool added with `tool_with_approval` is refused without one. The output
carries the protocol, so tools must print only to standard error.

```rust,ignore
Agent::new(Client::new()).tool(add, run_add).serve_mcp().await?;
```

[`examples/mcp_server.rs`](examples/mcp_server.rs) is a whole server. MCP over HTTP is not supported
yet, in either direction.

## Subagents and handoffs

A subagent is another agent that the model gives a task to. It works in a conversation of its own,
with its own model, system prompt and tools, and only its answer comes back:

```rust,ignore
let lead = Agent::new(client)
    .subagent("research", "Looks things up", researcher, Request::new(model).system("You research."))
    .handoff("billing", "Takes billing questions", billing, Request::new(model).system("You bill."));
```

A handoff passes the whole conversation on: the other agent goes on with it and answers, and a
resumed session goes to it too.

The limits of the agent you run cover the whole tree. Steps, tokens and cost of subagents count
towards them, and a subagent may use no more than they leave, or than its own. Give an agent its
own `price` if its model costs otherwise; without one it is charged like the agent above it. An
agent without a hook uses the one above, so its calls are still seen.

## Tools

A tool that returns an error, a call for a tool that is not there and arguments that are not JSON
are all told to the model, which can try again. The arguments need not match the tool's schema, so
check them. Tools run one after another.

## Approval

A hook sees every call before it runs, and allows it, changes its arguments or rejects it with a
reason that the model is told. A tool added with `tool_with_approval` runs only when the hook
allows it, and never without a hook.

```rust,ignore
let agent = Agent::new(client)
    .tool(search, run_search)
    .tool_with_approval(delete_file, run_delete)
    .hook(async |call| {
        if call.needs_approval && !ask_the_user(&call).await {
            return Decision::Reject("the user said no".into());
        }
        Decision::Allow
    });
```

`Allow` approves a call, so look at `needs_approval` before returning it. The hook may take as long
as it likes, and the run waits for it in memory. When
the hook changes arguments, the conversation still shows the model's.

## Live tests

`tests/live.rs` runs compaction, a subagent and a handoff against the real APIs. It costs a little
money, so it is ignored unless asked for:

```bash
cargo test -p lang-api-agent --test live openai -- --ignored
```

## What is not here yet

Streaming and MCP over HTTP. See the
[roadmap](https://github.com/jmishra01/lang-api/blob/main/ROADMAP.md).
