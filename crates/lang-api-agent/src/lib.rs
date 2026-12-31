//! Asks a model, runs the tools it calls, and asks again, until it answers or a limit is reached.
//!
//! ```no_run
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! use lang_api::{Client, Request, Tool};
//! use lang_api_agent::Agent;
//! use serde_json::json;
//!
//! let parameters = json!({ "type": "object", "properties": { "city": { "type": "string" } } });
//! let weather = Tool::new("weather", "The weather in a city", parameters);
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
use serde_json::{Value, json};

/// What a tool gives back: text for the model, whether it worked or not.
pub type ToolResult = Result<String, String>;

type Boxed<T> = Pin<Box<dyn Future<Output = T> + Send>>;
type Run<'a> = Pin<Box<dyn Future<Output = Result<Outcome, Box<Error>>> + Send + 'a>>;
type Handler = dyn Fn(Value) -> Boxed<ToolResult> + Send + Sync;
type Hook = dyn Fn(ToolCall) -> Boxed<Decision> + Send + Sync;

/// A call that is about to run, as the hook sees it.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
    /// Whether the tool was added with [`Agent::tool_with_approval`].
    pub needs_approval: bool,
}

/// What to do with a call.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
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
    kind: Kind,
    needs_approval: bool,
}

/// What a call of a tool does.
enum Kind {
    Function(Box<Handler>),
    Subagent(Box<Member>),
    Handoff(Box<Member>),
}

/// Another agent, and the model, system prompt and settings it is asked with.
struct Member {
    agent: Agent,
    request: Request,
}

/// What a run may use, counted from the start of its session.
#[derive(Clone, Copy)]
struct Bounds {
    steps: u32,
    tokens: Option<u64>,
    cost: Option<f64>,
    price: Option<Price>,
}

impl Bounds {
    /// The limit the session has reached, if it has reached one.
    fn reached(&self, session: &Session) -> Option<Stop> {
        if session.steps >= self.steps {
            Some(Stop::StepLimit)
        } else if self.tokens.is_some_and(|limit| tokens(session.usage) >= limit) {
            Some(Stop::TokenLimit)
        } else if self.cost.is_some_and(|limit| session.cost >= limit) {
            Some(Stop::CostLimit)
        } else {
            None
        }
    }

    /// The bounds of a new session of `agent`, which may use no more than what `session` has left.
    fn for_subagent(&self, session: &Session, agent: &Agent) -> Bounds {
        let own = agent.bounds();
        let tokens_left = self.tokens.map(|limit| limit.saturating_sub(tokens(session.usage)));
        let cost_left = self.cost.map(|limit| (limit - session.cost).max(0.0));
        Bounds {
            steps: own.steps.min(self.steps.saturating_sub(session.steps)),
            tokens: own.tokens.into_iter().chain(tokens_left).min(),
            cost: own.cost.into_iter().chain(cost_left).reduce(f64::min),
            price: own.price.or(self.price),
        }
    }
}

fn tokens(usage: Usage) -> u64 {
    usage.input_tokens.saturating_add(usage.output_tokens)
}

/// Dollars per million tokens of the model in use.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct Price {
    pub input: f64,
    pub output: f64,
    /// For input read from the provider's cache; the same as `input` if not set.
    pub cached_input: Option<f64>,
    /// For input written to the provider's cache; 1.25 times `input`, as Anthropic and
    /// OpenAI charge, if not set.
    pub cache_write: Option<f64>,
    /// The same for input kept there for longer; twice `input`, as Anthropic charges for an hour,
    /// if not set. OpenAI charges 2.5 times `input` for 12 hours.
    pub cache_write_hour: Option<f64>,
}

impl Price {
    /// Input read from a cache or written to one is priced as the other fields say when not set.
    pub fn new(input: f64, output: f64) -> Self {
        Self {
            input,
            output,
            cached_input: None,
            cache_write: None,
            cache_write_hour: None,
        }
    }

    fn of(&self, usage: Usage) -> f64 {
        let cached = usage.cached_input_tokens.min(usage.input_tokens);
        let written = usage.cache_write_tokens.min(usage.input_tokens - cached);
        let hour = usage.cache_write_hour_tokens.min(written);
        let millionths = (usage.input_tokens - cached - written) as f64 * self.input
            + cached as f64 * self.cached_input.unwrap_or(self.input)
            + (written - hour) as f64 * self.cache_write.unwrap_or(1.25 * self.input)
            + hour as f64 * self.cache_write_hour.unwrap_or(2.0 * self.input)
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
#[non_exhaustive]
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
#[non_exhaustive]
pub struct Session {
    /// Every tool call in it has a result.
    pub messages: Vec<Message>,
    /// The total of all steps, subagents' included.
    pub usage: Usage,
    /// How many times the model was asked to go on; summaries are not counted.
    pub steps: u32,
    /// The size of the conversation in tokens as of the last reply, which
    /// [compaction](Agent::compact_at) goes by.
    #[serde(default)]
    pub context_tokens: u64,
    /// Dollars of the steps that had a price.
    #[serde(default)]
    pub cost: f64,
    /// The names of the [handoffs](Agent::handoff) taken, in order. They lead to the agent that
    /// goes on with the session.
    #[serde(default)]
    pub handoffs: Vec<String>,
}

/// A run that ended.
#[derive(Debug)]
#[non_exhaustive]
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
#[non_exhaustive]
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
        let run = Box::new(move |arguments| -> Boxed<ToolResult> { Box::pin(run(arguments)) });
        self.tools.push(Entry {
            tool,
            kind: Kind::Function(run),
            needs_approval,
        });
        self
    }

    /// Adds another agent as a tool that is given a task. It works on it with its own tools, in a
    /// conversation of its own, and its answer is the tool's result.
    ///
    /// It is asked with `request`, which gives its model and system prompt; the task follows the
    /// request's messages. What it uses counts towards this agent's limits, and it may use no more
    /// than they leave. Without a price of its own it is charged at this agent's. Without a
    /// [hook](Agent::hook) of its own, this agent's sees its calls.
    pub fn subagent(
        mut self,
        name: impl Into<String>,
        description: impl Into<String>,
        agent: Agent,
        request: Request,
    ) -> Self {
        let parameters = json!({
            "type": "object",
            "properties": { "task": { "type": "string", "description": "What to do, with all it needs to know" } },
            "required": ["task"],
        });
        let tool = Tool::new(name, description, parameters);
        self.tools.push(Entry {
            tool,
            kind: Kind::Subagent(Box::new(Member { agent, request })),
            needs_approval: false,
        });
        self
    }

    /// Adds a tool that passes the conversation to another agent, which goes on with it and
    /// answers in this one's place.
    ///
    /// From then on the model, system prompt, settings and tools are that agent's; messages in
    /// `request` are not used. The limits stay those of the agent that was run, not the other's.
    /// Data kept for replaying earlier replies, such as thinking, is dropped, as it is tied to the
    /// system prompt and tools it was made with.
    pub fn handoff(
        mut self,
        name: impl Into<String>,
        description: impl Into<String>,
        agent: Agent,
        request: Request,
    ) -> Self {
        let tool = Tool::new(name, description, json!({ "type": "object", "properties": {} }));
        self.tools.push(Entry {
            tool,
            kind: Kind::Handoff(Box::new(Member { agent, request })),
            needs_approval: false,
        });
        self
    }

    /// What the model asked costs, to report the cost and to charge a subagent or handoff at.
    pub fn price(mut self, price: Price) -> Self {
        self.price = Some(price);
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
    /// A session that was handed off goes on with the agent it was handed to, and that agent's
    /// request.
    ///
    /// The limits count the whole session, so one that has reached a limit is returned without
    /// asking the model; raise the limit to go on.
    ///
    /// # Errors
    ///
    /// As [`Agent::run`], and if the session was handed off in a way this agent does not have.
    pub async fn resume(&self, session: Session, request: Request) -> Result<Outcome, Box<Error>> {
        self.drive(session, request, self.bounds(), self.hook.as_deref()).await
    }

    fn bounds(&self) -> Bounds {
        Bounds {
            steps: self.max_steps.max(1),
            tokens: self.max_tokens,
            cost: self.max_cost,
            price: self.price,
        }
    }

    /// The loop. It is boxed, as a subagent runs it from inside it.
    fn drive<'a>(
        &'a self,
        mut session: Session,
        mut request: Request,
        mut bounds: Bounds,
        mut hook: Option<&'a Hook>,
    ) -> Run<'a> {
        Box::pin(async move {
            // What is new is not summarized with what was there.
            let new = std::mem::take(&mut request.messages);
            let mut messages = std::mem::take(&mut session.messages);

            let mut agent = self;
            let mut settings = None;
            let mut by = None;
            for name in &session.handoffs {
                let Some((tool, member)) = agent.handed_to(name) else {
                    let reason = format!("the session was handed off to {name:?}, which is not here");
                    messages.extend(new);
                    session.messages = messages;
                    let source = lang_api::Error::Unsupported(reason);
                    return Err(Box::new(Error { source, session }));
                };
                agent = &member.agent;
                settings = Some(&member.request);
                by = Some(tool);
                hook = agent.hook.as_deref().or(hook);
                bounds.price = agent.price.or(bounds.price);
            }
            let mut request = agent.request(settings.cloned().unwrap_or(request), messages);
            keep_a_tool(&mut request, by);

            let mut failed = None;
            if agent.is_full(&session) && bounds.reached(&session).is_none() {
                failed = agent.compact(&mut request, &mut session, bounds.price).await.err();
            }
            request.messages.extend(new);
            if let Some(source) = failed {
                session.messages = request.messages;
                return Err(Box::new(Error { source, session }));
            }
            // A cost is only whole if the agent that was run has a price.
            let cost = |session: &Session| self.price.map(|_| session.cost);
            if let Some(stop) = bounds.reached(&session) {
                let cost = cost(&session);
                session.messages = request.messages;
                return Ok(Outcome {
                    stop,
                    response: None,
                    session,
                    cost,
                });
            }
            loop {
                let response = match agent.client.send(&request).await {
                    Ok(response) => response,
                    Err(source) => {
                        session.messages = request.messages;
                        return Err(Box::new(Error { source, session }));
                    }
                };
                session.steps += 1;
                charge(&mut session, response.usage, bounds.price);
                session.context_tokens = tokens(response.usage);
                request.messages.push(response.message.clone());

                let calls: Vec<(&str, &str, &str)> = response
                    .message
                    .content
                    .iter()
                    .filter_map(|part| match part {
                        Part::ToolCall { id, name, arguments } => {
                            Some((id.as_str(), name.as_str(), arguments.as_str()))
                        }
                        _ => None,
                    })
                    .collect();
                // A reply that was cut off or declined can hold calls that are not whole.
                let unfinished = matches!(response.finish, FinishReason::Length | FinishReason::Refusal);
                let stop = if calls.is_empty() || unfinished {
                    Some(Stop::Answered(response.finish.clone()))
                } else {
                    bounds.reached(&session)
                };

                let mut results = Vec::with_capacity(calls.len());
                let mut next = None;
                for (id, name, arguments) in calls {
                    let result = match stop {
                        None => match agent.call(id, name, arguments, &mut session, bounds, hook).await {
                            Called::Done(result) => result,
                            Called::Handoff(member) if next.is_none() => {
                                next = Some((name.to_owned(), member));
                                Ok("the conversation was handed off".to_owned())
                            }
                            Called::Handoff(_) => Err("the conversation was already handed off".to_owned()),
                        },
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
                if let Some((name, member)) = next {
                    let mut messages = std::mem::take(&mut request.messages);
                    messages.iter_mut().for_each(|message| message.replay = None);
                    let by = agent.handed_to(&name).map(|(tool, _)| tool);
                    agent = &member.agent;
                    hook = agent.hook.as_deref().or(hook);
                    bounds.price = agent.price.or(bounds.price);
                    request = agent.request(member.request.clone(), messages);
                    keep_a_tool(&mut request, by);
                    session.handoffs.push(name);
                }
                // A subagent may have used up what was left.
                let mut stop = stop.or_else(|| bounds.reached(&session));
                if stop.is_none() && agent.is_full(&session) {
                    if let Err(source) = agent.compact(&mut request, &mut session, bounds.price).await {
                        session.messages = request.messages;
                        return Err(Box::new(Error { source, session }));
                    }
                    stop = bounds.reached(&session);
                }
                if let Some(stop) = stop {
                    let cost = cost(&session);
                    session.messages = request.messages;
                    return Ok(Outcome {
                        stop,
                        response: Some(response),
                        session,
                        cost,
                    });
                }
            }
        })
    }

    /// A request to ask this agent with: `settings`, with `messages` and the agent's tools.
    fn request(&self, mut settings: Request, messages: Vec<Message>) -> Request {
        settings.messages = messages;
        settings.tools.extend(self.tools.iter().map(|entry| entry.tool.clone()));
        settings
    }

    fn handed_to(&self, name: &str) -> Option<(&Tool, &Member)> {
        self.tools.iter().find_map(|entry| match &entry.kind {
            Kind::Handoff(member) if entry.tool.name == name => Some((&entry.tool, member.as_ref())),
            _ => None,
        })
    }

    fn is_full(&self, session: &Session) -> bool {
        self.compact_at
            .is_some_and(|limit| session.context_tokens > 0 && session.context_tokens >= limit)
    }

    /// Replaces the request's messages with a summary of them.
    async fn compact(
        &self,
        request: &mut Request,
        session: &mut Session,
        price: Option<Price>,
    ) -> Result<(), lang_api::Error> {
        let mut ask = request.clone();
        ask.schema = None;
        match ask.messages.last_mut() {
            Some(last) if last.role == Role::User => last.content.push(Part::Text(SUMMARIZE.into())),
            _ => ask.messages.push(Message::user(SUMMARIZE)),
        }
        let response = self.client.send(&ask).await?;
        charge(session, response.usage, price);
        let summary = response.text();
        if response.finish == FinishReason::Stop && !summary.trim().is_empty() {
            let text = format!("A summary of the conversation so far. Go on from it.\n\n{summary}");
            request.messages = vec![Message::user(text)];
            session.context_tokens = 0;
        }
        Ok(())
    }

    async fn call<'a>(
        &'a self,
        id: &str,
        name: &str,
        arguments: &str,
        session: &mut Session,
        bounds: Bounds,
        hook: Option<&'a Hook>,
    ) -> Called<'a> {
        let Some(entry) = self.tools.iter().find(|entry| entry.tool.name == name) else {
            return Called::Done(Err(format!("there is no tool {name:?}")));
        };
        let arguments = match entry.approve(id, arguments, hook).await {
            Ok(arguments) => arguments,
            Err(error) => return Called::Done(Err(error)),
        };
        Called::Done(match &entry.kind {
            Kind::Function(run) => run(arguments).await,
            Kind::Subagent(member) => member.work(&arguments, session, bounds, hook).await,
            Kind::Handoff(member) => return Called::Handoff(member),
        })
    }
}

/// What came of a call.
enum Called<'a> {
    Done(ToolResult),
    Handoff(&'a Member),
}

impl Entry {
    /// The arguments to go on with, if the call may go on.
    async fn approve(&self, id: &str, arguments: &str, hook: Option<&Hook>) -> Result<Value, String> {
        // Some providers send nothing for a tool without arguments.
        let arguments = if arguments.trim().is_empty() { "{}" } else { arguments };
        let arguments: Value =
            serde_json::from_str(arguments).map_err(|error| format!("the arguments are not JSON: {error}"))?;
        let Some(hook) = hook else {
            if self.needs_approval {
                return Err("the call was rejected: there is no one to approve it".to_owned());
            }
            return Ok(arguments);
        };
        let call = ToolCall {
            id: id.to_owned(),
            name: self.tool.name.clone(),
            arguments: arguments.clone(),
            needs_approval: self.needs_approval,
        };
        match hook(call).await {
            Decision::Allow => Ok(arguments),
            Decision::Change(changed) => Ok(changed),
            Decision::Reject(why) => Err(format!("the call was rejected: {why}")),
        }
    }
}

impl Member {
    /// Runs the agent on a task, and adds what it used to the session that gave it.
    async fn work(&self, arguments: &Value, session: &mut Session, bounds: Bounds, hook: Option<&Hook>) -> ToolResult {
        let Some(task) = arguments["task"].as_str() else {
            return Err("a task is needed, as text".to_owned());
        };
        let mut request = self.request.clone();
        request.messages.push(Message::user(task));
        let bounds = bounds.for_subagent(session, &self.agent);
        let hook = self.agent.hook.as_deref().or(hook);
        let run = self.agent.drive(Session::default(), request, bounds, hook).await;
        let used = match &run {
            Ok(outcome) => &outcome.session,
            Err(error) => &error.session,
        };
        session.steps += used.steps;
        session.cost += used.cost;
        session.usage += used.usage;
        match run {
            Ok(outcome) if outcome.stop == Stop::Answered(FinishReason::Stop) => Ok(outcome.text()),
            Ok(outcome) => Err(format!(
                "the subagent did not finish ({:?}) {}",
                outcome.stop,
                outcome.text()
            )),
            Err(error) => Err(format!("the subagent failed: {error}")),
        }
    }
}

/// Some providers refuse a conversation that holds tool calls if no tool is defined, so an agent
/// without tools is given the one it was handed the conversation by. It cannot run it.
fn keep_a_tool(request: &mut Request, handed_by: Option<&Tool>) {
    if request.tools.is_empty() {
        request.tools.extend(handed_by.cloned());
    }
}

/// Counts a reply's usage, and its cost if there is a price.
fn charge(session: &mut Session, usage: Usage, price: Option<Price>) {
    session.usage += usage;
    session.cost += price.map_or(0.0, |price| price.of(usage));
}
