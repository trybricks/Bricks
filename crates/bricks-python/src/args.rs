//! Strict CLI argument parsing and `uv run` command construction.

use crate::PYTHON_VERSION;
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use thiserror::Error;

/// Single-line CLI usage message emitted with exit code 2 on invalid arguments.
pub const USAGE_LINE: &str =
    "usage: bricks-python [--with REQUIREMENT]... [-c CODE | - | FILE.py] [ARG...]";

/// Source program selected for execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// Inline Python source passed via `-c CODE`.
    Code(OsString),
    /// Python source read from stdin via `-`.
    Stdin,
    /// Script file path passed as `FILE.py` (or `-- -weird.py`).
    File(PathBuf),
}

/// Parsed launcher arguments with trailing script args preserved verbatim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedArgs {
    pub with: Vec<OsString>,
    pub source: Source,
    pub script_args: Vec<OsString>,
}

/// Argument parsing error mapped directly to exit code 2 and [`USAGE_LINE`].
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ArgError {
    #[error("{USAGE_LINE}")]
    Invalid,
}

/// Parse launcher arguments (excluding `argv[0]`).
///
/// Options (`--with REQ`, `--with=REQ`) are accepted strictly before the source.
/// Everything after the source is forwarded verbatim without reinterpretation.
pub fn parse_args<I, S>(args: I) -> Result<ParsedArgs, ArgError>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let mut iter = args.into_iter().map(Into::into);
    let mut with = Vec::new();

    while let Some(arg) = iter.next() {
        let bytes = arg.as_encoded_bytes();

        if bytes == b"--with" {
            let value = iter.next().ok_or(ArgError::Invalid)?;
            if value.is_empty() {
                return Err(ArgError::Invalid);
            }
            with.push(value);
            continue;
        }

        if let Some(rest) = bytes.strip_prefix(b"--with=") {
            if rest.is_empty() {
                return Err(ArgError::Invalid);
            }
            // SAFETY: `rest` is a slice starting right after an ASCII prefix (`--with=`)
            // of a valid `OsStr` encoded byte sequence.
            let value = unsafe { OsStr::from_encoded_bytes_unchecked(rest) }.to_os_string();
            with.push(value);
            continue;
        }

        if bytes == b"-c" {
            let code = iter.next().ok_or(ArgError::Invalid)?;
            let script_args = iter.collect();
            return Ok(ParsedArgs {
                with,
                source: Source::Code(code),
                script_args,
            });
        }

        if bytes == b"-" {
            let script_args = iter.collect();
            return Ok(ParsedArgs {
                with,
                source: Source::Stdin,
                script_args,
            });
        }

        if bytes == b"--" {
            let file = iter.next().ok_or(ArgError::Invalid)?;
            if file.is_empty() {
                return Err(ArgError::Invalid);
            }
            let script_args = iter.collect();
            return Ok(ParsedArgs {
                with,
                source: Source::File(PathBuf::from(file)),
                script_args,
            });
        }

        if bytes.starts_with(b"-") {
            return Err(ArgError::Invalid);
        }

        if bytes.is_empty() {
            return Err(ArgError::Invalid);
        }

        let script_args = iter.collect();
        return Ok(ParsedArgs {
            with,
            source: Source::File(PathBuf::from(arg)),
            script_args,
        });
    }

    Err(ArgError::Invalid)
}

/// Return the sibling PEP 723 script lockfile path (`<file>.lock`).
pub fn script_lockfile_path(file: &std::path::Path) -> PathBuf {
    let mut s = file.as_os_str().to_os_string();
    s.push(".lock");
    PathBuf::from(s)
}

/// Return whether `file` begins with a PEP 723 `# /// script` header within
/// the bounded stdin lookahead window.
pub fn file_has_pep723_header(file: &std::path::Path) -> bool {
    let Ok(mut f) = std::fs::File::open(file) else {
        return false;
    };
    matches!(
        crate::stdin::inspect_stdin_pep723(&mut f),
        Ok(crate::stdin::StdinCheck::Pep723Detected)
    )
}

/// Translate parsed launcher arguments into the exact `uv` argument list.
///
/// Note for `uv 0.14.0`:
/// - `--isolated` is omitted when `Source::File` contains a PEP 723 `# /// script`
///   header because inline-metadata scripts always run in isolation and `uv`
///   otherwise emits a redundant no-op warning to stderr.
/// - Incompatible `requires-python` values in PEP 723 headers only emit a
///   warning under `uv 0.14.0` and still execute under `3.14.11`; Bricks never
///   silently switches Python versions.
pub fn build_uv_run_args(parsed: &ParsedArgs) -> Vec<OsString> {
    let omit_isolated = match &parsed.source {
        Source::File(file) => file_has_pep723_header(file),
        Source::Code(_) | Source::Stdin => false,
    };

    let mut args = vec![OsString::from("run"), OsString::from("--no-project")];
    if !omit_isolated {
        args.push(OsString::from("--isolated"));
    }
    args.extend([
        OsString::from("--managed-python"),
        OsString::from("--python"),
        OsString::from(PYTHON_VERSION),
        OsString::from("--no-env-file"),
        OsString::from("--no-config"),
    ]);

    for req in &parsed.with {
        args.push(OsString::from("--with"));
        args.push(req.clone());
    }

    match &parsed.source {
        Source::Code(code) => {
            args.push(OsString::from("--"));
            args.push(OsString::from("python"));
            args.push(OsString::from("-c"));
            args.push(code.clone());
            args.extend(parsed.script_args.iter().cloned());
        }
        Source::Stdin => {
            args.push(OsString::from("--"));
            args.push(OsString::from("python"));
            args.push(OsString::from("-"));
            args.extend(parsed.script_args.iter().cloned());
        }
        Source::File(file) => {
            // Preserve pre-existing script lockfiles instead of silently rewriting them.
            if script_lockfile_path(file).exists() {
                args.push(OsString::from("--locked"));
            }
            // `uv run --script` is a boolean flag in uv 0.14.0, so `--script=-weird.py`
            // is rejected. Prefix dash-leading relative filenames with `.` so `uv`
            // and Python both treat them as a path rather than an option.
            args.push(OsString::from("--script"));
            if file.is_relative() && file.as_os_str().as_encoded_bytes().starts_with(b"-") {
                args.push(std::path::Path::new(".").join(file).into_os_string());
            } else {
                args.push(file.as_os_str().to_os_string());
            }
            args.extend(parsed.script_args.iter().cloned());
        }
    }

    args
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os_vec(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    #[test]
    fn parses_inline_code_and_preserves_args_verbatim() {
        let parsed = parse_args([
            "--with",
            "rich>=13",
            "--with=httpx",
            "-c",
            "print(1)",
            "--with",
            "ignored",
            "",
            "café \"quote\"",
            "-v",
        ])
        .unwrap();
        assert_eq!(parsed.with, os_vec(&["rich>=13", "httpx"]));
        assert_eq!(parsed.source, Source::Code(OsString::from("print(1)")));
        assert_eq!(
            parsed.script_args,
            os_vec(&["--with", "ignored", "", "café \"quote\"", "-v"])
        );
    }

    #[test]
    fn parses_empty_code_string() {
        let parsed = parse_args(["-c", ""]).unwrap();
        assert_eq!(parsed.source, Source::Code(OsString::new()));
        assert!(parsed.script_args.is_empty());
    }

    #[test]
    fn parses_stdin_and_script_file_with_dash_args() {
        let stdin = parse_args(["-", "-x", "--flag=1"]).unwrap();
        assert_eq!(stdin.source, Source::Stdin);
        assert_eq!(stdin.script_args, os_vec(&["-x", "--flag=1"]));

        let file = parse_args(["script.py", "--with", "not-a-launcher-opt"]).unwrap();
        assert_eq!(file.source, Source::File(PathBuf::from("script.py")));
        assert_eq!(file.script_args, os_vec(&["--with", "not-a-launcher-opt"]));
    }

    #[test]
    fn supports_double_dash_for_dash_prefixed_filename() {
        let parsed = parse_args(["--with", "numpy", "--", "-weird.py", "arg1"]).unwrap();
        assert_eq!(parsed.with, os_vec(&["numpy"]));
        assert_eq!(parsed.source, Source::File(PathBuf::from("-weird.py")));
        assert_eq!(parsed.script_args, os_vec(&["arg1"]));

        let uv_args = build_uv_run_args(&parsed);
        let expected_path = std::path::Path::new(".").join("-weird.py").into_os_string();
        assert!(
            uv_args
                .windows(2)
                .any(|w| w[0] == OsStr::new("--script") && w[1] == expected_path),
            "expected --script {expected_path:?} in {uv_args:?}"
        );
    }

    #[test]
    fn rejects_invalid_invocations() {
        assert!(parse_args::<[&str; 0], _>([]).is_err());
        assert!(parse_args(["--with"]).is_err());
        assert!(parse_args(["--with="]).is_err());
        assert!(parse_args(["--with", ""]).is_err());
        assert!(parse_args(["-c"]).is_err());
        assert!(parse_args(["--"]).is_err());
        assert!(parse_args(["-m", "json.tool"]).is_err());
        assert!(parse_args(["--unknown", "script.py"]).is_err());
    }
}
