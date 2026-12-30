//! Asks a model, runs the tools it calls, and asks again, until it answers or a limit is reached.
//!
//! ```no_run
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! use lang_api::{Client, Request, Tool};
//! use lang_api_agent::Agent;
//! use serde_json::json;
//!
//! let weather = Tool {
//!     name: "weather".into(),
//!     description: "The weather in a city".into(),
//!     parameters: json!({ "type": "object", "properties": { "city": { "type": "string" } } }),
//! };
//! let agent = Agent::new(Client::from_env())
//!     .tool(weather, async |arguments| Ok(format!("Sunny in {}", arguments["city"])))
//!     .max_steps(5);
//!
//! let request = Request::new("anthropic:claude-opus-5-6").user("Do I need an umbrella in Pune?");
//! let run = agent.run(request).await?;
//! println!("{:?}: {}", run.stop, run.text());
//! # Ok(())
//! # }
//! ```

#[cfg(feature = "mcp")]
mod mcp;

#[cfg(feature = "mcp")]
pub use mcp::{McpError, McpServer};

use std::fmt;
use std::future::Future;
use std::pin::Pin;

use lang_api::{Client, FinishReason, Message, Part, Request, Response, Role, Tool, Usage};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// What a tool gives back: text for the model, whether it worked or not.
pub type ToolResult = Result<String, String>;

type Boxed<T> = Pin<Box<dyn Future<Output = T> + Send>>;
type Handler = dyn Fn(Value) -> Boxed<ToolResult> + Send + Sync;
type Hook = dyn Fn(ToolCall) -> Boxed<Decision> + Send + Sync;

/// A call that is about to run, as the hook sees it.
#[derive(Debug, Clone)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
    /// Whether the tool was added with [`Agent::tool_with_approval`].
    pub needs_approval: bool,
}

/// What to do with a call.
#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    /// Run it as the model asked.
    Allow,
    /// Run it with these arguments instead. The conversation still shows the model's.
    Change(Value),
    /// Do not run it, and tell the model why.
    Reject(String),
}

struct Entry {
    tool: Tool,
    run: Box<Handler>,
    needs_approval: bool,
}

/// Dollars per million tokens of the model in use.
#[derive(Debug, Clone, Copy)]
pub struct Price {
    pub input: f64,
    pub output: f64,
    /// For input read from the provider's cache; the same as `input` if not set.
    pub cached_input: Option<f64>,
}

impl Price {
    fn of(&self, usage: Usage) -> f64 {
        let cached = usage.cached_input_tokens.min(usage.input_tokens);
        let millionths = (usage.input_tokens - cached) as f64 * self.input
            + cached as f64 * self.cached_input.unwrap_or(self.input)
            + usage.output_tokens as f64 * self.output;
        millionths / 1e6
    }
}

const SUMMARIZE: &str = "This conversation is about to be replaced by a summary of it, to save \
    room. Write that summary. Include what was asked and any rules given, what has been done, what \
    the tools returned that is still needed, and what is left to do. Reply with the summary only and \
    call no tools.";

/// Why a run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// The model stopped calling tools. The reason says whether it finished, was cut off or
    /// declined.
    Answered(FinishReason),
    /// The model wanted to go on, but a limit was reached.
    StepLimit,
    TokenLimit,
    CostLimit,
}

/// A conversation and what it has used, which can be saved, as JSON for example, and gone on
/// with by [`Agent::resume`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Session {
    /// Every tool call in it has a result.
    pub messages: Vec<Message>,
    /// The total of all steps.
    pub usage: Usage,
    /// How many times the model was asked to go on; summaries are not counted.
    pub steps: u32,
    /// The size of the conversation in tokens as of the last reply, which
    /// [compaction](Agent::compact_at) goes by.
    #[serde(default)]
    pub context_tokens: u64,
}

/// A run that ended.
#[derive(Debug)]
pub struct Outcome {
    pub stop: Stop,
    /// The last reply. There is none when a session had already reached a limit.
    pub response: Option<Response>,
    /// Everything so far, earlier runs of the session included.
    pub session: Session,
    /// Dollars of the whole session, if a price was set.
    pub cost: Option<f64>,
}

impl Outcome {
    /// The text of the last reply.
    pub fn text(&self) -> String {
        self.response.as_ref().map(Response::text).unwrap_or_default()
    }
}

/// A call to the model that failed, with what had happened until then. Tools that already ran
/// are in the session.
#[derive(Debug)]
pub struct Error {
    pub source: lang_api::Error,
    pub session: Session,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.source.fmt(f)
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

/// A model's tools and the limits of a run. A limit that is not set does not apply, apart from
/// steps, of which there are 10.
pub struct Agent {
    client: Client,
    tools: Vec<Entry>,
    hook: Option<Box<Hook>>,
    max_steps: u32,
    max_tokens: Option<u64>,
    max_cost: Option<f64>,
    price: Option<Price>,
    compact_at: Option<u64>,
}

impl Agent {
    pub fn new(client: Client) -> Self {
        Self {
            client,
            tools: Vec::new(),
            hook: None,
            max_steps: 10,
            max_tokens: None,
            max_cost: None,
            price: None,
            compact_at: None,
        }
    }

    /// Adds a tool and what runs it. It gets the arguments the model sent, which need not match
    /// the tool's schema.
    pub fn tool<F, Fut>(self, tool: Tool, run: F) -> Self
    where
        F: Fn(Value) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ToolResult> + Send + 'static,
    {
        self.add(tool, run, false)
    }

    /// Adds a tool that runs only when the [hook](Agent::hook) allows the call. Without a hook
    /// its calls are rejected.
    pub fn tool_with_approval<F, Fut>(self, tool: Tool, run: F) -> Self
    where
        F: Fn(Value) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ToolResult> + Send + 'static,
    {
        self.add(tool, run, true)
    }

    fn add<F, Fut>(mut self, tool: Tool, run: F, needs_approval: bool) -> Self
    where
        F: Fn(Value) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ToolResult> + Send + 'static,
    {
        self.tools.push(Entry {
            tool,
            run: Box::new(move |arguments| Box::pin(run(arguments))),
            needs_approval,
        });
        self
    }

    /// Sees every call before it runs, and decides what happens to it. It may take as long as it
    /// needs, to ask a person for example; the run waits. It is not asked about calls that would
    /// not run anyway: of a tool that is not there, with arguments that are not JSON, or at a
    /// limit.
    pub fn hook<F, Fut>(mut self, hook: F) -> Self
    where
        F: Fn(ToolCall) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Decision> + Send + 'static,
    {
        self.hook = Some(Box::new(move |call| Box::pin(hook(call))));
        self
    }

    /// The most times the model is asked in a run; at least once.
    pub fn max_steps(mut self, steps: u32) -> Self {
        self.max_steps = steps;
        self
    }

    /// Input and output tokens of all steps together.
    pub fn max_tokens(mut self, tokens: u64) -> Self {
        self.max_tokens = Some(tokens);
        self
    }

    /// Dollars for all steps together, at the price of the model asked.
    pub fn max_cost(mut self, dollars: f64, price: Price) -> Self {
        self.max_cost = Some(dollars);
        self.price = Some(price);
        self
    }

    /// Keeps a long conversation within the model's context limit. Once a reply shows that the
    /// conversation holds this many tokens, the model is asked to summarize it before it is asked
    /// anything else, and the summary takes its place: one user message. Give a number well below
    /// the model's limit, to leave room for the next tool results and the summary.
    ///
    /// Asking for a summary uses tokens, which count towards the token and cost limits, but is
    /// not a step. If the reply is not a whole summary, the conversation stays as it was.
    pub fn compact_at(mut self, tokens: u64) -> Self {
        self.compact_at = Some(tokens);
        self
    }

    /// Runs the request, with the agent's tools added to it. Tools called in one reply run one
    /// after another.
    ///
    /// A limit is looked at after each reply, since only then is its usage known, so the last step
    /// can go past a token or cost limit. Tools asked for at a limit are not run.
    ///
    /// # Errors
    ///
    /// A call to the model failed. A tool that fails is not an error here: the model is told.
    pub async fn run(&self, request: Request) -> Result<Outcome, Box<Error>> {
        self.resume(Session::default(), request).await
    }

    /// Goes on with a session. The request's messages follow the session's, and its other fields,
    /// such as the model and the system prompt, are used as given: a session does not keep them.
    ///
    /// The limits count the whole session, so one that has reached a limit is returned without
    /// asking the model; raise the limit to go on.
    ///
    /// # Errors
    ///
    /// As [`Agent::run`].
    pub async fn resume(&self, mut session: Session, mut request: Request) -> Result<Outcome, Box<Error>> {
        request.tools.extend(self.tools.iter().map(|entry| entry.tool.clone()));
        // What is new is not summarized with what was there.
        let new = std::mem::take(&mut request.messages);
        request.messages = std::mem::take(&mut session.messages);
        let mut failed = None;
        if self.is_full(&session) && self.limit(&session).is_none() {
            failed = self.compact(&mut request, &mut session).await.err();
        }
        request.messages.extend(new);
        if let Some(source) = failed {
            session.messages = request.messages;
            return Err(Box::new(Error { source, session }));
        }
        let cost = |usage| self.price.map(|price| price.of(usage));
        if let Some(stop) = self.limit(&session) {
            let cost = cost(session.usage);
            session.messages = request.messages;
            return Ok(Outcome {
                stop,
                response: None,
                session,
                cost,
            });
        }
        loop {
            let response = match self.client.send(&request).await {
                Ok(response) => response,
                Err(source) => {
                    session.messages = request.messages;
                    return Err(Box::new(Error { source, session }));
                }
            };
            session.steps += 1;
            add(&mut session.usage, response.usage);
            session.context_tokens = response.usage.input_tokens.saturating_add(response.usage.output_tokens);
            request.messages.push(response.message.clone());

            let calls: Vec<(&str, &str, &str)> = response
                .message
                .content
                .iter()
                .filter_map(|part| match part {
                    Part::ToolCall { id, name, arguments } => Some((id.as_str(), name.as_str(), arguments.as_str())),
                    _ => None,
                })
                .collect();
            // A reply that was cut off or declined can hold calls that are not whole.
            let unfinished = matches!(response.finish, FinishReason::Length | FinishReason::Refusal);
            let stop = if calls.is_empty() || unfinished {
                Some(Stop::Answered(response.finish.clone()))
            } else {
                self.limit(&session)
            };

            let mut results = Vec::with_capacity(calls.len());
            for (id, name, arguments) in calls {
                let result = match stop {
                    None => self.call(id, name, arguments).await,
                    Some(_) => Err("not run: the run had ended".to_owned()),
                };
                let is_error = result.is_err();
                // Not every provider has a field that says a call failed.
                let content = result.unwrap_or_else(|error| format!("Error: {error}"));
                results.push(Part::ToolResult {
                    call_id: id.to_owned(),
                    content,
                    is_error,
                });
            }
            if !results.is_empty() {
                request.messages.push(Message::new(Role::User, results));
            }
            let stop = match stop {
                None if self.is_full(&session) => {
                    if let Err(source) = self.compact(&mut request, &mut session).await {
                        session.messages = request.messages;
                        return Err(Box::new(Error { source, session }));
                    }
                    // The summary may have used up what was left.
                    self.limit(&session)
                }
                stop => stop,
            };
            if let Some(stop) = stop {
                let cost = cost(session.usage);
                session.messages = request.messages;
                return Ok(Outcome {
                    stop,
                    response: Some(response),
                    session,
                    cost,
                });
            }
        }
    }

    fn is_full(&self, session: &Session) -> bool {
        self.compact_at
            .is_some_and(|limit| session.context_tokens > 0 && session.context_tokens >= limit)
    }

    /// Replaces the request's messages with a summary of them.
    async fn compact(&self, request: &mut Request, session: &mut Session) -> Result<(), lang_api::Error> {
        let mut ask = request.clone();
        ask.schema = None;
        match ask.messages.last_mut() {
            Some(last) if last.role == Role::User => last.content.push(Part::Text(SUMMARIZE.into())),
            _ => ask.messages.push(Message::user(SUMMARIZE)),
        }
        let response = self.client.send(&ask).await?;
        add(&mut session.usage, response.usage);
        let summary = response.text();
        if response.finish == FinishReason::Stop && !summary.trim().is_empty() {
            let text = format!("A summary of the conversation so far. Go on from it.\n\n{summary}");
            request.messages = vec![Message::user(text)];
            session.context_tokens = 0;
        }
        Ok(())
    }

    /// The limit the session has reached, if it has reached one.
    fn limit(&self, session: &Session) -> Option<Stop> {
        let usage = session.usage;
        let tokens = usage.input_tokens.saturating_add(usage.output_tokens);
        let cost = self.price.map(|price| price.of(usage));
        if session.steps >= self.max_steps.max(1) {
            Some(Stop::StepLimit)
        } else if self.max_tokens.is_some_and(|limit| tokens >= limit) {
            Some(Stop::TokenLimit)
        } else if self.max_cost.zip(cost).is_some_and(|(limit, cost)| cost >= limit) {
            Some(Stop::CostLimit)
        } else {
            None
        }
    }

    async fn call(&self, id: &str, name: &str, arguments: &str) -> ToolResult {
        let Some(entry) = self.tools.iter().find(|entry| entry.tool.name == name) else {
            return Err(format!("there is no tool {name:?}"));
        };
        // Some providers send nothing for a tool without arguments.
        let arguments = if arguments.trim().is_empty() { "{}" } else { arguments };
        let arguments: Value =
            serde_json::from_str(arguments).map_err(|error| format!("the arguments are not JSON: {error}"))?;
        let arguments = match &self.hook {
            Some(hook) => {
                let call = ToolCall {
                    id: id.to_owned(),
                    name: name.to_owned(),
                    arguments: arguments.clone(),
                    needs_approval: entry.needs_approval,
                };
                match hook(call).await {
                    Decision::Allow => arguments,
                    Decision::Change(changed) => changed,
                    Decision::Reject(why) => return Err(format!("the call was rejected: {why}")),
                }
            }
            None if entry.needs_approval => {
                return Err("the call was rejected: there is no one to approve it".to_owned());
            }
            None => arguments,
        };
        (entry.run)(arguments).await
    }
}

fn add(total: &mut Usage, step: Usage) {
    total.input_tokens += step.input_tokens;
    total.output_tokens += step.output_tokens;
    total.cached_input_tokens += step.cached_input_tokens;
}
