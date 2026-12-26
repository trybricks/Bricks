//! Extension search and resolution across the checked catalog, official MCP
//! Registry, GitHub skill folders, and direct HTTP URLs.

use crate::ExtensionError;
use crate::github::{ExtractedSkill, GithubClient};
use crate::model::{
    AuthRequirement, ExtensionKind, McpTransportSpec, ResolvedExtension, SearchHit, SearchResult,
    checked_entries, compute_digest, find_checked,
};
use crate::reference::{ExtensionRef, parse, slugify};
use crate::registry::RegistryClient;
use bricks_skills::store::install_record;
use std::collections::HashSet;
use std::path::Path;

const DEFAULT_REGISTRY_SEARCH_LIMIT: usize = 20;

/// Combined result when resolving a GitHub skill so callers can inspect the
/// preview and pass the already-extracted directory directly to `install_skill`.
pub struct ResolvedSkill {
    pub resolved: ResolvedExtension,
    pub extracted: ExtractedSkill,
}

fn normalize_url(raw: &str) -> &str {
    raw.trim_end_matches('/')
}

fn installed_mcp_state(home: &Path) -> (HashSet<String>, HashSet<String>) {
    let mut refs = HashSet::new();
    let mut urls = HashSet::new();
    if let Ok(entries) = bricks_config::mcp::read_user(home) {
        for entry in entries {
            if let Some(origin) = entry.origin {
                refs.insert(origin.reference);
            }
            if let Some(url) = entry.config.url {
                urls.insert(normalize_url(&url).to_string());
            }
        }
    }
    (refs, urls)
}

fn installed_skill_state(skills_dir: &Path) -> (HashSet<String>, HashSet<String>) {
    let mut refs = HashSet::new();
    let mut names = HashSet::new();
    let Ok(entries) = std::fs::read_dir(skills_dir) else {
        return (refs, names);
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() || !path.join("SKILL.md").is_file() {
            continue;
        }
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            names.insert(name.to_string());
        }
        if let Some(record) = install_record(&path)
            && let Some(r) = record.reference
        {
            refs.insert(r);
        }
    }
    (refs, names)
}

/// Search extensions, always consulting the compiled-in checked catalog first
/// with zero network traffic.
pub async fn search(
    query: &str,
    kind_filter: Option<ExtensionKind>,
    home: &Path,
    skills_dir: &Path,
    include_registry: bool,
) -> SearchResult {
    search_with_registry_base(query, kind_filter, home, skills_dir, include_registry, None).await
}

/// Same as [`search`], with an optional registry base URL override for tests.
pub async fn search_with_registry_base(
    query: &str,
    kind_filter: Option<ExtensionKind>,
    home: &Path,
    skills_dir: &Path,
    include_registry: bool,
    registry_base_override: Option<&str>,
) -> SearchResult {
    let (mcp_refs, mcp_urls) = installed_mcp_state(home);
    let (skill_refs, skill_names) = installed_skill_state(skills_dir);

    let mut hits = Vec::new();
    let mut seen_refs = HashSet::new();
    let mut warnings = Vec::new();

    // 1. Checked catalog (offline, always first).
    for entry in checked_entries() {
        if let Some(filter) = kind_filter
            && entry.kind != filter
        {
            continue;
        }
        if !entry.matches_query(query) {
            continue;
        }
        let reference = entry.reference();
        let installed = match entry.kind {
            ExtensionKind::Mcp => {
                mcp_refs.contains(&reference) || mcp_urls.contains(normalize_url(&entry.url))
            }
            ExtensionKind::Skill => {
                skill_refs.contains(&reference) || skill_names.contains(&entry.id)
            }
        };
        seen_refs.insert(reference.clone());
        hits.push(SearchHit {
            reference,
            name: entry.name.clone(),
            publisher: entry.publisher.clone(),
            description: entry.description.clone(),
            kind: entry.kind,
            checked: true,
            installed,
            auth: entry.auth.clone(),
        });
    }

    // 2. Official MCP Registry when requested for MCP extensions.
    let wants_mcp = matches!(kind_filter, None | Some(ExtensionKind::Mcp));
    if include_registry && wants_mcp {
        let client_res = match registry_base_override {
            Some(base) => RegistryClient::with_base_url(base),
            None => RegistryClient::new(),
        };
        match client_res {
            Ok(client) => match client.search(query, DEFAULT_REGISTRY_SEARCH_LIMIT).await {
                Ok(remote_hits) => {
                    for mut hit in remote_hits {
                        if seen_refs.insert(hit.reference.clone()) {
                            hit.installed = mcp_refs.contains(&hit.reference);
                            hits.push(hit);
                        }
                    }
                }
                Err(e) => {
                    warnings.push(format!("MCP registry search unavailable: {e}"));
                }
            },
            Err(e) => {
                warnings.push(format!("MCP registry client unavailable: {e}"));
            }
        }
    }

    SearchResult { hits, warnings }
}

/// Resolve any supported extension reference into a digest-pinned [`ResolvedExtension`].
pub async fn resolve(
    raw_ref: &str,
    home: &Path,
    skills_dir: &Path,
    registry_base_override: Option<&str>,
) -> Result<ResolvedExtension, ExtensionError> {
    resolve_with_bases(raw_ref, home, skills_dir, registry_base_override, None).await
}

/// Resolve a reference with optional registry and GitHub base URL overrides (for tests).
pub async fn resolve_with_bases(
    raw_ref: &str,
    home: &Path,
    skills_dir: &Path,
    registry_base_override: Option<&str>,
    github_base_override: Option<&str>,
) -> Result<ResolvedExtension, ExtensionError> {
    let parsed = parse(raw_ref)?;
    let (mcp_refs, mcp_urls) = installed_mcp_state(home);

    match parsed {
        ExtensionRef::Bricks(id) => {
            let entry = find_checked(&id).ok_or_else(|| {
                ExtensionError::NotFound(format!("checked extension `bricks:{id}` not found"))
            })?;
            let reference = entry.reference();
            let mcp = Some(McpTransportSpec::Http {
                url: entry.url.clone(),
            });
            let installed =
                mcp_refs.contains(&reference) || mcp_urls.contains(normalize_url(&entry.url));
            let digest = compute_digest(
                &reference,
                &entry.id,
                &entry.name,
                entry.kind,
                &entry.publisher,
                &entry.description,
                None,
                true,
                &entry.auth,
                mcp.as_ref(),
                None,
                None,
            );
            Ok(ResolvedExtension {
                reference,
                id: entry.id.clone(),
                name: entry.name.clone(),
                kind: entry.kind,
                publisher: entry.publisher.clone(),
                description: entry.description.clone(),
                version: None,
                checked: true,
                auth: entry.auth.clone(),
                installed,
                mcp,
                skill: None,
                digest,
            })
        }
        ExtensionRef::Registry(name) => {
            let client = match registry_base_override {
                Some(base) => RegistryClient::with_base_url(base)?,
                None => RegistryClient::new()?,
            };
            let record = client.fetch(&name).await?;
            let reference = format!("registry:{}", record.name);
            let id = slugify(record.name.rsplit('/').next().unwrap_or(&record.name));
            let display_name = record
                .title
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| {
                    record
                        .name
                        .rsplit('/')
                        .next()
                        .unwrap_or(&record.name)
                        .to_string()
                });
            let installed = mcp_refs.contains(&reference)
                || record
                    .transport
                    .http_url()
                    .is_some_and(|u| mcp_urls.contains(normalize_url(u)));
            let digest = compute_digest(
                &reference,
                &id,
                &display_name,
                ExtensionKind::Mcp,
                &record.publisher,
                &record.description,
                record.version.as_deref(),
                false,
                &record.auth,
                Some(&record.transport),
                None,
                None,
            );
            Ok(ResolvedExtension {
                reference,
                id,
                name: display_name,
                kind: ExtensionKind::Mcp,
                publisher: record.publisher,
                description: record.description,
                version: record.version,
                checked: false,
                auth: record.auth,
                installed,
                mcp: Some(record.transport),
                skill: None,
                digest,
            })
        }
        ExtensionRef::Url(raw_url) => {
            let parsed_url = url::Url::parse(&raw_url).map_err(|e| {
                ExtensionError::InvalidReference(format!("invalid url `{raw_url}`: {e}"))
            })?;
            let host = parsed_url
                .host_str()
                .ok_or_else(|| ExtensionError::InvalidReference("url has no host".into()))?
                .to_string();
            let reference = format!("url:{raw_url}");
            let id = slugify(&host);
            let mcp = McpTransportSpec::Http {
                url: raw_url.clone(),
            };
            let installed =
                mcp_refs.contains(&reference) || mcp_urls.contains(normalize_url(&raw_url));
            let description = format!("Streamable HTTP MCP server at {raw_url}");
            let digest = compute_digest(
                &reference,
                &id,
                &host,
                ExtensionKind::Mcp,
                &host,
                &description,
                None,
                false,
                &AuthRequirement::None,
                Some(&mcp),
                None,
                None,
            );
            Ok(ResolvedExtension {
                reference,
                id,
                name: host.clone(),
                kind: ExtensionKind::Mcp,
                publisher: host,
                description,
                version: None,
                checked: false,
                auth: AuthRequirement::None,
                installed,
                mcp: Some(mcp),
                skill: None,
                digest,
            })
        }
        ExtensionRef::Github { owner, repo, path } => {
            let resolved =
                resolve_skill_with_base(&owner, &repo, &path, skills_dir, github_base_override)
                    .await?;
            Ok(resolved.resolved)
        }
    }
}

/// Resolve a GitHub skill reference and keep the extracted folder ready for [`crate::install::install_skill`].
pub async fn resolve_skill(
    raw_ref: &str,
    skills_dir: &Path,
) -> Result<ResolvedSkill, ExtensionError> {
    match parse(raw_ref)? {
        ExtensionRef::Github { owner, repo, path } => {
            resolve_skill_with_base(&owner, &repo, &path, skills_dir, None).await
        }
        other => Err(ExtensionError::InvalidReference(format!(
            "expected a github: skill reference, got `{other}`"
        ))),
    }
}

/// Same as [`resolve_skill`] with an optional GitHub API/codeload base URL override.
pub async fn resolve_skill_with_base(
    owner: &str,
    repo: &str,
    path: &str,
    skills_dir: &Path,
    github_base_override: Option<&str>,
) -> Result<ResolvedSkill, ExtensionError> {
    let client = match github_base_override {
        Some(base) => GithubClient::with_bases(base, base)?,
        None => GithubClient::new()?,
    };
    let extracted = client.resolve_skill_folder(owner, repo, path).await?;
    let reference = if path.is_empty() {
        format!("github:{owner}/{repo}")
    } else {
        format!("github:{owner}/{repo}/{path}")
    };
    let (skill_refs, skill_names) = installed_skill_state(skills_dir);
    let installed = skill_refs.contains(&reference) || skill_names.contains(&extracted.name);
    let commit = extracted.preview.commit.clone();
    let digest = compute_digest(
        &reference,
        &extracted.name,
        &extracted.name,
        ExtensionKind::Skill,
        owner,
        &extracted.preview.description,
        Some(&commit),
        false,
        &AuthRequirement::None,
        None,
        Some(&extracted.preview),
        Some(&extracted.content_hash),
    );
    let resolved = ResolvedExtension {
        reference,
        id: extracted.name.clone(),
        name: extracted.name.clone(),
        kind: ExtensionKind::Skill,
        publisher: owner.to_string(),
        description: extracted.preview.description.clone(),
        version: Some(commit),
        checked: false,
        auth: AuthRequirement::None,
        installed,
        mcp: None,
        skill: Some(extracted.preview.clone()),
        digest,
    };
    Ok(ResolvedSkill {
        resolved,
        extracted,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn search_answers_from_checked_catalog_with_zero_network() {
        let home = tempfile::tempdir().unwrap();
        let skills = tempfile::tempdir().unwrap();

        let res = search("linear", None, home.path(), skills.path(), false).await;
        assert!(res.warnings.is_empty());
        assert_eq!(res.hits.len(), 1);
        assert_eq!(res.hits[0].reference, "bricks:linear");
        assert!(res.hits[0].checked);
        assert!(!res.hits[0].installed);

        // Offline registry failure falls back cleanly to checked hits with a warning.
        let offline = search_with_registry_base(
            "docs",
            Some(ExtensionKind::Mcp),
            home.path(),
            skills.path(),
            true,
            Some("http://127.0.0.1:1"),
        )
        .await;
        assert!(!offline.hits.is_empty());
        assert!(offline.hits.iter().all(|h| h.checked));
        assert_eq!(offline.warnings.len(), 1);
    }

    #[tokio::test]
    async fn resolve_checked_and_url_references_with_digest() {
        let home = tempfile::tempdir().unwrap();
        let skills = tempfile::tempdir().unwrap();

        let linear = resolve("bricks:linear", home.path(), skills.path(), None)
            .await
            .unwrap();
        assert!(linear.checked);
        assert_eq!(linear.publisher, "Linear");
        assert_eq!(linear.auth, AuthRequirement::OAuth);
        assert_eq!(linear.digest.len(), 64);

        let custom = resolve(
            "url:https://mcp.example.com/mcp",
            home.path(),
            skills.path(),
            None,
        )
        .await
        .unwrap();
        assert!(!custom.checked);
        assert_eq!(custom.kind, ExtensionKind::Mcp);
        assert_eq!(custom.digest.len(), 64);
    }
}
