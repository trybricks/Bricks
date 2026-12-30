//! Curated provider and model catalog backed by an embedded models.dev
//! snapshot, an atomic `<bricks_home>/catalog-cache.json` file, and
//! non-blocking asynchronous refreshes against `https://models.dev/api.json`.
//!
//! Security and config boundaries:
//! - Never writes into `~/.bricks/config.json` (which uses `deny_unknown_fields`).
//! - Never sends API keys, tokens, or session data to `models.dev`.
//! - Only writes to `<bricks_home>/catalog-cache.json` after strict schema and
//!   completeness validation; invalid or failed syncs preserve any previous valid
//!   cache or embedded snapshot.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tauri::Url;

use crate::contract::{
    CatalogModelView, CatalogPricingView, CatalogProviderView, CatalogStateView, IpcErrorCode,
    IpcResult, ModelPatch, PricingEdit, ProviderTemplate, ReasoningProfileEdit,
};
use crate::i18n::{msg, tr};
use crate::services::error;

pub const MODELS_DEV_URL: &str = "https://models.dev/api.json";
pub const OPENCODE_ZEN_MODELS_URL: &str = "https://opencode.ai/inference/v1/models";
pub const OPENCODE_GO_MODELS_URL: &str = "https://opencode.ai/inference/go/v1/models";

const CATALOG_VERSION: u32 = 1;
const FETCH_TIMEOUT: Duration = Duration::from_secs(20);
const LIVE_MODELS_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CATALOG_BYTES: usize = 24 * 1024 * 1024;
const MAX_LIVE_MODELS_BYTES: usize = 2 * 1024 * 1024;
const STALE_AFTER: Duration = Duration::from_secs(6 * 3600);

const EMBEDDED_SNAPSHOT_JSON: &str = include_str!("catalog_snapshot.json");

const ANTHROPIC_ALLOWLIST: &[&str] = &[
    "claude-fable-5-2",
    "claude-fable-5-1",
    "claude-opus-5-5",
    "claude-sonnet-5-5",
    "claude-haiku-5-5",
    "claude-opus-5",
];

const OPENAI_ALLOWLIST: &[&str] = &[
    "gpt-6.3-astra",
    "gpt-6.2-astra",
    "gpt-6.1-astra",
    "gpt-6-astra",
    "gpt-6.2-sol",
    "gpt-6.1-sol",
    "gpt-6-sol",
    "gpt-6.1-terra",
    "gpt-6-luna",
    "gpt-5.6-sol",
];

const OPENROUTER_MIN_DATE: &str = "2026-09-01";
const ZAI_MIN_DATE: &str = "2026-08-01";
const MINIMAX_MIN_DATE: &str = "2026-06-01";
const ALIBABA_MIN_DATE: &str = "2026-09-01";
const MISTRAL_MIN_DATE: &str = "2026-03-01";
const OPENCODE_MIN_DATE: &str = "2026-08-01";
const OLLAMA_CLOUD_MIN_DATE: &str = "2026-06-02";

#[derive(Debug, Clone, Copy)]
struct NativeTemplateSpec {
    id: &'static str,
    name: &'static str,
    brand: &'static str,
    logo: &'static str,
    endpoint: &'static str,
    protocol: &'static str,
    key_url: &'static str,
    live_models_url: Option<&'static str>,
    reasoning_field: Option<&'static str>,
}

const NATIVE_TEMPLATES: &[NativeTemplateSpec] = &[
    NativeTemplateSpec {
        id: "openai",
        name: "OpenAI",
        brand: "OpenAI",
        logo: "openai",
        endpoint: "https://api.openai.com/v1",
        protocol: "responses",
        key_url: "https://platform.openai.com/api-keys",
        live_models_url: None,
        reasoning_field: None,
    },
    NativeTemplateSpec {
        id: "anthropic",
        name: "Anthropic",
        brand: "Anthropic",
        logo: "anthropic",
        endpoint: "https://api.anthropic.com/v1",
        protocol: "anthropic_messages",
        key_url: "https://console.anthropic.com/settings/keys",
        live_models_url: None,
        reasoning_field: None,
    },
    NativeTemplateSpec {
        id: "deepseek",
        name: "DeepSeek",
        brand: "DeepSeek",
        logo: "deepseek",
        endpoint: "https://api.deepseek.com",
        protocol: "chat_completions",
        key_url: "https://platform.deepseek.com/api_keys",
        live_models_url: None,
        reasoning_field: Some("reasoning_content"),
    },
    NativeTemplateSpec {
        id: "zai",
        name: "Z.AI",
        brand: "Z.AI",
        logo: "zai",
        endpoint: "https://api.z.ai/api/paas/v4",
        protocol: "chat_completions",
        key_url: "https://z.ai/manage-apikey/apikey-list",
        live_models_url: None,
        reasoning_field: None,
    },
    NativeTemplateSpec {
        id: "minimax",
        name: "MiniMax",
        brand: "MiniMax",
        logo: "minimax",
        endpoint: "https://api.minimax.io/anthropic/v1",
        protocol: "anthropic_messages",
        key_url: "https://platform.minimax.io/user-center/basic-information/interface-key",
        live_models_url: None,
        reasoning_field: None,
    },
    NativeTemplateSpec {
        id: "moonshotai",
        name: "Moonshot AI",
        brand: "Moonshot AI",
        logo: "moonshotai",
        endpoint: "https://api.moonshot.ai/v1",
        protocol: "chat_completions",
        key_url: "https://platform.moonshot.ai/console/api-keys",
        live_models_url: None,
        reasoning_field: None,
    },
    NativeTemplateSpec {
        id: "alibaba",
        name: "Alibaba",
        brand: "Alibaba",
        logo: "alibaba",
        endpoint: "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
        protocol: "chat_completions",
        key_url: "https://modelstudio.console.alibabacloud.com/?tab=api#/api",
        live_models_url: None,
        reasoning_field: None,
    },
    NativeTemplateSpec {
        id: "mistral",
        name: "Mistral",
        brand: "Mistral",
        logo: "mistral",
        endpoint: "https://api.mistral.ai/v1",
        protocol: "chat_completions",
        key_url: "https://console.mistral.ai/api-keys/",
        live_models_url: None,
        reasoning_field: None,
    },
    NativeTemplateSpec {
        id: "opencode",
        name: "OpenCode Zen",
        brand: "OpenCode",
        logo: "opencode",
        endpoint: "https://opencode.ai/inference/openai/v1",
        protocol: "chat_completions",
        key_url: "https://opencode.ai/auth",
        live_models_url: Some(OPENCODE_ZEN_MODELS_URL),
        reasoning_field: None,
    },
    NativeTemplateSpec {
        id: "opencode-go",
        name: "OpenCode Go",
        brand: "OpenCode",
        logo: "opencode",
        endpoint: "https://opencode.ai/inference/go/openai/v1",
        protocol: "chat_completions",
        key_url: "https://opencode.ai/auth",
        live_models_url: Some(OPENCODE_GO_MODELS_URL),
        reasoning_field: None,
    },
    NativeTemplateSpec {
        id: "ollama-cloud",
        name: "Ollama Cloud",
        brand: "Ollama Cloud",
        logo: "ollama-cloud",
        endpoint: "https://ollama.com/v1",
        protocol: "chat_completions",
        key_url: "https://ollama.com/settings/keys",
        live_models_url: None,
        reasoning_field: None,
    },
    NativeTemplateSpec {
        id: "openrouter",
        name: "OpenRouter",
        brand: "OpenRouter",
        logo: "openrouter",
        endpoint: "https://openrouter.ai/api/v1",
        protocol: "chat_completions",
        key_url: "https://openrouter.ai/settings/keys",
        live_models_url: None,
        reasoning_field: None,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogSource {
    Embedded,
    Cache,
    Live,
}

impl CatalogSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            CatalogSource::Embedded => "embedded",
            CatalogSource::Cache => "cache",
            CatalogSource::Live => "live",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CatalogPricingRecord {
    pub input: String,
    pub output: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CatalogModelRecord {
    pub id: String,
    pub name: String,
    pub provider_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lab: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lab_logo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_date: Option<String>,
    pub protocol: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub context_window: u64,
    pub max_input_tokens: u64,
    pub max_output_tokens: u64,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(default)]
    pub reasoning_efforts: Vec<String>,
    #[serde(default)]
    pub reasoning_toggle: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_reasoning_effort: Option<String>,
    #[serde(default = "default_true")]
    pub tool_call: bool,
    #[serde(default)]
    pub structured_output: bool,
    #[serde(default)]
    pub input_modalities: Vec<String>,
    #[serde(default)]
    pub output_modalities: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing: Option<CatalogPricingRecord>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CatalogSnapshot {
    pub version: u32,
    pub synced_at: String,
    pub providers: BTreeMap<String, Vec<CatalogModelRecord>>,
}

static EMBEDDED_SNAPSHOT: LazyLock<CatalogSnapshot> = LazyLock::new(|| {
    serde_json::from_str(EMBEDDED_SNAPSHOT_JSON).expect("embedded catalog_snapshot.json is valid")
});

#[derive(Debug)]
struct CatalogRuntime {
    snapshot: CatalogSnapshot,
    source: CatalogSource,
    syncing: bool,
    last_error: Option<String>,
    live_sets: HashMap<String, HashSet<String>>,
}

/// Thread-safe curated catalog store backed by embedded snapshot +
/// `<bricks_home>/catalog-cache.json`.
pub struct CatalogStore {
    cache_path: PathBuf,
    runtime: RwLock<CatalogRuntime>,
    refresh_lock: tokio::sync::Mutex<()>,
}

/// Model payload written into `config.json` when creating/updating from template.
#[derive(Debug, Clone)]
pub struct TemplateModel {
    pub id: String,
    pub patch: ModelPatch,
    pub protocol: Option<String>,
    pub endpoint: Option<String>,
}

impl NativeTemplateSpec {
    fn to_contract(self) -> ProviderTemplate {
        ProviderTemplate {
            id: self.id.to_string(),
            name: self.name.to_string(),
            brand: self.brand.to_string(),
            logo: self.logo.to_string(),
            endpoint: self.endpoint.to_string(),
            protocol: self.protocol.to_string(),
            key_url: self.key_url.to_string(),
        }
    }
}

impl CatalogStore {
    pub fn load_at(cache_path: PathBuf) -> Self {
        let (snapshot, source) = match load_validated_cache(&cache_path) {
            Ok(cached) => (cached, CatalogSource::Cache),
            Err(_) => (EMBEDDED_SNAPSHOT.clone(), CatalogSource::Embedded),
        };
        Self {
            cache_path,
            runtime: RwLock::new(CatalogRuntime {
                snapshot,
                source,
                syncing: false,
                last_error: None,
                live_sets: HashMap::new(),
            }),
            refresh_lock: tokio::sync::Mutex::new(()),
        }
    }

    pub fn in_home(home: &Path) -> Self {
        Self::load_at(home.join("catalog-cache.json"))
    }

    pub fn cache_path(&self) -> &Path {
        &self.cache_path
    }

    pub fn needs_background_refresh(&self) -> bool {
        let Ok(meta) = fs::metadata(&self.cache_path) else {
            return true;
        };
        let Ok(modified) = meta.modified() else {
            return true;
        };
        match SystemTime::now().duration_since(modified) {
            Ok(age) => age >= STALE_AFTER,
            Err(_) => false,
        }
    }

    pub fn state_view(&self) -> CatalogStateView {
        let guard = self.runtime.read();
        let providers = NATIVE_TEMPLATES
            .iter()
            .map(|spec| {
                let mut models = guard
                    .snapshot
                    .providers
                    .get(spec.id)
                    .cloned()
                    .unwrap_or_default();
                if let Some(live) = guard.live_sets.get(spec.id) {
                    let filtered: Vec<_> = models
                        .iter()
                        .filter(|m| live.contains(&m.id))
                        .cloned()
                        .collect();
                    if !filtered.is_empty() {
                        models = filtered;
                    }
                }
                CatalogProviderView {
                    id: spec.id.to_string(),
                    name: spec.name.to_string(),
                    brand: spec.brand.to_string(),
                    logo: spec.logo.to_string(),
                    endpoint: spec.endpoint.to_string(),
                    protocol: spec.protocol.to_string(),
                    key_url: spec.key_url.to_string(),
                    models: models.into_iter().map(record_to_view).collect(),
                }
            })
            .collect();
        CatalogStateView {
            synced_at: Some(guard.snapshot.synced_at.clone()),
            source: guard.source.as_str().to_string(),
            syncing: guard.syncing,
            last_error: guard.last_error.clone(),
            providers,
        }
    }

    pub async fn refresh(&self) -> Result<CatalogStateView, String> {
        self.refresh_from_urls(
            MODELS_DEV_URL,
            Some(OPENCODE_ZEN_MODELS_URL),
            Some(OPENCODE_GO_MODELS_URL),
        )
        .await
    }

    pub async fn refresh_from_urls(
        &self,
        catalog_url: &str,
        zen_models_url: Option<&str>,
        go_models_url: Option<&str>,
    ) -> Result<CatalogStateView, String> {
        let _lock = self.refresh_lock.lock().await;
        {
            let mut guard = self.runtime.write();
            guard.syncing = true;
            guard.last_error = None;
        }

        let res = async {
            let raw = fetch_json_bounded(catalog_url, FETCH_TIMEOUT, MAX_CATALOG_BYTES).await?;
            let now = now_rfc3339();
            let next_snapshot = curate_models_dev(&raw, &now)?;
            validate_snapshot(&next_snapshot)?;
            write_cache_atomic(&self.cache_path, &next_snapshot)?;

            let mut live_sets = HashMap::new();
            if let Some(url) = zen_models_url
                && let Some(ids) = fetch_live_model_ids(url).await
            {
                live_sets.insert("opencode".to_string(), ids);
            }
            if let Some(url) = go_models_url
                && let Some(ids) = fetch_live_model_ids(url).await
            {
                live_sets.insert("opencode-go".to_string(), ids);
            }
            Ok::<(CatalogSnapshot, HashMap<String, HashSet<String>>), String>((
                next_snapshot,
                live_sets,
            ))
        }
        .await;

        match res {
            Ok((next_snapshot, live_sets)) => {
                let mut guard = self.runtime.write();
                guard.snapshot = next_snapshot;
                guard.source = CatalogSource::Live;
                guard.syncing = false;
                guard.last_error = None;
                if !live_sets.is_empty() {
                    guard.live_sets = live_sets;
                }
                drop(guard);
                Ok(self.state_view())
            }
            Err(err) => {
                let mut guard = self.runtime.write();
                guard.syncing = false;
                guard.last_error = Some(err.clone());
                Err(err)
            }
        }
    }

    pub async fn models_for_template(
        &self,
        t: &ProviderTemplate,
        selected_model_ids: Option<&[String]>,
        target_protocol: Option<&str>,
    ) -> IpcResult<Vec<TemplateModel>> {
        let mut records = {
            let guard = self.runtime.read();
            guard
                .snapshot
                .providers
                .get(&t.id)
                .cloned()
                .unwrap_or_default()
        };

        if let Some(spec) = NATIVE_TEMPLATES.iter().find(|s| s.id == t.id)
            && let Some(live_url) = spec.live_models_url
            && let Some(live_ids) = fetch_live_model_ids(live_url).await
        {
            {
                let mut guard = self.runtime.write();
                guard.live_sets.insert(t.id.clone(), live_ids.clone());
            }
            let intersected: Vec<_> = records
                .iter()
                .filter(|r| live_ids.contains(&r.id))
                .cloned()
                .collect();
            if !intersected.is_empty() {
                records = intersected;
            }
        }

        if let Some(selected) = selected_model_ids {
            let wanted: HashSet<&str> = selected.iter().map(String::as_str).collect();
            records.retain(|r| wanted.contains(r.id.as_str()));
        }

        if records.is_empty() {
            return Err(error(
                IpcErrorCode::Invalid,
                tr!(msg::CATALOG_HAS_NO_MODEL, name = t.name),
            ));
        }

        let adapt_openai_family = target_protocol.is_some();
        let target = target_protocol.unwrap_or(&t.protocol);
        Ok(records
            .iter()
            .map(|r| record_to_template_model(r, target, adapt_openai_family))
            .collect())
    }
}

pub fn templates() -> Vec<ProviderTemplate> {
    NATIVE_TEMPLATES
        .iter()
        .copied()
        .map(NativeTemplateSpec::to_contract)
        .collect()
}

pub fn template_auth(id: &str) -> (&'static str, Option<&'static str>) {
    match id {
        "anthropic" | "minimax" => ("api_key_header", Some("x-api-key")),
        _ => ("bearer", None),
    }
}

pub fn template_reasoning_field(id: &str) -> Option<&'static str> {
    NATIVE_TEMPLATES
        .iter()
        .find(|spec| spec.id == id)
        .and_then(|spec| spec.reasoning_field)
}

pub fn template(id: &str) -> IpcResult<ProviderTemplate> {
    NATIVE_TEMPLATES
        .iter()
        .find(|spec| spec.id == id)
        .copied()
        .map(NativeTemplateSpec::to_contract)
        .ok_or_else(|| error(IpcErrorCode::NotFound, tr!(msg::UNKNOWN_TEMPLATE, id = id)))
}

/// Brand mark key inferred strictly from the endpoint host.
pub fn logo_of(endpoint: &str) -> Option<&'static str> {
    let url = Url::parse(endpoint).ok()?;
    let host = url.host_str()?.to_ascii_lowercase();
    if host == "api.openai.com" {
        Some("openai")
    } else if host == "api.anthropic.com" {
        Some("anthropic")
    } else if host == "api.deepseek.com" {
        Some("deepseek")
    } else if host == "api.z.ai"
        || host == "z.ai"
        || host.ends_with(".z.ai")
        || host == "open.bigmodel.cn"
        || host.ends_with(".bigmodel.cn")
    {
        Some("zai")
    } else if host == "api.minimax.io" || host == "api.minimaxi.com" {
        Some("minimax")
    } else if host == "api.moonshot.ai" || host == "api.moonshot.cn" {
        Some("moonshotai")
    } else if host == "dashscope-intl.aliyuncs.com"
        || host == "dashscope.aliyuncs.com"
        || host.ends_with(".dashscope.aliyuncs.com")
    {
        Some("alibaba")
    } else if host == "api.mistral.ai" {
        Some("mistral")
    } else if host == "opencode.ai" || host.ends_with(".opencode.ai") {
        Some("opencode")
    } else if host == "ollama.com" || host.ends_with(".ollama.com") {
        Some("ollama-cloud")
    } else if host == "openrouter.ai" || host.ends_with(".openrouter.ai") {
        Some("openrouter")
    } else {
        None
    }
}

/// Parses and curates all native providers from a raw `models.dev/api.json` payload.
pub fn curate_models_dev(raw: &Value, synced_at: &str) -> Result<CatalogSnapshot, String> {
    let root = raw
        .as_object()
        .ok_or_else(|| "models.dev payload is not a JSON object".to_string())?;
    let mut providers = BTreeMap::new();
    for spec in NATIVE_TEMPLATES {
        let Some(entry) = root.get(spec.id) else {
            continue;
        };
        let models = curate_provider_models(spec.id, entry);
        providers.insert(spec.id.to_string(), models);
    }
    let snapshot = CatalogSnapshot {
        version: CATALOG_VERSION,
        synced_at: synced_at.to_string(),
        providers,
    };
    validate_snapshot(&snapshot)?;
    Ok(snapshot)
}

fn curate_provider_models(provider_id: &str, entry: &Value) -> Vec<CatalogModelRecord> {
    let Some(models_obj) = entry.get("models").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (id, raw) in models_obj {
        if !keep_model(provider_id, id, raw) {
            continue;
        }
        if let Some(rec) = parse_model_record(provider_id, id, raw) {
            out.push(rec);
        }
    }
    out.sort_by(|a, b| {
        b.release_date
            .as_deref()
            .unwrap_or("")
            .cmp(a.release_date.as_deref().unwrap_or(""))
            .then_with(|| b.id.cmp(&a.id))
    });
    out
}

fn keep_model(provider_id: &str, id: &str, raw: &Value) -> bool {
    if raw.get("status").and_then(Value::as_str) == Some("deprecated") {
        return false;
    }
    if raw.get("tool_call").and_then(Value::as_bool) == Some(false) {
        return false;
    }
    if !has_text_io(raw) {
        return false;
    }

    let date = raw
        .get("release_date")
        .and_then(Value::as_str)
        .unwrap_or("");
    let npm = raw
        .pointer("/provider/npm")
        .and_then(Value::as_str)
        .unwrap_or("");

    match provider_id {
        "openai" => OPENAI_ALLOWLIST.contains(&id),
        "anthropic" => ANTHROPIC_ALLOWLIST.contains(&id),
        "openrouter" => is_iso_date_at_least(date, OPENROUTER_MIN_DATE),
        "opencode" | "opencode-go" => {
            if npm == "@ai-sdk/google" {
                return false;
            }
            if !is_iso_date_at_least(date, OPENCODE_MIN_DATE) {
                return false;
            }
            if id.starts_with("claude-") && !ANTHROPIC_ALLOWLIST.contains(&id) {
                return false;
            }
            if id.starts_with("gpt-") && !OPENAI_ALLOWLIST.contains(&id) {
                return false;
            }
            true
        }
        "deepseek" => true,
        "zai" => is_iso_date_at_least(date, ZAI_MIN_DATE),
        "minimax" => is_iso_date_at_least(date, MINIMAX_MIN_DATE),
        "moonshotai" => true,
        "alibaba" => is_iso_date_at_least(date, ALIBABA_MIN_DATE),
        "mistral" => is_iso_date_at_least(date, MISTRAL_MIN_DATE) && !id.ends_with("-latest"),
        "ollama-cloud" => is_iso_date_at_least(date, OLLAMA_CLOUD_MIN_DATE),
        _ => true,
    }
}

fn is_iso_date_at_least(date: &str, floor: &str) -> bool {
    date.len() >= 10 && date.as_bytes()[4] == b'-' && date.as_bytes()[7] == b'-' && date >= floor
}

fn has_text_io(raw: &Value) -> bool {
    let input_has = raw
        .pointer("/modalities/input")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().any(|v| v.as_str() == Some("text")))
        .unwrap_or(true);
    let output_has = raw
        .pointer("/modalities/output")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().any(|v| v.as_str() == Some("text")))
        .unwrap_or(true);
    input_has && output_has
}

fn parse_model_record(provider_id: &str, id: &str, raw: &Value) -> Option<CatalogModelRecord> {
    let limit = raw.get("limit")?;
    let context_window = limit.get("context").and_then(Value::as_u64).unwrap_or(0);
    let max_output_tokens = limit.get("output").and_then(Value::as_u64).unwrap_or(0);
    let max_input_tokens = limit
        .get("input")
        .and_then(Value::as_u64)
        .filter(|&n| n > 0)
        .unwrap_or_else(|| {
            if context_window > max_output_tokens {
                context_window.saturating_sub(max_output_tokens)
            } else {
                context_window
            }
        });
    if max_input_tokens == 0 || max_output_tokens == 0 {
        return None;
    }

    let name = raw
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(id)
        .to_string();
    let family = raw
        .get("family")
        .and_then(Value::as_str)
        .map(str::to_string);
    let release_date = raw
        .get("release_date")
        .and_then(Value::as_str)
        .map(str::to_string);
    let npm = raw
        .pointer("/provider/npm")
        .and_then(Value::as_str)
        .unwrap_or("");

    let (protocol, endpoint) = resolve_protocol_and_endpoint(provider_id, id, npm);
    let (reasoning_efforts, reasoning_toggle) = extract_reasoning_options(raw);
    let reasoning = raw
        .get("reasoning")
        .and_then(Value::as_bool)
        .unwrap_or(!reasoning_efforts.is_empty() || reasoning_toggle);
    let default_reasoning_effort = default_effort_of(&reasoning_efforts);
    let (lab, lab_logo) = infer_creator_lab(id, family.as_deref(), provider_id);

    Some(CatalogModelRecord {
        id: id.to_string(),
        name,
        provider_id: provider_id.to_string(),
        lab,
        lab_logo,
        family,
        release_date,
        protocol,
        endpoint,
        context_window: if context_window > 0 {
            context_window
        } else {
            max_input_tokens
        },
        max_input_tokens,
        max_output_tokens,
        reasoning,
        reasoning_efforts,
        reasoning_toggle,
        default_reasoning_effort,
        tool_call: raw
            .get("tool_call")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        structured_output: raw
            .get("structured_output")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        input_modalities: map_modalities(raw.pointer("/modalities/input")),
        output_modalities: map_modalities(raw.pointer("/modalities/output")),
        pricing: extract_pricing(raw.get("cost")),
    })
}

fn resolve_protocol_and_endpoint(
    provider_id: &str,
    model_id: &str,
    npm: &str,
) -> (String, Option<String>) {
    match provider_id {
        "openai" => ("responses".to_string(), None),
        "anthropic" | "minimax" => ("anthropic_messages".to_string(), None),
        "opencode" => {
            if npm == "@ai-sdk/anthropic" {
                (
                    "anthropic_messages".to_string(),
                    Some("https://opencode.ai/inference/anthropic/v1".to_string()),
                )
            } else if npm == "@ai-sdk/openai" && model_id.starts_with("gpt-") {
                ("responses".to_string(), None)
            } else {
                ("chat_completions".to_string(), None)
            }
        }
        "opencode-go" => {
            if npm == "@ai-sdk/anthropic" {
                (
                    "anthropic_messages".to_string(),
                    Some("https://opencode.ai/inference/go/anthropic/v1".to_string()),
                )
            } else if npm == "@ai-sdk/openai" && model_id.starts_with("gpt-") {
                ("responses".to_string(), None)
            } else {
                ("chat_completions".to_string(), None)
            }
        }
        _ => ("chat_completions".to_string(), None),
    }
}

fn extract_reasoning_options(raw: &Value) -> (Vec<String>, bool) {
    let mut efforts = Vec::new();
    let mut toggle = false;
    let Some(opts) = raw.get("reasoning_options").and_then(Value::as_array) else {
        return (efforts, toggle);
    };
    for opt in opts {
        match opt.get("type").and_then(Value::as_str) {
            Some("effort") => {
                if let Some(vals) = opt.get("values").and_then(Value::as_array) {
                    efforts = vals
                        .iter()
                        .filter_map(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect();
                }
            }
            Some("toggle") => toggle = true,
            _ => {}
        }
    }
    (efforts, toggle)
}

fn default_effort_of(efforts: &[String]) -> Option<String> {
    if efforts.is_empty() {
        return None;
    }
    for preferred in ["medium", "high", "low"] {
        if efforts.iter().any(|e| e == preferred) {
            return Some(preferred.to_string());
        }
    }
    efforts.first().cloned()
}

pub fn infer_creator_lab(
    model_id: &str,
    family: Option<&str>,
    provider_id: &str,
) -> (Option<String>, Option<String>) {
    let combined = format!(
        "{} {}",
        model_id.to_ascii_lowercase(),
        family.unwrap_or("").to_ascii_lowercase()
    );
    let mid = model_id.to_ascii_lowercase();
    let hit = if combined.contains("claude") || mid.starts_with("anthropic/") {
        Some(("Anthropic", Some("anthropic")))
    } else if combined.contains("gpt-") || mid.starts_with("openai/") {
        Some(("OpenAI", Some("openai")))
    } else if combined.contains("deepseek") {
        Some(("DeepSeek", Some("deepseek")))
    } else if combined.contains("glm")
        || mid.starts_with("z-ai/")
        || mid.starts_with("zai-")
        || mid.starts_with("zhipu/")
    {
        Some(("Z.AI", Some("zai")))
    } else if combined.contains("minimax") {
        Some(("MiniMax", Some("minimax")))
    } else if combined.contains("kimi") || combined.contains("moonshot") {
        Some(("Moonshot AI", Some("moonshotai")))
    } else if combined.contains("qwen") || mid.starts_with("alibaba/") {
        Some(("Alibaba", Some("alibaba")))
    } else if combined.contains("mistral")
        || combined.contains("ministral")
        || combined.contains("codestral")
    {
        Some(("Mistral", Some("mistral")))
    } else if combined.contains("gemini")
        || mid.starts_with("google/")
        || combined.contains("lyria")
        || combined.contains("nano-banana")
    {
        Some(("Google", Some("google")))
    } else if combined.contains("grok") || mid.starts_with("x-ai/") {
        Some(("xAI", Some("xai")))
    } else if combined.contains("muse-") || mid.starts_with("meta/") || combined.contains("llama") {
        Some(("Meta", Some("meta")))
    } else if combined.contains("nemotron") || mid.starts_with("nvidia/") {
        Some(("NVIDIA", Some("nvidia")))
    } else if combined.contains("mimo") || mid.starts_with("xiaomi/") {
        Some(("Xiaomi", Some("xiaomi")))
    } else if combined.contains("ergo") || mid.starts_with("amazon/") || combined.contains("nova") {
        Some(("Amazon", Some("amazon-bedrock")))
    } else if combined.contains("step-") || mid.starts_with("stepfun/") {
        Some(("StepFun", Some("stepfun")))
    } else if mid.starts_with("tencent/") {
        Some(("Tencent", None))
    } else if mid.starts_with("baidu/") {
        Some(("Baidu", None))
    } else if mid.starts_with("upstage/") {
        Some(("Upstage", None))
    } else if mid.starts_with("liquid/") {
        Some(("Liquid", None))
    } else {
        match provider_id {
            "openai" => Some(("OpenAI", Some("openai"))),
            "anthropic" => Some(("Anthropic", Some("anthropic"))),
            "deepseek" => Some(("DeepSeek", Some("deepseek"))),
            "zai" => Some(("Z.AI", Some("zai"))),
            "minimax" => Some(("MiniMax", Some("minimax"))),
            "moonshotai" => Some(("Moonshot AI", Some("moonshotai"))),
            "alibaba" => Some(("Alibaba", Some("alibaba"))),
            "mistral" => Some(("Mistral", Some("mistral"))),
            _ => None,
        }
    };
    match hit {
        Some((name, logo)) => (Some(name.to_string()), logo.map(str::to_string)),
        None => (None, None),
    }
}

fn map_modalities(arr: Option<&Value>) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(items) = arr.and_then(Value::as_array) {
        for item in items {
            let Some(raw) = item.as_str() else { continue };
            let mapped = if raw == "pdf" { "document" } else { raw };
            if matches!(mapped, "text" | "image" | "audio" | "video" | "document")
                && !out.iter().any(|existing| existing == mapped)
            {
                out.push(mapped.to_string());
            }
        }
    }
    if out.is_empty() {
        out.push("text".to_string());
    }
    out
}

fn extract_pricing(cost: Option<&Value>) -> Option<CatalogPricingRecord> {
    let cost = cost?.as_object()?;
    let input = format_price(cost.get("input")?)?;
    let output = format_price(cost.get("output")?)?;
    let cache_read = cost.get("cache_read").and_then(format_price);
    let cache_write = cost.get("cache_write").and_then(format_price);
    Some(CatalogPricingRecord {
        input,
        output,
        cache_read,
        cache_write,
    })
}

fn format_price(value: &Value) -> Option<String> {
    let n = value.as_f64()?;
    if !n.is_finite() || n < 0.0 {
        return None;
    }
    let s = format!("{n:.6}");
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    Some(if trimmed.is_empty() {
        "0".to_string()
    } else {
        trimmed.to_string()
    })
}

fn record_to_view(r: CatalogModelRecord) -> CatalogModelView {
    CatalogModelView {
        id: r.id,
        name: r.name,
        provider_id: r.provider_id,
        lab: r.lab,
        lab_logo: r.lab_logo,
        family: r.family,
        release_date: r.release_date,
        protocol: r.protocol,
        endpoint: r.endpoint,
        context_window: r.context_window,
        max_input_tokens: r.max_input_tokens,
        max_output_tokens: r.max_output_tokens,
        reasoning: r.reasoning,
        reasoning_efforts: r.reasoning_efforts,
        reasoning_toggle: r.reasoning_toggle,
        default_reasoning_effort: r.default_reasoning_effort,
        tool_call: r.tool_call,
        structured_output: r.structured_output,
        input_modalities: r.input_modalities,
        output_modalities: r.output_modalities,
        pricing: r.pricing.map(|p| CatalogPricingView {
            input: p.input,
            output: p.output,
            cache_read: p.cache_read,
            cache_write: p.cache_write,
        }),
    }
}

fn slug_model_id(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_dash = false;
    for c in raw.chars() {
        let keep = c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
        if keep {
            if out.is_empty() && !c.is_ascii_alphanumeric() {
                continue;
            }
            out.push(c);
            prev_dash = c == '-';
        } else if !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "model".to_string()
    } else {
        out
    }
}

fn is_openai_family(protocol: &str) -> bool {
    matches!(protocol, "chat_completions" | "responses")
}

fn record_to_template_model(
    r: &CatalogModelRecord,
    target_protocol: &str,
    adapt_openai_family: bool,
) -> TemplateModel {
    let (effective_protocol, protocol_override) =
        if adapt_openai_family && is_openai_family(&r.protocol) && is_openai_family(target_protocol)
        {
            (target_protocol, None)
        } else {
            (
                r.protocol.as_str(),
                (r.protocol != target_protocol).then(|| r.protocol.clone()),
            )
        };
    let profiles = build_reasoning_profiles(
        effective_protocol,
        r.reasoning,
        &r.reasoning_efforts,
        r.reasoning_toggle,
    )
    .into_iter()
    .map(|(id, label, parameters)| ReasoningProfileEdit {
        id,
        label: Some(label),
        parameters,
        remove: Vec::new(),
    })
    .collect::<Vec<_>>();

    let pricing = r.pricing.as_ref().map(|p| PricingEdit {
        input: p.input.clone(),
        output: p.output.clone(),
        cache_read: p.cache_read.clone().unwrap_or_else(|| "0".to_string()),
    });

    TemplateModel {
        id: slug_model_id(&r.id),
        patch: ModelPatch {
            name: Some(r.name.clone()),
            api_model: Some(r.id.clone()),
            max_input_tokens: Some(r.max_input_tokens),
            max_output_tokens: Some(r.max_output_tokens),
            input_modalities: Some(r.input_modalities.clone()),
            pricing,
            profiles: (!profiles.is_empty()).then_some(profiles),
            async_tool_calls: None,
            enabled: Some(true),
        },
        protocol: protocol_override,
        endpoint: r.endpoint.clone(),
    }
}

fn build_reasoning_profiles(
    protocol: &str,
    reasoning: bool,
    efforts: &[String],
    toggle: bool,
) -> Vec<(String, String, Value)> {
    if !efforts.is_empty() {
        return efforts
            .iter()
            .map(|effort| {
                (
                    effort.clone(),
                    effort_label(effort),
                    effort_parameters(protocol, effort),
                )
            })
            .collect();
    }
    if reasoning || toggle {
        return match protocol {
            "anthropic_messages" => vec![(
                "high".to_string(),
                effort_label("high"),
                effort_parameters(protocol, "high"),
            )],
            "responses" | "chat_completions" => vec![
                (
                    "medium".to_string(),
                    effort_label("medium"),
                    effort_parameters(protocol, "medium"),
                ),
                (
                    "high".to_string(),
                    effort_label("high"),
                    effort_parameters(protocol, "high"),
                ),
            ],
            _ => Vec::new(),
        };
    }
    Vec::new()
}

fn effort_label(effort: &str) -> String {
    let mut chars = effort.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn effort_parameters(protocol: &str, effort: &str) -> Value {
    let mut map = Map::new();
    match protocol {
        "responses" => {
            map.insert("reasoning".to_string(), json!({ "effort": effort }));
        }
        "chat_completions" => {
            map.insert(
                "reasoning_effort".to_string(),
                Value::String(effort.to_string()),
            );
        }
        "anthropic_messages" => {
            if effort == "none" {
                map.insert("thinking".to_string(), json!({ "type": "disabled" }));
            } else {
                map.insert("thinking".to_string(), json!({ "type": "adaptive" }));
                map.insert("output_config".to_string(), json!({ "effort": effort }));
            }
        }
        _ => {}
    }
    Value::Object(map)
}

fn validate_snapshot(snapshot: &CatalogSnapshot) -> Result<(), String> {
    if snapshot.version != CATALOG_VERSION {
        return Err(format!("unsupported catalog version {}", snapshot.version));
    }
    if snapshot.synced_at.trim().is_empty() {
        return Err("catalog synced_at must not be empty".to_string());
    }
    for required in ["openai", "anthropic", "deepseek", "openrouter"] {
        let count = snapshot.providers.get(required).map(Vec::len).unwrap_or(0);
        if count == 0 {
            return Err(format!(
                "catalog validation failed: provider '{required}' has 0 models"
            ));
        }
    }
    Ok(())
}

fn load_validated_cache(path: &Path) -> Result<CatalogSnapshot, String> {
    if path.as_os_str().is_empty() {
        return Err("empty cache path".to_string());
    }
    let text = fs::read_to_string(path).map_err(|e| format!("read cache: {e}"))?;
    let parsed: CatalogSnapshot =
        serde_json::from_str(&text).map_err(|e| format!("parse cache: {e}"))?;
    validate_snapshot(&parsed)?;
    Ok(parsed)
}

fn write_cache_atomic(path: &Path, snapshot: &CatalogSnapshot) -> Result<(), String> {
    if path.as_os_str().is_empty() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create cache dir: {e}"))?;
    }
    let json = serde_json::to_vec_pretty(snapshot).map_err(|e| format!("serialize cache: {e}"))?;
    let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
    {
        let mut f = fs::File::create(&tmp).map_err(|e| format!("create temp cache: {e}"))?;
        f.write_all(&json)
            .map_err(|e| format!("write temp cache: {e}"))?;
        f.sync_all().map_err(|e| format!("sync temp cache: {e}"))?;
    }
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("rename cache: {e}")
    })?;
    Ok(())
}

async fn fetch_json_bounded(
    url: &str,
    timeout: Duration,
    max_bytes: usize,
) -> Result<Value, String> {
    let response = bricks_types::http::client()
        .get(url)
        .header("user-agent", bricks_provider::USER_AGENT)
        .timeout(timeout)
        .send()
        .await
        .map_err(|e| format!("fetch {url}: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("fetch {url}: HTTP {}", response.status().as_u16()));
    }
    if let Some(len) = response.content_length()
        && len as usize > max_bytes
    {
        return Err(format!("fetch {url}: response too large ({len} bytes)"));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|e| format!("read {url}: {e}"))?;
    if bytes.len() > max_bytes {
        return Err(format!(
            "fetch {url}: response exceeded max size ({} > {max_bytes})",
            bytes.len()
        ));
    }
    serde_json::from_slice(&bytes).map_err(|e| format!("parse {url}: {e}"))
}

async fn fetch_live_model_ids(url: &str) -> Option<HashSet<String>> {
    let val = fetch_json_bounded(url, LIVE_MODELS_TIMEOUT, MAX_LIVE_MODELS_BYTES)
        .await
        .ok()?;
    let data = val.get("data")?.as_array()?;
    let ids: HashSet<String> = data
        .iter()
        .filter_map(|item| item.get("id").and_then(Value::as_str).map(str::to_string))
        .collect();
    (!ids.is_empty()).then_some(ids)
}

fn now_rfc3339() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format_unix_rfc3339(secs)
}

fn format_unix_rfc3339(secs: u64) -> String {
    // Civil date from Unix epoch seconds (Howard Hinnant's algorithm).
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let min = (rem % 3_600) / 60;
    let sec = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use tempfile::TempDir;

    fn sample_raw_catalog() -> Value {
        json!({
            "openai": {
                "models": {
                    "gpt-6.3-astra": {
                        "name": "GPT-6.3 Astra",
                        "family": "gpt-astra",
                        "release_date": "2026-12-11",
                        "tool_call": true,
                        "structured_output": true,
                        "reasoning": true,
                        "reasoning_options": [{ "type": "effort", "values": ["low", "medium", "high", "xhigh", "max"] }],
                        "modalities": { "input": ["text", "image", "pdf"], "output": ["text"] },
                        "limit": { "context": 1050000, "output": 128000 },
                        "cost": { "input": 8, "output": 40, "cache_read": 0.4, "cache_write": 10 }
                    },
                    "gpt-6.3-astra-healthcare": {
                        "name": "GPT-6.3 Astra Healthcare",
                        "release_date": "2026-12-11",
                        "limit": { "context": 1050000, "output": 128000 }
                    },
                    "gpt-6.2-sol": {
                        "name": "GPT-6.2 Sol",
                        "release_date": "2026-11-17",
                        "limit": { "context": 1050000, "output": 128000 }
                    },
                    "gpt-6-sol": {
                        "name": "GPT-6 Sol",
                        "release_date": "2026-09-22",
                        "limit": { "context": 1050000, "input": 922000, "output": 128000 }
                    },
                    "gpt-5.6-sol": {
                        "name": "GPT-5.6 Sol",
                        "release_date": "2026-07-09",
                        "limit": { "context": 1050000, "output": 128000 }
                    },
                    "gpt-4o": {
                        "name": "GPT-4o",
                        "status": "deprecated",
                        "release_date": "2024-05-13",
                        "limit": { "context": 128000, "output": 16384 }
                    },
                    "gpt-5.4": {
                        "name": "GPT-5.4",
                        "release_date": "2026-03-05",
                        "limit": { "context": 1050000, "output": 128000 }
                    }
                }
            },
            "anthropic": {
                "models": {
                    "claude-fable-5-2": {
                        "name": "Claude Fable 5.2",
                        "family": "claude-fable",
                        "release_date": "2026-11-09",
                        "reasoning": true,
                        "reasoning_options": [{ "type": "effort", "values": ["low", "medium", "high", "max"] }],
                        "limit": { "context": 1000000, "output": 128000 }
                    },
                    "claude-opus-5-5": {
                        "name": "Claude Opus 5.5",
                        "release_date": "2026-09-22",
                        "limit": { "context": 1000000, "output": 128000 }
                    },
                    "claude-opus-5": {
                        "name": "Claude Opus 5",
                        "release_date": "2026-07-24",
                        "limit": { "context": 1000000, "output": 128000 }
                    },
                    "claude-sonnet-5": {
                        "name": "Claude Sonnet 5",
                        "release_date": "2026-06-29",
                        "limit": { "context": 1000000, "output": 128000 }
                    },
                    "claude-opus-4-5": {
                        "name": "Claude Opus 4.5",
                        "status": "deprecated",
                        "release_date": "2025-11-24",
                        "limit": { "context": 200000, "output": 64000 }
                    }
                }
            },
            "deepseek": {
                "models": {
                    "deepseek-flash": {
                        "name": "DeepSeek V4.1 Flash 1214",
                        "release_date": "2026-12-14",
                        "limit": { "context": 1048576, "output": 393216 }
                    },
                    "deepseek-v4-flash": {
                        "name": "DeepSeek V4 Flash",
                        "status": "deprecated",
                        "release_date": "2026-12-14",
                        "limit": { "context": 1048576, "output": 393216 }
                    }
                }
            },
            "openrouter": {
                "models": {
                    "openai/gpt-6.3-astra": {
                        "name": "GPT-6.3 Astra",
                        "release_date": "2026-12-11",
                        "limit": { "context": 1050000, "output": 128000 }
                    },
                    "anthropic/claude-opus-4-6": {
                        "name": "Claude Opus 4.6",
                        "release_date": "2026-02-04",
                        "limit": { "context": 1000000, "output": 128000 }
                    },
                    "vendor/undated-model": {
                        "name": "Undated Model",
                        "limit": { "context": 128000, "output": 8192 }
                    },
                    "vendor/deprecated-new": {
                        "name": "Deprecated New",
                        "status": "deprecated",
                        "release_date": "2026-12-01",
                        "limit": { "context": 128000, "output": 8192 }
                    }
                }
            },
            "opencode": {
                "models": {
                    "glm-5.3": {
                        "name": "GLM-5.3",
                        "family": "glm",
                        "release_date": "2026-08-14",
                        "limit": { "context": 1000000, "output": 131072 }
                    },
                    "claude-fable-5-2": {
                        "name": "Claude Fable 5.2",
                        "family": "claude-fable",
                        "release_date": "2026-11-09",
                        "provider": { "npm": "@ai-sdk/anthropic" },
                        "limit": { "context": 1000000, "output": 128000 }
                    },
                    "gemini-4-neon": {
                        "name": "Gemini 4 Neon",
                        "family": "gemini",
                        "release_date": "2026-11-18",
                        "provider": { "npm": "@ai-sdk/google" },
                        "limit": { "context": 1048576, "output": 65536 }
                    }
                }
            },
            "opencode-go": {
                "models": {
                    "glm-5.4": {
                        "name": "GLM-5.4",
                        "family": "glm",
                        "release_date": "2026-12-03",
                        "limit": { "context": 1000000, "output": 131072 }
                    }
                }
            },
            "ollama-cloud": {
                "models": {
                    "minimax-m3": {
                        "name": "MiniMax M3",
                        "family": "minimax",
                        "release_date": "2026-06-01",
                        "limit": { "context": 1000000, "output": 524288 }
                    },
                    "nemotron-3-ultra": {
                        "name": "Nemotron 3 Ultra",
                        "family": "nemotron",
                        "release_date": "2026-06-04",
                        "limit": { "context": 262144, "output": 128000 }
                    }
                }
            }
        })
    }

    fn spawn_one_shot_http(status: &str, body: String) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let status = status.to_string();
        std::thread::spawn(move || {
            for _ in 0..2 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });
        format!("http://{addr}/mock")
    }

    #[test]
    fn templates_are_exposed_in_exact_order() {
        let all = templates();
        let ids: Vec<&str> = all.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "openai",
                "anthropic",
                "deepseek",
                "zai",
                "minimax",
                "moonshotai",
                "alibaba",
                "mistral",
                "opencode",
                "opencode-go",
                "ollama-cloud",
                "openrouter",
            ]
        );
        assert_eq!(all[0].endpoint, "https://api.openai.com/v1");
        assert_eq!(all[0].protocol, "responses");
        assert_eq!(all[1].protocol, "anthropic_messages");
        assert_eq!(all[2].endpoint, "https://api.deepseek.com");
        assert_eq!(all[2].protocol, "chat_completions");
        assert_eq!(all[3].endpoint, "https://api.z.ai/api/paas/v4");
        assert_eq!(all[4].endpoint, "https://api.minimax.io/anthropic/v1");
        assert_eq!(all[4].protocol, "anthropic_messages");
        assert_eq!(all[10].endpoint, "https://ollama.com/v1");
        assert_eq!(all[11].endpoint, "https://openrouter.ai/api/v1");
    }

    #[test]
    fn embedded_snapshot_loads_offline_and_filters_strictly() {
        let tmp = TempDir::new().unwrap();
        let store = CatalogStore::in_home(tmp.path());
        let state = store.state_view();
        assert_eq!(state.source, "embedded");
        assert_eq!(state.providers.len(), 12);

        let openai = state.providers.iter().find(|p| p.id == "openai").unwrap();
        assert!(openai.models.iter().any(|m| m.id == "gpt-6.3-astra"));
        assert!(openai.models.iter().any(|m| m.id == "gpt-6.2-sol"));
        assert!(openai.models.iter().any(|m| m.id == "gpt-5.6-sol"));
        assert!(
            !openai
                .models
                .iter()
                .any(|m| m.id.contains("healthcare") || m.id == "gpt-5.4" || m.id == "gpt-4o")
        );

        let anthropic = state
            .providers
            .iter()
            .find(|p| p.id == "anthropic")
            .unwrap();
        let anthropic_ids: HashSet<&str> = anthropic.models.iter().map(|m| m.id.as_str()).collect();
        for expected in ANTHROPIC_ALLOWLIST {
            assert!(anthropic_ids.contains(expected), "missing {expected}");
        }
        assert_eq!(anthropic.models.len(), ANTHROPIC_ALLOWLIST.len());

        let openrouter = state
            .providers
            .iter()
            .find(|p| p.id == "openrouter")
            .unwrap();
        assert!(!openrouter.models.is_empty());
        for m in &openrouter.models {
            let date = m.release_date.as_deref().unwrap_or("");
            assert!(
                date >= OPENROUTER_MIN_DATE,
                "openrouter model {} has date {date}",
                m.id
            );
        }

        let ollama = state
            .providers
            .iter()
            .find(|p| p.id == "ollama-cloud")
            .unwrap();
        assert!(!ollama.models.is_empty());
        assert!(!ollama.models.iter().any(|m| m.id == "minimax-m3"));
        for m in &ollama.models {
            let date = m.release_date.as_deref().unwrap_or("");
            assert!(
                date >= OLLAMA_CLOUD_MIN_DATE,
                "ollama-cloud model {} has date {date}",
                m.id
            );
        }
    }

    #[test]
    fn curate_enforces_whitelists_openrouter_cutoff_and_opencode_protocols() {
        let snap = curate_models_dev(&sample_raw_catalog(), "2026-12-17T00:00:00Z").unwrap();

        let openai_ids: Vec<&str> = snap.providers["openai"]
            .iter()
            .map(|m| m.id.as_str())
            .collect();
        assert_eq!(
            openai_ids,
            ["gpt-6.3-astra", "gpt-6.2-sol", "gpt-6-sol", "gpt-5.6-sol"]
        );
        // `limit.input` takes precedence over `limit.context` when specified.
        let gpt6_sol = snap.providers["openai"]
            .iter()
            .find(|m| m.id == "gpt-6-sol")
            .unwrap();
        assert_eq!(gpt6_sol.context_window, 1_050_000);
        assert_eq!(gpt6_sol.max_input_tokens, 922_000);

        let anthropic_ids: Vec<&str> = snap.providers["anthropic"]
            .iter()
            .map(|m| m.id.as_str())
            .collect();
        assert_eq!(
            anthropic_ids,
            ["claude-fable-5-2", "claude-opus-5-5", "claude-opus-5"]
        );

        let deepseek_ids: Vec<&str> = snap.providers["deepseek"]
            .iter()
            .map(|m| m.id.as_str())
            .collect();
        assert_eq!(deepseek_ids, ["deepseek-flash"]);

        let openrouter_ids: Vec<&str> = snap.providers["openrouter"]
            .iter()
            .map(|m| m.id.as_str())
            .collect();
        assert_eq!(openrouter_ids, ["openai/gpt-6.3-astra"]);

        let opencode = &snap.providers["opencode"];
        assert!(!opencode.iter().any(|m| m.id == "gemini-4-neon"));
        let claude_oc = opencode
            .iter()
            .find(|m| m.id == "claude-fable-5-2")
            .unwrap();
        assert_eq!(claude_oc.protocol, "anthropic_messages");
        assert_eq!(
            claude_oc.endpoint.as_deref(),
            Some("https://opencode.ai/inference/anthropic/v1")
        );
        assert_eq!(claude_oc.lab.as_deref(), Some("Anthropic"));
        assert_eq!(claude_oc.lab_logo.as_deref(), Some("anthropic"));
        let glm_oc = opencode.iter().find(|m| m.id == "glm-5.3").unwrap();
        assert_eq!(glm_oc.lab.as_deref(), Some("Z.AI"));
        assert_eq!(glm_oc.lab_logo.as_deref(), Some("zai"));

        let ollama_ids: Vec<&str> = snap.providers["ollama-cloud"]
            .iter()
            .map(|m| m.id.as_str())
            .collect();
        assert_eq!(ollama_ids, ["nemotron-3-ultra"]);
    }

    #[tokio::test]
    async fn refresh_persists_valid_cache_and_preserves_cache_on_failure() {
        let tmp = TempDir::new().unwrap();
        let store = CatalogStore::in_home(tmp.path());

        let valid_url = spawn_one_shot_http("200 OK", sample_raw_catalog().to_string());
        let live_zen_url = spawn_one_shot_http(
            "200 OK",
            json!({ "data": [{ "id": "glm-5.3" }] }).to_string(),
        );

        let synced = store
            .refresh_from_urls(&valid_url, Some(&live_zen_url), None)
            .await
            .expect("refresh succeeds");
        assert_eq!(synced.source, "live");
        assert!(store.cache_path().exists());

        // Reloading from disk picks up the validated cache.
        let reloaded = CatalogStore::in_home(tmp.path());
        let reloaded_state = reloaded.state_view();
        assert_eq!(reloaded_state.source, "cache");
        assert_eq!(
            reloaded_state
                .providers
                .iter()
                .find(|p| p.id == "openai")
                .unwrap()
                .models
                .len(),
            4
        );

        // A failing sync (broken JSON / 500) must NOT overwrite or corrupt the cache on disk.
        let broken_url = spawn_one_shot_http("500 Internal Server Error", "{broken".to_string());
        let before_disk = fs::read_to_string(reloaded.cache_path()).unwrap();
        let err = reloaded
            .refresh_from_urls(&broken_url, None, None)
            .await
            .unwrap_err();
        assert!(err.contains("HTTP 500"));
        let after_disk = fs::read_to_string(reloaded.cache_path()).unwrap();
        assert_eq!(before_disk, after_disk);
        assert_eq!(reloaded.state_view().source, "cache");
        assert!(reloaded.state_view().last_error.is_some());
    }

    #[test]
    fn logo_of_matches_only_exact_provider_hosts() {
        assert_eq!(logo_of("https://api.openai.com/v1"), Some("openai"));
        assert_eq!(logo_of("https://api.anthropic.com/v1"), Some("anthropic"));
        assert_eq!(logo_of("https://api.deepseek.com"), Some("deepseek"));
        assert_eq!(logo_of("https://api.z.ai/api/paas/v4"), Some("zai"));
        assert_eq!(
            logo_of("https://api.minimax.io/anthropic/v1"),
            Some("minimax")
        );
        assert_eq!(logo_of("https://api.moonshot.ai/v1"), Some("moonshotai"));
        assert_eq!(
            logo_of("https://dashscope-intl.aliyuncs.com/compatible-mode/v1"),
            Some("alibaba")
        );
        assert_eq!(logo_of("https://api.mistral.ai/v1"), Some("mistral"));
        assert_eq!(
            logo_of("https://opencode.ai/inference/go/openai/v1"),
            Some("opencode")
        );
        assert_eq!(logo_of("https://ollama.com/v1"), Some("ollama-cloud"));
        assert_eq!(logo_of("https://openrouter.ai/api/v1"), Some("openrouter"));
        assert_eq!(logo_of("https://evil.example.com/api.openai.com"), None);
        assert_eq!(logo_of("https://notopencode.ai/v1"), None);
        assert_eq!(logo_of("https://notollama.com/v1"), None);
    }

    #[test]
    fn parse_model_record_subtracts_output_when_input_missing_and_preserves_explicit_input() {
        let missing_input = json!({
            "name": "Implicit Budget",
            "limit": { "context": 200_000, "output": 32_000 }
        });
        let rec = parse_model_record("deepseek", "m-implicit", &missing_input).unwrap();
        assert_eq!(rec.context_window, 200_000);
        assert_eq!(rec.max_input_tokens, 168_000);
        assert_eq!(rec.max_output_tokens, 32_000);

        let zero_input = json!({
            "name": "Zero Input",
            "limit": { "context": 200_000, "input": 0, "output": 32_000 }
        });
        let rec_zero = parse_model_record("deepseek", "m-zero", &zero_input).unwrap();
        assert_eq!(rec_zero.max_input_tokens, 168_000);

        let explicit_input = json!({
            "name": "Explicit Budget",
            "limit": { "context": 1_050_000, "input": 922_000, "output": 128_000 }
        });
        let rec_explicit = parse_model_record("openai", "m-explicit", &explicit_input).unwrap();
        assert_eq!(rec_explicit.context_window, 1_050_000);
        assert_eq!(rec_explicit.max_input_tokens, 922_000);

        let small_context = json!({
            "name": "Small Context",
            "limit": { "context": 128_000, "output": 128_000 }
        });
        let rec_small = parse_model_record("deepseek", "m-small", &small_context).unwrap();
        assert_eq!(rec_small.max_input_tokens, 128_000);
    }

    #[test]
    fn deepseek_template_emits_reasoning_content_compat_field() {
        assert_eq!(
            template_reasoning_field("deepseek"),
            Some("reasoning_content")
        );
        assert_eq!(template_reasoning_field("openai"), None);
        assert_eq!(template_reasoning_field("anthropic"), None);
    }

    #[test]
    fn adding_openai_family_catalog_model_to_responses_provider_adapts_reasoning_profiles() {
        let store = CatalogStore::load_at(std::path::PathBuf::new());
        let tpl = template("opencode-go").unwrap();
        let selected = vec!["muse-ember-1.1".to_string()];
        let models = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(store.models_for_template(&tpl, Some(&selected), Some("responses")))
            .unwrap();
        assert_eq!(models.len(), 1);
        let m = &models[0];
        assert_eq!(m.id, "muse-ember-1.1");
        assert_eq!(m.protocol, None);
        let profiles = m.patch.profiles.as_ref().unwrap();
        assert!(!profiles.is_empty());
        for p in profiles {
            assert_eq!(p.parameters, json!({ "reasoning": { "effort": p.id } }));
        }
    }

    #[test]
    fn adding_anthropic_catalog_model_to_responses_provider_keeps_override_and_thinking_params() {
        let rec = CatalogModelRecord {
            id: "claude-test".to_string(),
            name: "Claude Test".to_string(),
            provider_id: "opencode-go".to_string(),
            lab: None,
            lab_logo: None,
            family: None,
            release_date: None,
            protocol: "anthropic_messages".to_string(),
            endpoint: None,
            context_window: 200_000,
            max_input_tokens: 200_000,
            max_output_tokens: 16_000,
            reasoning: true,
            reasoning_efforts: vec!["high".to_string()],
            reasoning_toggle: false,
            default_reasoning_effort: Some("high".to_string()),
            tool_call: true,
            structured_output: false,
            input_modalities: vec!["text".to_string()],
            output_modalities: vec!["text".to_string()],
            pricing: None,
        };
        let m = record_to_template_model(&rec, "responses", true);
        assert_eq!(m.protocol.as_deref(), Some("anthropic_messages"));
        let profiles = m.patch.profiles.unwrap();
        assert_eq!(profiles.len(), 1);
        assert_eq!(
            profiles[0].parameters,
            json!({
                "thinking": { "type": "adaptive" },
                "output_config": { "effort": "high" }
            })
        );
    }
}
