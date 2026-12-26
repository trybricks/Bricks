//! `web` settings of `~/.bricks/config.json`: search providers, fetch limits, passage
//! selection and session storage.
//!
//! Without a `web` section the defaults apply: DuckDuckGo HTML search (no
//! key), five pages, global concurrency 5, two downloads per host, 4 s per
//! page, 1 500 000 decoded bytes per page. A provider is used only when the
//! file names it; an API key is read only from the environment variable the
//! file names for it (`api_key_env`) — the presence of some variable never
//! selects a provider. Keys are kept in [`Secret`], which never prints.

use serde::Deserialize;
use std::fmt;
use std::time::Duration;
use url::Url;

/// A search backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind {
    #[serde(alias = "ddg")]
    DuckDuckGo,
    #[serde(rename = "ddg_lite", alias = "duckduckgo_lite", alias = "ddglite")]
    DdgLite,
    #[serde(alias = "searx")]
    Searxng,
    Brave,
    Tavily,
    Exa,
}

impl ProviderKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::DuckDuckGo => "duckduckgo",
            Self::DdgLite => "ddg_lite",
            Self::Searxng => "searxng",
            Self::Brave => "brave",
            Self::Tavily => "tavily",
            Self::Exa => "exa",
        }
    }

    pub fn needs_key(self) -> bool {
        matches!(self, Self::Brave | Self::Tavily | Self::Exa)
    }

    fn default_endpoint(self) -> &'static str {
        match self {
            Self::DuckDuckGo => "https://html.duckduckgo.com/html/",
            Self::DdgLite => "https://lite.duckduckgo.com/lite/",
            Self::Searxng => "http://127.0.0.1:8080/search",
            Self::Brave => "https://api.search.brave.com/res/v1/web/search",
            Self::Tavily => "https://api.tavily.com/search",
            Self::Exa => "https://api.exa.ai/search",
        }
    }
}

impl fmt::Display for ProviderKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// An API key. `Debug` and `Display` never show it.
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The value, for the one header that carries it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

/// One provider's settings.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderConfig {
    pub kind: ProviderKind,
    pub endpoint: Url,
    /// Name of the environment variable holding the key.
    pub api_key_env: Option<String>,
    /// Resolved at load; `None` when the variable is unset or empty.
    pub api_key: Option<Secret>,
    /// Provider-specific option: Tavily `search_depth`, Exa `type`, Brave
    /// `country`. Passed through as given.
    pub mode: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchConfig {
    /// Enable provider-native web search (`web_search_20260209`) when the
    /// active LLM satisfies the strict protocol/host gate. Prioritized over
    /// client-side search providers when eligible.
    pub native_web_search: bool,
    /// Tried first.
    pub provider: ProviderKind,
    /// Tried in order after `provider` fails in a way that allows it.
    pub fallback: Vec<ProviderKind>,
    /// Provider requests in one search, retries included.
    pub max_attempts: usize,
    /// One provider request.
    pub timeout: Duration,
    /// Whole search, fallbacks included.
    pub budget: Duration,
    /// Longest wait honoured for a `Retry-After` / rate-limit reset.
    pub max_retry_wait: Duration,
    /// Short-lived in-memory cache TTL for identical search queries (0 disables).
    pub cache_ttl: Duration,
    /// Cooldown after a provider returns an anti-bot challenge when fallbacks exist (0 disables).
    pub challenge_cooldown: Duration,
    pub providers: Vec<ProviderConfig>,
}

impl SearchConfig {
    pub fn provider(&self, kind: ProviderKind) -> &ProviderConfig {
        self.providers
            .iter()
            .find(|p| p.kind == kind)
            .expect("every provider has a configuration")
    }

    /// `provider` then `fallback`, without repeats.
    pub fn chain(&self) -> Vec<ProviderKind> {
        let mut out = vec![self.provider];
        for k in &self.fallback {
            if !out.contains(k) {
                out.push(*k);
            }
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FetchConfig {
    /// Pages read after a search.
    pub max_pages: usize,
    pub concurrency: usize,
    pub per_host: usize,
    /// Connection, redirects and body of one page.
    pub page_timeout: Duration,
    /// Decoded (decompressed) bytes kept per page.
    pub max_page_bytes: usize,
    /// Decoded bytes of all pages of one call.
    pub max_total_bytes: usize,
    /// Maximum bytes downloaded for a PDF (rejected if larger, never truncated).
    pub max_pdf_bytes: usize,
    pub max_redirects: usize,
    /// All downloads of one call.
    pub budget: Duration,
    /// Hosts allowed even though they are private or local (`host` or
    /// `host:port`). Empty by default: such addresses are refused.
    pub allow_private: Vec<String>,
    pub user_agent: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExtractConfig {
    /// Element count above which an HTML page is not parsed.
    pub max_elements: usize,
    /// Pages parsed at the same time (blocking threads).
    pub concurrency: usize,
    /// Below this many characters an extraction is not trusted by itself.
    pub min_reliable_chars: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PassageConfig {
    pub min_chars: usize,
    pub max_chars: usize,
    pub max_passages: usize,
    /// Characters of passages in one result.
    pub budget_chars: usize,
    pub per_source: usize,
    /// Characters of provider excerpts in one result (Tavily).
    pub excerpt_budget_chars: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StoreConfig {
    /// Bytes of documents kept for one session (raw and extracted).
    pub max_session_bytes: u64,
    /// Maximum age in seconds for reusing stored pages in `WebSearch` (0 = no expiry).
    pub search_ttl_secs: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WebConfig {
    pub search: SearchConfig,
    pub fetch: FetchConfig,
    pub extract: ExtractConfig,
    pub passages: PassageConfig,
    pub store: StoreConfig,
}

pub const DEFAULT_USER_AGENT: &str = concat!(
    "Bricks/",
    env!("CARGO_PKG_VERSION"),
    " (bricks-web; +https://github.com/trybricks/Bricks)"
);

impl Default for WebConfig {
    fn default() -> Self {
        let providers = [
            ProviderKind::DuckDuckGo,
            ProviderKind::DdgLite,
            ProviderKind::Searxng,
            ProviderKind::Brave,
            ProviderKind::Tavily,
            ProviderKind::Exa,
        ]
        .into_iter()
        .map(|kind| ProviderConfig {
            kind,
            endpoint: Url::parse(kind.default_endpoint()).expect("valid default endpoint"),
            api_key_env: None,
            api_key: None,
            mode: None,
        })
        .collect();
        Self {
            search: SearchConfig {
                native_web_search: true,
                provider: ProviderKind::DuckDuckGo,
                fallback: vec![ProviderKind::DdgLite],
                max_attempts: 3,
                timeout: Duration::from_secs(7),
                budget: Duration::from_secs(12),
                max_retry_wait: Duration::from_secs(2),
                cache_ttl: Duration::from_secs(45),
                challenge_cooldown: Duration::from_secs(60),
                providers,
            },
            fetch: FetchConfig {
                max_pages: 5,
                concurrency: 5,
                per_host: 2,
                page_timeout: Duration::from_secs(4),
                max_page_bytes: 4_000_000,
                max_total_bytes: 16_000_000,
                max_pdf_bytes: 16_000_000,
                max_redirects: 5,
                budget: Duration::from_secs(12),
                allow_private: Vec::new(),
                user_agent: DEFAULT_USER_AGENT.to_string(),
            },
            extract: ExtractConfig {
                max_elements: 60_000,
                concurrency: 2,
                min_reliable_chars: 400,
            },
            passages: PassageConfig {
                min_chars: 500,
                max_chars: 1500,
                max_passages: 5,
                budget_chars: 6000,
                per_source: 2,
                excerpt_budget_chars: 8000,
            },
            store: StoreConfig {
                max_session_bytes: 64 * 1024 * 1024,
                search_ttl_secs: 900,
            },
        }
    }
}

// ─── bricks.toml ─────────────────────────────────────────────────────────────

#[derive(Default)]
struct FileRoot {
    web: Option<FileWeb>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct FileWeb {
    search: Option<FileSearch>,
    fetch: Option<FileFetch>,
    extract: Option<FileExtract>,
    passages: Option<FilePassages>,
    store: Option<FileStore>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct FileSearch {
    native_web_search: Option<bool>,
    provider: Option<ProviderKind>,
    fallback: Option<Vec<ProviderKind>>,
    max_attempts: Option<usize>,
    timeout_secs: Option<f64>,
    budget_secs: Option<f64>,
    max_retry_wait_secs: Option<f64>,
    cache_ttl_secs: Option<f64>,
    challenge_cooldown_secs: Option<f64>,
    duckduckgo: Option<FileProvider>,
    ddg_lite: Option<FileProvider>,
    searxng: Option<FileProvider>,
    brave: Option<FileProvider>,
    tavily: Option<FileProvider>,
    exa: Option<FileProvider>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct FileProvider {
    endpoint: Option<String>,
    api_key: Option<Secret>,
    api_key_env: Option<String>,
    mode: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct FileFetch {
    max_pages: Option<usize>,
    concurrency: Option<usize>,
    per_host: Option<usize>,
    page_timeout_secs: Option<f64>,
    max_page_bytes: Option<usize>,
    max_total_bytes: Option<usize>,
    max_pdf_bytes: Option<usize>,
    max_redirects: Option<usize>,
    budget_secs: Option<f64>,
    allow_private: Option<Vec<String>>,
    user_agent: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct FileExtract {
    max_elements: Option<usize>,
    concurrency: Option<usize>,
    min_reliable_chars: Option<usize>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct FilePassages {
    min_chars: Option<usize>,
    max_chars: Option<usize>,
    max_passages: Option<usize>,
    budget_chars: Option<usize>,
    per_source: Option<usize>,
    excerpt_budget_chars: Option<usize>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct FileStore {
    max_session_bytes: Option<u64>,
    search_ttl_secs: Option<u64>,
}

/// A loaded configuration and what was noticed while loading it.
#[derive(Debug, Clone)]
pub struct LoadedWebConfig {
    pub config: WebConfig,
    /// Non-fatal findings (a key variable that is not set…). Never contains a
    /// key value.
    pub diagnostics: Vec<String>,
}

impl WebConfig {
    /// Read the `web` section of a JSON configuration document, resolving keys
    /// from the process environment.
    pub fn from_config_json(text: &str) -> Result<LoadedWebConfig, String> {
        Self::from_config_json_with_env(text, |name| std::env::var(name).ok())
    }

    /// Same, with an explicit environment (tests).
    pub fn from_config_json_with_env(
        text: &str,
        env: impl Fn(&str) -> Option<String>,
    ) -> Result<LoadedWebConfig, String> {
        // Other sections of the file are not ours to judge: only `web` is
        // read, strictly.
        let root = web_only(text)?;
        let mut c = Self::default();
        let mut diagnostics = Vec::new();
        let Some(web) = root.web else {
            return Ok(LoadedWebConfig {
                config: c,
                diagnostics,
            });
        };
        if let Some(s) = web.search {
            set(&mut c.search.native_web_search, s.native_web_search);
            if let Some(p) = s.provider {
                c.search.provider = p;
            }
            if let Some(f) = s.fallback {
                c.search.fallback = f;
            }
            set(&mut c.search.max_attempts, s.max_attempts);
            set_secs(
                "web.search.timeout_secs",
                &mut c.search.timeout,
                s.timeout_secs,
            )?;
            set_secs(
                "web.search.budget_secs",
                &mut c.search.budget,
                s.budget_secs,
            )?;
            set_secs(
                "web.search.max_retry_wait_secs",
                &mut c.search.max_retry_wait,
                s.max_retry_wait_secs,
            )?;
            set_secs(
                "web.search.cache_ttl_secs",
                &mut c.search.cache_ttl,
                s.cache_ttl_secs,
            )?;
            set_secs(
                "web.search.challenge_cooldown_secs",
                &mut c.search.challenge_cooldown,
                s.challenge_cooldown_secs,
            )?;
            for (kind, fp) in [
                (ProviderKind::DuckDuckGo, s.duckduckgo),
                (ProviderKind::DdgLite, s.ddg_lite),
                (ProviderKind::Searxng, s.searxng),
                (ProviderKind::Brave, s.brave),
                (ProviderKind::Tavily, s.tavily),
                (ProviderKind::Exa, s.exa),
            ] {
                let Some(fp) = fp else { continue };
                let pc = c
                    .search
                    .providers
                    .iter_mut()
                    .find(|p| p.kind == kind)
                    .expect("all providers present");
                if let Some(e) = fp.endpoint {
                    pc.endpoint = Url::parse(&e)
                        .map_err(|err| format!("web.search.{kind}.endpoint: {err}"))?;
                }
                if let Some(key) = fp.api_key
                    && !key.expose().trim().is_empty()
                {
                    pc.api_key = Some(Secret::new(key.expose().trim()));
                }
                pc.api_key_env = fp.api_key_env;
                pc.mode = fp.mode;
            }
        }
        if let Some(f) = web.fetch {
            set(&mut c.fetch.max_pages, f.max_pages);
            set(&mut c.fetch.concurrency, f.concurrency);
            set(&mut c.fetch.per_host, f.per_host);
            set_secs(
                "web.fetch.page_timeout_secs",
                &mut c.fetch.page_timeout,
                f.page_timeout_secs,
            )?;
            set(&mut c.fetch.max_page_bytes, f.max_page_bytes);
            set(&mut c.fetch.max_total_bytes, f.max_total_bytes);
            set(&mut c.fetch.max_pdf_bytes, f.max_pdf_bytes);
            set(&mut c.fetch.max_redirects, f.max_redirects);
            set_secs("web.fetch.budget_secs", &mut c.fetch.budget, f.budget_secs)?;
            if let Some(a) = f.allow_private {
                c.fetch.allow_private = a;
            }
            if let Some(ua) = f.user_agent {
                c.fetch.user_agent = ua;
            }
        }
        if let Some(e) = web.extract {
            set(&mut c.extract.max_elements, e.max_elements);
            set(&mut c.extract.concurrency, e.concurrency);
            set(&mut c.extract.min_reliable_chars, e.min_reliable_chars);
        }
        if let Some(p) = web.passages {
            set(&mut c.passages.min_chars, p.min_chars);
            set(&mut c.passages.max_chars, p.max_chars);
            set(&mut c.passages.max_passages, p.max_passages);
            set(&mut c.passages.budget_chars, p.budget_chars);
            set(&mut c.passages.per_source, p.per_source);
            set(&mut c.passages.excerpt_budget_chars, p.excerpt_budget_chars);
        }
        if let Some(s) = web.store {
            set(&mut c.store.max_session_bytes, s.max_session_bytes);
            set(&mut c.store.search_ttl_secs, s.search_ttl_secs);
        }
        c.validate()?;
        c.resolve_keys(&env, &mut diagnostics);
        Ok(LoadedWebConfig {
            config: c,
            diagnostics,
        })
    }

    /// Check bounds and endpoints. Keys are not required here (see
    /// [`Self::resolve_keys`]).
    pub fn validate(&self) -> Result<(), String> {
        let s = &self.search;
        positive("web.search.max_attempts", s.max_attempts, 10)?;
        duration("web.search.timeout_secs", s.timeout, 60)?;
        duration("web.search.budget_secs", s.budget, 120)?;
        if s.max_retry_wait > s.budget {
            return Err("web.search.max_retry_wait_secs must not exceed budget_secs".into());
        }
        if s.cache_ttl > Duration::from_secs(600) {
            return Err("web.search.cache_ttl_secs must be at most 600".into());
        }
        if s.challenge_cooldown > Duration::from_secs(600) {
            return Err("web.search.challenge_cooldown_secs must be at most 600".into());
        }
        for (i, k) in s.fallback.iter().enumerate() {
            if s.fallback[..i].contains(k) {
                return Err(format!("web.search.fallback lists {k} twice"));
            }
        }
        for p in &s.providers {
            check_endpoint(p)?;
            if let Some(var) = &p.api_key_env
                && (var.is_empty()
                    || !var
                        .chars()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'))
            {
                return Err(format!(
                    "web.search.{}.api_key_env must be an environment variable name \
                         (A-Z, 0-9, _), not a key",
                    p.kind
                ));
            }
        }
        for k in s.chain() {
            let pc = s.provider(k);
            if k.needs_key() && pc.api_key_env.is_none() && pc.api_key.is_none() {
                return Err(format!(
                    "web.search: {k} is used but web.search.{k}.api_key_env is not set"
                ));
            }
        }
        let f = &self.fetch;
        positive("web.fetch.max_pages", f.max_pages, 20)?;
        positive("web.fetch.concurrency", f.concurrency, 32)?;
        positive("web.fetch.per_host", f.per_host, f.concurrency)?;
        duration("web.fetch.page_timeout_secs", f.page_timeout, 60)?;
        positive("web.fetch.max_page_bytes", f.max_page_bytes, 50_000_000)?;
        positive("web.fetch.max_total_bytes", f.max_total_bytes, 200_000_000)?;
        positive("web.fetch.max_pdf_bytes", f.max_pdf_bytes, 100_000_000)?;
        if f.max_total_bytes < f.max_page_bytes {
            return Err("web.fetch.max_total_bytes must be at least max_page_bytes".into());
        }
        if f.max_redirects > 20 {
            return Err("web.fetch.max_redirects must be at most 20".into());
        }
        duration("web.fetch.budget_secs", f.budget, 300)?;
        if f.user_agent.trim().is_empty() || f.user_agent.chars().any(|c| c.is_control()) {
            return Err("web.fetch.user_agent must be a non-empty printable string".into());
        }
        let e = &self.extract;
        positive("web.extract.max_elements", e.max_elements, 2_000_000)?;
        positive("web.extract.concurrency", e.concurrency, 16)?;
        let p = &self.passages;
        positive("web.passages.min_chars", p.min_chars, 10_000)?;
        positive("web.passages.max_chars", p.max_chars, 20_000)?;
        if p.min_chars >= p.max_chars {
            return Err("web.passages.min_chars must be below max_chars".into());
        }
        positive("web.passages.max_passages", p.max_passages, 20)?;
        positive("web.passages.per_source", p.per_source, 20)?;
        if p.budget_chars < p.max_chars {
            return Err("web.passages.budget_chars must be at least max_chars".into());
        }
        positive(
            "web.passages.excerpt_budget_chars",
            p.excerpt_budget_chars,
            100_000,
        )?;
        if self.store.max_session_bytes < f.max_page_bytes as u64 * 2 {
            return Err("web.store.max_session_bytes must hold at least two pages".into());
        }
        Ok(())
    }

    /// Read the key of every provider that names a variable. A missing key is
    /// a diagnostic (the provider is then reported unavailable when tried),
    /// never a silent switch to another provider.
    pub fn resolve_keys(
        &mut self,
        env: &dyn Fn(&str) -> Option<String>,
        diagnostics: &mut Vec<String>,
    ) {
        let chain = self.search.chain();
        for p in &mut self.search.providers {
            if p.api_key.is_some() {
                continue;
            }
            let Some(var) = &p.api_key_env else { continue };
            p.api_key = env(var).filter(|v| !v.trim().is_empty()).map(Secret::new);
            if p.api_key.is_none() && chain.contains(&p.kind) {
                diagnostics.push(format!(
                    "web.search.{}: environment variable {var} is not set; {} will be reported \
                     unavailable",
                    p.kind, p.kind
                ));
            }
        }
    }
}

fn web_only(text: &str) -> Result<FileRoot, String> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("invalid JSON: {e}"))?;
    let Some(obj) = value.as_object() else {
        return Err("configuration must be a JSON object".into());
    };
    match obj.get("web") {
        None | Some(serde_json::Value::Null) => Ok(FileRoot::default()),
        Some(w) => {
            let web: FileWeb = serde_json::from_value(w.clone())
                .map_err(|e| format!("web: {}", e.to_string().trim()))?;
            Ok(FileRoot { web: Some(web) })
        }
    }
}

fn set<T>(slot: &mut T, v: Option<T>) {
    if let Some(v) = v {
        *slot = v;
    }
}

/// Duration settings are written in seconds, decimals allowed (`0.5`).
fn set_secs(name: &str, slot: &mut Duration, v: Option<f64>) -> Result<(), String> {
    if let Some(secs) = v {
        *slot = Duration::try_from_secs_f64(secs)
            .map_err(|_| format!("{name} must be a positive number of seconds (got {secs})"))?;
    }
    Ok(())
}

fn positive(name: &str, v: usize, max: usize) -> Result<(), String> {
    if v == 0 || v > max {
        return Err(format!("{name} must be between 1 and {max} (got {v})"));
    }
    Ok(())
}

fn duration(name: &str, d: Duration, max_secs: u64) -> Result<(), String> {
    if d < Duration::from_millis(100) || d > Duration::from_secs(max_secs) {
        return Err(format!(
            "{name} must be between 0.1 and {max_secs} seconds (got {})",
            d.as_secs_f64()
        ));
    }
    Ok(())
}

/// HTTPS, or plain HTTP to a loopback address (local proxies, tests).
fn check_endpoint(p: &ProviderConfig) -> Result<(), String> {
    let u = &p.endpoint;
    let loopback = matches!(u.host(), Some(url::Host::Ipv4(ip)) if ip.is_loopback())
        || matches!(u.host(), Some(url::Host::Ipv6(ip)) if ip.is_loopback())
        || u.host_str() == Some("localhost");
    match u.scheme() {
        "https" => {}
        "http" if loopback => {}
        _ => {
            return Err(format!(
                "web.search.{}.endpoint must use https (plain http only to a loopback address)",
                p.kind
            ));
        }
    }
    if !u.username().is_empty() || u.password().is_some() {
        return Err(format!(
            "web.search.{}.endpoint must not carry credentials",
            p.kind
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_none(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn defaults_without_a_section() {
        let l = WebConfig::from_config_json_with_env(r#"{"context":{"x":1}}"#, env_none).unwrap();
        assert_eq!(l.config, WebConfig::default());
        assert_eq!(
            l.config.search.chain(),
            vec![ProviderKind::DuckDuckGo, ProviderKind::DdgLite]
        );
        let f = &l.config.fetch;
        assert_eq!(
            (f.max_pages, f.concurrency, f.per_host, f.max_page_bytes),
            (5, 5, 2, 4_000_000)
        );
        assert_eq!(f.max_total_bytes, 16_000_000);
        assert_eq!(f.max_pdf_bytes, 16_000_000);
        assert_eq!(f.page_timeout, Duration::from_secs(4));
    }

    #[test]
    fn a_provider_with_fallback_and_its_key() {
        let json = r#"{
            "web": {
                "search": {
                    "provider": "brave",
                    "fallback": ["tavily", "duckduckgo"],
                    "brave": { "api_key_env": "BRAVE_KEY" },
                    "tavily": { "api_key_env": "TAVILY_KEY", "mode": "advanced" }
                }
            }
        }"#;
        let l = WebConfig::from_config_json_with_env(json, |v| {
            (v == "BRAVE_KEY").then(|| "sk-very-secret".to_string())
        })
        .unwrap();
        let s = &l.config.search;
        assert_eq!(
            s.chain(),
            vec![
                ProviderKind::Brave,
                ProviderKind::Tavily,
                ProviderKind::DuckDuckGo
            ]
        );
        assert!(s.provider(ProviderKind::Brave).api_key.is_some());
        assert!(s.provider(ProviderKind::Tavily).api_key.is_none());
        assert_eq!(l.diagnostics.len(), 1);
        assert!(l.diagnostics[0].contains("TAVILY_KEY"));
        // The key is never printed.
        let dump = format!("{:?} {:?}", l.config, l.diagnostics);
        assert!(!dump.contains("sk-very-secret"), "{dump}");
    }

    #[test]
    fn a_key_in_the_file_is_refused() {
        let json = r#"{"web":{"search":{"provider":"exa","exa":{"api_key_env":"sk-123abc"}}}}"#;
        let e = WebConfig::from_config_json_with_env(json, env_none).unwrap_err();
        assert!(e.contains("environment variable name"), "{e}");
        assert!(!e.contains("sk-123abc"));
    }

    #[test]
    fn invalid_values_are_reported() {
        for (json, needle) in [
            (
                r#"{"web":{"search":{"provider":"brave"}}}"#,
                "api_key_env is not set",
            ),
            (r#"{"web":{"fetch":{"per_host":9}}}"#, "per_host"),
            (
                r#"{"web":{"fetch":{"max_page_bytes":0}}}"#,
                "max_page_bytes",
            ),
            (r#"{"web":{"passages":{"min_chars":2000}}}"#, "min_chars"),
            (
                r#"{"web":{"search":{"brave":{"endpoint":"http://search.example.com/","api_key_env":"K"}}}}"#,
                "https",
            ),
            (r#"{"web":{"search":{"fallback":["exa","exa"]}}}"#, "twice"),
            (r#"{"web":{"fetch":{"bogus":1}}}"#, "unknown field"),
        ] {
            let e = WebConfig::from_config_json_with_env(json, env_none).unwrap_err();
            assert!(e.contains(needle), "{json}: {e}");
        }
    }

    #[test]
    fn durations_are_seconds_with_decimals() {
        let c = WebConfig::from_config_json_with_env(
            r#"{"web":{"search":{"timeout_secs":7.5,"cache_ttl_secs":0},"fetch":{"page_timeout_secs":0.5}}}"#,
            env_none,
        )
        .unwrap()
        .config;
        assert_eq!(c.search.timeout, Duration::from_millis(7_500));
        assert_eq!(c.search.cache_ttl, Duration::ZERO);
        assert_eq!(c.fetch.page_timeout, Duration::from_millis(500));
        assert_eq!(WebConfig::default().search.timeout, Duration::from_secs(7));
        for (json, needle) in [
            (
                r#"{"web":{"search":{"timeout_ms":5000}}}"#,
                "unknown field `timeout_ms`",
            ),
            (
                r#"{"web":{"search":{"timeout_secs":5000}}}"#,
                "between 0.1 and 60 seconds",
            ),
            (
                r#"{"web":{"search":{"cache_ttl_secs":-1}}}"#,
                "positive number of seconds",
            ),
        ] {
            let e = WebConfig::from_config_json_with_env(json, env_none).unwrap_err();
            assert!(e.contains(needle), "{json}: {e}");
        }
    }

    #[test]
    fn loopback_http_endpoints_are_allowed_for_local_servers() {
        let json = r#"{"web":{"search":{"provider":"tavily","tavily":{"api_key_env":"T","endpoint":"http://127.0.0.1:9/search"}}}}"#;
        assert!(WebConfig::from_config_json_with_env(json, env_none).is_ok());
    }

    #[test]
    fn native_web_search_default_and_direct_api_key_are_supported() {
        let def = WebConfig::from_config_json_with_env("{}", env_none).unwrap();
        assert!(def.config.search.native_web_search);

        let json = r#"{
            "web": {
                "search": {
                    "native_web_search": false,
                    "provider": "tavily",
                    "tavily": { "api_key": "tvly-secret-test-key" }
                }
            }
        }"#;
        let loaded = WebConfig::from_config_json_with_env(json, env_none).unwrap();
        assert!(!loaded.config.search.native_web_search);
        assert!(
            loaded
                .config
                .search
                .provider(ProviderKind::Tavily)
                .api_key
                .is_some()
        );
        assert!(loaded.diagnostics.is_empty());
        let dump = format!("{:?}", loaded.config);
        assert!(!dump.contains("tvly-secret-test-key"), "{dump}");
    }
}
