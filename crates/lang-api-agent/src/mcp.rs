//! Tools from a Model Context Protocol server.

use std::error::Error;
use std::fmt;
use std::sync::Arc;

use lang_api::Tool;
use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, ContentBlock, ResourceContents};
use rmcp::service::{RoleClient, RunningService};
use rmcp::transport::{IntoTransport, TokioChildProcess};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::process::Command;

use crate::{Agent, ToolResult};

/// A connection to an MCP server, and the tools it had when it was made. It stays open as long as
/// this or an agent with its tools is alive.
pub struct McpServer {
    client: Arc<RunningService<RoleClient, ()>>,
    tools: Vec<Tool>,
    prefix: String,
}

/// A server that could not be started or asked for its tools.
#[derive(Debug)]
pub struct McpError(Box<dyn Error + Send + Sync>);

impl fmt::Display for McpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "MCP server: {}", self.0)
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
