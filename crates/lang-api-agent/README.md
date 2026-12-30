# lang-api-agent

A tool loop for any provider of [`lang-api`](https://github.com/jmishra01/lang-api): it asks the
model, runs the tools it calls and asks again, until the model answers or a limit is reached. An
early release.

```rust,ignore
let agent = Agent::new(Client::from_env())
    .tool(weather, async |arguments| Ok(format!("Sunny in {}", arguments["city"])))
    .max_steps(5)
    .max_tokens(20_000);

let run = agent.run(Request::new("anthropic:claude-opus-5-6").user("Umbrella in Pune?")).await?;
println!("{:?}: {}", run.stop, run.response.text());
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
as it likes, and the run waits for it in memory: a run cannot yet be saved and resumed later. When
the hook changes arguments, the conversation still shows the model's.

## What is not here yet

Streaming, saved sessions, MCP and subagents. See the
[roadmap](https://github.com/jmishra01/lang-api/blob/main/ROADMAP.md).
