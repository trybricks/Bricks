//! Client for the official MCP Registry (`https://registry.modelcontextprotocol.io/v0/servers`).

use crate::ExtensionError;
use crate::model::{AuthRequirement, EnvKeySpec, ExtensionKind, McpTransportSpec, SearchHit};
use serde::Deserialize;
use std::collections::HashSet;
use std::time::Duration;

/// Default base URL for the official MCP Registry v0 API.
pub const DEFAULT_REGISTRY_BASE: &str = "https://registry.modelcontextprotocol.io";

/// Maximum HTTP response body read from the registry (2 MiB).
pub const MAX_REGISTRY_BYTES: usize = 2 * 1024 * 1024;

const REGISTRY_TIMEOUT: Duration = Duration::from_secs(10);

/// Read a `reqwest::Response` body up to `max_bytes`, failing immediately if exceeded.
pub(crate) async fn read_bounded_bytes(
    mut response: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, ExtensionError> {
    if let Some(len) = response.content_length()
        && len > max_bytes as u64
    {
        return Err(ExtensionError::SizeLimit(format!(
            "response size ({len} bytes) exceeds limit ({max_bytes} bytes)"
        )));
    }
    let mut buf = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| ExtensionError::Network(e.to_string()))?
    {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(ExtensionError::SizeLimit(format!(
                "response body exceeds limit ({max_bytes} bytes)"
            )));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

/// Resolved server definition returned by [`RegistryClient::fetch`].
#[derive(Debug, Clone)]
pub struct RegistryServerRecord {
    pub name: String,
    pub title: Option<String>,
    pub description: String,
    pub publisher: String,
    pub version: Option<String>,
    pub transport: McpTransportSpec,
    pub auth: AuthRequirement,
}

#[derive(Debug, Deserialize)]
struct RegistryListResponse {
    #[serde(default)]
    servers: Vec<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct RegistryEnvelope {
    server: RegistryServer,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RegistryServer {
    name: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    remotes: Vec<RegistryRemote>,
    #[serde(default)]
    packages: Vec<RegistryPackage>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RegistryRemote {
    #[serde(rename = "type")]
    remote_type: String,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    headers: Vec<RegistryKeyValue>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RegistryPackage {
    #[serde(default)]
    registry_type: Option<String>,
    #[serde(default)]
    identifier: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    package_arguments: Vec<RegistryArgument>,
    #[serde(default)]
    environment_variables: Vec<RegistryKeyValue>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RegistryArgument {
    #[serde(default, rename = "type")]
    arg_type: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    value: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RegistryKeyValue {
    name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    value: Option<String>,
    #[serde(default)]
    is_required: bool,
    #[serde(default)]
    is_secret: bool,
}

/// HTTP client for querying the official MCP Registry v0 API.
#[derive(Debug, Clone)]
pub struct RegistryClient {
    base_url: String,
    http: reqwest::Client,
}

impl RegistryClient {
    pub fn new() -> Result<Self, ExtensionError> {
        Self::with_base_url(DEFAULT_REGISTRY_BASE)
    }

    pub fn with_base_url(base_url: impl Into<String>) -> Result<Self, ExtensionError> {
        let http = bricks_types::http::client_builder()
            .timeout(REGISTRY_TIMEOUT)
            .user_agent("bricks-extensions")
            .build()
            .map_err(|e| ExtensionError::Network(e.to_string()))?;
        Ok(Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            http,
        })
    }

    /// Search the registry for MCP servers matching `query`.
    /// Malformed or duplicate entries are skipped cleanly.
    pub async fn search(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SearchHit>, ExtensionError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut url = url::Url::parse(&format!("{}/v0/servers", self.base_url))
            .map_err(|e| ExtensionError::Network(e.to_string()))?;
        {
            let mut pairs = url.query_pairs_mut();
            let trimmed = query.trim();
            if !trimmed.is_empty() {
                pairs.append_pair("search", trimmed);
            }
            pairs.append_pair("limit", &limit.min(100).to_string());
        }

        let response = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|e| ExtensionError::Network(e.to_string()))?;
        if !response.status().is_success() {
            return Err(ExtensionError::Network(format!(
                "MCP registry returned HTTP {}",
                response.status()
            )));
        }

        let bytes = read_bounded_bytes(response, MAX_REGISTRY_BYTES).await?;
        let parsed: RegistryListResponse = serde_json::from_slice(&bytes)
            .map_err(|e| ExtensionError::Network(format!("invalid registry response: {e}")))?;

        let mut seen = HashSet::new();
        let mut hits = Vec::new();
        for raw in parsed.servers {
            let Ok(server) = decode_server_entry(raw) else {
                continue;
            };
            if server.name.trim().is_empty() || !server.name.contains('/') {
                continue;
            }
            if !seen.insert(server.name.clone()) {
                continue;
            }
            let auth = infer_auth(&server);
            let display_name = server
                .title
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| {
                    server
                        .name
                        .rsplit('/')
                        .next()
                        .unwrap_or(&server.name)
                        .to_string()
                });
            hits.push(SearchHit {
                reference: format!("registry:{}", server.name),
                name: display_name,
                publisher: publisher_from_name(&server.name),
                description: server.description.unwrap_or_default(),
                kind: ExtensionKind::Mcp,
                checked: false,
                installed: false,
                auth,
            });
            if hits.len() >= limit {
                break;
            }
        }
        Ok(hits)
    }

    /// Fetch the exact latest server definition for `registry:<name>`.
    pub async fn fetch(&self, name: &str) -> Result<RegistryServerRecord, ExtensionError> {
        let mut url = url::Url::parse(&format!("{}/v0/servers", self.base_url))
            .map_err(|e| ExtensionError::Network(e.to_string()))?;
        url.query_pairs_mut()
            .append_pair("search", name)
            .append_pair("limit", "25");

        let response = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|e| ExtensionError::Network(e.to_string()))?;
        if !response.status().is_success() {
            return Err(ExtensionError::Network(format!(
                "MCP registry returned HTTP {}",
                response.status()
            )));
        }

        let bytes = read_bounded_bytes(response, MAX_REGISTRY_BYTES).await?;
        let parsed: RegistryListResponse = serde_json::from_slice(&bytes)
            .map_err(|e| ExtensionError::Network(format!("invalid registry response: {e}")))?;

        let mut matched: Option<RegistryServer> = None;
        for raw in parsed.servers {
            let Ok(server) = decode_server_entry(raw) else {
                continue;
            };
            if server.name == name {
                matched = Some(server);
                break;
            }
        }

        let server = matched.ok_or_else(|| {
            ExtensionError::NotFound(format!("registry server `{name}` was not found"))
        })?;

        let has_npx = which::which("npx").is_ok();
        server_to_record(server, has_npx)
    }
}

fn decode_server_entry(raw: serde_json::Value) -> Result<RegistryServer, serde_json::Error> {
    let envelope: RegistryEnvelope = serde_json::from_value(raw)?;
    Ok(envelope.server)
}

fn publisher_from_name(name: &str) -> String {
    let ns = name.split('/').next().unwrap_or(name);
    if let Some(gh_owner) = ns.strip_prefix("io.github.")
        && !gh_owner.is_empty()
    {
        return gh_owner.to_string();
    }
    ns.to_string()
}

fn infer_auth(server: &RegistryServer) -> AuthRequirement {
    for remote in &server.remotes {
        if !is_streamable_http(&remote.remote_type) {
            continue;
        }
        if let Some(header) = remote
            .headers
            .iter()
            .find(|h| h.is_secret || h.name.eq_ignore_ascii_case("authorization"))
        {
            let scheme = if header.name.eq_ignore_ascii_case("authorization")
                || header
                    .value
                    .as_deref()
                    .is_some_and(|v| v.to_ascii_lowercase().starts_with("bearer "))
            {
                Some("Bearer".to_string())
            } else {
                None
            };
            let label = header
                .description
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| header.name.clone());
            return AuthRequirement::ApiKey {
                header: header.name.clone(),
                scheme,
                label,
                optional: !header.is_required,
            };
        }
    }
    AuthRequirement::None
}

fn is_streamable_http(remote_type: &str) -> bool {
    matches!(
        remote_type.to_ascii_lowercase().as_str(),
        "streamable-http" | "http"
    )
}

fn server_to_record(
    server: RegistryServer,
    has_npx: bool,
) -> Result<RegistryServerRecord, ExtensionError> {
    let auth = infer_auth(&server);
    let (transport, version) = select_transport_with(&server, has_npx)?;
    let publisher = publisher_from_name(&server.name);
    Ok(RegistryServerRecord {
        name: server.name,
        title: server.title,
        description: server.description.unwrap_or_default(),
        publisher,
        version,
        transport,
        auth,
    })
}

/// Apply Bricks transport selection rules to a registry server entry.
fn select_transport_with(
    server: &RegistryServer,
    has_npx: bool,
) -> Result<(McpTransportSpec, Option<String>), ExtensionError> {
    // 1. Prefer Streamable HTTP remote.
    for remote in &server.remotes {
        if is_streamable_http(&remote.remote_type) {
            let Some(raw_url) = remote
                .url
                .as_deref()
                .map(str::trim)
                .filter(|u| !u.is_empty())
            else {
                continue;
            };
            let parsed = url::Url::parse(raw_url).map_err(|e| {
                ExtensionError::Unsupported(format!("invalid remote URL `{raw_url}`: {e}"))
            })?;
            if !matches!(parsed.scheme(), "http" | "https") {
                return Err(ExtensionError::Unsupported(format!(
                    "unsupported remote URL scheme `{}`",
                    parsed.scheme()
                )));
            }
            return Ok((
                McpTransportSpec::Http {
                    url: raw_url.to_string(),
                },
                server.version.clone(),
            ));
        }
    }

    // 2. Fallback to pinned npm package when npx is available.
    let mut saw_npm = false;
    let mut saw_npm_unpinned = false;
    let mut saw_unsupported_pkg = false;

    for pkg in &server.packages {
        let reg_type = pkg
            .registry_type
            .as_deref()
            .unwrap_or("")
            .to_ascii_lowercase();
        match reg_type.as_str() {
            "npm" => {
                saw_npm = true;
                let identifier = pkg
                    .identifier
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let version = pkg
                    .version
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("latest"));

                let (Some(package), Some(ver)) = (identifier, version) else {
                    saw_npm_unpinned = true;
                    continue;
                };
                if !has_npx {
                    return Err(ExtensionError::Unsupported(
                        "npm package requires `npx`, which was not found on PATH".into(),
                    ));
                }

                let mut args = Vec::new();
                for arg in &pkg.package_arguments {
                    if let Some(val) = arg.value.as_deref().filter(|v| !v.is_empty()) {
                        if arg.arg_type.as_deref() == Some("named")
                            && let Some(flag) = arg.name.as_deref().filter(|n| !n.is_empty())
                        {
                            args.push(flag.to_string());
                        }
                        args.push(val.to_string());
                    }
                }
                let env_keys = pkg
                    .environment_variables
                    .iter()
                    .map(|ev| EnvKeySpec {
                        name: ev.name.clone(),
                        description: ev.description.clone(),
                        required: ev.is_required,
                        secret: ev.is_secret,
                    })
                    .collect();

                return Ok((
                    McpTransportSpec::Npm {
                        package: package.to_string(),
                        version: ver.to_string(),
                        args,
                        env_keys,
                    },
                    Some(ver.to_string()),
                ));
            }
            "pypi" | "docker" | "oci" | "mcpb" => {
                saw_unsupported_pkg = true;
            }
            _ => {}
        }
    }

    if saw_npm && saw_npm_unpinned {
        return Err(ExtensionError::Unsupported(
            "npm package does not specify an exact pinned version".into(),
        ));
    }

    if saw_unsupported_pkg {
        return Err(ExtensionError::Unsupported(
            "Python/Docker/MCPB packages are not supported yet".into(),
        ));
    }

    // 3. Reject deprecated SSE-only remotes clearly.
    if server
        .remotes
        .iter()
        .any(|r| r.remote_type.eq_ignore_ascii_case("sse"))
    {
        return Err(ExtensionError::Unsupported(
            "deprecated SSE transport is not supported; server must provide Streamable HTTP or a pinned npm package".into(),
        ));
    }

    Err(ExtensionError::Unsupported(
        "server does not expose a supported Streamable HTTP or pinned npm transport".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn spawn_mock_server(body: String, status: &'static str) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let body = body.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = socket.read(&mut buf).await;
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                });
            }
        });
        format!("http://{addr}")
    }

    #[test]
    fn transport_selection_prefers_http_over_npm_and_sse() {
        let server: RegistryServer = serde_json::from_value(json!({
            "name": "io.github.acme/both",
            "version": "2.1.0",
            "remotes": [
                { "type": "sse", "url": "https://old.example.com/sse" },
                { "type": "streamable-http", "url": "https://mcp.example.com/mcp" }
            ],
            "packages": [
                { "registryType": "npm", "identifier": "@acme/mcp", "version": "2.1.0" }
            ]
        }))
        .unwrap();

        let (transport, ver) = select_transport_with(&server, true).unwrap();
        assert_eq!(
            transport,
            McpTransportSpec::Http {
                url: "https://mcp.example.com/mcp".into()
            }
        );
        assert_eq!(ver.as_deref(), Some("2.1.0"));
    }

    #[test]
    fn transport_selection_falls_back_to_pinned_npm_when_npx_available() {
        let server: RegistryServer = serde_json::from_value(json!({
            "name": "io.github.acme/local",
            "version": "1.0.0",
            "packages": [
                {
                    "registryType": "npm",
                    "identifier": "@acme/local-mcp",
                    "version": "1.4.2",
                    "packageArguments": [
                        { "type": "named", "name": "--mode", "value": "ro" }
                    ],
                    "environmentVariables": [
                        { "name": "ACME_KEY", "isRequired": true, "isSecret": true }
                    ]
                }
            ]
        }))
        .unwrap();

        let (transport, ver) = select_transport_with(&server, true).unwrap();
        assert_eq!(ver.as_deref(), Some("1.4.2"));
        match transport {
            McpTransportSpec::Npm {
                package,
                version,
                args,
                env_keys,
            } => {
                assert_eq!(package, "@acme/local-mcp");
                assert_eq!(version, "1.4.2");
                assert_eq!(args, vec!["--mode", "ro"]);
                assert_eq!(env_keys.len(), 1);
                assert_eq!(env_keys[0].name, "ACME_KEY");
            }
            other => panic!("expected npm, got {other:?}"),
        }

        // Without npx, returns unsupported cleanly.
        assert!(matches!(
            select_transport_with(&server, false),
            Err(ExtensionError::Unsupported(_))
        ));
    }

    #[test]
    fn transport_selection_rejects_python_docker_mcpb_and_sse() {
        for reg_type in ["pypi", "docker", "oci", "mcpb"] {
            let server: RegistryServer = serde_json::from_value(json!({
                "name": "io.github.acme/unsup",
                "packages": [
                    { "registryType": reg_type, "identifier": "acme-srv", "version": "1.0.0" }
                ]
            }))
            .unwrap();
            let err = select_transport_with(&server, true).unwrap_err();
            assert!(
                matches!(err, ExtensionError::Unsupported(ref m) if m.contains("Python/Docker/MCPB")),
                "unexpected error for {reg_type}: {err:?}"
            );
        }

        let sse_only: RegistryServer = serde_json::from_value(json!({
            "name": "io.github.acme/legacy",
            "remotes": [
                { "type": "sse", "url": "https://legacy.example.com/sse" }
            ]
        }))
        .unwrap();
        let err = select_transport_with(&sse_only, true).unwrap_err();
        assert!(
            matches!(err, ExtensionError::Unsupported(ref m) if m.contains("SSE")),
            "unexpected error: {err:?}"
        );
    }

    #[tokio::test]
    async fn search_skips_duplicates_and_malformed_entries() {
        let payload = json!({
            "servers": [
                {
                    "server": {
                        "name": "io.github.upstash/context7",
                        "title": "Context7",
                        "description": "Docs lookup",
                        "version": "1.0.0",
                        "remotes": [
                            { "type": "streamable-http", "url": "https://mcp.context7.com/mcp" }
                        ]
                    }
                },
                {
                    "server": {
                        "name": "io.github.upstash/context7",
                        "title": "Context7 Dup",
                        "description": "Duplicate"
                    }
                },
                { "broken": true },
                {
                    "server": {
                        "name": "no-slash",
                        "description": "Malformed name"
                    }
                }
            ]
        })
        .to_string();

        let base = spawn_mock_server(payload, "200 OK").await;
        let client = RegistryClient::with_base_url(base).unwrap();
        let hits = client.search("context7", 10).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].reference, "registry:io.github.upstash/context7");
        assert_eq!(hits[0].publisher, "upstash");
        assert!(!hits[0].checked);
    }

    #[tokio::test]
    async fn fetch_returns_exact_server_and_infers_secret_header_auth() {
        let payload = json!({
            "servers": [
                {
                    "server": {
                        "name": "com.example/widgets",
                        "title": "Widgets",
                        "description": "Widget API",
                        "version": "3.2.1",
                        "remotes": [
                            {
                                "type": "streamable-http",
                                "url": "https://widgets.example.com/mcp",
                                "headers": [
                                    {
                                        "name": "Authorization",
                                        "description": "Widgets token",
                                        "isRequired": true,
                                        "isSecret": true
                                    }
                                ]
                            }
                        ]
                    }
                }
            ]
        })
        .to_string();

        let base = spawn_mock_server(payload, "200 OK").await;
        let client = RegistryClient::with_base_url(base).unwrap();
        let rec = client.fetch("com.example/widgets").await.unwrap();
        assert_eq!(rec.name, "com.example/widgets");
        assert_eq!(rec.version.as_deref(), Some("3.2.1"));
        assert_eq!(
            rec.transport,
            McpTransportSpec::Http {
                url: "https://widgets.example.com/mcp".into()
            }
        );
        match rec.auth {
            AuthRequirement::ApiKey {
                header,
                scheme,
                label,
                optional,
            } => {
                assert_eq!(header, "Authorization");
                assert_eq!(scheme.as_deref(), Some("Bearer"));
                assert_eq!(label, "Widgets token");
                assert!(!optional);
            }
            other => panic!("unexpected auth: {other:?}"),
        }
    }
}
