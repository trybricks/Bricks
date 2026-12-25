//! Shared environment policy builder for `uv` invocations and secret redaction.
//!
//! Policy summary:
//! - Inherited Python pollution vars are cleared so user virtualenvs, conda, or
//!   `PYTHONPATH` cannot interfere with the managed runtime.
//! - Inherited `uv` pollution vars are cleared so user configs, target paths,
//!   requirements, or download flags cannot override Bricks' private policy.
//! - Documented trusted allowlist variables are preserved untouched (and never
//!   logged):
//!   - Offline control: `UV_OFFLINE`
//!   - Corporate indexes: `UV_INDEX_URL`, `UV_EXTRA_INDEX_URL`,
//!     `UV_DEFAULT_INDEX`, `UV_INDEX`, `UV_INDEX_*`
//!   - TLS / host trust: `UV_TRUSTED_HOST`, `UV_INSECURE_HOST`, `UV_NATIVE_TLS`,
//!     `SSL_CERT_FILE`, `SSL_CERT_DIR`, `REQUESTS_CA_BUNDLE`,
//!     `CURL_CA_BUNDLE`, `PIP_CERT`
//!   - Proxies: `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY`,
//!     `http_proxy`, `https_proxy`, `all_proxy`, `no_proxy`
//! - Private policy vars are always enforced afterward.

use crate::paths::PythonPaths;
use std::ffi::{OsStr, OsString};
use std::process::Command;

/// Environment mode controlling `UV_PYTHON_DOWNLOADS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvMode {
    /// Normal script/command execution: never download Python implicitly.
    Execution,
    /// Explicit provisioning: allow downloads unless `UV_OFFLINE` is enabled.
    Provision,
    /// Maintenance (`uv cache clean`): never download Python.
    Maintenance,
}

/// Inherited Python environment variables always stripped.
pub const CLEARED_PYTHON_VARS: &[&str] = &[
    "PYTHONHOME",
    "PYTHONPATH",
    "VIRTUAL_ENV",
    "CONDA_PREFIX",
    "CONDA_DEFAULT_ENV",
    "PYTHONSTARTUP",
    "PYTHONUSERBASE",
    "PYTHONEXECUTABLE",
    "__PYVENV_LAUNCHER__",
];

/// Inherited `uv` environment variables always stripped before private policy
/// variables are applied.
///
/// `UV_DEFAULT_INDEX` and other index/TLS/proxy/offline vars are intentionally
/// NOT cleared here so corporate environments continue to work.
pub const CLEARED_UV_VARS: &[&str] = &[
    "UV_PYTHON",
    "UV_CONFIG_FILE",
    "UV_PROJECT_ENVIRONMENT",
    "UV_LOCKED",
    "UV_FROZEN",
    "UV_ENV_FILE",
    "UV_NO_CONFIG",
    "UV_PYTHON_PREFERENCE",
    "UV_PYTHON_DOWNLOADS",
    "UV_PYTHON_INSTALL_DIR",
    "UV_CACHE_DIR",
    "UV_PYTHON_INSTALL_BIN",
    "UV_PYTHON_INSTALL_REGISTRY",
    "UV_MANAGED_PYTHON",
    "UV_NO_MANAGED_PYTHON",
    "UV_WITH",
    "UV_REQUIREMENTS",
    "UV_PROJECT",
    "UV_WORKING_DIR",
    "UV_DIRECTORY",
    "UV_TOOL_DIR",
    "UV_TOOL_BIN_DIR",
];

fn env_key_matches(key: &OsStr, target: &str) -> bool {
    let Some(s) = key.to_str() else {
        return false;
    };
    if cfg!(windows) {
        s.eq_ignore_ascii_case(target)
    } else {
        s == target
    }
}

fn is_cleared_key(key: &OsStr) -> bool {
    CLEARED_PYTHON_VARS
        .iter()
        .chain(CLEARED_UV_VARS.iter())
        .any(|var| env_key_matches(key, var))
}

fn is_forced_policy_key(key: &OsStr) -> bool {
    const FORCED: &[&str] = &[
        "UV_PYTHON_INSTALL_DIR",
        "UV_CACHE_DIR",
        "UV_PYTHON_INSTALL_BIN",
        "UV_PYTHON_INSTALL_REGISTRY",
        "UV_SYSTEM_CERTS",
        "UV_PYTHON_DOWNLOADS",
        "PYTHONNOUSERSITE",
        "PYTHONUTF8",
        "PYTHONIOENCODING",
    ];
    FORCED.iter().any(|var| env_key_matches(key, var))
}

/// Check whether `UV_OFFLINE` is set to a truthy value (`1`, `true`, `yes`, `on`).
pub fn is_uv_offline(env: &[(OsString, OsString)]) -> bool {
    env.iter().any(|(k, v)| {
        let key_match = k
            .to_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("UV_OFFLINE"));
        if !key_match {
            return false;
        }
        v.to_str().is_some_and(|val| {
            let trimmed = val.trim();
            trimmed.eq_ignore_ascii_case("1")
                || trimmed.eq_ignore_ascii_case("true")
                || trimmed.eq_ignore_ascii_case("yes")
                || trimmed.eq_ignore_ascii_case("on")
        })
    })
}

/// Build the sanitized environment vector for a `uv` child command.
pub fn build_uv_env(
    paths: &PythonPaths,
    mode: EnvMode,
    base_env: &[(OsString, OsString)],
) -> Vec<(OsString, OsString)> {
    let offline = is_uv_offline(base_env);
    let mut out = Vec::with_capacity(base_env.len() + 10);

    for (k, v) in base_env {
        if is_cleared_key(k) || is_forced_policy_key(k) {
            continue;
        }
        out.push((k.clone(), v.clone()));
    }

    // Apply Bricks private policy vars.
    out.push((
        OsString::from("UV_PYTHON_INSTALL_DIR"),
        paths.runtime_dir.clone().into_os_string(),
    ));
    out.push((
        OsString::from("UV_CACHE_DIR"),
        paths.cache_dir.clone().into_os_string(),
    ));
    out.push((OsString::from("UV_PYTHON_INSTALL_BIN"), OsString::from("0")));
    out.push((
        OsString::from("UV_PYTHON_INSTALL_REGISTRY"),
        OsString::from("0"),
    ));
    out.push((OsString::from("UV_SYSTEM_CERTS"), OsString::from("1")));
    out.push((OsString::from("PYTHONNOUSERSITE"), OsString::from("1")));
    out.push((OsString::from("PYTHONUTF8"), OsString::from("1")));
    out.push((OsString::from("PYTHONIOENCODING"), OsString::from("utf-8")));

    match mode {
        EnvMode::Execution | EnvMode::Maintenance => {
            out.push((
                OsString::from("UV_PYTHON_DOWNLOADS"),
                OsString::from("never"),
            ));
        }
        EnvMode::Provision => {
            if !offline {
                out.push((
                    OsString::from("UV_PYTHON_DOWNLOADS"),
                    OsString::from("automatic"),
                ));
            }
        }
    }

    out
}

/// Build a sanitized environment for directly probing the managed interpreter
/// during receipt verification.
pub fn build_minimal_python_env(base_env: &[(OsString, OsString)]) -> Vec<(OsString, OsString)> {
    let mut out = Vec::with_capacity(base_env.len() + 3);
    for (k, v) in base_env {
        if CLEARED_PYTHON_VARS
            .iter()
            .any(|var| env_key_matches(k, var))
            || env_key_matches(k, "PYTHONNOUSERSITE")
            || env_key_matches(k, "PYTHONUTF8")
            || env_key_matches(k, "PYTHONIOENCODING")
        {
            continue;
        }
        out.push((k.clone(), v.clone()));
    }
    out.push((OsString::from("PYTHONNOUSERSITE"), OsString::from("1")));
    out.push((OsString::from("PYTHONUTF8"), OsString::from("1")));
    out.push((OsString::from("PYTHONIOENCODING"), OsString::from("utf-8")));
    out
}

/// Build the sanitized `uv` environment from the current process environment.
pub fn uv_env(paths: &PythonPaths, mode: EnvMode) -> Vec<(OsString, OsString)> {
    let base: Vec<(OsString, OsString)> = std::env::vars_os().collect();
    build_uv_env(paths, mode, &base)
}

/// Replace a `Command`'s environment with the sanitized `uv` environment.
pub fn apply_uv_env(cmd: &mut Command, paths: &PythonPaths, mode: EnvMode) {
    cmd.env_clear();
    cmd.envs(uv_env(paths, mode));
}

/// Redact credentials, URL userinfo, auth headers, bearer tokens, and common
/// secret key/value pairs from diagnostic text.
pub fn redact_secrets(text: &str) -> String {
    let step1 = redact_url_userinfo(text);
    let step2 = redact_auth_headers(&step1);
    let step3 = redact_auth_schemes(&step2);
    redact_secret_kv(&step3)
}

fn redact_url_userinfo(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find("://") {
        let after_scheme = pos + 3;
        out.push_str(&rest[..after_scheme]);
        let tail = &rest[after_scheme..];

        // Authority ends at path/query/fragment/whitespace/quote/closing delimiter.
        let auth_end = tail
            .find(|c: char| {
                c.is_whitespace()
                    || matches!(c, '/' | '?' | '#' | '"' | '\'' | '>' | ')' | ']' | ',')
            })
            .unwrap_or(tail.len());
        let authority = &tail[..auth_end];

        if let Some(at_pos) = authority.rfind('@') {
            out.push_str("***");
            out.push_str(&authority[at_pos..]);
        } else {
            out.push_str(authority);
        }
        rest = &tail[auth_end..];
    }
    out.push_str(rest);
    out
}

fn redact_auth_headers(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for (i, line) in input.split_inclusive('\n').enumerate() {
        let _ = i;
        let line_no_nl = line.strip_suffix('\n').unwrap_or(line);
        let has_nl = line.len() != line_no_nl.len();
        let line_no_cr = line_no_nl.strip_suffix('\r').unwrap_or(line_no_nl);
        let has_cr = line_no_nl.len() != line_no_cr.len();

        let redacted = redact_header_in_line(line_no_cr, "proxy-authorization:")
            .or_else(|| redact_header_in_line(line_no_cr, "authorization:"));

        if let Some(r) = redacted {
            out.push_str(&r);
        } else {
            out.push_str(line_no_cr);
        }
        if has_cr {
            out.push('\r');
        }
        if has_nl {
            out.push('\n');
        }
    }
    out
}

fn redact_header_in_line(line: &str, header_lower: &str) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    let idx = lower.find(header_lower)?;
    // Ensure match starts at beginning of line or non-identifier char.
    if idx > 0 {
        let prev = line[..idx].chars().next_back()?;
        if prev.is_ascii_alphanumeric() || prev == '-' || prev == '_' {
            return None;
        }
    }
    let header_end = idx + header_lower.len();
    let mut out = String::with_capacity(header_end + 4);
    out.push_str(&line[..header_end]);
    out.push_str(" ***");
    Some(out)
}

fn redact_auth_schemes(input: &str) -> String {
    let s = redact_scheme_token(input, "bearer ");
    redact_scheme_token(&s, "basic ")
}

fn redact_scheme_token(input: &str, scheme_lower: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    loop {
        let lower = rest.to_ascii_lowercase();
        let Some(pos) = lower.find(scheme_lower) else {
            out.push_str(rest);
            break;
        };
        let valid_boundary = if pos == 0 {
            true
        } else {
            rest[..pos]
                .chars()
                .next_back()
                .is_some_and(|c| !c.is_ascii_alphanumeric() && c != '_')
        };
        if !valid_boundary {
            let step = pos + scheme_lower.len();
            out.push_str(&rest[..step]);
            rest = &rest[step..];
            continue;
        }

        let token_start = pos + scheme_lower.len();
        out.push_str(&rest[..token_start]);
        let after = &rest[token_start..];
        let trimmed_len = after.len() - after.trim_start_matches(' ').len();
        out.push_str(&after[..trimmed_len]);
        let token_tail = &after[trimmed_len..];
        let token_end = token_tail
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | ')' | ']'))
            .unwrap_or(token_tail.len());
        if token_end > 0 {
            out.push_str("***");
            rest = &token_tail[token_end..];
        } else {
            rest = token_tail;
        }
    }
    out
}

fn redact_secret_kv(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if is_ident_char(bytes[i]) {
            let start = i;
            while i < bytes.len() && is_ident_char(bytes[i]) {
                i += 1;
            }
            let ident = &input[start..i];
            if is_secret_key_name(ident) {
                out.push_str(ident);
                let mut j = i;
                while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
                    j += 1;
                }
                if j < bytes.len() && (bytes[j] == b'=' || bytes[j] == b':') {
                    out.push_str(&input[i..=j]);
                    j += 1;
                    while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
                        out.push(bytes[j] as char);
                        j += 1;
                    }
                    if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
                        let quote = bytes[j];
                        out.push(quote as char);
                        j += 1;
                        while j < bytes.len() && bytes[j] != quote {
                            if bytes[j] == b'\\' && j + 1 < bytes.len() {
                                j += 2;
                            } else {
                                j += 1;
                            }
                        }
                        out.push_str("***");
                        if j < bytes.len() && bytes[j] == quote {
                            out.push(quote as char);
                            j += 1;
                        }
                        i = j;
                        continue;
                    }
                    let val_start = j;
                    while j < bytes.len()
                        && !bytes[j].is_ascii_whitespace()
                        && !matches!(bytes[j], b',' | b';' | b')' | b']' | b'"' | b'\'')
                    {
                        j += 1;
                    }
                    if j > val_start {
                        out.push_str("***");
                        i = j;
                        continue;
                    }
                    i = j;
                    continue;
                }
            } else {
                out.push_str(ident);
            }
        } else {
            let ch = input[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }

    out
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn is_secret_key_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "TOKEN" | "PASSWORD" | "PASSWD" | "SECRET" | "API_KEY" | "API-KEY" | "ACCESS_KEY"
    ) || upper.ends_with("_TOKEN")
        || upper.ends_with("-TOKEN")
        || upper.ends_with("_KEY")
        || upper.ends_with("-KEY")
        || upper.ends_with("_PASSWORD")
        || upper.ends_with("-PASSWORD")
        || upper.ends_with("_SECRET")
        || upper.ends_with("-SECRET")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(items: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        items
            .iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v)))
            .collect()
    }

    fn get_var<'a>(env: &'a [(OsString, OsString)], key: &str) -> Option<&'a OsStr> {
        env.iter()
            .find(|(k, _)| k.to_str() == Some(key))
            .map(|(_, v)| v.as_os_str())
    }

    #[test]
    fn clears_pollution_and_enforces_private_policy() {
        let paths = PythonPaths::from_home("/tmp/bh");
        let base = pairs(&[
            ("PYTHONHOME", "/bad/py"),
            ("PYTHONPATH", "/bad/site"),
            ("VIRTUAL_ENV", "/bad/venv"),
            ("CONDA_PREFIX", "/bad/conda"),
            ("CONDA_DEFAULT_ENV", "base"),
            ("PYTHONSTARTUP", "/bad/start.py"),
            ("PYTHONUSERBASE", "/bad/userbase"),
            ("PYTHONEXECUTABLE", "/bad/python"),
            ("__PYVENV_LAUNCHER__", "/bad/launcher"),
            ("UV_PYTHON", "3.11"),
            ("UV_CONFIG_FILE", "/bad/uv.toml"),
            ("UV_PROJECT_ENVIRONMENT", "/bad/env"),
            ("UV_LOCKED", "1"),
            ("UV_FROZEN", "1"),
            ("UV_ENV_FILE", ".env"),
            ("UV_NO_CONFIG", "0"),
            ("UV_PYTHON_PREFERENCE", "system"),
            ("UV_PYTHON_DOWNLOADS", "manual"),
            ("UV_PYTHON_INSTALL_DIR", "/bad/install"),
            ("UV_CACHE_DIR", "/bad/cache"),
            ("UV_PYTHON_INSTALL_BIN", "1"),
            ("UV_PYTHON_INSTALL_REGISTRY", "1"),
            ("UV_MANAGED_PYTHON", "0"),
            ("UV_NO_MANAGED_PYTHON", "1"),
            ("UV_WITH", "evil"),
            ("UV_REQUIREMENTS", "/bad/req.txt"),
            ("UV_PROJECT", "/bad/proj"),
            ("UV_WORKING_DIR", "/bad/wd"),
            ("UV_DIRECTORY", "/bad/dir"),
            ("UV_TOOL_DIR", "/bad/tools"),
            ("UV_TOOL_BIN_DIR", "/bad/toolbin"),
            ("UNRELATED_VAR", "keep-me"),
        ]);

        let out = build_uv_env(&paths, EnvMode::Execution, &base);
        for var in CLEARED_PYTHON_VARS.iter().chain(CLEARED_UV_VARS.iter()) {
            if *var == "UV_PYTHON_INSTALL_DIR"
                || *var == "UV_CACHE_DIR"
                || *var == "UV_PYTHON_INSTALL_BIN"
                || *var == "UV_PYTHON_INSTALL_REGISTRY"
                || *var == "UV_PYTHON_DOWNLOADS"
            {
                continue;
            }
            assert!(get_var(&out, var).is_none(), "{var} should be cleared");
        }

        assert_eq!(
            get_var(&out, "UV_PYTHON_INSTALL_DIR"),
            Some(OsStr::new("/tmp/bh/python/runtime"))
        );
        assert_eq!(
            get_var(&out, "UV_CACHE_DIR"),
            Some(OsStr::new("/tmp/bh/python/cache"))
        );
        assert_eq!(
            get_var(&out, "UV_PYTHON_INSTALL_BIN"),
            Some(OsStr::new("0"))
        );
        assert_eq!(
            get_var(&out, "UV_PYTHON_INSTALL_REGISTRY"),
            Some(OsStr::new("0"))
        );
        assert_eq!(get_var(&out, "UV_SYSTEM_CERTS"), Some(OsStr::new("1")));
        assert_eq!(
            get_var(&out, "UV_PYTHON_DOWNLOADS"),
            Some(OsStr::new("never"))
        );
        assert_eq!(get_var(&out, "PYTHONNOUSERSITE"), Some(OsStr::new("1")));
        assert_eq!(get_var(&out, "PYTHONUTF8"), Some(OsStr::new("1")));
        assert_eq!(get_var(&out, "PYTHONIOENCODING"), Some(OsStr::new("utf-8")));
        assert_eq!(get_var(&out, "UNRELATED_VAR"), Some(OsStr::new("keep-me")));
    }

    #[test]
    fn preserves_allowlist_and_respects_uv_offline() {
        let paths = PythonPaths::from_home("/tmp/bh");
        let base = pairs(&[
            ("UV_OFFLINE", "1"),
            ("UV_INDEX_URL", "https://corp.example/simple"),
            ("UV_EXTRA_INDEX_URL", "https://extra.example/simple"),
            ("UV_DEFAULT_INDEX", "https://default.example/simple"),
            ("UV_INDEX", "corp=https://corp.example/simple"),
            ("UV_INDEX_CORP_USERNAME", "bot"),
            ("UV_TRUSTED_HOST", "corp.example"),
            ("UV_INSECURE_HOST", "internal.example"),
            ("UV_NATIVE_TLS", "true"),
            ("HTTP_PROXY", "http://proxy:8080"),
            ("HTTPS_PROXY", "http://proxy:8443"),
            ("ALL_PROXY", "socks5://proxy:1080"),
            ("NO_PROXY", "localhost"),
            ("http_proxy", "http://proxy:8080"),
            ("https_proxy", "http://proxy:8443"),
            ("all_proxy", "socks5://proxy:1080"),
            ("no_proxy", "localhost"),
            ("SSL_CERT_FILE", "/etc/ssl/corp.pem"),
            ("SSL_CERT_DIR", "/etc/ssl/certs"),
            ("REQUESTS_CA_BUNDLE", "/etc/ssl/corp.pem"),
            ("CURL_CA_BUNDLE", "/etc/ssl/corp.pem"),
            ("PIP_CERT", "/etc/ssl/corp.pem"),
        ]);

        let prov_offline = build_uv_env(&paths, EnvMode::Provision, &base);
        assert!(get_var(&prov_offline, "UV_PYTHON_DOWNLOADS").is_none());
        assert_eq!(get_var(&prov_offline, "UV_OFFLINE"), Some(OsStr::new("1")));
        assert_eq!(
            get_var(&prov_offline, "UV_DEFAULT_INDEX"),
            Some(OsStr::new("https://default.example/simple"))
        );
        assert_eq!(
            get_var(&prov_offline, "UV_INDEX_CORP_USERNAME"),
            Some(OsStr::new("bot"))
        );
        assert_eq!(
            get_var(&prov_offline, "SSL_CERT_FILE"),
            Some(OsStr::new("/etc/ssl/corp.pem"))
        );
        assert_eq!(
            get_var(&prov_offline, "http_proxy"),
            Some(OsStr::new("http://proxy:8080"))
        );

        let prov_online = build_uv_env(&paths, EnvMode::Provision, &[]);
        assert_eq!(
            get_var(&prov_online, "UV_PYTHON_DOWNLOADS"),
            Some(OsStr::new("automatic"))
        );
    }

    #[test]
    fn redacts_userinfo_tokens_headers_and_secret_kv() {
        assert_eq!(
            redact_secrets("failed fetching https://alice:s3cr@t@pypi.corp.internal/simple"),
            "failed fetching https://***@pypi.corp.internal/simple"
        );
        assert_eq!(
            redact_secrets("http://plain.example.com/path"),
            "http://plain.example.com/path"
        );
        assert_eq!(
            redact_secrets("Authorization: Bearer abc.def.ghi\nnext line ok"),
            "Authorization: ***\nnext line ok"
        );
        assert_eq!(
            redact_secrets("Proxy-Authorization: Basic dXNlcjpwYXNz"),
            "Proxy-Authorization: ***"
        );
        assert_eq!(
            redact_secrets("got Bearer super_secret_token, retrying"),
            "got Bearer ***, retrying"
        );
        assert_eq!(
            redact_secrets("UV_INDEX_CORP_PASSWORD=\"my secret\" API_KEY=xyz123"),
            "UV_INDEX_CORP_PASSWORD=\"***\" API_KEY=***"
        );
        assert_eq!(
            redact_secrets("key error: missing 'name'"),
            "key error: missing 'name'"
        );
    }
}
