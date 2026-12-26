//! Typed extension references (`bricks:<id>`, `registry:<namespace>/<name>`,
//! `github:<owner>/<repo>[/<path>]`, `url:<https://...>`).

use crate::ExtensionError;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

const MAX_REF_LEN: usize = 512;
const MAX_ID_LEN: usize = 64;

/// A validated reference to a Bricks extension (MCP server or skill).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ExtensionRef {
    /// Entry from the compiled-in checked catalog (`bricks:<id>`).
    Bricks(String),
    /// Entry from the official MCP Registry (`registry:<namespace>/<name>`).
    Registry(String),
    /// Skill folder in a GitHub repository (`github:<owner>/<repo>` or `github:<owner>/<repo>/<path>`).
    Github {
        owner: String,
        repo: String,
        path: String,
    },
    /// Direct Streamable HTTP MCP endpoint (`url:<https://...>`).
    Url(String),
}

impl ExtensionRef {
    /// Parse and validate a raw reference string.
    pub fn parse(raw: &str) -> Result<Self, ExtensionError> {
        parse(raw)
    }

    /// Derive a short, safe default identifier (used for MCP server names).
    pub fn default_id(&self) -> String {
        let raw = match self {
            ExtensionRef::Bricks(id) => id.clone(),
            ExtensionRef::Registry(name) => {
                name.rsplit('/').next().unwrap_or(name.as_str()).to_string()
            }
            ExtensionRef::Github { repo, path, .. } => path
                .rsplit('/')
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or(repo.as_str())
                .to_string(),
            ExtensionRef::Url(raw) => url::Url::parse(raw)
                .ok()
                .and_then(|u| u.host_str().map(str::to_string))
                .map(|h| slugify(&h))
                .unwrap_or_else(|| "mcp-server".into()),
        };
        slugify(&raw)
    }
}

/// Convert an arbitrary label into a lowercase ASCII identifier `[a-z0-9-]`.
pub(crate) fn slugify(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = true;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "extension".into()
    } else {
        out.truncate(MAX_ID_LEN);
        while out.ends_with('-') {
            out.pop();
        }
        if out.is_empty() {
            "extension".into()
        } else {
            out
        }
    }
}

fn has_bad_chars(s: &str) -> bool {
    s.chars().any(|c| c.is_control() || c.is_whitespace())
}

fn is_valid_bricks_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

fn is_valid_registry_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg != "."
        && seg != ".."
        && !seg.contains("..")
        && seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn is_valid_github_ident(seg: &str) -> bool {
    !seg.is_empty()
        && seg.len() <= 100
        && seg != "."
        && seg != ".."
        && seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn is_valid_github_path(path: &str) -> bool {
    if path.is_empty() {
        return true;
    }
    if path.starts_with('/') || path.ends_with('/') || path.contains('\\') || has_bad_chars(path) {
        return false;
    }
    if path.contains('?') || path.contains('#') {
        return false;
    }
    for seg in path.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return false;
        }
    }
    true
}

/// Parse and validate a raw extension reference string.
pub fn parse(raw: &str) -> Result<ExtensionRef, ExtensionError> {
    if raw.is_empty() {
        return Err(ExtensionError::InvalidReference(
            "reference must not be empty".into(),
        ));
    }
    if raw.len() > MAX_REF_LEN {
        return Err(ExtensionError::InvalidReference(
            "reference is too long".into(),
        ));
    }
    if has_bad_chars(raw) {
        return Err(ExtensionError::InvalidReference(
            "reference must not contain whitespace or control characters".into(),
        ));
    }

    let Some((scheme, rest)) = raw.split_once(':') else {
        return Err(ExtensionError::InvalidReference(
            "reference must start with bricks:, registry:, github:, or url:".into(),
        ));
    };

    match scheme {
        "bricks" => {
            if !is_valid_bricks_id(rest) {
                return Err(ExtensionError::InvalidReference(format!(
                    "invalid bricks id `{rest}` (use lowercase ASCII letters, digits, '-' or '_')"
                )));
            }
            Ok(ExtensionRef::Bricks(rest.to_string()))
        }
        "registry" => {
            if rest.contains('\\') || rest.contains('?') || rest.contains('#') {
                return Err(ExtensionError::InvalidReference(format!(
                    "invalid registry name `{rest}`"
                )));
            }
            let Some((ns, name)) = rest.split_once('/') else {
                return Err(ExtensionError::InvalidReference(format!(
                    "registry reference `{rest}` must have the form <namespace>/<name>"
                )));
            };
            if name.contains('/')
                || !is_valid_registry_segment(ns)
                || !is_valid_registry_segment(name)
            {
                return Err(ExtensionError::InvalidReference(format!(
                    "invalid registry name `{rest}`"
                )));
            }
            Ok(ExtensionRef::Registry(rest.to_string()))
        }
        "github" => {
            if rest.starts_with('/') || rest.ends_with('/') || rest.contains('\\') {
                return Err(ExtensionError::InvalidReference(format!(
                    "invalid github reference `{rest}`"
                )));
            }
            if rest.contains('?') || rest.contains('#') {
                return Err(ExtensionError::InvalidReference(format!(
                    "github reference `{rest}` must not contain query or fragment"
                )));
            }
            let mut parts = rest.splitn(3, '/');
            let owner = parts.next().unwrap_or("");
            let repo = parts.next().unwrap_or("");
            let path = parts.next().unwrap_or("");
            if !is_valid_github_ident(owner) || !is_valid_github_ident(repo) {
                return Err(ExtensionError::InvalidReference(format!(
                    "github reference `{rest}` must start with <owner>/<repo>"
                )));
            }
            if !is_valid_github_path(path) {
                return Err(ExtensionError::InvalidReference(format!(
                    "invalid github path `{path}`"
                )));
            }
            Ok(ExtensionRef::Github {
                owner: owner.to_string(),
                repo: repo.to_string(),
                path: path.to_string(),
            })
        }
        "url" => {
            let parsed = url::Url::parse(rest).map_err(|e| {
                ExtensionError::InvalidReference(format!("invalid url `{rest}`: {e}"))
            })?;
            if !matches!(parsed.scheme(), "http" | "https") {
                return Err(ExtensionError::InvalidReference(format!(
                    "unsupported URL scheme `{}`; only http and https are allowed",
                    parsed.scheme()
                )));
            }
            if parsed.host_str().is_none() {
                return Err(ExtensionError::InvalidReference(format!(
                    "url `{rest}` must include a host"
                )));
            }
            Ok(ExtensionRef::Url(rest.to_string()))
        }
        other => Err(ExtensionError::InvalidReference(format!(
            "unknown reference scheme `{other}` (expected bricks, registry, github, or url)"
        ))),
    }
}

impl fmt::Display for ExtensionRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExtensionRef::Bricks(id) => write!(f, "bricks:{id}"),
            ExtensionRef::Registry(name) => write!(f, "registry:{name}"),
            ExtensionRef::Github { owner, repo, path } => {
                if path.is_empty() {
                    write!(f, "github:{owner}/{repo}")
                } else {
                    write!(f, "github:{owner}/{repo}/{path}")
                }
            }
            ExtensionRef::Url(u) => write!(f, "url:{u}"),
        }
    }
}

impl Serialize for ExtensionRef {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for ExtensionRef {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        parse(&s).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_references() {
        let b = parse("bricks:microsoft-learn").unwrap();
        assert_eq!(b, ExtensionRef::Bricks("microsoft-learn".into()));
        assert_eq!(b.to_string(), "bricks:microsoft-learn");

        let b2 = parse("bricks:my_tool_2").unwrap();
        assert_eq!(b2, ExtensionRef::Bricks("my_tool_2".into()));

        let r = parse("registry:io.github.upstash/context7").unwrap();
        assert_eq!(
            r,
            ExtensionRef::Registry("io.github.upstash/context7".into())
        );
        assert_eq!(r.to_string(), "registry:io.github.upstash/context7");

        let g = parse("github:owner/repo/skills/my-skill").unwrap();
        assert_eq!(
            g,
            ExtensionRef::Github {
                owner: "owner".into(),
                repo: "repo".into(),
                path: "skills/my-skill".into(),
            }
        );
        assert_eq!(g.to_string(), "github:owner/repo/skills/my-skill");

        let g_root = parse("github:owner/repo").unwrap();
        assert_eq!(
            g_root,
            ExtensionRef::Github {
                owner: "owner".into(),
                repo: "repo".into(),
                path: String::new(),
            }
        );
        assert_eq!(g_root.to_string(), "github:owner/repo");

        let u = parse("url:https://mcp.example.com/mcp").unwrap();
        assert_eq!(u, ExtensionRef::Url("https://mcp.example.com/mcp".into()));
        assert_eq!(u.to_string(), "url:https://mcp.example.com/mcp");

        let u_http = parse("url:http://127.0.0.1:8080/mcp").unwrap();
        assert_eq!(
            u_http,
            ExtensionRef::Url("http://127.0.0.1:8080/mcp".into())
        );
    }

    #[test]
    fn rejects_invalid_and_traversal_references() {
        let bad = [
            "",
            "linear",
            "ftp:example.com",
            "bricks:",
            "bricks:UpperCase",
            "bricks:a/b",
            "bricks:a b",
            "bricks:a\nb",
            "registry:noslash",
            "registry:a/b/c",
            "registry:../evil/srv",
            "registry:a/..b",
            "registry:a/b?x=1",
            "github:onlyowner",
            "github:owner/repo/",
            "github:/owner/repo",
            "github:owner/repo/../secret",
            "github:owner/repo/a//b",
            "github:owner/repo/./a",
            "github:owner/repo/a\\b",
            "github:../repo/path",
            "github:owner/repo?ref=main",
            "url:file:///etc/passwd",
            "url:javascript:alert(1)",
            "url:ws://example.com/mcp",
            "url:https://example.com/a b",
            "url:not a url",
            "url:https://",
        ];
        for raw in bad {
            assert!(parse(raw).is_err(), "expected rejection for `{raw}`");
        }
    }

    #[test]
    fn serde_round_trips_as_string() {
        let orig = ExtensionRef::Github {
            owner: "acme".into(),
            repo: "skills".into(),
            path: "rust/review".into(),
        };
        let json = serde_json::to_string(&orig).unwrap();
        assert_eq!(json, "\"github:acme/skills/rust/review\"");
        let back: ExtensionRef = serde_json::from_str(&json).unwrap();
        assert_eq!(back, orig);
    }
}
