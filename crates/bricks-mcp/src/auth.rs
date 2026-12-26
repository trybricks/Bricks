//! OAuth 2.1 sign-in, persistent credential storage (`auth.json`), and shared
//! token-refresh coordination for remote Streamable HTTP MCP servers.
//!
//! Credentials live in `<home>/auth.json` (mode `0600` on Unix, atomic writes,
//! never overwriting corrupt files or symlinks), keyed by normalized service
//! URL rather than server name so two servers pointing at the same service
//! share one sign-in. Cross-process refresh serialization uses a sidecar
//! `<home>/auth.lock` via `std::fs::File::lock()`, while `load` and `save`
//! use only a short-lived in-process mutex so they never reacquire the refresh
//! lock.

use crate::McpError;
use async_trait::async_trait;
use futures::StreamExt;
use http::{HeaderName, HeaderValue};
use rmcp::model::ClientJsonRpcMessage;
use rmcp::transport::auth::{
    AuthError, AuthorizationManager, AuthorizationMetadata, CredentialRefreshGuard,
    CredentialStore, OAuthHttpClient, OAuthHttpClientError, OAuthHttpClientFuture,
    OAuthHttpRedirectPolicy, OAuthHttpRequest, OAuthTokenResponse, StoredCredentials,
};
use rmcp::transport::streamable_http_client::{
    StreamableHttpClient, StreamableHttpError, StreamableHttpPostResponse,
    StreamableHttpResponseLimits,
};
use serde::{Deserialize, Serialize};
use sse_stream::{Error as SseError, Sse};
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;
use url::Url;

const AUTH_FILE_NAME: &str = "auth.json";
const LOCK_FILE_NAME: &str = "auth.lock";
const AUTH_FILE_VERSION: u32 = 1;
const OAUTH_HTTP_TIMEOUT: Duration = Duration::from_secs(30);
const REVOCATION_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_OAUTH_BODY_BYTES: usize = 1024 * 1024;
const MAX_OAUTH_REDIRECTS: usize = 10;
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_CALLBACK_REQUEST_BYTES: usize = 16 * 1024;
const CALLBACK_READ_TIMEOUT: Duration = Duration::from_secs(5);
const CALLBACK_PATH: &str = "/callback";

// ─── URL normalization & redaction ───────────────────────────────────────────

/// Normalize an MCP service URL into a canonical cache/storage key:
/// lowercase scheme and host, default port omitted, query/fragment/userinfo
/// stripped, trailing slashes trimmed.
pub fn normalize_service_url(url: &str) -> String {
    let trimmed = url.trim();
    let Ok(parsed) = Url::parse(trimmed) else {
        return trimmed.trim_end_matches('/').to_string();
    };
    let Some(host) = parsed.host_str() else {
        return trimmed.trim_end_matches('/').to_string();
    };
    let scheme = parsed.scheme().to_ascii_lowercase();
    let host_lower = host.to_ascii_lowercase();
    let port_part = match parsed.port() {
        Some(p) => format!(":{p}"),
        None => String::new(),
    };
    let path = parsed.path().trim_end_matches('/');
    format!("{scheme}://{host_lower}{port_part}{path}")
}

/// Best-effort redaction of OAuth tokens, bearer values, authorization codes,
/// and client secrets from error/log text.
pub fn redact_secrets(text: &str) -> String {
    let mut out = redact_bearer(text);
    for key in ["access_token", "refresh_token", "client_secret", "id_token"] {
        out = redact_json_field(&out, key);
    }
    for key in [
        "access_token",
        "refresh_token",
        "client_secret",
        "id_token",
        "code",
    ] {
        out = redact_kv_param(&out, key);
    }
    out
}

fn redact_bearer(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let needle = "bearer ";
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0;
    while let Some(rel) = lower[cursor..].find(needle) {
        let start = cursor + rel;
        let val_start = start + needle.len();
        out.push_str(&input[cursor..val_start]);
        let rest = &input[val_start..];
        let val_len = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | ')'))
            .unwrap_or(rest.len());
        if val_len > 0 {
            out.push_str("[REDACTED]");
        }
        cursor = val_start + val_len;
    }
    out.push_str(&input[cursor..]);
    out
}

fn redact_json_field(input: &str, key: &str) -> String {
    let pattern = format!("\"{key}\"");
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0;
    while let Some(rel) = input[cursor..].find(&pattern) {
        let start = cursor + rel;
        let after_key = start + pattern.len();
        out.push_str(&input[cursor..after_key]);
        let rest = &input[after_key..];
        let ws1: usize = rest.bytes().take_while(|b| b.is_ascii_whitespace()).count();
        if !rest[ws1..].starts_with(':') {
            cursor = after_key;
            continue;
        }
        let after_colon = ws1 + 1;
        let ws2: usize = rest[after_colon..]
            .bytes()
            .take_while(|b| b.is_ascii_whitespace())
            .count();
        let val_start = after_colon + ws2;
        if let Some(quoted) = rest[val_start..].strip_prefix('"')
            && let Some(end_quote) = find_unescaped_quote(quoted)
        {
            out.push_str(&rest[..val_start + 1]);
            out.push_str("[REDACTED]\"");
            cursor = after_key + val_start + 1 + end_quote + 1;
            continue;
        }
        cursor = after_key;
    }
    out.push_str(&input[cursor..]);
    out
}

fn find_unescaped_quote(s: &str) -> Option<usize> {
    let mut escaped = false;
    for (i, b) in s.bytes().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        if b == b'\\' {
            escaped = true;
        } else if b == b'"' {
            return Some(i);
        }
    }
    None
}

fn redact_kv_param(input: &str, key: &str) -> String {
    let pattern = format!("{key}=");
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0;
    while let Some(rel) = input[cursor..].find(&pattern) {
        let start = cursor + rel;
        // Avoid matching inside a longer identifier like `my_code=`.
        if start > 0 {
            let prev = input.as_bytes()[start - 1];
            if prev.is_ascii_alphanumeric() || prev == b'_' {
                let end = start + pattern.len();
                out.push_str(&input[cursor..end]);
                cursor = end;
                continue;
            }
        }
        let val_start = start + pattern.len();
        out.push_str(&input[cursor..val_start]);
        let rest = &input[val_start..];
        let val_len = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '&' | '#' | '"' | '\'' | ')' | ','))
            .unwrap_or(rest.len());
        if val_len > 0 {
            out.push_str("[REDACTED]");
        }
        cursor = val_start + val_len;
    }
    out.push_str(&input[cursor..]);
    out
}

// ─── Global registries ───────────────────────────────────────────────────────

type ManagerKey = (PathBuf, String);
type ManagerMap = HashMap<ManagerKey, Weak<AsyncMutex<AuthorizationManager>>>;

fn canonical_path_key(path: &Path) -> PathBuf {
    if let Ok(c) = std::fs::canonicalize(path) {
        return c;
    }
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
        && let Ok(cp) = std::fs::canonicalize(parent)
    {
        return cp.join(name);
    }
    path.to_path_buf()
}

fn io_lock_for(auth_path: &Path) -> Arc<parking_lot::Mutex<()>> {
    static IO_LOCKS: OnceLock<parking_lot::Mutex<HashMap<PathBuf, Arc<parking_lot::Mutex<()>>>>> =
        OnceLock::new();
    let key = canonical_path_key(auth_path);
    let map = IO_LOCKS.get_or_init(|| parking_lot::Mutex::new(HashMap::new()));
    map.lock()
        .entry(key)
        .or_insert_with(|| Arc::new(parking_lot::Mutex::new(())))
        .clone()
}

fn manager_registry() -> &'static parking_lot::Mutex<ManagerMap> {
    static MANAGERS: OnceLock<parking_lot::Mutex<ManagerMap>> = OnceLock::new();
    MANAGERS.get_or_init(|| parking_lot::Mutex::new(HashMap::new()))
}

// ─── On-disk format (`auth.json`) ────────────────────────────────────────────

#[derive(Serialize, Deserialize)]
struct AuthFile {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    entries: BTreeMap<String, StoredAuthEntry>,
}

fn default_version() -> u32 {
    AUTH_FILE_VERSION
}

impl Default for AuthFile {
    fn default() -> Self {
        Self {
            version: AUTH_FILE_VERSION,
            entries: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct StoredAuthEntry {
    credentials: StoredCredentials,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_secret: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    revocation_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    authorization_server_issuer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    token_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    authorization_endpoint: Option<String>,
}

impl std::fmt::Debug for StoredAuthEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredAuthEntry")
            .field("credentials", &self.credentials)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .field("revocation_endpoint", &self.revocation_endpoint)
            .field(
                "authorization_server_issuer",
                &self.authorization_server_issuer,
            )
            .field("token_endpoint", &self.token_endpoint)
            .field("authorization_endpoint", &self.authorization_endpoint)
            .finish()
    }
}

#[derive(Clone, Default)]
struct AuthMetadataHint {
    client_secret: Option<String>,
    revocation_endpoint: Option<String>,
    authorization_server_issuer: Option<String>,
    token_endpoint: Option<String>,
    authorization_endpoint: Option<String>,
}

impl AuthMetadataHint {
    fn from_metadata(meta: &AuthorizationMetadata) -> Self {
        let revocation_endpoint = meta
            .additional_fields
            .get("revocation_endpoint")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        Self {
            client_secret: None,
            revocation_endpoint,
            authorization_server_issuer: meta.issuer.clone(),
            token_endpoint: Some(meta.token_endpoint.clone()),
            authorization_endpoint: Some(meta.authorization_endpoint.clone()),
        }
    }

    fn from_entry(entry: &StoredAuthEntry) -> Self {
        Self {
            client_secret: entry.client_secret.clone(),
            revocation_endpoint: entry.revocation_endpoint.clone(),
            authorization_server_issuer: entry.authorization_server_issuer.clone(),
            token_endpoint: entry.token_endpoint.clone(),
            authorization_endpoint: entry.authorization_endpoint.clone(),
        }
    }
}

fn ensure_not_symlink(path: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            Err(format!("{}: refusing to follow symlink", path.display()))
        }
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn read_auth_file_unlocked(path: &Path) -> Result<AuthFile, String> {
    ensure_not_symlink(path)?;
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str::<AuthFile>(&text)
            .map_err(|e| format!("{}: corrupt auth.json ({e})", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(AuthFile::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn unique_tmp_path(dir: &Path, name: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    dir.join(format!(
        ".{name}.{}.{nanos:x}.{}.tmp",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ))
}

fn write_auth_file_unlocked(path: &Path, file: &AuthFile) -> Result<(), String> {
    ensure_not_symlink(path)?;
    let dir = path
        .parent()
        .ok_or_else(|| format!("{}: no parent directory", path.display()))?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(AUTH_FILE_NAME);
    let tmp = unique_tmp_path(dir, name);
    let payload = serde_json::to_vec_pretty(file).map_err(|e| e.to_string())?;
    let mut with_newline = payload;
    with_newline.push(b'\n');

    let result = (|| -> std::io::Result<()> {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(&with_newline)?;
        f.sync_all()?;
        drop(f);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
        }
        std::fs::rename(&tmp, path)
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("{}: {e}", path.display()));
    }
    Ok(())
}

// ─── File-backed CredentialStore ─────────────────────────────────────────────

struct FileCredentialStore {
    auth_path: PathBuf,
    lock_path: PathBuf,
    service_key: String,
    io_lock: Arc<parking_lot::Mutex<()>>,
    metadata_hint: Arc<parking_lot::Mutex<Option<AuthMetadataHint>>>,
}

impl std::fmt::Debug for FileCredentialStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileCredentialStore")
            .field("auth_path", &self.auth_path)
            .field("service_key", &self.service_key)
            .finish()
    }
}

#[async_trait]
impl CredentialStore for FileCredentialStore {
    async fn load(&self) -> Result<Option<StoredCredentials>, AuthError> {
        let _guard = self.io_lock.lock();
        let file =
            read_auth_file_unlocked(&self.auth_path).map_err(AuthError::CredentialStoreError)?;
        Ok(file
            .entries
            .get(&self.service_key)
            .map(|e| e.credentials.clone()))
    }

    async fn save(&self, credentials: StoredCredentials) -> Result<(), AuthError> {
        let hint = self.metadata_hint.lock().clone();
        let _guard = self.io_lock.lock();
        let mut file =
            read_auth_file_unlocked(&self.auth_path).map_err(AuthError::CredentialStoreError)?;
        let prev = file.entries.get(&self.service_key);
        let entry = StoredAuthEntry {
            credentials,
            client_secret: hint
                .as_ref()
                .and_then(|h| h.client_secret.clone())
                .or_else(|| prev.and_then(|p| p.client_secret.clone())),
            revocation_endpoint: hint
                .as_ref()
                .and_then(|h| h.revocation_endpoint.clone())
                .or_else(|| prev.and_then(|p| p.revocation_endpoint.clone())),
            authorization_server_issuer: hint
                .as_ref()
                .and_then(|h| h.authorization_server_issuer.clone())
                .or_else(|| prev.and_then(|p| p.authorization_server_issuer.clone())),
            token_endpoint: hint
                .as_ref()
                .and_then(|h| h.token_endpoint.clone())
                .or_else(|| prev.and_then(|p| p.token_endpoint.clone())),
            authorization_endpoint: hint
                .as_ref()
                .and_then(|h| h.authorization_endpoint.clone())
                .or_else(|| prev.and_then(|p| p.authorization_endpoint.clone())),
        };
        file.version = AUTH_FILE_VERSION;
        file.entries.insert(self.service_key.clone(), entry);
        write_auth_file_unlocked(&self.auth_path, &file).map_err(AuthError::CredentialStoreError)
    }

    async fn clear(&self) -> Result<(), AuthError> {
        let _guard = self.io_lock.lock();
        let mut file =
            read_auth_file_unlocked(&self.auth_path).map_err(AuthError::CredentialStoreError)?;
        if file.entries.remove(&self.service_key).is_some() {
            write_auth_file_unlocked(&self.auth_path, &file)
                .map_err(AuthError::CredentialStoreError)?;
        }
        Ok(())
    }

    async fn acquire_refresh_guard(&self) -> Result<Option<CredentialRefreshGuard>, AuthError> {
        let lock_path = self.lock_path.clone();
        let file = tokio::task::spawn_blocking(move || -> Result<std::fs::File, String> {
            ensure_not_symlink(&lock_path)?;
            if let Some(parent) = lock_path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            let mut opts = std::fs::OpenOptions::new();
            opts.read(true).write(true).create(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let f = opts
                .open(&lock_path)
                .map_err(|e| format!("{}: {e}", lock_path.display()))?;
            f.lock().map_err(|e| {
                format!("{}: cannot acquire refresh lock: {e}", lock_path.display())
            })?;
            Ok(f)
        })
        .await
        .map_err(|e| AuthError::CredentialStoreError(format!("refresh lock task failed: {e}")))?
        .map_err(AuthError::CredentialStoreError)?;
        Ok(Some(CredentialRefreshGuard::new(file)))
    }
}

// ─── OAuth HTTP client (Bricks HickoryDns reqwest) ───────────────────────────

struct BricksOAuthHttpClient {
    follow_redirects: reqwest::Client,
    stop_redirects: reqwest::Client,
}

impl BricksOAuthHttpClient {
    fn new() -> Result<Self, String> {
        let follow = reqwest::redirect::Policy::limited(MAX_OAUTH_REDIRECTS);
        let follow_redirects = bricks_types::http::client_builder()
            .timeout(OAUTH_HTTP_TIMEOUT)
            .redirect(follow)
            .build()
            .map_err(|e| format!("cannot build OAuth HTTP client: {e}"))?;
        let stop_redirects = bricks_types::http::client_builder()
            .timeout(OAUTH_HTTP_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| format!("cannot build OAuth HTTP client: {e}"))?;
        Ok(Self {
            follow_redirects,
            stop_redirects,
        })
    }
}

#[derive(Debug, thiserror::Error)]
enum OAuthClientErr {
    #[error("OAuth HTTP response body exceeds {0} bytes")]
    BodyTooLarge(usize),
    #[error("{0}")]
    Http(String),
}

impl OAuthHttpClient for BricksOAuthHttpClient {
    fn execute(&self, request: OAuthHttpRequest) -> OAuthHttpClientFuture<'_> {
        Box::pin(async move {
            let client = match request.redirect_policy {
                OAuthHttpRedirectPolicy::Follow => &self.follow_redirects,
                _ => &self.stop_redirects,
            };
            let req = reqwest::Request::try_from(request.request).map_err(|e| {
                Box::new(OAuthClientErr::Http(redact_secrets(
                    &e.without_url().to_string(),
                ))) as OAuthHttpClientError
            })?;
            let resp = client.execute(req).await.map_err(|e| {
                Box::new(OAuthClientErr::Http(redact_secrets(
                    &e.without_url().to_string(),
                ))) as OAuthHttpClientError
            })?;
            let mut builder = http::Response::builder()
                .status(resp.status())
                .version(resp.version());
            for (name, value) in resp.headers() {
                builder = builder.header(name, value);
            }
            let mut body = Vec::new();
            let mut stream = resp.bytes_stream();
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|e| {
                    Box::new(OAuthClientErr::Http(redact_secrets(
                        &e.without_url().to_string(),
                    ))) as OAuthHttpClientError
                })?;
                if chunk.len() > MAX_OAUTH_BODY_BYTES.saturating_sub(body.len()) {
                    return Err(Box::new(OAuthClientErr::BodyTooLarge(MAX_OAUTH_BODY_BYTES))
                        as OAuthHttpClientError);
                }
                body.extend_from_slice(&chunk);
            }
            builder.body(body).map_err(|e| {
                Box::new(OAuthClientErr::Http(redact_secrets(&e.to_string())))
                    as OAuthHttpClientError
            })
        })
    }
}

// ─── Shared StreamableHttpClient auth wrapper ────────────────────────────────

fn token_field(tok: &OAuthTokenResponse, field: &str) -> Option<String> {
    serde_json::to_value(tok)
        .ok()
        .and_then(|v| v.get(field).and_then(|f| f.as_str()).map(str::to_string))
}

/// Wraps a [`StreamableHttpClient`] with a shared
/// `Arc<tokio::sync::Mutex<AuthorizationManager>>` so multiple connections to
/// the same normalized service URL reuse one auth manager and refresh an
/// expired token once.
///
/// Mirrors `rmcp::transport::auth::AuthClient`, which is `#[non_exhaustive]`
/// and only accepts an unshared `AuthorizationManager` by value.
#[derive(Clone)]
pub struct SharedAuthClient<C> {
    http_client: C,
    auth_manager: Arc<AsyncMutex<AuthorizationManager>>,
}

impl<C> SharedAuthClient<C> {
    pub fn new(http_client: C, auth_manager: Arc<AsyncMutex<AuthorizationManager>>) -> Self {
        Self {
            http_client,
            auth_manager,
        }
    }

    async fn get_access_token(&self) -> Result<String, AuthError> {
        self.auth_manager.lock().await.get_access_token().await
    }

    async fn call_reacting_to_challenges<T, F, Fut, E>(
        &self,
        auth_token: Option<String>,
        call: F,
    ) -> Result<T, StreamableHttpError<E>>
    where
        E: std::error::Error + Send + Sync + 'static,
        F: Fn(Option<String>) -> Fut,
        Fut: std::future::Future<Output = Result<T, StreamableHttpError<E>>>,
    {
        let auth_token = match auth_token {
            None => match self.get_access_token().await {
                Ok(token) => Some(token),
                Err(AuthError::AuthorizationRequired) => None,
                Err(error) => return Err(error.into()),
            },
            token => token,
        };
        match call(auth_token.clone()).await {
            Err(StreamableHttpError::AuthRequired(challenge)) => {
                let Some(sent_token) = auth_token else {
                    return Err(StreamableHttpError::AuthRequired(challenge));
                };
                let refreshed = {
                    let manager = self.auth_manager.lock().await;
                    match manager.refresh_token().await {
                        Ok(new_creds) => token_field(&new_creds, "access_token")
                            .ok_or(AuthError::AuthorizationRequired),
                        Err(
                            AuthError::AuthorizationRequired | AuthError::TokenRefreshRejected(_),
                        ) => Err(AuthError::AuthorizationRequired),
                        Err(e) => Err(e),
                    }
                };
                match refreshed {
                    Ok(fresh_token) if fresh_token != sent_token => call(Some(fresh_token)).await,
                    Ok(_) => Err(StreamableHttpError::AuthRequired(challenge)),
                    Err(AuthError::AuthorizationRequired) => {
                        tracing::debug!("token refresh after server rejection requires sign-in");
                        Err(StreamableHttpError::AuthRequired(challenge))
                    }
                    Err(error) => Err(error.into()),
                }
            }
            result => result,
        }
    }
}

impl<C: std::fmt::Debug> std::fmt::Debug for SharedAuthClient<C> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedAuthClient")
            .field("http_client", &self.http_client)
            .field("auth_manager", &"[SHARED]")
            .finish()
    }
}

impl<C> StreamableHttpClient for SharedAuthClient<C>
where
    C: StreamableHttpClient + Send + Sync,
{
    type Error = C::Error;

    async fn post_message(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        auth_token: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<StreamableHttpPostResponse, StreamableHttpError<Self::Error>> {
        self.call_reacting_to_challenges(auth_token, |token| {
            let uri = uri.clone();
            let message = message.clone();
            let session_id = session_id.clone();
            let custom_headers = custom_headers.clone();
            async move {
                self.http_client
                    .post_message(uri, message, session_id, token, custom_headers)
                    .await
            }
        })
        .await
    }

    async fn post_message_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        auth_token: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
        max_sse_event_size: usize,
    ) -> Result<StreamableHttpPostResponse, StreamableHttpError<Self::Error>> {
        self.call_reacting_to_challenges(auth_token, |token| {
            let uri = uri.clone();
            let message = message.clone();
            let session_id = session_id.clone();
            let custom_headers = custom_headers.clone();
            async move {
                self.http_client
                    .post_message_with_max_sse_event_size(
                        uri,
                        message,
                        session_id,
                        token,
                        custom_headers,
                        max_sse_event_size,
                    )
                    .await
            }
        })
        .await
    }

    async fn post_message_with_response_limits(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        auth_token: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
        limits: StreamableHttpResponseLimits,
    ) -> Result<StreamableHttpPostResponse, StreamableHttpError<Self::Error>> {
        self.call_reacting_to_challenges(auth_token, |token| {
            let uri = uri.clone();
            let message = message.clone();
            let session_id = session_id.clone();
            let custom_headers = custom_headers.clone();
            async move {
                self.http_client
                    .post_message_with_response_limits(
                        uri,
                        message,
                        session_id,
                        token,
                        custom_headers,
                        limits,
                    )
                    .await
            }
        })
        .await
    }

    async fn delete_session(
        &self,
        uri: Arc<str>,
        session_id: Arc<str>,
        auth_token: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<(), StreamableHttpError<Self::Error>> {
        self.call_reacting_to_challenges(auth_token, |token| {
            let uri = uri.clone();
            let session_id = session_id.clone();
            let custom_headers = custom_headers.clone();
            async move {
                self.http_client
                    .delete_session(uri, session_id, token, custom_headers)
                    .await
            }
        })
        .await
    }

    async fn get_stream(
        &self,
        uri: Arc<str>,
        session_id: Option<Arc<str>>,
        last_event_id: Option<String>,
        auth_token: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<
        futures::stream::BoxStream<'static, Result<Sse, SseError>>,
        StreamableHttpError<Self::Error>,
    > {
        self.call_reacting_to_challenges(auth_token, |token| {
            let uri = uri.clone();
            let session_id = session_id.clone();
            let last_event_id = last_event_id.clone();
            let custom_headers = custom_headers.clone();
            async move {
                self.http_client
                    .get_stream(uri, session_id, last_event_id, token, custom_headers)
                    .await
            }
        })
        .await
    }

    async fn get_stream_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        session_id: Option<Arc<str>>,
        last_event_id: Option<String>,
        auth_token: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
        max_sse_event_size: usize,
    ) -> Result<
        futures::stream::BoxStream<'static, Result<Sse, SseError>>,
        StreamableHttpError<Self::Error>,
    > {
        self.call_reacting_to_challenges(auth_token, |token| {
            let uri = uri.clone();
            let session_id = session_id.clone();
            let last_event_id = last_event_id.clone();
            let custom_headers = custom_headers.clone();
            async move {
                self.http_client
                    .get_stream_with_max_sse_event_size(
                        uri,
                        session_id,
                        last_event_id,
                        token,
                        custom_headers,
                        max_sse_event_size,
                    )
                    .await
            }
        })
        .await
    }
}

// ─── Loopback callback server helpers ────────────────────────────────────────

enum CallbackOutcome {
    Authorized {
        code: String,
        state: String,
        issuer: Option<String>,
    },
    Denied {
        error: String,
        description: Option<String>,
    },
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

fn html_page(title: &str, heading: &str, body: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <title>{t}</title>\
         <style>body{{font-family:system-ui,-apple-system,sans-serif;max-width:28rem;\
         margin:15vh auto;padding:0 1.5rem;color:#111;line-height:1.5}}\
         h1{{font-size:1.25rem;margin-bottom:.5rem}}p{{color:#444;margin:0}}</style>\
         </head><body><h1>{h}</h1><p>{b}</p></body></html>",
        t = escape_html(title),
        h = escape_html(heading),
        b = escape_html(body),
    )
}

async fn write_http_response(
    stream: &mut tokio::net::TcpStream,
    status: &str,
    content_type: &str,
    body: &str,
) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes()).await;
    let _ = stream.flush().await;
    let _ = stream.shutdown().await;
}

async fn read_request_line(stream: &mut tokio::net::TcpStream) -> Option<String> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    let read_res = tokio::time::timeout(CALLBACK_READ_TIMEOUT, async {
        loop {
            let n = stream.read(&mut chunk).await.ok()?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() >= MAX_CALLBACK_REQUEST_BYTES {
                break;
            }
        }
        Some(())
    })
    .await;
    read_res.ok()??;
    let text = String::from_utf8_lossy(&buf);
    text.lines().next().map(str::to_string)
}

fn parse_callback_target(request_line: &str) -> Option<Result<CallbackOutcome, String>> {
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?;
    let target = parts.next()?;
    if method != "GET" {
        return None;
    }
    let parsed = Url::parse(&format!("http://127.0.0.1{target}")).ok()?;
    if parsed.path() != CALLBACK_PATH {
        return None;
    }
    let mut code = None;
    let mut state = None;
    let mut issuer = None;
    let mut error = None;
    let mut error_description = None;
    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "code" => code = Some(v.into_owned()),
            "state" => state = Some(v.into_owned()),
            "iss" => issuer = Some(v.into_owned()),
            "error" => error = Some(v.into_owned()),
            "error_description" => error_description = Some(v.into_owned()),
            _ => {}
        }
    }
    if let Some(err) = error {
        return Some(Ok(CallbackOutcome::Denied {
            error: err,
            description: error_description,
        }));
    }
    match (code, state) {
        (Some(code), Some(state)) => Some(Ok(CallbackOutcome::Authorized {
            code,
            state,
            issuer,
        })),
        _ => Some(Err(
            "callback is missing code or state parameter".to_string()
        )),
    }
}

// ─── McpAuthStore ────────────────────────────────────────────────────────────

/// Persistent OAuth credential store and manager registry rooted at
/// `<home>/auth.json`.
pub struct McpAuthStore {
    auth_path: PathBuf,
    lock_path: PathBuf,
    io_lock: Arc<parking_lot::Mutex<()>>,
}

impl std::fmt::Debug for McpAuthStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpAuthStore")
            .field("auth_path", &self.auth_path)
            .finish()
    }
}

impl McpAuthStore {
    pub fn new(home: impl Into<PathBuf>) -> Arc<Self> {
        let home = home.into();
        let auth_path = home.join(AUTH_FILE_NAME);
        let lock_path = home.join(LOCK_FILE_NAME);
        let io_lock = io_lock_for(&auth_path);
        Arc::new(Self {
            auth_path,
            lock_path,
            io_lock,
        })
    }

    pub fn path(&self) -> &Path {
        &self.auth_path
    }

    fn registry_key(&self, service_key: &str) -> ManagerKey {
        (canonical_path_key(&self.auth_path), service_key.to_string())
    }

    fn load_entry(&self, service_key: &str) -> Result<Option<StoredAuthEntry>, String> {
        let _guard = self.io_lock.lock();
        let file = read_auth_file_unlocked(&self.auth_path)?;
        Ok(file.entries.get(service_key).cloned())
    }

    fn remove_entry(&self, service_key: &str) -> Result<bool, String> {
        let _guard = self.io_lock.lock();
        let mut file = read_auth_file_unlocked(&self.auth_path)?;
        let removed = file.entries.remove(service_key).is_some();
        if removed {
            write_auth_file_unlocked(&self.auth_path, &file)?;
        }
        Ok(removed)
    }

    fn credential_store(
        &self,
        service_key: String,
        metadata_hint: Arc<parking_lot::Mutex<Option<AuthMetadataHint>>>,
    ) -> FileCredentialStore {
        FileCredentialStore {
            auth_path: self.auth_path.clone(),
            lock_path: self.lock_path.clone(),
            service_key,
            io_lock: self.io_lock.clone(),
            metadata_hint,
        }
    }

    /// Whether `auth.json` holds a token for the normalized service URL.
    pub async fn has_credentials(&self, server_url: &str) -> Result<bool, String> {
        let key = normalize_service_url(server_url);
        Ok(self
            .load_entry(&key)?
            .is_some_and(|e| e.credentials.token_response.is_some()))
    }

    /// Normalized service URLs that currently have stored credentials.
    /// Never returns tokens or secrets.
    pub fn auth_url_statuses(&self) -> Result<Vec<String>, String> {
        let _guard = self.io_lock.lock();
        let file = read_auth_file_unlocked(&self.auth_path)?;
        Ok(file
            .entries
            .into_iter()
            .filter(|(_, e)| e.credentials.token_response.is_some())
            .map(|(k, _)| k)
            .collect())
    }

    /// Return the process-wide shared `AuthorizationManager` for
    /// `(auth_path, normalized_url)`. Concurrent callers targeting the same
    /// normalized service URL share one manager and refresh an expired token
    /// once.
    pub async fn auth_manager_for(
        &self,
        server_url: &str,
    ) -> Result<Arc<AsyncMutex<AuthorizationManager>>, McpError> {
        let service_key = normalize_service_url(server_url);
        let reg_key = self.registry_key(&service_key);
        if let Some(existing) = manager_registry()
            .lock()
            .get(&reg_key)
            .and_then(Weak::upgrade)
        {
            return Ok(existing);
        }

        // Propagate unreadable or corrupt auth.json errors immediately.
        let existing_entry = self.load_entry(&service_key).map_err(McpError::Config)?;
        let http_client = Arc::new(BricksOAuthHttpClient::new().map_err(McpError::Config)?);
        let mut manager =
            AuthorizationManager::new_with_oauth_http_client(&service_key, http_client)
                .await
                .map_err(|e| McpError::Config(redact_secrets(&e.to_string())))?;
        let hint_slot = Arc::new(parking_lot::Mutex::new(
            existing_entry.as_ref().map(AuthMetadataHint::from_entry),
        ));
        manager.set_credential_store(self.credential_store(service_key.clone(), hint_slot));

        if let Some(entry) = existing_entry
            && entry.credentials.token_response.is_some()
        {
            if let (Some(auth_ep), Some(token_ep)) = (
                entry.authorization_endpoint.as_deref(),
                entry.token_endpoint.as_deref(),
            ) {
                let mut meta = AuthorizationMetadata::default();
                meta.authorization_endpoint = auth_ep.to_string();
                meta.token_endpoint = token_ep.to_string();
                meta.issuer = entry.authorization_server_issuer.clone();
                if let Some(rev) = entry.revocation_endpoint.clone() {
                    meta.additional_fields.insert(
                        "revocation_endpoint".to_string(),
                        serde_json::Value::String(rev),
                    );
                }
                manager.set_metadata(meta);
            }
            match manager.initialize_from_store().await {
                Ok(_) => {}
                Err(e @ AuthError::CredentialStoreError(_)) => {
                    return Err(McpError::Config(redact_secrets(&e.to_string())));
                }
                Err(e) => {
                    tracing::warn!(
                        service = %service_key,
                        error = %redact_secrets(&e.to_string()),
                        "could not restore OAuth metadata for stored MCP credentials"
                    );
                }
            }
        }

        let arc = Arc::new(AsyncMutex::new(manager));
        let mut reg = manager_registry().lock();
        if let Some(winner) = reg.get(&reg_key).and_then(Weak::upgrade) {
            return Ok(winner);
        }
        reg.insert(reg_key, Arc::downgrade(&arc));
        Ok(arc)
    }

    /// Run OAuth 2.1 authorization-code flow with PKCE against a temporary
    /// loopback HTTP listener on `127.0.0.1:0`, invoking `open_browser` so the
    /// desktop opens the system browser.
    pub async fn sign_in(
        &self,
        server_url: &str,
        challenge: Option<&str>,
        open_browser: impl FnOnce(&str) -> Result<(), String> + Send,
        cancel: CancellationToken,
    ) -> Result<(), McpError> {
        let parsed = Url::parse(server_url.trim())
            .map_err(|e| McpError::Config(format!("invalid MCP server URL: {e}")))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(McpError::Config(
                "MCP server URL must be http or https".to_string(),
            ));
        }
        let service_key = normalize_service_url(server_url);

        // Bind loopback listener before opening the browser.
        let listener =
            TcpListener::bind(("127.0.0.1", 0))
                .await
                .map_err(|e| McpError::Connect {
                    server: service_key.clone(),
                    reason: format!("cannot bind OAuth callback listener: {e}"),
                })?;
        let port = listener
            .local_addr()
            .map_err(|e| McpError::Connect {
                server: service_key.clone(),
                reason: format!("cannot read OAuth callback address: {e}"),
            })?
            .port();
        let redirect_uri = format!("http://127.0.0.1:{port}{CALLBACK_PATH}");

        let http_client = Arc::new(BricksOAuthHttpClient::new().map_err(McpError::Config)?);
        let mut manager =
            AuthorizationManager::new_with_oauth_http_client(&service_key, http_client)
                .await
                .map_err(|e| McpError::Connect {
                    server: service_key.clone(),
                    reason: redact_secrets(&e.to_string()),
                })?;

        let hint_slot = Arc::new(parking_lot::Mutex::new(None));
        manager.set_credential_store(self.credential_store(service_key.clone(), hint_slot.clone()));

        let non_empty_challenge = challenge.map(str::trim).filter(|c| !c.is_empty());
        let resolution = manager
            .resolve_metadata_from_challenge(non_empty_challenge)
            .await
            .map_err(|e| McpError::Connect {
                server: service_key.clone(),
                reason: format!("OAuth discovery failed: {}", redact_secrets(&e.to_string())),
            })?;
        let mut hint = AuthMetadataHint::from_metadata(&resolution.metadata);
        *hint_slot.lock() = Some(hint.clone());
        manager.set_metadata(resolution.metadata);

        let scopes = manager.select_initial_scopes(&[]).await;
        let scope_refs: Vec<&str> = scopes.iter().map(String::as_str).collect();
        let client_cfg = manager
            .register_client("Bricks", &redirect_uri, &scope_refs)
            .await
            .map_err(|e| McpError::Connect {
                server: service_key.clone(),
                reason: format!(
                    "OAuth client registration failed: {}",
                    redact_secrets(&e.to_string())
                ),
            })?;
        hint.client_secret = client_cfg.client_secret.clone();
        *hint_slot.lock() = Some(hint);
        manager
            .configure_client(client_cfg)
            .map_err(|e| McpError::Connect {
                server: service_key.clone(),
                reason: redact_secrets(&e.to_string()),
            })?;

        let auth_url = manager
            .get_authorization_url(&scope_refs)
            .await
            .map_err(|e| McpError::Connect {
                server: service_key.clone(),
                reason: format!(
                    "cannot build authorization URL: {}",
                    redact_secrets(&e.to_string())
                ),
            })?;

        open_browser(&auth_url).map_err(|e| McpError::Connect {
            server: service_key.clone(),
            reason: format!("could not open browser: {}", redact_secrets(&e)),
        })?;

        let deadline = tokio::time::sleep(CALLBACK_TIMEOUT);
        tokio::pin!(deadline);

        loop {
            let (mut stream, _) = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(McpError::AuthCancelled),
                _ = &mut deadline => return Err(McpError::Timeout {
                    after: CALLBACK_TIMEOUT,
                    total: true,
                }),
                accepted = listener.accept() => accepted.map_err(|e| McpError::Connect {
                    server: service_key.clone(),
                    reason: format!("OAuth callback accept failed: {e}"),
                })?,
            };

            let Some(request_line) = read_request_line(&mut stream).await else {
                continue;
            };
            let Some(parsed) = parse_callback_target(&request_line) else {
                write_http_response(
                    &mut stream,
                    "404 Not Found",
                    "text/plain; charset=utf-8",
                    "Not found",
                )
                .await;
                continue;
            };

            match parsed {
                Err(msg) => {
                    let html = html_page("Sign-in failed", "Sign-in could not be completed", &msg);
                    write_http_response(
                        &mut stream,
                        "400 Bad Request",
                        "text/html; charset=utf-8",
                        &html,
                    )
                    .await;
                    return Err(McpError::Connect {
                        server: service_key,
                        reason: msg,
                    });
                }
                Ok(CallbackOutcome::Denied { error, description }) => {
                    let safe_err = redact_secrets(&error);
                    let detail = description
                        .as_deref()
                        .map(redact_secrets)
                        .filter(|s| !s.is_empty())
                        .map(|d| format!("{safe_err}: {d}"))
                        .unwrap_or(safe_err);
                    let html = html_page("Sign-in failed", "Sign-in was not completed", &detail);
                    write_http_response(
                        &mut stream,
                        "400 Bad Request",
                        "text/html; charset=utf-8",
                        &html,
                    )
                    .await;
                    return Err(McpError::Connect {
                        server: service_key,
                        reason: format!("authorization rejected: {detail}"),
                    });
                }
                Ok(CallbackOutcome::Authorized {
                    code,
                    state,
                    issuer,
                }) => {
                    match manager
                        .exchange_code_for_token_with_issuer(&code, &state, issuer.as_deref())
                        .await
                    {
                        Ok(_) => {
                            let html = html_page(
                                "Signed in",
                                "You are signed in",
                                "You can close this tab and return to Bricks.",
                            );
                            write_http_response(
                                &mut stream,
                                "200 OK",
                                "text/html; charset=utf-8",
                                &html,
                            )
                            .await;
                            drop(stream);
                            drop(listener);
                            let reg_key = self.registry_key(&service_key);
                            let existing = manager_registry()
                                .lock()
                                .get(&reg_key)
                                .and_then(Weak::upgrade);
                            if let Some(existing) = existing {
                                *existing.lock().await = manager;
                            }
                            return Ok(());
                        }
                        Err(e) => {
                            let safe = redact_secrets(&e.to_string());
                            let html = html_page(
                                "Sign-in failed",
                                "Token exchange failed",
                                "Bricks could not finish signing in. Return to Bricks to try again.",
                            );
                            write_http_response(
                                &mut stream,
                                "500 Internal Server Error",
                                "text/html; charset=utf-8",
                                &html,
                            )
                            .await;
                            return Err(McpError::Connect {
                                server: service_key,
                                reason: format!("OAuth token exchange failed: {safe}"),
                            });
                        }
                    }
                }
            }
        }
    }

    /// Best-effort RFC 7009 token revocation followed by removing the stored
    /// entry from `auth.json` and evicting the cached auth manager. Returns
    /// `Ok(true)` if an entry was removed.
    pub async fn sign_out(&self, server_url: &str) -> Result<bool, McpError> {
        let service_key = normalize_service_url(server_url);
        let entry = self.load_entry(&service_key).map_err(McpError::Config)?;
        let Some(entry) = entry else {
            return Ok(false);
        };

        if let (Some(rev_url), Some(tok)) = (
            entry.revocation_endpoint.as_deref(),
            entry.credentials.token_response.as_ref(),
        ) {
            let refresh_tok = token_field(tok, "refresh_token");
            let access_tok = token_field(tok, "access_token");
            if let Some(access_tok) = access_tok {
                revoke_tokens_best_effort(
                    rev_url,
                    &entry.credentials.client_id,
                    entry.client_secret.as_deref(),
                    refresh_tok.as_deref(),
                    &access_tok,
                )
                .await;
            }
        }

        let removed = self.remove_entry(&service_key).map_err(McpError::Config)?;
        let reg_key = self.registry_key(&service_key);
        manager_registry().lock().remove(&reg_key);
        Ok(removed)
    }
}

async fn revoke_tokens_best_effort(
    revocation_endpoint: &str,
    client_id: &str,
    client_secret: Option<&str>,
    refresh_token: Option<&str>,
    access_token: &str,
) {
    let Ok(client) = bricks_types::http::client_builder()
        .timeout(REVOCATION_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
    else {
        return;
    };

    let targets: Vec<(&str, &str)> = refresh_token
        .into_iter()
        .map(|rt| (rt, "refresh_token"))
        .chain(std::iter::once((access_token, "access_token")))
        .collect();

    for (token, hint) in targets {
        let mut form = vec![
            ("token", token),
            ("token_type_hint", hint),
            ("client_id", client_id),
        ];
        if let Some(secret) = client_secret {
            form.push(("client_secret", secret));
        }
        // RFC 7009 revocation is best-effort: never fail sign-out and never log tokens.
        let encoded = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(form)
            .finish();
        let _ = client
            .post(revocation_endpoint)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(encoded)
            .send()
            .await;
    }
}

// ─── Tests ───────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Clone)]
    struct MockOAuthState {
        base_url: String,
        token_hits: Arc<AtomicUsize>,
        refresh_hits: Arc<AtomicUsize>,
        revoke_hits: Arc<AtomicUsize>,
        mcp_hits: Arc<AtomicUsize>,
        valid_tokens: Arc<parking_lot::Mutex<Vec<String>>>,
        revoked_tokens: Arc<parking_lot::Mutex<Vec<String>>>,
    }

    impl MockOAuthState {
        fn new(base_url: String) -> Self {
            Self {
                base_url,
                token_hits: Default::default(),
                refresh_hits: Default::default(),
                revoke_hits: Default::default(),
                mcp_hits: Default::default(),
                valid_tokens: Default::default(),
                revoked_tokens: Default::default(),
            }
        }
    }

    async fn read_http_request(
        stream: &mut tokio::net::TcpStream,
    ) -> Option<(String, String, HashMap<String, String>, Vec<u8>)> {
        let mut buf = Vec::with_capacity(4096);
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            let n = stream.read(&mut chunk).await.ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&chunk[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let header_str = String::from_utf8_lossy(&buf[..header_end]).into_owned();
        let mut lines = header_str.split("\r\n");
        let req_line = lines.next()?;
        let mut parts = req_line.split_whitespace();
        let method = parts.next()?.to_string();
        let target = parts.next()?.to_string();
        let mut headers = HashMap::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
        let content_len: usize = headers
            .get("content-length")
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let mut body = buf[header_end..].to_vec();
        while body.len() < content_len {
            let n = stream.read(&mut chunk).await.ok()?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..n]);
        }
        body.truncate(content_len);
        Some((method, target, headers, body))
    }

    async fn send_http_response(
        stream: &mut tokio::net::TcpStream,
        status: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) {
        let mut head = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n",
            body.len()
        );
        for (k, v) in headers {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        head.push_str("\r\n");
        let _ = stream.write_all(head.as_bytes()).await;
        let _ = stream.write_all(body).await;
        let _ = stream.flush().await;
    }

    async fn handle_mock_conn(mut stream: tokio::net::TcpStream, state: MockOAuthState) {
        let Some((method, target, headers, body)) = read_http_request(&mut stream).await else {
            return;
        };
        let path = target
            .split('?')
            .next()
            .unwrap_or(&target)
            .trim_end_matches('/');
        match (method.as_str(), path) {
            ("GET", "/.well-known/oauth-protected-resource")
            | ("GET", "/.well-known/oauth-protected-resource/mcp") => {
                let json = serde_json::json!({
                    "resource": format!("{}/mcp", state.base_url),
                    "authorization_servers": [state.base_url],
                    "scopes_supported": ["read"]
                })
                .to_string();
                send_http_response(
                    &mut stream,
                    "200 OK",
                    &[("Content-Type", "application/json")],
                    json.as_bytes(),
                )
                .await;
            }
            ("GET", "/.well-known/oauth-authorization-server") => {
                let json = serde_json::json!({
                    "issuer": state.base_url,
                    "authorization_endpoint": format!("{}/authorize", state.base_url),
                    "token_endpoint": format!("{}/token", state.base_url),
                    "registration_endpoint": format!("{}/register", state.base_url),
                    "revocation_endpoint": format!("{}/revoke", state.base_url),
                    "response_types_supported": ["code"],
                    "code_challenge_methods_supported": ["S256"],
                    "grant_types_supported": ["authorization_code", "refresh_token"],
                    "scopes_supported": ["read"]
                })
                .to_string();
                send_http_response(
                    &mut stream,
                    "200 OK",
                    &[("Content-Type", "application/json")],
                    json.as_bytes(),
                )
                .await;
            }
            ("POST", "/register") => {
                let req_json: serde_json::Value = serde_json::from_slice(&body).unwrap();
                let resp = serde_json::json!({
                    "client_id": "mock-client-id",
                    "client_name": req_json["client_name"],
                    "redirect_uris": req_json["redirect_uris"]
                })
                .to_string();
                send_http_response(
                    &mut stream,
                    "201 Created",
                    &[("Content-Type", "application/json")],
                    resp.as_bytes(),
                )
                .await;
            }
            ("POST", "/token") => {
                let params: HashMap<String, String> =
                    url::form_urlencoded::parse(&body).into_owned().collect();
                let grant = params.get("grant_type").map(String::as_str).unwrap_or("");
                let (status, resp) = if grant == "authorization_code" {
                    let count = state.token_hits.fetch_add(1, Ordering::SeqCst) + 1;
                    let access = format!("secret-access-token-{count}");
                    let refresh = format!("secret-refresh-token-{count}");
                    state.valid_tokens.lock().push(access.clone());
                    (
                        "200 OK",
                        serde_json::json!({
                            "access_token": access,
                            "refresh_token": refresh,
                            "token_type": "Bearer",
                            "expires_in": 3600,
                            "scope": "read"
                        })
                        .to_string(),
                    )
                } else if grant == "refresh_token" {
                    let count = state.refresh_hits.fetch_add(1, Ordering::SeqCst) + 1;
                    let access = format!("secret-refreshed-access-{count}");
                    let refresh = format!("secret-refreshed-refresh-{count}");
                    state.valid_tokens.lock().push(access.clone());
                    (
                        "200 OK",
                        serde_json::json!({
                            "access_token": access,
                            "refresh_token": refresh,
                            "token_type": "Bearer",
                            "expires_in": 3600,
                            "scope": "read"
                        })
                        .to_string(),
                    )
                } else {
                    (
                        "400 Bad Request",
                        serde_json::json!({"error": "unsupported_grant_type"}).to_string(),
                    )
                };
                send_http_response(
                    &mut stream,
                    status,
                    &[("Content-Type", "application/json")],
                    resp.as_bytes(),
                )
                .await;
            }
            ("POST", "/revoke") => {
                state.revoke_hits.fetch_add(1, Ordering::SeqCst);
                let params: HashMap<String, String> =
                    url::form_urlencoded::parse(&body).into_owned().collect();
                if let Some(tok) = params.get("token") {
                    state.revoked_tokens.lock().push(tok.clone());
                }
                send_http_response(&mut stream, "200 OK", &[], b"").await;
            }
            ("POST", "/mcp") => {
                state.mcp_hits.fetch_add(1, Ordering::SeqCst);
                let valid = headers
                    .get("authorization")
                    .and_then(|h| h.strip_prefix("Bearer "))
                    .is_some_and(|t| state.valid_tokens.lock().contains(&t.to_string()));
                if !valid {
                    let challenge = format!(
                        "Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource/mcp\", scope=\"read\"",
                        state.base_url
                    );
                    send_http_response(
                        &mut stream,
                        "401 Unauthorized",
                        &[("WWW-Authenticate", &challenge)],
                        b"",
                    )
                    .await;
                    return;
                }
                let msg: serde_json::Value = serde_json::from_slice(&body).unwrap();
                let rpc_method = msg.get("method").and_then(|v| v.as_str()).unwrap_or("");
                let id = msg.get("id").cloned().unwrap_or(serde_json::Value::Null);
                let resp = match rpc_method {
                    "server/discover" => serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "resultType": "complete",
                            "supportedVersions": ["2026-07-28"],
                            "capabilities": { "tools": {} },
                            "ttlMs": 0,
                            "cacheScope": "private",
                            "_meta": {
                                "io.modelcontextprotocol/serverInfo": {
                                    "name": "mock-oauth-mcp",
                                    "version": "1.0.0"
                                }
                            }
                        }
                    }),
                    "tools/list" => serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "resultType": "complete",
                            "tools": [],
                            "ttlMs": 0,
                            "cacheScope": "private"
                        }
                    }),
                    _ => serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {}
                    }),
                }
                .to_string();
                send_http_response(
                    &mut stream,
                    "200 OK",
                    &[("Content-Type", "application/json")],
                    resp.as_bytes(),
                )
                .await;
            }
            _ => {
                send_http_response(&mut stream, "404 Not Found", &[], b"").await;
            }
        }
    }

    async fn spawn_mock_oauth_server() -> (MockOAuthState, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://127.0.0.1:{}", addr.port());
        let state = MockOAuthState::new(base_url);
        let state_clone = state.clone();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let st = state_clone.clone();
                tokio::spawn(handle_mock_conn(stream, st));
            }
        });
        (state, handle)
    }

    #[test]
    fn normalize_service_url_canonicalizes_scheme_host_port_slash_and_strips_query() {
        assert_eq!(
            normalize_service_url("HTTPS://Example.COM:443/mcp/?a=1#frag"),
            "https://example.com/mcp"
        );
        assert_eq!(
            normalize_service_url("http://LOCALHOST:80/api/"),
            "http://localhost/api"
        );
        assert_eq!(
            normalize_service_url("http://127.0.0.1:8080/mcp/"),
            "http://127.0.0.1:8080/mcp"
        );
        assert_eq!(
            normalize_service_url("https://example.com/"),
            "https://example.com"
        );
        assert_eq!(
            normalize_service_url("https://example.com"),
            "https://example.com"
        );
    }

    #[test]
    fn redact_secrets_hides_tokens_codes_and_client_secrets() {
        let raw = r#"Authorization: Bearer super-secret-tok {"access_token":"at123","refresh_token":"rt456","client_secret":"cs789"} ?code=abc&state=xyz"#;
        let clean = redact_secrets(raw);
        for leak in ["super-secret-tok", "at123", "rt456", "cs789", "abc"] {
            assert!(!clean.contains(leak), "leaked `{leak}` in `{clean}`");
        }
        assert!(clean.contains("[REDACTED]"));
    }

    #[test]
    fn corrupt_auth_json_returns_error_and_is_never_overwritten() {
        let home = tempfile::tempdir().unwrap();
        let auth_path = home.path().join(AUTH_FILE_NAME);
        std::fs::write(&auth_path, "{ definitely not json").unwrap();
        let store = McpAuthStore::new(home.path());
        assert!(store.auth_url_statuses().is_err());
        let rt = tokio::runtime::Runtime::new().unwrap();
        assert!(
            rt.block_on(store.has_credentials("https://a.test/mcp"))
                .is_err()
        );
        assert!(
            rt.block_on(store.auth_manager_for("https://a.test/mcp"))
                .is_err()
        );
        assert_eq!(
            std::fs::read_to_string(&auth_path).unwrap(),
            "{ definitely not json"
        );
    }

    #[tokio::test]
    async fn two_servers_same_normalized_url_share_one_auth_manager() {
        let home = tempfile::tempdir().unwrap();
        let store = McpAuthStore::new(home.path());
        let m1 = store
            .auth_manager_for("https://Example.COM:443/mcp/?one=1")
            .await
            .unwrap();
        let m2 = store
            .auth_manager_for("https://example.com/mcp/")
            .await
            .unwrap();
        assert!(Arc::ptr_eq(&m1, &m2));
    }

    #[tokio::test]
    async fn unauthenticated_401_surfaces_auth_required_status_and_challenge() {
        let (mock, handle) = spawn_mock_oauth_server().await;
        let home = tempfile::tempdir().unwrap();
        let store = McpAuthStore::new(home.path());
        let cfg = crate::McpServerConfig::http("svc", format!("{}/mcp", mock.base_url));

        let err =
            match crate::McpClient::connect_with_options(cfg.clone(), None, Some(store.clone()))
                .await
            {
                Ok(_) => panic!("expected AuthRequired error"),
                Err(e) => e,
            };
        match &err {
            McpError::AuthRequired { server, challenge } => {
                assert_eq!(server, "svc");
                assert!(
                    challenge
                        .as_deref()
                        .is_some_and(|c| c.contains("oauth-protected-resource")),
                    "unexpected challenge: {challenge:?}"
                );
            }
            other => panic!("expected AuthRequired, got {other:?}"),
        }

        let mgr = crate::McpManager::connect_with_options(&[cfg], None, Some(store)).await;
        assert_eq!(
            mgr.statuses().await.get("svc"),
            Some(&crate::McpServerStatus::AuthRequired)
        );
        handle.abort();
    }

    #[tokio::test]
    async fn full_oauth_pkce_loopback_refresh_and_sign_out() {
        let (mock, handle) = spawn_mock_oauth_server().await;
        let home = tempfile::tempdir().unwrap();
        let store = McpAuthStore::new(home.path());
        let mcp_url = format!("{}/mcp", mock.base_url);
        let challenge = format!(
            "Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource/mcp\", scope=\"read\"",
            mock.base_url
        );

        let mock_for_browser = mock.clone();
        let browser_task = Arc::new(parking_lot::Mutex::new(None));
        let browser_task_clone = browser_task.clone();

        store
            .sign_in(
                &mcp_url,
                Some(&challenge),
                move |auth_url| {
                    let parsed = Url::parse(auth_url).unwrap();
                    let params: HashMap<String, String> =
                        parsed.query_pairs().into_owned().collect();
                    assert_eq!(
                        params.get("code_challenge_method").map(String::as_str),
                        Some("S256")
                    );
                    assert!(params.contains_key("code_challenge"));
                    assert_eq!(
                        params.get("client_id").map(String::as_str),
                        Some("mock-client-id")
                    );
                    let redirect_uri = params.get("redirect_uri").cloned().unwrap();
                    let state = params.get("state").cloned().unwrap();

                    let cb_url = format!(
                        "{redirect_uri}?code=mock-auth-code&state={state}&iss={}",
                        url::form_urlencoded::byte_serialize(mock_for_browser.base_url.as_bytes())
                            .collect::<String>()
                    );
                    let jh = tokio::spawn(async move {
                        let resp = reqwest::get(&cb_url).await.unwrap();
                        assert_eq!(resp.status(), reqwest::StatusCode::OK);
                        let body = resp.text().await.unwrap();
                        assert!(body.contains("You are signed in"));
                    });
                    *browser_task_clone.lock() = Some(jh);
                    Ok(())
                },
                CancellationToken::new(),
            )
            .await
            .unwrap();

        let jh = browser_task.lock().take().unwrap();
        jh.await.unwrap();

        assert!(store.has_credentials(&mcp_url).await.unwrap());
        assert_eq!(
            store.auth_url_statuses().unwrap(),
            vec![normalize_service_url(&mcp_url)]
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(store.path())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "auth.json must be mode 0600");
        }

        // Verify Debug output never leaks tokens.
        let store_dbg = format!("{store:?}");
        assert!(!store_dbg.contains("secret-access-token-1"));
        assert!(!store_dbg.contains("secret-refresh-token-1"));
        let entry = store
            .load_entry(&normalize_service_url(&mcp_url))
            .unwrap()
            .unwrap();
        let entry_dbg = format!("{entry:?}");
        assert!(!entry_dbg.contains("secret-access-token-1"));
        assert!(!entry_dbg.contains("secret-refresh-token-1"));

        // Second server pointing at the same normalized URL (trailing slash) shares the sign-in.
        let cfg_a = crate::McpServerConfig::http("a", &mcp_url);
        let cfg_b = crate::McpServerConfig::http("b", format!("{mcp_url}/"));
        let client_a = crate::McpClient::connect_with_options(cfg_a, None, Some(store.clone()))
            .await
            .unwrap();
        let client_b = crate::McpClient::connect_with_options(cfg_b, None, Some(store.clone()))
            .await
            .unwrap();
        assert_eq!(
            client_a.info().server_name.as_deref(),
            Some("mock-oauth-mcp")
        );
        assert_eq!(
            client_b.info().server_name.as_deref(),
            Some("mock-oauth-mcp")
        );

        // Token refresh succeeds through the shared manager and updates auth.json.
        let mgr = store.auth_manager_for(&mcp_url).await.unwrap();
        {
            let m = mgr.lock().await;
            let refreshed = m.refresh_token().await.unwrap();
            assert_eq!(
                token_field(&refreshed, "access_token").as_deref(),
                Some("secret-refreshed-access-1")
            );
        }
        assert_eq!(mock.refresh_hits.load(Ordering::SeqCst), 1);

        // Sign-out revokes tokens (best-effort) and deletes the entry.
        assert!(store.sign_out(&mcp_url).await.unwrap());
        assert!(!store.sign_out(&mcp_url).await.unwrap());
        assert!(!store.has_credentials(&mcp_url).await.unwrap());
        assert!(mock.revoke_hits.load(Ordering::SeqCst) >= 1);
        let revoked = mock.revoked_tokens.lock().clone();
        assert!(revoked.contains(&"secret-refreshed-refresh-1".to_string()));
        assert!(revoked.contains(&"secret-refreshed-access-1".to_string()));

        client_a.close().await;
        client_b.close().await;
        handle.abort();
    }
}
