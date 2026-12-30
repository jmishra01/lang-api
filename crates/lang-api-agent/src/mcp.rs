//! Model Context Protocol: tools from a server, and serving tools.

use std::error::Error;
use std::fmt;
use std::sync::Arc;

use lang_api::Tool;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation, ListToolsResult,
    PaginatedRequestParams, ResourceContents, ServerCapabilities, ServerConfig,
};
use rmcp::service::{RequestContext, RoleClient, RoleServer, RunningService};
use rmcp::transport::{IntoTransport, TokioChildProcess};
use rmcp::{ErrorData, ServerHandler, ServiceExt};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::process::Command;

use crate::{Agent, Called, Kind, Session, ToolResult};

/// A connection to an MCP server, and the tools it had when it was made. It stays open as long as
/// this or an agent with its tools is alive.
pub struct McpServer {
    client: Arc<RunningService<RoleClient, ()>>,
    tools: Vec<Tool>,
    prefix: String,
}

/// An MCP connection that could not be made or kept.
#[derive(Debug)]
pub struct McpError(Box<dyn Error + Send + Sync>);

impl fmt::Display for McpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "MCP: {}", self.0)
    }
}

impl Error for McpError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.0.as_ref())
    }
}

impl McpServer {
    /// Starts a server program and talks to it over its input and output.
    ///
    /// The program runs with your rights and, unless the command says otherwise, your environment,
    /// API keys included: call `env_clear` and pass what it needs to a program you do not trust.
    ///
    /// # Errors
    ///
    /// The program did not start, or did not answer as an MCP server.
    pub async fn spawn(command: Command) -> Result<Self, McpError> {
        let transport = TokioChildProcess::new(command).map_err(|error| McpError(error.into()))?;
        Self::start(transport).await
    }

    /// Talks to a server over a stream that is already open, such as a socket.
    ///
    /// # Errors
    ///
    /// The other end did not answer as an MCP server.
    pub async fn connect<R, W>(read: R, write: W) -> Result<Self, McpError>
    where
        R: AsyncRead + Send + Unpin + 'static,
        W: AsyncWrite + Send + Unpin + 'static,
    {
        Self::start((read, write)).await
    }

    async fn start<T, E, A>(transport: T) -> Result<Self, McpError>
    where
        T: IntoTransport<RoleClient, E, A>,
        E: Error + Send + Sync + 'static,
    {
        let client = ().serve(transport).await.map_err(|error| McpError(error.into()))?;
        let listed = client.list_all_tools().await.map_err(|error| McpError(error.into()))?;
        let tools = listed
            .into_iter()
            .map(|tool| Tool {
                name: tool.name.into_owned(),
                description: tool.description.unwrap_or_default().into_owned(),
                parameters: Value::Object(Arc::unwrap_or_clone(tool.input_schema)),
            })
            .collect();
        Ok(Self {
            client: Arc::new(client),
            tools,
            prefix: String::new(),
        })
    }

    /// Puts this before each tool's name, to keep the tools of two servers apart.
    pub fn prefix(mut self, prefix: impl Into<String>) -> Self {
        self.prefix = prefix.into();
        self
    }

    /// The server's tools, under the server's names. Their descriptions are the server's words,
    /// which the model reads.
    pub fn tools(&self) -> &[Tool] {
        &self.tools
    }
}

impl Agent {
    /// Adds the tools of an MCP server. The model can call them without asking anyone, though a
    /// [hook](Agent::hook) sees each call.
    pub fn mcp(self, server: &McpServer) -> Self {
        self.add_server(server, false)
    }

    /// Adds the tools of an MCP server, each as by [`Agent::tool_with_approval`].
    pub fn mcp_with_approval(self, server: &McpServer) -> Self {
        self.add_server(server, true)
    }

    /// Serves the agent's tools to an MCP client over this program's input and output, until the
    /// client leaves. See [`Agent::serve_mcp_on`].
    ///
    /// The output carries the protocol, so tools and the hook must not print to it.
    ///
    /// # Errors
    ///
    /// As [`Agent::serve_mcp_on`].
    pub async fn serve_mcp(self) -> Result<(), McpError> {
        let (read, write) = rmcp::transport::stdio();
        self.serve_mcp_on(read, write).await
    }

    /// Serves the agent's tools to an MCP client over a stream, until the client leaves. No model
    /// is asked for this agent, so the limits of a run do not apply, except that each call of a
    /// subagent keeps within them. The hook sees each call, and a tool that needs approval is
    /// refused without one. Calls can run at the same time.
    ///
    /// # Errors
    ///
    /// A tool's parameters are not a JSON object, the agent has a handoff, or the client did not
    /// speak MCP.
    pub async fn serve_mcp_on<R, W>(self, read: R, write: W) -> Result<(), McpError>
    where
        R: AsyncRead + Send + Unpin + 'static,
        W: AsyncWrite + Send + Unpin + 'static,
    {
        let tools = self
            .tools
            .iter()
            .map(|entry| served(&entry.tool))
            .collect::<Result<Vec<_>, _>>()?;
        if self.tools.iter().any(|entry| matches!(entry.kind, Kind::Handoff(_))) {
            return Err(McpError(
                "a handoff cannot be served: there is no conversation to pass on".into(),
            ));
        }
        let server = Served { agent: self, tools };
        let running = server
            .serve((read, write))
            .await
            .map_err(|error| McpError(error.into()))?;
        running.waiting().await.map_err(|error| McpError(error.into()))?;
        Ok(())
    }

    fn add_server(mut self, server: &McpServer, needs_approval: bool) -> Self {
        for tool in &server.tools {
            let remote = tool.name.clone();
            let client = server.client.clone();
            let mut tool = tool.clone();
            tool.name = format!("{}{remote}", server.prefix);
            let run = move |arguments| call(client.clone(), remote.clone(), arguments);
            self = self.add(tool, run, needs_approval);
        }
        self
    }
}

async fn call(client: Arc<RunningService<RoleClient, ()>>, name: String, arguments: Value) -> ToolResult {
    let Value::Object(arguments) = arguments else {
        return Err("the arguments are not an object".to_owned());
    };
    let params = CallToolRequestParams::new(name).with_arguments(arguments);
    let result = client
        .call_tool(params)
        .await
        .map_err(|error| format!("the MCP server failed: {error}"))?;
    // A tool result is text, so say what else there was rather than drop it.
    let mut text = result
        .content
        .into_iter()
        .map(|block| match block {
            ContentBlock::Text(text) => text.text,
            ContentBlock::Resource(resource) => match resource.resource {
                ResourceContents::TextResourceContents { text, .. } => text,
                _ => "[a file that cannot be passed on]".to_owned(),
            },
            ContentBlock::ResourceLink(link) => format!("[a link: {}]", link.uri),
            ContentBlock::Image(_) => "[an image that cannot be passed on]".to_owned(),
            ContentBlock::Audio(_) => "[audio that cannot be passed on]".to_owned(),
            _ => "[content that cannot be passed on]".to_owned(),
        })
        .collect::<Vec<_>>()
        .join("\n");
    if text.is_empty()
        && let Some(data) = result.structured_content
    {
        text = data.to_string();
    }
    if result.is_error == Some(true) {
        Err(text)
    } else {
        Ok(text)
    }
}

/// An agent's tools as an MCP server.
struct Served {
    agent: Agent,
    tools: Vec<rmcp::model::Tool>,
}

fn served(tool: &Tool) -> Result<rmcp::model::Tool, McpError> {
    let Value::Object(schema) = tool.parameters.clone() else {
        let error = format!("the parameters of tool {:?} are not an object", tool.name);
        return Err(McpError(error.into()));
    };
    Ok(rmcp::model::Tool::new(
        tool.name.clone(),
        tool.description.clone(),
        schema,
    ))
}

impl ServerHandler for Served {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::new(ServerCapabilities::builder().enable_tools().build());
        info.server_info = Implementation::new(env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"));
        info
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(self.tools.clone()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let name = request.name;
        if !self.tools.iter().any(|tool| tool.name == name) {
            return Err(ErrorData::invalid_params(format!("there is no tool {name:?}"), None));
        }
        let arguments = Value::Object(request.arguments.unwrap_or_default()).to_string();
        // Each call has the agent's limits to itself, for a subagent to work within.
        let id = context.id.to_string();
        let mut session = Session::default();
        let called = self.agent.call(
            &id,
            &name,
            &arguments,
            &mut session,
            self.agent.bounds(),
            self.agent.hook.as_deref(),
        );
        let Called::Done(result) = called.await else {
            return Err(ErrorData::invalid_params("a handoff cannot be served", None));
        };
        let result = match result {
            Ok(text) => CallToolResult::success(vec![ContentBlock::text(text)]),
            Err(error) => CallToolResult::error(vec![ContentBlock::text(error)]),
        };
        Ok(result.into())
    }
}
