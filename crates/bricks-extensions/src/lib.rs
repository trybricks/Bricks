//! bricks-extensions: search, inspect, verify, and install MCP servers and
//! Agent Skills for Bricks.

pub mod github;
pub mod install;
pub mod model;
pub mod reference;
pub mod registry;
pub mod resolve;

pub use github::{
    DEFAULT_API_BASE, DEFAULT_CODELOAD_BASE, ExtractedSkill, GithubClient, MAX_ARCHIVE_BYTES,
    MAX_EXTRACTED_BYTES, MAX_FILES, search_checked_skills,
};
pub use install::{InstallStage, McpInstallResult, install_mcp, install_skill};
pub use model::{
    AuthRequirement, CheckedEntry, EnvKeySpec, ExtensionKind, McpTransportSpec, ResolvedExtension,
    SearchHit, SearchResult, SkillPreviewSpec, checked_entries, compute_digest, digest_of,
    find_checked, verify_digest,
};
pub use reference::{ExtensionRef, parse as parse_reference};
pub use registry::{
    DEFAULT_REGISTRY_BASE, MAX_REGISTRY_BYTES, RegistryClient, RegistryServerRecord,
};
pub use resolve::{
    ResolvedSkill, resolve, resolve_skill, resolve_skill_with_base, resolve_with_bases, search,
    search_with_registry_base,
};

/// Errors produced when parsing, resolving, verifying, or installing extensions.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExtensionError {
    #[error("invalid extension reference: {0}")]
    InvalidReference(String),
    #[error("extension not found: {0}")]
    NotFound(String),
    #[error("unsupported extension: {0}")]
    Unsupported(String),
    #[error("network error: {0}")]
    Network(String),
    #[error("extension exceeds size limit: {0}")]
    SizeLimit(String),
    #[error("unsafe archive: {0}")]
    UnsafeArchive(String),
    #[error("invalid skill: {0}")]
    SkillInvalid(String),
    #[error(
        "extension definition changed since preview (expected digest {expected}, got {actual})"
    )]
    DigestMismatch { expected: String, actual: String },
    #[error("server requires sign-in")]
    AuthRequired { challenge: Option<String> },
    #[error("missing required API key: {label}")]
    MissingApiKey { label: String },
    #[error("operation cancelled")]
    Cancelled,
    #[error("configuration error: {0}")]
    Config(String),
    #[error("connection failed: {0}")]
    Connect(String),
    #[error("I/O error: {0}")]
    Io(String),
}
