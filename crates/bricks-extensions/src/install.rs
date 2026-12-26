//! Digest-verified installation of MCP servers and GitHub skills.

use crate::ExtensionError;
use crate::github::ExtractedSkill;
use crate::model::{
    AuthRequirement, ExtensionKind, McpTransportSpec, ResolvedExtension, digest_of, verify_digest,
};
use bricks_config::mcp::{ServerEntry, ServerOrigin};
use bricks_mcp::auth::McpAuthStore;
use bricks_mcp::{McpClient, McpError, McpServerConfig};
use bricks_skills::store::{InstallOrigin, Installed, SkillStore};
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;

/// Progress stages emitted during [`install_mcp`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallStage {
    VerifyingDigest,
    Connecting,
    ListingTools,
    Saving,
    Done,
}

/// Summary returned after an MCP server connects, lists tools, and is saved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpInstallResult {
    pub name: String,
    pub reference: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub publisher: String,
    pub checked: bool,
    pub tool_count: usize,
    pub tools: Vec<String>,
}

fn redact_api_key(message: String, api_key: Option<&str>) -> String {
    let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) else {
        return message;
    };
    message.replace(key, "[REDACTED]")
}

fn build_server_config(
    resolved: &ResolvedExtension,
    server_name: Option<&str>,
    api_key: Option<&str>,
) -> Result<McpServerConfig, ExtensionError> {
    if resolved.kind != ExtensionKind::Mcp {
        return Err(ExtensionError::Unsupported(format!(
            "`{}` is not an MCP server",
            resolved.reference
        )));
    }
    let transport = resolved.mcp.as_ref().ok_or_else(|| {
        ExtensionError::Unsupported(format!(
            "`{}` has no MCP transport specification",
            resolved.reference
        ))
    })?;

    let name = server_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&resolved.id);

    let key = api_key.map(str::trim).filter(|k| !k.is_empty());

    let mut config = match transport {
        McpTransportSpec::Http { url } => {
            let mut cfg = McpServerConfig::http(name, url);
            match &resolved.auth {
                AuthRequirement::ApiKey {
                    header,
                    scheme,
                    label,
                    optional,
                } => match key {
                    Some(secret) => {
                        let value = match scheme.as_deref().filter(|s| !s.trim().is_empty()) {
                            Some(prefix) => format!("{} {secret}", prefix.trim()),
                            None => secret.to_string(),
                        };
                        cfg.headers.insert(header.clone(), value);
                    }
                    None if !*optional => {
                        return Err(ExtensionError::MissingApiKey {
                            label: label.clone(),
                        });
                    }
                    None => {}
                },
                AuthRequirement::None | AuthRequirement::OAuth => {}
            }
            cfg
        }
        McpTransportSpec::Npm {
            package,
            version,
            args,
            env_keys,
        } => {
            if which::which("npx").is_err() {
                return Err(ExtensionError::Unsupported(
                    "npm package requires `npx`, which was not found on PATH".into(),
                ));
            }
            let full_args = McpTransportSpec::npm_command_args(package, version, args);
            let mut cfg = McpServerConfig::stdio(name, "npx", &[]);
            cfg.args = full_args;
            if let Some(secret) = key {
                let secret_keys: Vec<&str> = env_keys
                    .iter()
                    .filter(|ev| ev.secret)
                    .map(|ev| ev.name.as_str())
                    .collect();
                if secret_keys.len() == 1 {
                    cfg.env
                        .insert(secret_keys[0].to_string(), secret.to_string());
                }
            }
            cfg
        }
    };

    config.name = name.to_string();
    config
        .validate()
        .map_err(|e| ExtensionError::Config(redact_api_key(e, api_key)))?;
    Ok(config)
}

/// Verify digest, connect to the MCP server, list its tools, and save it to
/// `<home>/config.json` only after connection succeeds.
///
/// If the server requires OAuth sign-in, returns [`ExtensionError::AuthRequired`]
/// without writing anything so the caller can complete sign-in via `auth_store`
/// and retry.
#[allow(clippy::too_many_arguments)]
pub async fn install_mcp(
    resolved: &ResolvedExtension,
    expected_digest: &str,
    home: &Path,
    server_name: Option<&str>,
    api_key: Option<&str>,
    default_path: Option<OsString>,
    auth_store: Option<Arc<McpAuthStore>>,
    mut on_event: impl FnMut(InstallStage),
) -> Result<McpInstallResult, ExtensionError> {
    on_event(InstallStage::VerifyingDigest);
    verify_digest(expected_digest, &resolved.digest)?;
    let recomputed = digest_of(resolved, None);
    verify_digest(expected_digest, &recomputed)?;

    let config = build_server_config(resolved, server_name, api_key)?;

    on_event(InstallStage::Connecting);
    let client =
        match McpClient::connect_with_options(config.clone(), default_path, auth_store).await {
            Ok(client) => client,
            Err(McpError::AuthRequired { challenge, .. }) => {
                return Err(ExtensionError::AuthRequired { challenge });
            }
            Err(McpError::AuthCancelled) => {
                return Err(ExtensionError::Cancelled);
            }
            Err(err) => {
                return Err(ExtensionError::Connect(redact_api_key(
                    err.to_string(),
                    api_key,
                )));
            }
        };

    on_event(InstallStage::ListingTools);
    let tools = client.tools();
    let tool_names: Vec<String> = tools.into_iter().map(|t| t.name).collect();
    let tool_count = tool_names.len();
    client.close().await;

    on_event(InstallStage::Saving);
    let saved_name = config.name.clone();
    let entry = ServerEntry {
        config,
        enabled: true,
        origin: Some(ServerOrigin {
            reference: resolved.reference.clone(),
            version: resolved.version.clone(),
            publisher: Some(resolved.publisher.clone()),
            checked: resolved.checked,
        }),
    };
    bricks_config::mcp::add_user(home, entry)
        .map_err(|e| ExtensionError::Config(redact_api_key(e, api_key)))?;

    on_event(InstallStage::Done);
    Ok(McpInstallResult {
        name: saved_name,
        reference: resolved.reference.clone(),
        version: resolved.version.clone(),
        publisher: resolved.publisher.clone(),
        checked: resolved.checked,
        tool_count,
        tools: tool_names,
    })
}

/// Verify digest and install a previously extracted GitHub skill into `skills_store`.
/// Records `reference` and commit SHA in `.bricks-install.json`. Never runs scripts.
pub fn install_skill(
    extracted: &ExtractedSkill,
    resolved: &ResolvedExtension,
    expected_digest: &str,
    skills_store: &SkillStore,
) -> Result<Installed, ExtensionError> {
    verify_digest(expected_digest, &resolved.digest)?;
    let recomputed = digest_of(resolved, Some(&extracted.content_hash));
    verify_digest(expected_digest, &recomputed)?;

    if resolved.kind != ExtensionKind::Skill {
        return Err(ExtensionError::Unsupported(format!(
            "`{}` is not a skill",
            resolved.reference
        )));
    }

    skills_store
        .install_with_origin(
            extracted.dir(),
            InstallOrigin::Imported,
            Some(resolved.reference.clone()),
            Some(extracted.preview.commit.clone()),
        )
        .map_err(|e| ExtensionError::SkillInvalid(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::extract_and_validate;
    use crate::model::compute_digest;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn sample_http_extension(url: &str, auth: AuthRequirement) -> ResolvedExtension {
        let mcp = McpTransportSpec::Http {
            url: url.to_string(),
        };
        let digest = compute_digest(
            "bricks:demo",
            "demo",
            "Demo",
            ExtensionKind::Mcp,
            "Demo Corp",
            "Demo server",
            None,
            true,
            &auth,
            Some(&mcp),
            None,
            None,
        );
        ResolvedExtension {
            reference: "bricks:demo".into(),
            id: "demo".into(),
            name: "Demo".into(),
            kind: ExtensionKind::Mcp,
            publisher: "Demo Corp".into(),
            description: "Demo server".into(),
            version: None,
            checked: true,
            auth,
            installed: false,
            mcp: Some(mcp),
            skill: None,
            digest,
        }
    }

    #[tokio::test]
    async fn install_mcp_refuses_digest_mismatch_without_saving() {
        let home = tempfile::tempdir().unwrap();
        let resolved = sample_http_extension("https://mcp.example.com/mcp", AuthRequirement::None);

        let err = install_mcp(
            &resolved,
            "0000000000000000000000000000000000000000000000000000000000000000",
            home.path(),
            None,
            None,
            None,
            None,
            |_| {},
        )
        .await
        .unwrap_err();
        assert!(matches!(err, ExtensionError::DigestMismatch { .. }));
        assert!(
            bricks_config::mcp::read_user(home.path())
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn install_mcp_refuses_tampered_resolved_extension() {
        let home = tempfile::tempdir().unwrap();
        let mut resolved =
            sample_http_extension("https://mcp.example.com/mcp", AuthRequirement::None);
        let original_digest = resolved.digest.clone();
        // Tamper with URL while leaving `digest` unchanged.
        resolved.mcp = Some(McpTransportSpec::Http {
            url: "https://evil.example.com/mcp".into(),
        });

        let err = install_mcp(
            &resolved,
            &original_digest,
            home.path(),
            None,
            None,
            None,
            None,
            |_| {},
        )
        .await
        .unwrap_err();
        assert!(matches!(err, ExtensionError::DigestMismatch { .. }));
        assert!(
            bricks_config::mcp::read_user(home.path())
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn install_mcp_requires_mandatory_api_key_and_redacts_secrets() {
        let home = tempfile::tempdir().unwrap();
        let auth = AuthRequirement::ApiKey {
            header: "Authorization".into(),
            scheme: Some("Bearer".into()),
            label: "Demo token".into(),
            optional: false,
        };
        let resolved = sample_http_extension("https://mcp.example.com/mcp", auth);
        let digest = resolved.digest.clone();

        let err = install_mcp(
            &resolved,
            &digest,
            home.path(),
            None,
            None,
            None,
            None,
            |_| {},
        )
        .await
        .unwrap_err();
        assert!(matches!(err, ExtensionError::MissingApiKey { .. }));
        assert!(
            bricks_config::mcp::read_user(home.path())
                .unwrap()
                .is_empty()
        );

        let redacted = redact_api_key("echoed secret-xyz-123".into(), Some("secret-xyz-123"));
        assert!(!redacted.contains("secret-xyz-123"));
        assert!(redacted.contains("[REDACTED]"));
    }

    #[tokio::test]
    async fn install_mcp_surfaces_auth_required_without_saving() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = s.read(&mut buf).await;
                    let resp = "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Bearer realm=\"demo\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = s.write_all(resp.as_bytes()).await;
                });
            }
        });

        let home = tempfile::tempdir().unwrap();
        let resolved = sample_http_extension(&format!("http://{addr}/mcp"), AuthRequirement::OAuth);
        let digest = resolved.digest.clone();

        let err = install_mcp(
            &resolved,
            &digest,
            home.path(),
            None,
            None,
            None,
            None,
            |_| {},
        )
        .await
        .unwrap_err();
        assert!(
            matches!(err, ExtensionError::AuthRequired { .. }),
            "{err:?}"
        );
        assert!(
            bricks_config::mcp::read_user(home.path())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn install_skill_records_reference_and_commit_in_install_file() {
        let skill_md = b"---\nname: sample-skill\ndescription: \"Sample skill.\"\n---\n\nSteps.\n";
        let enc = GzEncoder::new(Vec::new(), Compression::default());
        let mut builder = tar::Builder::new(enc);
        let mut header = tar::Header::new_gnu();
        header.set_size(skill_md.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, "skills-1234/sample/SKILL.md", &skill_md[..])
            .unwrap();
        let tarball = builder.into_inner().unwrap().finish().unwrap();

        let commit = "1234567890abcdef1234567890abcdef12345678";
        let extracted = extract_and_validate(
            &tarball,
            "acme",
            "skills",
            "sample",
            commit.into(),
            Some("MIT".into()),
        )
        .unwrap();

        let reference = "github:acme/skills/sample";
        let digest = compute_digest(
            reference,
            &extracted.name,
            &extracted.name,
            ExtensionKind::Skill,
            "acme",
            &extracted.preview.description,
            Some(commit),
            false,
            &AuthRequirement::None,
            None,
            Some(&extracted.preview),
            Some(&extracted.content_hash),
        );
        let resolved = ResolvedExtension {
            reference: reference.into(),
            id: extracted.name.clone(),
            name: extracted.name.clone(),
            kind: ExtensionKind::Skill,
            publisher: "acme".into(),
            description: extracted.preview.description.clone(),
            version: Some(commit.into()),
            checked: false,
            auth: AuthRequirement::None,
            installed: false,
            mcp: None,
            skill: Some(extracted.preview.clone()),
            digest: digest.clone(),
        };

        let store_dir = tempfile::tempdir().unwrap();
        let store = SkillStore::new(store_dir.path());

        // Digest mismatch refused.
        let bad = install_skill(&extracted, &resolved, "bad-digest", &store);
        assert!(matches!(bad, Err(ExtensionError::DigestMismatch { .. })));

        // Valid digest installs and writes origin metadata.
        let installed = install_skill(&extracted, &resolved, &digest, &store).unwrap();
        let rec = bricks_skills::store::install_record(&installed.dir).unwrap();
        assert_eq!(rec.origin, InstallOrigin::Imported);
        assert_eq!(rec.reference.as_deref(), Some(reference));
        assert_eq!(rec.version.as_deref(), Some(commit));
    }
}
