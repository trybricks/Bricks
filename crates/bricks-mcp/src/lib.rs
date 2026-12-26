//! bricks-mcp: Model Context Protocol client.
//!
//! Built on the official Rust SDK (`rmcp` 3.5) behind Bricks' types:
//! protocol revision **2026-07-28** (stateless requests with per-request
//! metadata, `server/discover`, `resultType`, multi round-trip requests)
//! and, for older servers, the `initialize`-based **2025-11-25** — detected
//! per connection (see [`client`]). Transports: **stdio** and **Streamable
//! HTTP**. The deprecated HTTP+SSE transport (2024-11-05) is not supported.
//!
//! [`McpManager`] holds the connections of an agent, exposes their tools and
//! routes calls; [`McpClient`] is one connection.

pub mod auth;
pub mod client;
pub mod config;
pub mod http;
pub mod stdio;

pub use auth::{McpAuthStore, normalize_service_url, redact_secrets};
pub use client::{Era, McpCallResult, McpClient, McpContent, McpToolDef, ProgressFn, ServerInfo};
pub use config::{McpLimits, McpServerConfig, ProtocolMode, expand_env_vars, expand_server_config};

use bricks_types::ToolDefinition;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

/// Errors of MCP connections and calls.
#[derive(Debug, Clone, thiserror::Error)]
pub enum McpError {
    #[error("MCP configuration: {0}")]
    Config(String),
    #[error("MCP server '{server}' needs sign-in")]
    AuthRequired {
        server: String,
        challenge: Option<String>,
    },
    #[error("sign-in was cancelled")]
    AuthCancelled,
    #[error("MCP server '{server}' could not be reached: {reason}")]
    Connect { server: String, reason: String },
    #[error("the MCP request {} after {after:?}", if *total { "hit its total time limit" } else { "got no answer" })]
    Timeout { after: Duration, total: bool },
    #[error("the connection to MCP server '{server}' was lost{}{}{}", reason.as_deref().map(|r| format!(" ({r})")).unwrap_or_default(), if *in_flight { " during the call; it was not retried (the tool may have run)" } else { "" }, if stderr_tail.is_empty() { String::new() } else { format!(" — server log: {}", stderr_tail.join(" | ")) })]
    ConnectionLost {
        server: String,
        in_flight: bool,
        reason: Option<String>,
        stderr_tail: Vec<String>,
    },
    #[error("MCP server error {code}: {message}")]
    Server { code: i32, message: String },
    #[error("the MCP request was cancelled{}", .0.as_deref().map(|r| format!(": {r}")).unwrap_or_default())]
    Cancelled(Option<String>),
    #[error(
        "the server needs `{0}` input, which Bricks does not provide (capability not declared)"
    )]
    InputNotSupported(String),
    #[error("the server still needed more input after {0} round(s) (input_required)")]
    RoundsExceeded(usize),
    #[error("malformed or unexpected MCP response: {0}")]
    Protocol(String),
    #[error("no MCP server '{server}' has a tool '{tool}'")]
    UnknownTool { server: String, tool: String },
    #[error("the MCP connections were closed")]
    Closed,
}

impl From<McpError> for bricks_types::BricksError {
    fn from(e: McpError) -> Self {
        bricks_types::BricksError::Mcp(e.to_string())
    }
}

/// Connection state of a configured server.
#[derive(Debug, Clone, PartialEq)]
pub enum McpServerStatus {
    Connected,
    AuthRequired,
    Error(String),
    Disconnected,
}

/// The MCP servers of an agent.
pub struct McpManager {
    configs: Vec<McpServerConfig>,
    default_path: Option<std::ffi::OsString>,
    auth: Option<Arc<auth::McpAuthStore>>,
    clients: tokio::sync::RwLock<HashMap<String, Arc<McpClient>>>,
    errors: parking_lot::Mutex<HashMap<String, String>>,
    auth_required: parking_lot::Mutex<HashSet<String>>,
    /// Closed for good ([`Self::close`]): no connection is re-opened.
    closed: std::sync::atomic::AtomicBool,
    /// Connections re-opened: a new connection brings its own tool list.
    reconnects: std::sync::atomic::AtomicU64,
}

impl McpManager {
    /// Connect to every server, concurrently, each within its own connect
    /// timeout. A server that fails is reported in [`Self::statuses`]; the
    /// others are usable.
    pub async fn connect(configs: &[McpServerConfig]) -> Self {
        Self::connect_with_options(configs, None, None).await
    }

    /// Like [`Self::connect`], supplying a default `PATH` for stdio servers
    /// that do not explicitly set `PATH` in `config.env` (also retained across
    /// reconnects).
    pub async fn connect_with_path(
        configs: &[McpServerConfig],
        default_path: Option<std::ffi::OsString>,
    ) -> Self {
        Self::connect_with_options(configs, default_path, None).await
    }

    /// Like [`Self::connect_with_path`], also supplying an optional shared
    /// [`auth::McpAuthStore`] for Streamable HTTP servers without an explicit
    /// `Authorization` header (retained across reconnects).
    pub async fn connect_with_options(
        configs: &[McpServerConfig],
        default_path: Option<std::ffi::OsString>,
        auth: Option<Arc<auth::McpAuthStore>>,
    ) -> Self {
        let results = futures::future::join_all(configs.iter().map(|c| {
            McpClient::connect_with_options(c.clone(), default_path.clone(), auth.clone())
        }))
        .await;
        let mut clients = HashMap::new();
        let mut errors = HashMap::new();
        let mut auth_required = HashSet::new();
        for (c, r) in configs.iter().zip(results) {
            match r {
                Ok(client) => {
                    clients.insert(c.name.clone(), Arc::new(client));
                }
                Err(McpError::AuthRequired { .. }) => {
                    tracing::info!(server = %c.name, "MCP server requires sign-in");
                    auth_required.insert(c.name.clone());
                }
                Err(e) => {
                    tracing::warn!(server = %c.name, error = %e, "MCP server not connected");
                    errors.insert(c.name.clone(), e.to_string());
                }
            }
        }
        Self {
            configs: configs.to_vec(),
            default_path,
            auth,
            clients: tokio::sync::RwLock::new(clients),
            errors: parking_lot::Mutex::new(errors),
            auth_required: parking_lot::Mutex::new(auth_required),
            closed: Default::default(),
            reconnects: Default::default(),
        }
    }

    /// A manager over already connected clients (custom transports, tests).
    pub fn from_clients(clients: Vec<McpClient>) -> Self {
        Self {
            configs: clients.iter().map(|c| c.config.clone()).collect(),
            default_path: None,
            auth: None,
            clients: tokio::sync::RwLock::new(
                clients
                    .into_iter()
                    .map(|c| (c.config.name.clone(), Arc::new(c)))
                    .collect(),
            ),
            errors: parking_lot::Mutex::new(HashMap::new()),
            auth_required: parking_lot::Mutex::new(HashSet::new()),
            closed: Default::default(),
            reconnects: Default::default(),
        }
    }

    /// `(server, tool)` for every tool of every connected server, in a
    /// stable order.
    pub async fn tools(&self) -> Vec<(String, McpToolDef)> {
        let clients = self.clients.read().await;
        let mut names: Vec<&String> = clients.keys().collect();
        names.sort();
        names
            .into_iter()
            .flat_map(|n| clients[n].tools().into_iter().map(move |t| (n.clone(), t)))
            .collect()
    }

    /// Re-reads the tool list of every server that announced a change
    /// (`notifications/tools/list_changed`). Returns whether any list was
    /// re-read; a server that fails to answer keeps its former list.
    pub async fn refresh_changed(&self) -> bool {
        let clients: Vec<Arc<McpClient>> = self.clients.read().await.values().cloned().collect();
        let mut refreshed = false;
        for client in clients {
            if client.tools_changed() && client.refresh_tools().await.is_ok() {
                refreshed = true;
            }
        }
        refreshed
    }

    /// Changes whenever any server's tool list may have changed (re-read,
    /// or a connection re-opened): consumers compare it with the value they
    /// last saw, whoever did the re-reading.
    pub async fn tools_generation(&self) -> u64 {
        let clients = self.clients.read().await;
        let read: u64 = clients
            .values()
            .map(|c| c.tools_generation())
            .fold(0, u64::wrapping_add);
        read.wrapping_add(
            self.reconnects
                .load(std::sync::atomic::Ordering::SeqCst)
                .wrapping_mul(1 << 32),
        )
    }

    pub async fn tool_definitions(&self) -> Vec<ToolDefinition> {
        self.tools()
            .await
            .iter()
            .map(|(_, t)| ToolDefinition::from(t))
            .collect()
    }

    pub async fn client(&self, server: &str) -> Option<Arc<McpClient>> {
        self.clients.read().await.get(server).cloned()
    }

    /// Call `tool` on `server`. A connection found closed is re-opened once
    /// before the call; a call interrupted by a lost connection is never
    /// replayed.
    pub async fn call(
        &self,
        server: &str,
        tool: &str,
        arguments: Option<serde_json::Value>,
        progress: Option<ProgressFn>,
    ) -> Result<McpCallResult, McpError> {
        let client = self.live_client(server).await?;
        if client.tools_changed() {
            let _ = client.refresh_tools().await;
        }
        if !client.tools().iter().any(|t| t.name == tool) {
            return Err(McpError::UnknownTool {
                server: server.into(),
                tool: tool.into(),
            });
        }
        client.call_tool(tool, arguments, progress).await
    }

    async fn live_client(&self, server: &str) -> Result<Arc<McpClient>, McpError> {
        if self.is_closed() {
            return Err(McpError::Closed);
        }
        let existing = self.clients.read().await.get(server).cloned();
        match existing {
            Some(c) if !c.is_closed() => Ok(c),
            _ => {
                let config = self
                    .configs
                    .iter()
                    .find(|c| c.name == server)
                    .cloned()
                    .ok_or_else(|| McpError::Config(format!("no MCP server named '{server}'")))?;
                let fresh = Arc::new(
                    McpClient::connect_with_options(
                        config,
                        self.default_path.clone(),
                        self.auth.clone(),
                    )
                    .await
                    .inspect_err(|e| match e {
                        McpError::AuthRequired { .. } => {
                            self.auth_required.lock().insert(server.to_string());
                            self.errors.lock().remove(server);
                        }
                        _ => {
                            self.auth_required.lock().remove(server);
                            self.errors.lock().insert(server.to_string(), e.to_string());
                        }
                    })?,
                );
                self.auth_required.lock().remove(server);
                self.errors.lock().remove(server);
                self.reconnects
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                self.clients
                    .write()
                    .await
                    .insert(server.to_string(), fresh.clone());
                Ok(fresh)
            }
        }
    }

    /// Call a tool by its bare name, on the first server that has it (the
    /// former API; prefer [`Self::call`]).
    pub async fn call_tool(
        &self,
        tool_name: &str,
        arguments: Option<serde_json::Value>,
    ) -> Result<McpCallResult, McpError> {
        let server = self
            .tools()
            .await
            .into_iter()
            .find(|(_, t)| t.name == tool_name)
            .map(|(s, _)| s)
            .ok_or_else(|| McpError::UnknownTool {
                server: "*".into(),
                tool: tool_name.into(),
            })?;
        self.call(&server, tool_name, arguments, None).await
    }

    pub async fn statuses(&self) -> HashMap<String, McpServerStatus> {
        let clients = self.clients.read().await;
        let errors = self.errors.lock();
        let auth_required = self.auth_required.lock();
        self.configs
            .iter()
            .map(|c| {
                let status = if auth_required.contains(&c.name) {
                    McpServerStatus::AuthRequired
                } else {
                    match (clients.get(&c.name), errors.get(&c.name)) {
                        (_, Some(e)) => McpServerStatus::Error(e.clone()),
                        (Some(cl), None) if cl.is_closed() => McpServerStatus::Disconnected,
                        (Some(_), None) => McpServerStatus::Connected,
                        (None, None) => McpServerStatus::Disconnected,
                    }
                };
                (c.name.clone(), status)
            })
            .collect()
    }

    pub async fn infos(&self) -> Vec<ServerInfo> {
        let clients = self.clients.read().await;
        let mut v: Vec<ServerInfo> = clients.values().map(|c| c.info().clone()).collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    }

    /// `(server, instructions)` for every connected server whose handshake
    /// announced non-empty instructions, sorted by server name.
    pub async fn instructions(&self) -> Vec<(String, String)> {
        let clients = self.clients.read().await;
        let mut v: Vec<(String, String)> = clients
            .iter()
            .filter_map(|(name, client)| {
                client
                    .info()
                    .instructions
                    .as_ref()
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| (name.clone(), s.clone()))
            })
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }

    pub fn configs(&self) -> &[McpServerConfig] {
        &self.configs
    }

    /// Whether [`Self::close`] was called.
    pub fn is_closed(&self) -> bool {
        self.closed.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Close every connection, for good: a later call fails with
    /// [`McpError::Closed`] instead of re-opening one.
    pub async fn close(&self) {
        self.closed.store(true, std::sync::atomic::Ordering::SeqCst);
        let clients: Vec<Arc<McpClient>> =
            self.clients.write().await.drain().map(|(_, c)| c).collect();
        for c in clients {
            c.close().await;
        }
    }
}
