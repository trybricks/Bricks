//! Tauri IPC commands for searching, inspecting, and installing Bricks
//! extensions (MCP servers and GitHub Agent Skills) with digest verification.

use crate::commands::mcp::{
    cancel_pending_auth, cancellable_sign_in, open_system_browser, resolved_shell_path,
};
use crate::contract::{
    ExtensionAuthView, ExtensionEnvKeyView, ExtensionInstallInput, ExtensionInstallResult,
    ExtensionInstallStageEvent, ExtensionMcpPreviewView, ExtensionResolveView,
    ExtensionSearchHitView, ExtensionSearchResultView, ExtensionSkillPreviewView, IpcErrorCode,
    IpcResult,
};
use crate::engine::AppState;
use crate::services::{error, invalid};
use bricks_extensions::ExtensionError;
use bricks_extensions::install::{install_mcp, install_skill};
use bricks_extensions::model::{
    AuthRequirement, ExtensionKind, McpTransportSpec, ResolvedExtension, SkillPreviewSpec,
};
use bricks_extensions::reference::{ExtensionRef, parse as parse_reference};
use bricks_extensions::resolve;
use bricks_mcp::McpError;
use bricks_mcp::auth::normalize_service_url;
use std::ffi::OsStr;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};

const INSTALL_STAGE_EVENT: &str = "extension-install-stage";

fn emit_stage(app: &AppHandle, reference: &str, stage: &str) {
    let _ = app.emit(
        INSTALL_STAGE_EVENT,
        ExtensionInstallStageEvent {
            reference: reference.to_string(),
            stage: stage.to_string(),
        },
    );
}

fn kind_string(kind: ExtensionKind) -> String {
    match kind {
        ExtensionKind::Mcp => "mcp".into(),
        ExtensionKind::Skill => "skill".into(),
    }
}

fn auth_view(auth: &AuthRequirement) -> ExtensionAuthView {
    match auth {
        AuthRequirement::None => ExtensionAuthView::None,
        AuthRequirement::OAuth => ExtensionAuthView::OAuth,
        AuthRequirement::ApiKey {
            header,
            scheme,
            label,
            optional,
        } => ExtensionAuthView::ApiKey {
            header: header.clone(),
            scheme: scheme.clone(),
            label: label.clone(),
            optional: *optional,
        },
    }
}

fn mcp_preview(spec: &McpTransportSpec) -> ExtensionMcpPreviewView {
    match spec {
        McpTransportSpec::Http { url } => ExtensionMcpPreviewView {
            transport: "http".into(),
            url: Some(url.clone()),
            command: None,
            args: Vec::new(),
            package: None,
            version: None,
            env_keys: Vec::new(),
        },
        McpTransportSpec::Npm {
            package,
            version,
            args,
            env_keys,
        } => ExtensionMcpPreviewView {
            transport: "npm".into(),
            url: None,
            command: Some("npx".into()),
            args: McpTransportSpec::npm_command_args(package, version, args),
            package: Some(package.clone()),
            version: Some(version.clone()),
            env_keys: env_keys
                .iter()
                .map(|k| ExtensionEnvKeyView {
                    name: k.name.clone(),
                    description: k.description.clone(),
                    required: k.required,
                    secret: k.secret,
                })
                .collect(),
        },
    }
}

fn skill_preview(spec: &SkillPreviewSpec) -> ExtensionSkillPreviewView {
    ExtensionSkillPreviewView {
        repo: spec.repo.clone(),
        path: spec.path.clone(),
        commit: spec.commit.clone(),
        license: spec.license.clone(),
        file_count: u32::try_from(spec.file_count).unwrap_or(u32::MAX),
        has_scripts: spec.has_scripts,
        description: spec.description.clone(),
    }
}

fn has_npx_in_path(path: Option<&OsStr>) -> bool {
    let candidates: &[&str] = if cfg!(windows) {
        &["npx.cmd", "npx.exe", "npx"]
    } else {
        &["npx"]
    };
    let search_in = |var: &OsStr| {
        std::env::split_paths(var).any(|dir| candidates.iter().any(|c| dir.join(c).is_file()))
    };
    if let Some(p) = path
        && search_in(p)
    {
        return true;
    }
    std::env::var_os("PATH").is_some_and(|p| search_in(&p))
}

fn resolve_view(
    resolved: &ResolvedExtension,
    unsupported_reason: Option<String>,
) -> ExtensionResolveView {
    ExtensionResolveView {
        reference: resolved.reference.clone(),
        id: resolved.id.clone(),
        name: resolved.name.clone(),
        kind: kind_string(resolved.kind),
        publisher: resolved.publisher.clone(),
        description: resolved.description.clone(),
        version: resolved.version.clone(),
        checked: resolved.checked,
        auth: auth_view(&resolved.auth),
        installed: resolved.installed,
        digest: resolved.digest.clone(),
        mcp: resolved.mcp.as_ref().map(mcp_preview),
        skill: resolved.skill.as_ref().map(skill_preview),
        unsupported_reason,
    }
}

fn ext_error(err: ExtensionError) -> crate::contract::IpcError {
    match err {
        ExtensionError::InvalidReference(msg) => invalid(msg),
        ExtensionError::NotFound(msg) => error(IpcErrorCode::NotFound, msg),
        ExtensionError::Unsupported(msg)
        | ExtensionError::SizeLimit(msg)
        | ExtensionError::UnsafeArchive(msg)
        | ExtensionError::SkillInvalid(msg)
        | ExtensionError::Config(msg) => error(IpcErrorCode::Rejected, msg),
        other => error(IpcErrorCode::Internal, other.to_string()),
    }
}

fn cache_key(reference: &str, digest: &str) -> String {
    format!("{reference}@{digest}")
}

#[tauri::command]
pub async fn extensions_search(
    state: State<'_, AppState>,
    query: String,
    kind: Option<String>,
) -> IpcResult<ExtensionSearchResultView> {
    let kind_filter = match kind.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None => None,
        Some("mcp") => Some(ExtensionKind::Mcp),
        Some("skill") => Some(ExtensionKind::Skill),
        Some(other) => return Err(invalid(format!("unknown extension kind `{other}`"))),
    };
    let include_registry = matches!(kind_filter, None | Some(ExtensionKind::Mcp));
    let result = resolve::search(
        &query,
        kind_filter,
        state.home_dir(),
        state.skills.store().dir(),
        include_registry,
    )
    .await;
    Ok(ExtensionSearchResultView {
        hits: result
            .hits
            .into_iter()
            .map(|h| ExtensionSearchHitView {
                reference: h.reference,
                name: h.name,
                publisher: h.publisher,
                description: h.description,
                kind: kind_string(h.kind),
                checked: h.checked,
                installed: h.installed,
                auth: auth_view(&h.auth),
            })
            .collect(),
        warnings: result.warnings,
    })
}

#[tauri::command]
pub async fn extensions_resolve(
    state: State<'_, AppState>,
    reference: String,
) -> IpcResult<ExtensionResolveView> {
    let trimmed = reference.trim();
    let parsed = parse_reference(trimmed).map_err(ext_error)?;
    match parsed {
        ExtensionRef::Github { owner, repo, path } => {
            let resolved_skill = resolve::resolve_skill_with_base(
                &owner,
                &repo,
                &path,
                state.skills.store().dir(),
                None,
            )
            .await
            .map_err(ext_error)?;
            let view = resolve_view(&resolved_skill.resolved, None);
            let key = cache_key(
                &resolved_skill.resolved.reference,
                &resolved_skill.resolved.digest,
            );
            state.skill_cache.lock().await.insert(
                key,
                resolved_skill.resolved,
                resolved_skill.extracted,
            );
            Ok(view)
        }
        ExtensionRef::Bricks(_) | ExtensionRef::Registry(_) | ExtensionRef::Url(_) => {
            let resolved =
                resolve::resolve(trimmed, state.home_dir(), state.skills.store().dir(), None)
                    .await
                    .map_err(ext_error)?;
            let unsupported_reason = match &resolved.mcp {
                Some(McpTransportSpec::Npm { .. }) => {
                    let shell_path = resolved_shell_path().await;
                    if has_npx_in_path(shell_path.as_deref()) {
                        None
                    } else {
                        Some("This npm MCP server requires `npx` (Node.js), which was not found on PATH.".into())
                    }
                }
                _ => None,
            };
            Ok(resolve_view(&resolved, unsupported_reason))
        }
    }
}

#[tauri::command]
pub async fn extensions_install(
    app: AppHandle,
    state: State<'_, AppState>,
    input: ExtensionInstallInput,
) -> IpcResult<ExtensionInstallResult> {
    let reference = input.reference.trim().to_string();
    let expected_digest = input.expected_digest.trim().to_string();
    if expected_digest.is_empty() {
        return Err(invalid("expected_digest is required"));
    }
    let parsed = parse_reference(&reference).map_err(ext_error)?;
    emit_stage(&app, &reference, "connecting");

    match parsed {
        ExtensionRef::Github { owner, repo, path } => {
            let key = cache_key(&reference, &expected_digest);
            let cached = state.skill_cache.lock().await.get(&key);
            let (resolved, extracted_arc) = match cached {
                Some(pair) => (pair.0.clone(), Some(pair)),
                None => {
                    match resolve::resolve_skill_with_base(
                        &owner,
                        &repo,
                        &path,
                        state.skills.store().dir(),
                        None,
                    )
                    .await
                    {
                        Ok(rs) => (
                            rs.resolved.clone(),
                            Some(Arc::new((rs.resolved, rs.extracted))),
                        ),
                        Err(err) => {
                            emit_stage(&app, &reference, "failed");
                            return Ok(ExtensionInstallResult {
                                status: "failed".into(),
                                name: path
                                    .rsplit('/')
                                    .next()
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or(&repo)
                                    .to_string(),
                                kind: "skill".into(),
                                tools: Vec::new(),
                                error: Some(err.to_string()),
                                challenge: None,
                            });
                        }
                    }
                }
            };
            let pair = extracted_arc.expect("skill pair present");
            match install_skill(&pair.1, &pair.0, &expected_digest, &state.skills.store()) {
                Ok(installed) => {
                    state.skill_cache.lock().await.remove(&key);
                    emit_stage(&app, &reference, "installed");
                    Ok(ExtensionInstallResult {
                        status: "installed".into(),
                        name: installed.name,
                        kind: "skill".into(),
                        tools: Vec::new(),
                        error: None,
                        challenge: None,
                    })
                }
                Err(err) => {
                    emit_stage(&app, &reference, "failed");
                    Ok(ExtensionInstallResult {
                        status: "failed".into(),
                        name: resolved.name,
                        kind: "skill".into(),
                        tools: Vec::new(),
                        error: Some(err.to_string()),
                        challenge: None,
                    })
                }
            }
        }
        ExtensionRef::Bricks(_) | ExtensionRef::Registry(_) | ExtensionRef::Url(_) => {
            let resolved = match resolve::resolve(
                &reference,
                state.home_dir(),
                state.skills.store().dir(),
                None,
            )
            .await
            {
                Ok(r) => r,
                Err(err) => {
                    emit_stage(&app, &reference, "failed");
                    return Ok(ExtensionInstallResult {
                        status: "failed".into(),
                        name: input
                            .server_name
                            .clone()
                            .unwrap_or_else(|| parsed.default_id()),
                        kind: "mcp".into(),
                        tools: Vec::new(),
                        error: Some(err.to_string()),
                        challenge: None,
                    });
                }
            };

            if resolved.digest != expected_digest {
                emit_stage(&app, &reference, "failed");
                return Ok(ExtensionInstallResult {
                    status: "failed".into(),
                    name: resolved.name,
                    kind: "mcp".into(),
                    tools: Vec::new(),
                    error: Some(
                        ExtensionError::DigestMismatch {
                            expected: expected_digest,
                            actual: resolved.digest,
                        }
                        .to_string(),
                    ),
                    challenge: None,
                });
            }

            let shell_path = resolved_shell_path().await;
            let first = install_mcp(
                &resolved,
                &expected_digest,
                state.home_dir(),
                input.server_name.as_deref(),
                input.api_key.as_deref(),
                shell_path.clone(),
                Some(Arc::clone(&state.auth_store)),
                |_| {},
            )
            .await;

            match first {
                Ok(res) => {
                    emit_stage(&app, &reference, "installed");
                    Ok(ExtensionInstallResult {
                        status: "installed".into(),
                        name: res.name,
                        kind: "mcp".into(),
                        tools: res.tools,
                        error: None,
                        challenge: None,
                    })
                }
                Err(ExtensionError::AuthRequired { challenge }) => {
                    let Some(http_url) = resolved.mcp.as_ref().and_then(McpTransportSpec::http_url)
                    else {
                        emit_stage(&app, &reference, "failed");
                        return Ok(ExtensionInstallResult {
                            status: "auth_required".into(),
                            name: resolved.name,
                            kind: "mcp".into(),
                            tools: Vec::new(),
                            error: Some("Server requires sign-in.".into()),
                            challenge,
                        });
                    };

                    emit_stage(&app, &reference, "waiting_for_browser");
                    let keys = vec![reference.clone(), normalize_service_url(http_url)];
                    let app_for_open = app.clone();
                    match cancellable_sign_in(
                        &state,
                        &keys,
                        http_url,
                        challenge.as_deref(),
                        move |auth_url| open_system_browser(&app_for_open, auth_url),
                    )
                    .await
                    {
                        Ok(()) => {
                            emit_stage(&app, &reference, "connecting");
                            let retry = install_mcp(
                                &resolved,
                                &expected_digest,
                                state.home_dir(),
                                input.server_name.as_deref(),
                                input.api_key.as_deref(),
                                shell_path,
                                Some(Arc::clone(&state.auth_store)),
                                |_| {},
                            )
                            .await;
                            match retry {
                                Ok(res) => {
                                    emit_stage(&app, &reference, "installed");
                                    Ok(ExtensionInstallResult {
                                        status: "installed".into(),
                                        name: res.name,
                                        kind: "mcp".into(),
                                        tools: res.tools,
                                        error: None,
                                        challenge: None,
                                    })
                                }
                                Err(ExtensionError::AuthRequired { challenge: ch }) => {
                                    emit_stage(&app, &reference, "failed");
                                    Ok(ExtensionInstallResult {
                                        status: "auth_required".into(),
                                        name: resolved.name,
                                        kind: "mcp".into(),
                                        tools: Vec::new(),
                                        error: Some("Server still requires sign-in.".into()),
                                        challenge: ch,
                                    })
                                }
                                Err(ExtensionError::Cancelled) => {
                                    emit_stage(&app, &reference, "cancelled");
                                    Ok(ExtensionInstallResult {
                                        status: "cancelled".into(),
                                        name: resolved.name,
                                        kind: "mcp".into(),
                                        tools: Vec::new(),
                                        error: Some("Sign-in cancelled.".into()),
                                        challenge: None,
                                    })
                                }
                                Err(err) => {
                                    emit_stage(&app, &reference, "failed");
                                    Ok(ExtensionInstallResult {
                                        status: "failed".into(),
                                        name: resolved.name,
                                        kind: "mcp".into(),
                                        tools: Vec::new(),
                                        error: Some(err.to_string()),
                                        challenge: None,
                                    })
                                }
                            }
                        }
                        Err(McpError::AuthCancelled) => {
                            emit_stage(&app, &reference, "cancelled");
                            Ok(ExtensionInstallResult {
                                status: "cancelled".into(),
                                name: resolved.name,
                                kind: "mcp".into(),
                                tools: Vec::new(),
                                error: Some("Sign-in cancelled.".into()),
                                challenge: None,
                            })
                        }
                        Err(err) => {
                            emit_stage(&app, &reference, "failed");
                            Ok(ExtensionInstallResult {
                                status: "failed".into(),
                                name: resolved.name,
                                kind: "mcp".into(),
                                tools: Vec::new(),
                                error: Some(err.to_string()),
                                challenge,
                            })
                        }
                    }
                }
                Err(ExtensionError::Cancelled) => {
                    emit_stage(&app, &reference, "cancelled");
                    Ok(ExtensionInstallResult {
                        status: "cancelled".into(),
                        name: resolved.name,
                        kind: "mcp".into(),
                        tools: Vec::new(),
                        error: Some("Installation cancelled.".into()),
                        challenge: None,
                    })
                }
                Err(err) => {
                    emit_stage(&app, &reference, "failed");
                    Ok(ExtensionInstallResult {
                        status: "failed".into(),
                        name: resolved.name,
                        kind: "mcp".into(),
                        tools: Vec::new(),
                        error: Some(err.to_string()),
                        challenge: None,
                    })
                }
            }
        }
    }
}

#[tauri::command]
pub fn extensions_cancel_auth(state: State<'_, AppState>, key: String) -> IpcResult<bool> {
    Ok(cancel_pending_auth(&state, &key))
}
