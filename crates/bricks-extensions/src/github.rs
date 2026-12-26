//! Safe GitHub skill folder fetcher (tarball download pinned to an exact commit SHA).

use crate::ExtensionError;
use crate::model::{SearchHit, SkillPreviewSpec};
use crate::reference;
use crate::registry::read_bounded_bytes;
use bricks_skills::store::SkillStore;
use flate2::read::GzDecoder;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;
use tar::{Archive, EntryType};
use tempfile::TempDir;

/// Default GitHub REST API base URL.
pub const DEFAULT_API_BASE: &str = "https://api.github.com";

/// Default GitHub codeload base URL for commit tarballs.
pub const DEFAULT_CODELOAD_BASE: &str = "https://codeload.github.com";

/// Maximum compressed tarball size (20 MiB).
pub const MAX_ARCHIVE_BYTES: usize = 20 * 1024 * 1024;

/// Maximum total extracted size inside the skill folder (50 MiB).
pub const MAX_EXTRACTED_BYTES: u64 = 50 * 1024 * 1024;

/// Maximum number of extracted files inside the skill folder.
pub const MAX_FILES: usize = 500;

const MAX_API_BYTES: usize = 1024 * 1024;
const API_TIMEOUT: Duration = Duration::from_secs(15);
const TARBALL_TIMEOUT: Duration = Duration::from_secs(30);

const SKIPPED_NAMES: &[&str] = &[".git", ".DS_Store", ".bricks-install.json"];
const SCRIPT_EXTENSIONS: &[&str] = &["sh", "py", "js", "ts", "ps1", "bat", "cmd", "rb", "pl"];

/// Extracted and validated skill directory held in a temporary folder.
///
/// The temporary directory is cleaned up automatically when this value is dropped.
pub struct ExtractedSkill {
    temp_dir: TempDir,
    pub name: String,
    pub preview: SkillPreviewSpec,
    pub content_hash: String,
}

impl ExtractedSkill {
    /// Path to the validated skill directory containing `SKILL.md`.
    pub fn dir(&self) -> &Path {
        self.temp_dir.path()
    }
}

#[derive(Debug, Deserialize)]
struct RepoResponse {
    default_branch: String,
    #[serde(default)]
    license: Option<LicenseInfo>,
}

#[derive(Debug, Deserialize)]
struct LicenseInfo {
    #[serde(default)]
    spdx_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CommitResponse {
    sha: String,
}

/// Client for fetching and validating a single skill folder from GitHub.
#[derive(Debug, Clone)]
pub struct GithubClient {
    api_base: String,
    codeload_base: String,
    api_http: reqwest::Client,
    tarball_http: reqwest::Client,
}

impl GithubClient {
    pub fn new() -> Result<Self, ExtensionError> {
        Self::with_bases(DEFAULT_API_BASE, DEFAULT_CODELOAD_BASE)
    }

    pub fn with_bases(
        api_base: impl Into<String>,
        codeload_base: impl Into<String>,
    ) -> Result<Self, ExtensionError> {
        let api_http = bricks_types::http::client_builder()
            .timeout(API_TIMEOUT)
            .user_agent("bricks-extensions")
            .build()
            .map_err(|e| ExtensionError::Network(e.to_string()))?;
        let tarball_http = bricks_types::http::client_builder()
            .timeout(TARBALL_TIMEOUT)
            .user_agent("bricks-extensions")
            .build()
            .map_err(|e| ExtensionError::Network(e.to_string()))?;
        Ok(Self {
            api_base: api_base.into().trim_end_matches('/').to_string(),
            codeload_base: codeload_base.into().trim_end_matches('/').to_string(),
            api_http,
            tarball_http,
        })
    }

    /// Resolve a GitHub skill folder at the repository default branch HEAD commit,
    /// download its tarball, safely extract only that subfolder, detect scripts,
    /// and validate `SKILL.md` with `SkillStore::validate`.
    pub async fn resolve_skill_folder(
        &self,
        owner: &str,
        repo: &str,
        path: &str,
    ) -> Result<ExtractedSkill, ExtensionError> {
        let canonical_ref = if path.is_empty() {
            format!("github:{owner}/{repo}")
        } else {
            format!("github:{owner}/{repo}/{path}")
        };
        reference::parse(&canonical_ref)?;

        // 1. Fetch repository metadata (default branch, license).
        let repo_url = format!("{}/repos/{owner}/{repo}", self.api_base);
        let repo_resp = self
            .api_http
            .get(&repo_url)
            .header("Accept", "application/vnd.github+json")
            .send()
            .await
            .map_err(|e| ExtensionError::Network(e.to_string()))?;
        if repo_resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(ExtensionError::NotFound(format!(
                "GitHub repository `{owner}/{repo}` was not found"
            )));
        }
        if !repo_resp.status().is_success() {
            return Err(ExtensionError::Network(format!(
                "GitHub API returned HTTP {} for `{owner}/{repo}`",
                repo_resp.status()
            )));
        }
        let repo_bytes = read_bounded_bytes(repo_resp, MAX_API_BYTES).await?;
        let repo_info: RepoResponse = serde_json::from_slice(&repo_bytes)
            .map_err(|e| ExtensionError::Network(format!("invalid GitHub repo JSON: {e}")))?;

        let license = repo_info
            .license
            .and_then(|l| l.spdx_id)
            .filter(|id| !id.is_empty() && id != "NOASSERTION");

        // 2. Resolve default branch HEAD to an exact commit SHA.
        let mut commit_url =
            url::Url::parse(&format!("{}/repos/{owner}/{repo}/commits", self.api_base))
                .map_err(|e| ExtensionError::Network(e.to_string()))?;
        commit_url
            .path_segments_mut()
            .map_err(|_| ExtensionError::Network("invalid GitHub API URL".into()))?
            .push(&repo_info.default_branch);

        let commit_resp = self
            .api_http
            .get(commit_url)
            .header("Accept", "application/vnd.github+json")
            .send()
            .await
            .map_err(|e| ExtensionError::Network(e.to_string()))?;
        if !commit_resp.status().is_success() {
            return Err(ExtensionError::Network(format!(
                "GitHub API returned HTTP {} resolving branch `{}`",
                commit_resp.status(),
                repo_info.default_branch
            )));
        }
        let commit_bytes = read_bounded_bytes(commit_resp, MAX_API_BYTES).await?;
        let commit_info: CommitResponse = serde_json::from_slice(&commit_bytes)
            .map_err(|e| ExtensionError::Network(format!("invalid GitHub commit JSON: {e}")))?;

        if !is_valid_sha(&commit_info.sha) {
            return Err(ExtensionError::Network(format!(
                "GitHub returned invalid commit SHA `{}`",
                commit_info.sha
            )));
        }

        // 3. Download the exact commit tarball with strict compressed size limit.
        let tarball_url = format!(
            "{}/{owner}/{repo}/tar.gz/{}",
            self.codeload_base, commit_info.sha
        );
        let tarball_resp = self
            .tarball_http
            .get(&tarball_url)
            .send()
            .await
            .map_err(|e| ExtensionError::Network(e.to_string()))?;
        if !tarball_resp.status().is_success() {
            return Err(ExtensionError::Network(format!(
                "GitHub tarball download returned HTTP {}",
                tarball_resp.status()
            )));
        }
        let archive_bytes = read_bounded_bytes(tarball_resp, MAX_ARCHIVE_BYTES).await?;

        let owner_s = owner.to_string();
        let repo_s = repo.to_string();
        let path_s = path.to_string();
        let commit_s = commit_info.sha;

        tokio::task::spawn_blocking(move || {
            extract_and_validate(
                &archive_bytes,
                &owner_s,
                &repo_s,
                &path_s,
                commit_s,
                license,
            )
        })
        .await
        .map_err(|e| ExtensionError::SkillInvalid(format!("extraction task failed: {e}")))?
    }
}

/// Search checked skills locally (no arbitrary GitHub search is performed; users
/// supply `github:<owner>/<repo>/<path>` directly).
pub fn search_checked_skills(query: &str) -> Vec<SearchHit> {
    crate::model::checked_entries()
        .iter()
        .filter(|e| e.kind == crate::model::ExtensionKind::Skill && e.matches_query(query))
        .map(|e| SearchHit {
            reference: e.reference(),
            name: e.name.clone(),
            publisher: e.publisher.clone(),
            description: e.description.clone(),
            kind: e.kind,
            checked: true,
            installed: false,
            auth: e.auth.clone(),
        })
        .collect()
}

fn is_valid_sha(sha: &str) -> bool {
    (7..=64).contains(&sha.len()) && sha.bytes().all(|b| b.is_ascii_hexdigit())
}

fn validate_archive_components(path: &Path) -> Result<Vec<String>, ExtensionError> {
    let raw = path.to_string_lossy();
    if raw.contains('\\') || raw.contains('\0') {
        return Err(ExtensionError::UnsafeArchive(format!(
            "unsafe archive path `{raw}`"
        )));
    }
    let mut parts = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_str().ok_or_else(|| {
                    ExtensionError::UnsafeArchive("non-UTF-8 path in archive".into())
                })?;
                parts.push(s.to_string());
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(ExtensionError::UnsafeArchive(format!(
                    "archive path escapes target directory: `{raw}`"
                )));
            }
        }
    }
    Ok(parts)
}

fn is_script_path(rel_parts: &[String], mode: u32) -> bool {
    if rel_parts.iter().any(|p| p.eq_ignore_ascii_case("scripts")) {
        return true;
    }
    if (mode & 0o111) != 0 {
        return true;
    }
    if let Some(filename) = rel_parts.last()
        && let Some(ext) = Path::new(filename).extension().and_then(|e| e.to_str())
        && SCRIPT_EXTENSIONS
            .iter()
            .any(|s| s.eq_ignore_ascii_case(ext))
    {
        return true;
    }
    false
}

/// Extract only `<top-dir>/<target_path>/` from a `.tar.gz` archive into a `TempDir`,
/// enforcing path-safety, entry-type, file-count, and size limits, then validate with `SkillStore`.
pub(crate) fn extract_and_validate(
    archive_bytes: &[u8],
    owner: &str,
    repo: &str,
    target_path: &str,
    commit: String,
    license: Option<String>,
) -> Result<ExtractedSkill, ExtensionError> {
    let temp_dir = TempDir::new()
        .map_err(|e| ExtensionError::Io(format!("cannot create temporary directory: {e}")))?;

    let target_parts: Vec<&str> = if target_path.is_empty() {
        Vec::new()
    } else {
        target_path.split('/').collect()
    };

    let gz = GzDecoder::new(archive_bytes);
    let mut archive = Archive::new(gz);
    let entries = archive
        .entries()
        .map_err(|e| ExtensionError::UnsafeArchive(format!("cannot read tarball: {e}")))?;

    let mut top_dir: Option<String> = None;
    let mut file_count: usize = 0;
    let mut total_bytes: u64 = 0;
    let mut has_scripts = false;
    let mut file_hashes: Vec<(String, String)> = Vec::new();

    for entry_result in entries {
        let mut entry = entry_result
            .map_err(|e| ExtensionError::UnsafeArchive(format!("corrupt tarball entry: {e}")))?;

        let entry_type = entry.header().entry_type();
        let entry_path = entry
            .path()
            .map_err(|e| ExtensionError::UnsafeArchive(format!("invalid entry path: {e}")))?
            .into_owned();
        let parts = validate_archive_components(&entry_path)?;
        if parts.is_empty() {
            continue;
        }

        // Track the archive's single top-level wrapper folder (`<repo>-<sha>`).
        match &top_dir {
            Some(existing) => {
                if &parts[0] != existing {
                    return Err(ExtensionError::UnsafeArchive(
                        "archive contains multiple top-level directories".into(),
                    ));
                }
            }
            None => {
                top_dir = Some(parts[0].clone());
            }
        }

        let inner = &parts[1..];
        if inner.len() < target_parts.len() {
            continue;
        }
        if !inner
            .iter()
            .take(target_parts.len())
            .zip(target_parts.iter())
            .all(|(a, b)| a.as_str() == *b)
        {
            continue;
        }

        let rel_parts = &inner[target_parts.len()..];
        if rel_parts.is_empty() {
            // The skill root directory itself.
            continue;
        }
        if rel_parts
            .iter()
            .any(|seg| SKIPPED_NAMES.iter().any(|skip| seg == skip))
        {
            continue;
        }

        // Refuse links, device nodes, FIFOs, and any non-regular/non-dir entries inside the skill.
        match entry_type {
            EntryType::Symlink | EntryType::Link => {
                return Err(ExtensionError::UnsafeArchive(format!(
                    "archive entry `{}` is a link, which is not allowed",
                    rel_parts.join("/")
                )));
            }
            EntryType::Directory => {
                if rel_parts.iter().any(|p| p.eq_ignore_ascii_case("scripts")) {
                    has_scripts = true;
                }
                let mut dest = PathBuf::from(temp_dir.path());
                for seg in rel_parts {
                    dest.push(seg);
                }
                std::fs::create_dir_all(&dest)
                    .map_err(|e| ExtensionError::Io(format!("cannot create directory: {e}")))?;
            }
            EntryType::Regular | EntryType::Continuous => {
                file_count += 1;
                if file_count > MAX_FILES {
                    return Err(ExtensionError::SizeLimit(format!(
                        "skill folder exceeds maximum file count ({MAX_FILES})"
                    )));
                }
                let mode = entry.header().mode().unwrap_or(0);
                if is_script_path(rel_parts, mode) {
                    has_scripts = true;
                }

                let mut dest = PathBuf::from(temp_dir.path());
                for seg in rel_parts {
                    dest.push(seg);
                }
                if let Some(parent) = dest.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| ExtensionError::Io(format!("cannot create directory: {e}")))?;
                }

                let remaining = MAX_EXTRACTED_BYTES.saturating_sub(total_bytes);
                let mut limited = (&mut entry).take(remaining.saturating_add(1));
                let mut out_file = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&dest)
                    .map_err(|e| ExtensionError::Io(format!("cannot write extracted file: {e}")))?;

                let mut hasher = Sha256::new();
                let mut buf = [0u8; 8192];
                loop {
                    let n = limited.read(&mut buf).map_err(|e| {
                        ExtensionError::UnsafeArchive(format!("cannot decompress entry: {e}"))
                    })?;
                    if n == 0 {
                        break;
                    }
                    total_bytes += n as u64;
                    if total_bytes > MAX_EXTRACTED_BYTES {
                        return Err(ExtensionError::SizeLimit(format!(
                            "skill folder exceeds maximum extracted size ({MAX_EXTRACTED_BYTES} bytes)"
                        )));
                    }
                    hasher.update(&buf[..n]);
                    std::io::Write::write_all(&mut out_file, &buf[..n])
                        .map_err(|e| ExtensionError::Io(format!("cannot write file: {e}")))?;
                }

                file_hashes.push((rel_parts.join("/"), hex::encode(hasher.finalize())));
            }
            other => {
                return Err(ExtensionError::UnsafeArchive(format!(
                    "unsupported archive entry type ({other:?}) at `{}`",
                    rel_parts.join("/")
                )));
            }
        }
    }

    if file_count == 0 {
        return Err(ExtensionError::NotFound(format!(
            "no files found at `{owner}/{repo}/{target_path}`"
        )));
    }

    file_hashes.sort_by(|a, b| a.0.cmp(&b.0));
    let mut tree_hasher = Sha256::new();
    for (rel, digest) in &file_hashes {
        tree_hasher.update(rel.as_bytes());
        tree_hasher.update(b":");
        tree_hasher.update(digest.as_bytes());
        tree_hasher.update(b"\n");
    }
    let content_hash = hex::encode(tree_hasher.finalize());

    let store = SkillStore::new(temp_dir.path());
    let checked = store
        .validate(temp_dir.path())
        .map_err(|e| ExtensionError::SkillInvalid(e.to_string()))?;

    let preview = SkillPreviewSpec {
        repo: format!("{owner}/{repo}"),
        path: target_path.to_string(),
        commit,
        license,
        file_count: checked.files,
        has_scripts,
        description: checked.description,
    };

    Ok(ExtractedSkill {
        temp_dir,
        name: checked.name,
        preview,
        content_hash,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn make_tar_gz(builder_fn: impl FnOnce(&mut tar::Builder<GzEncoder<Vec<u8>>>)) -> Vec<u8> {
        let enc = GzEncoder::new(Vec::new(), Compression::default());
        let mut builder = tar::Builder::new(enc);
        builder_fn(&mut builder);
        let enc = builder.into_inner().unwrap();
        enc.finish().unwrap()
    }

    fn append_file(
        builder: &mut tar::Builder<GzEncoder<Vec<u8>>>,
        path: &str,
        data: &[u8],
        mode: u32,
    ) {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(mode);
        header.set_cksum();
        builder.append_data(&mut header, path, data).unwrap();
    }

    fn append_symlink(builder: &mut tar::Builder<GzEncoder<Vec<u8>>>, path: &str, target: &str) {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(EntryType::Symlink);
        header.set_size(0);
        header.set_mode(0o777);
        header.set_cksum();
        builder.append_link(&mut header, path, target).unwrap();
    }

    #[test]
    fn extracts_only_requested_subfolder_and_detects_scripts() {
        let skill_md = b"---\nname: review-rust\ndescription: \"Reviews Rust diffs.\"\n---\n\nCheck lifetimes.\n";
        let archive = make_tar_gz(|b| {
            append_file(b, "repo-abc1234/README.md", b"# ignored", 0o644);
            append_file(
                b,
                "repo-abc1234/skills/review-rust/SKILL.md",
                skill_md,
                0o644,
            );
            append_file(
                b,
                "repo-abc1234/skills/review-rust/scripts/check.sh",
                b"#!/bin/sh\necho hi\n",
                0o755,
            );
            append_file(
                b,
                "repo-abc1234/other/secret.txt",
                b"must not extract",
                0o644,
            );
        });

        let extracted = extract_and_validate(
            &archive,
            "acme",
            "skills",
            "skills/review-rust",
            "abc1234567890".into(),
            Some("MIT".into()),
        )
        .unwrap();

        assert_eq!(extracted.name, "review-rust");
        assert_eq!(extracted.preview.repo, "acme/skills");
        assert_eq!(extracted.preview.path, "skills/review-rust");
        assert_eq!(extracted.preview.license.as_deref(), Some("MIT"));
        assert_eq!(extracted.preview.file_count, 2);
        assert!(extracted.preview.has_scripts);
        assert!(extracted.dir().join("SKILL.md").is_file());
        assert!(extracted.dir().join("scripts/check.sh").is_file());
        assert!(!extracted.dir().join("README.md").exists());
        assert!(!extracted.dir().join("other").exists());
    }

    #[test]
    fn rejects_zip_slip_traversal_entries() {
        let mut header = tar::Header::new_gnu();
        let data = b"evil";
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();

        let mut path_buf = [0u8; 100];
        let p = b"repo-abc/skills/s/../../escape.txt";
        path_buf[..p.len()].copy_from_slice(p);
        header.as_old_mut().name.copy_from_slice(&path_buf);
        header.set_cksum();
        let mut raw = Vec::new();
        raw.extend_from_slice(header.as_bytes());
        raw.extend_from_slice(data);
        raw.resize(raw.len() + (512 - data.len() % 512), 0);
        raw.resize(raw.len() + 1024, 0);
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        std::io::Write::write_all(&mut enc, &raw).unwrap();
        let archive_raw = enc.finish().unwrap();

        let err = extract_and_validate(
            &archive_raw,
            "acme",
            "skills",
            "skills/s",
            "abcdef1234".into(),
            None,
        )
        .err()
        .unwrap();
        assert!(matches!(err, ExtensionError::UnsafeArchive(_)), "{err:?}");
    }

    #[test]
    fn rejects_symlinks_inside_skill_folder() {
        let skill_md = b"---\nname: sym-skill\ndescription: \"Has symlink.\"\n---\n\nHi.\n";
        let archive = make_tar_gz(|b| {
            append_file(b, "repo-abc/SKILL.md", skill_md, 0o644);
            append_symlink(b, "repo-abc/link", "/etc/passwd");
        });

        let err = extract_and_validate(&archive, "acme", "skills", "", "abcdef1234".into(), None)
            .err()
            .unwrap();
        assert!(matches!(err, ExtensionError::UnsafeArchive(_)), "{err:?}");
    }

    #[tokio::test]
    async fn rejects_oversized_tarball_before_extracting() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");

        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or("");
                    if first_line.contains("/repos/acme/big/commits/") {
                        let body = json!({ "sha": "0123456789abcdef0123456789abcdef01234567" })
                            .to_string();
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = s.write_all(resp.as_bytes()).await;
                    } else if first_line.contains("/repos/acme/big") {
                        let body = json!({ "default_branch": "main", "license": { "spdx_id": "Apache-2.0" } }).to_string();
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = s.write_all(resp.as_bytes()).await;
                    } else if first_line.contains("/tar.gz/") {
                        let huge = (MAX_ARCHIVE_BYTES as u64) + 1;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/gzip\r\nContent-Length: {huge}\r\nConnection: close\r\n\r\n"
                        );
                        let _ = s.write_all(resp.as_bytes()).await;
                    }
                });
            }
        });

        let client = GithubClient::with_bases(&base, &base).unwrap();
        let err = client
            .resolve_skill_folder("acme", "big", "")
            .await
            .err()
            .unwrap();
        assert!(matches!(err, ExtensionError::SizeLimit(_)), "{err:?}");
    }

    #[tokio::test]
    async fn end_to_end_github_fetch_with_mock_server() {
        let skill_md = b"---\nname: hello-skill\ndescription: \"Says hello.\"\n---\n\nSay hi.\n";
        let tarball = make_tar_gz(|b| {
            append_file(b, "skills-deadbeef/my-skill/SKILL.md", skill_md, 0o644);
        });

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");

        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else {
                    break;
                };
                let tarball = tarball.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or("");
                    if first_line.contains("/repos/acme/skills/commits/") {
                        let body = json!({ "sha": "deadbeef0123456789abcdef0123456789abcdef" })
                            .to_string();
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = s.write_all(resp.as_bytes()).await;
                    } else if first_line.contains("/repos/acme/skills") {
                        let body =
                            json!({ "default_branch": "main", "license": { "spdx_id": "MIT" } })
                                .to_string();
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = s.write_all(resp.as_bytes()).await;
                    } else if first_line
                        .contains("/tar.gz/deadbeef0123456789abcdef0123456789abcdef")
                    {
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            tarball.len()
                        );
                        let _ = s.write_all(header.as_bytes()).await;
                        let _ = s.write_all(&tarball).await;
                    }
                });
            }
        });

        let client = GithubClient::with_bases(&base, &base).unwrap();
        let extracted = client
            .resolve_skill_folder("acme", "skills", "my-skill")
            .await
            .unwrap();
        assert_eq!(extracted.name, "hello-skill");
        assert_eq!(
            extracted.preview.commit,
            "deadbeef0123456789abcdef0123456789abcdef"
        );
        assert_eq!(extracted.preview.license.as_deref(), Some("MIT"));
        assert!(!extracted.preview.has_scripts);
        assert_eq!(extracted.content_hash.len(), 64);
    }
}
