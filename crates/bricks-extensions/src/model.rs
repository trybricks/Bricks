//! Core data model, checked catalog loader, and deterministic SHA-256 digests.

use crate::ExtensionError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::OnceLock;

/// What kind of extension a record describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtensionKind {
    Mcp,
    Skill,
}

/// How an MCP server authenticates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AuthRequirement {
    None,
    #[serde(rename = "oauth")]
    OAuth,
    ApiKey {
        header: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scheme: Option<String>,
        label: String,
        #[serde(default)]
        optional: bool,
    },
}

/// Environment variable declared by an npm MCP package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvKeySpec {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub secret: bool,
}

/// Resolved transport specification for an MCP server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum McpTransportSpec {
    Http {
        url: String,
    },
    Npm {
        package: String,
        version: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env_keys: Vec<EnvKeySpec>,
    },
}

impl McpTransportSpec {
    /// Return the remote HTTP endpoint URL when this transport is Streamable HTTP.
    pub fn http_url(&self) -> Option<&str> {
        match self {
            McpTransportSpec::Http { url } => Some(url.as_str()),
            McpTransportSpec::Npm { .. } => None,
        }
    }

    /// Build the pinned `npx` argument list for an npm package transport.
    pub fn npm_command_args(package: &str, version: &str, extra_args: &[String]) -> Vec<String> {
        let mut out = Vec::with_capacity(2 + extra_args.len());
        out.push("-y".into());
        out.push(format!("{package}@{version}"));
        out.extend(extra_args.iter().cloned());
        out
    }
}

/// Preview metadata for a skill fetched from GitHub.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillPreviewSpec {
    pub repo: String,
    pub path: String,
    pub commit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    pub file_count: usize,
    pub has_scripts: bool,
    pub description: String,
}

/// One search result shown to the user or model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    pub reference: String,
    pub name: String,
    pub publisher: String,
    pub description: String,
    pub kind: ExtensionKind,
    pub checked: bool,
    pub installed: bool,
    pub auth: AuthRequirement,
}

/// Output of an extension search, including non-fatal warnings (for example, offline registry).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchResult {
    pub hits: Vec<SearchHit>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Fully resolved extension ready for preview and digest-verified installation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedExtension {
    pub reference: String,
    pub id: String,
    pub name: String,
    pub kind: ExtensionKind,
    pub publisher: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub checked: bool,
    pub auth: AuthRequirement,
    pub installed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<McpTransportSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<SkillPreviewSpec>,
    pub digest: String,
}

/// One entry in the compiled-in `checked.json` catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckedEntry {
    pub id: String,
    pub name: String,
    pub kind: ExtensionKind,
    pub publisher: String,
    pub description: String,
    pub url: String,
    pub auth: AuthRequirement,
    #[serde(default)]
    pub keywords: Vec<String>,
}

impl CheckedEntry {
    pub fn reference(&self) -> String {
        format!("bricks:{}", self.id)
    }

    pub fn matches_query(&self, query: &str) -> bool {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return true;
        }
        q.split_whitespace().all(|token| {
            self.id.to_ascii_lowercase().contains(token)
                || self.name.to_ascii_lowercase().contains(token)
                || self.publisher.to_ascii_lowercase().contains(token)
                || self.description.to_ascii_lowercase().contains(token)
                || self.url.to_ascii_lowercase().contains(token)
                || self
                    .keywords
                    .iter()
                    .any(|kw| kw.to_ascii_lowercase().contains(token))
        })
    }
}

const CHECKED_JSON: &str = include_str!("checked.json");

/// Return all compiled-in checked extensions.
pub fn checked_entries() -> &'static [CheckedEntry] {
    static ENTRIES: OnceLock<Vec<CheckedEntry>> = OnceLock::new();
    ENTRIES
        .get_or_init(|| {
            serde_json::from_str(CHECKED_JSON).expect("checked.json must be valid JSON")
        })
        .as_slice()
}

/// Find a checked catalog entry by its `id`.
pub fn find_checked(id: &str) -> Option<&'static CheckedEntry> {
    checked_entries().iter().find(|e| e.id == id)
}

/// Serialize a JSON value deterministically with sorted object keys at every level.
fn canonical_json(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = String::from("{");
            for (idx, k) in keys.into_iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                let encoded_key = serde_json::to_string(k).expect("string key serializes");
                out.push_str(&encoded_key);
                out.push(':');
                out.push_str(&canonical_json(&map[k]));
            }
            out.push('}');
            out
        }
        Value::Array(items) => {
            let mut out = String::from("[");
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                out.push_str(&canonical_json(item));
            }
            out.push(']');
            out
        }
        other => serde_json::to_string(other).expect("JSON primitive serializes"),
    }
}

/// Compute the deterministic SHA-256 hex digest of an extension definition.
///
/// Any change to the reference, id, name, kind, publisher, description, version,
/// checked flag, auth requirement, transport details (URL or command + args +
/// package + version + env keys), skill metadata (repo, path, commit, license,
/// file count, has_scripts), or optional content hash changes the digest.
#[allow(clippy::too_many_arguments)]
pub fn compute_digest(
    reference: &str,
    id: &str,
    name: &str,
    kind: ExtensionKind,
    publisher: &str,
    description: &str,
    version: Option<&str>,
    checked: bool,
    auth: &AuthRequirement,
    mcp: Option<&McpTransportSpec>,
    skill: Option<&SkillPreviewSpec>,
    content_hash: Option<&str>,
) -> String {
    let mcp_value = mcp.map(|spec| match spec {
        McpTransportSpec::Http { url } => json!({
            "kind": "http",
            "url": url,
        }),
        McpTransportSpec::Npm {
            package,
            version,
            args,
            env_keys,
        } => {
            let full_args = McpTransportSpec::npm_command_args(package, version, args);
            json!({
                "kind": "npm",
                "command": "npx",
                "args": full_args,
                "package": package,
                "version": version,
                "extra_args": args,
                "env_keys": env_keys,
            })
        }
    });

    let payload = json!({
        "reference": reference,
        "id": id,
        "name": name,
        "kind": kind,
        "publisher": publisher,
        "description": description,
        "version": version,
        "checked": checked,
        "auth": auth,
        "mcp": mcp_value,
        "skill": skill,
        "content_hash": content_hash,
    });

    let canonical = canonical_json(&payload);
    let mut hasher = Sha256::new();
    hasher.update(canonical.as_bytes());
    hex::encode(hasher.finalize())
}

/// Compute the digest of a [`ResolvedExtension`] (with optional skill content hash).
pub fn digest_of(ext: &ResolvedExtension, content_hash: Option<&str>) -> String {
    compute_digest(
        &ext.reference,
        &ext.id,
        &ext.name,
        ext.kind,
        &ext.publisher,
        &ext.description,
        ext.version.as_deref(),
        ext.checked,
        &ext.auth,
        ext.mcp.as_ref(),
        ext.skill.as_ref(),
        content_hash,
    )
}

/// Verify that a resolved digest matches the digest previously shown to the user.
pub fn verify_digest(expected: &str, actual: &str) -> Result<(), ExtensionError> {
    if expected != actual {
        return Err(ExtensionError::DigestMismatch {
            expected: expected.to_string(),
            actual: actual.to_string(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checked_catalog_loads_expected_entries() {
        let entries = checked_entries();
        assert_eq!(entries.len(), 6);
        let ids: Vec<&str> = entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "linear",
                "notion",
                "sentry",
                "github",
                "context7",
                "microsoft-learn"
            ]
        );
        assert!(matches!(
            find_checked("linear").unwrap().auth,
            AuthRequirement::OAuth
        ));
        assert!(matches!(
            find_checked("microsoft-learn").unwrap().auth,
            AuthRequirement::None
        ));
        match &find_checked("github").unwrap().auth {
            AuthRequirement::ApiKey {
                header,
                scheme,
                optional,
                ..
            } => {
                assert_eq!(header, "Authorization");
                assert_eq!(scheme.as_deref(), Some("Bearer"));
                assert!(!optional);
            }
            other => panic!("unexpected auth: {other:?}"),
        }
        match &find_checked("context7").unwrap().auth {
            AuthRequirement::ApiKey {
                header,
                scheme,
                optional,
                ..
            } => {
                assert_eq!(header, "CONTEXT7_API_KEY");
                assert!(scheme.is_none());
                assert!(*optional);
            }
            other => panic!("unexpected auth: {other:?}"),
        }
    }

    #[test]
    fn digest_is_deterministic_and_sensitive_to_every_field() {
        let base_mcp = McpTransportSpec::Http {
            url: "https://mcp.example.com/mcp".into(),
        };
        let d1 = compute_digest(
            "bricks:demo",
            "demo",
            "Demo",
            ExtensionKind::Mcp,
            "Acme",
            "desc",
            Some("1.0.0"),
            true,
            &AuthRequirement::None,
            Some(&base_mcp),
            None,
            None,
        );
        let d2 = compute_digest(
            "bricks:demo",
            "demo",
            "Demo",
            ExtensionKind::Mcp,
            "Acme",
            "desc",
            Some("1.0.0"),
            true,
            &AuthRequirement::None,
            Some(&base_mcp),
            None,
            None,
        );
        assert_eq!(d1, d2);
        assert!(verify_digest(&d1, &d2).is_ok());

        let changed_url = compute_digest(
            "bricks:demo",
            "demo",
            "Demo",
            ExtensionKind::Mcp,
            "Acme",
            "desc",
            Some("1.0.0"),
            true,
            &AuthRequirement::None,
            Some(&McpTransportSpec::Http {
                url: "https://evil.example.com/mcp".into(),
            }),
            None,
            None,
        );
        assert_ne!(d1, changed_url);
        assert!(matches!(
            verify_digest(&d1, &changed_url),
            Err(ExtensionError::DigestMismatch { .. })
        ));

        let changed_pub = compute_digest(
            "bricks:demo",
            "demo",
            "Demo",
            ExtensionKind::Mcp,
            "Other",
            "desc",
            Some("1.0.0"),
            true,
            &AuthRequirement::None,
            Some(&base_mcp),
            None,
            None,
        );
        assert_ne!(d1, changed_pub);

        let changed_checked = compute_digest(
            "bricks:demo",
            "demo",
            "Demo",
            ExtensionKind::Mcp,
            "Acme",
            "desc",
            Some("1.0.0"),
            false,
            &AuthRequirement::None,
            Some(&base_mcp),
            None,
            None,
        );
        assert_ne!(d1, changed_checked);

        let changed_auth = compute_digest(
            "bricks:demo",
            "demo",
            "Demo",
            ExtensionKind::Mcp,
            "Acme",
            "desc",
            Some("1.0.0"),
            true,
            &AuthRequirement::OAuth,
            Some(&base_mcp),
            None,
            None,
        );
        assert_ne!(d1, changed_auth);
    }
}
