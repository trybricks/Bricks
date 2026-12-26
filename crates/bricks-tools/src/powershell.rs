//! PowerShell tool: run isolated PowerShell commands (`pwsh`, or Windows
//! PowerShell on Windows) with automatic background promotion for long-running
//! commands.
//!
//! Each command runs in its own fresh PowerShell process (see [`crate::shell`])
//! started in the tool context's working directory. No shell state (`$env:...`,
//! `Set-Location`, variables, functions, aliases) carries over between calls.
//! Stdin is empty unless `input` is given (or open for interactive `Job`
//! `send_input` when started with `background: true` without `input`).
//!
//! When a job registry is attached, commands wait up to `wait_ms` (1..=10_000,
//! default 10_000 ms) synchronously and automatically promote into a supervised
//! background job if still running. `background: true` is for long-lived
//! servers that must stay up. Use the `Job` tool (`list`, `status`, `output`,
//! `send_input`, `stop`) to inspect or control background jobs.

use super::*;
use crate::tool_primitives::bash_safety;

/// The PowerShell tool. Built on a job registry ([`PowerShellTool::with_jobs`],
/// what [`crate::shell_with_jobs`] does), `background: true` and long-running
/// commands register jobs that [`crate::jobs::JobTool`] inspects and controls;
/// without one ([`PowerShellTool::default`]), foreground commands run and
/// background runs are refused.
#[derive(Default, Clone)]
pub struct PowerShellTool {
    jobs: Option<Arc<crate::jobs::JobRegistry>>,
}

impl PowerShellTool {
    /// PowerShell on the session's job registry.
    pub fn with_jobs(registry: Arc<crate::jobs::JobRegistry>) -> Self {
        Self {
            jobs: Some(registry),
        }
    }

    /// The registry its jobs are recorded in, if any.
    pub fn registry(&self) -> Option<&Arc<crate::jobs::JobRegistry>> {
        self.jobs.as_ref()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PsTokenKind {
    Word,
    Quoted,
    Brace(String),
    Paren(String),
}

#[derive(Debug, Clone)]
struct PsToken {
    raw: String,
    unquoted: String,
    kind: PsTokenKind,
}

#[derive(Default)]
struct ScanInfo {
    segments: Vec<String>,
    /// Separator before `segments[i]` (`None` for the first segment).
    separators: Vec<Option<&'static str>>,
    nested_scripts: Vec<String>,
    has_redirection: bool,
    has_subexpr: bool,
    has_dotnet_call: bool,
    has_call_operator: bool,
    has_unsafe_syntax: bool,
    unbalanced: bool,
}

/// Scan PowerShell input into top-level pipeline/statement segments while
/// tracking quoting, comments, redirections, subexpressions, and nesting.
fn scan_powershell(input: &str) -> ScanInfo {
    let mut info = ScanInfo::default();
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut seg_start = 0;
    let mut pending_sep: Option<&'static str> = None;
    let mut quote: Option<u8> = None;
    let mut brace_depth = 0usize;
    let mut paren_depth = 0usize;
    let mut subexpr_stack: Vec<(usize, usize)> = Vec::new(); // (start_idx, paren_depth_at_entry)

    while i < len {
        let b = bytes[i];
        match quote {
            Some(b'\'') => {
                if b == b'\'' {
                    if i + 1 < len && bytes[i + 1] == b'\'' {
                        i += 2;
                        continue;
                    }
                    quote = None;
                }
                i += 1;
            }
            Some(b'"') => {
                if b == b'`' {
                    i += if i + 1 < len { 2 } else { 1 };
                    continue;
                }
                if b == b'"' {
                    if i + 1 < len && bytes[i + 1] == b'"' {
                        i += 2;
                        continue;
                    }
                    quote = None;
                    i += 1;
                    continue;
                }
                if b == b'$' && i + 1 < len && bytes[i + 1] == b'(' {
                    info.has_subexpr = true;
                    // Capture inner $(...) to look for an accident in it.
                    if let Some((inner, end)) = extract_balanced_paren(input, i + 1) {
                        info.nested_scripts.push(inner);
                        i = end;
                        continue;
                    }
                    info.unbalanced = true;
                }
                i += 1;
            }
            Some(_) => unreachable!(),
            None => {
                // Line comment outside quotes.
                if b == b'#'
                    && (i == 0
                        || matches!(
                            bytes[i - 1],
                            b' ' | b'\t' | b'\n' | b'\r' | b';' | b'|' | b'&' | b'(' | b'{'
                        ))
                {
                    while i < len && bytes[i] != b'\n' {
                        i += 1;
                    }
                    continue;
                }
                // Block comment `<# ... #>`
                if b == b'<' && i + 1 < len && bytes[i + 1] == b'#' {
                    info.has_unsafe_syntax = true;
                    if let Some(end) = input[i + 2..].find("#>") {
                        i = i + 2 + end + 2;
                    } else {
                        info.unbalanced = true;
                        break;
                    }
                    continue;
                }
                // Backtick escape / line continuation outside quotes.
                if b == b'`' {
                    if i + 1 < len && bytes[i + 1] == b'\n' {
                        i += 2;
                        continue;
                    }
                    if i + 2 < len && bytes[i + 1] == b'\r' && bytes[i + 2] == b'\n' {
                        i += 3;
                        continue;
                    }
                    info.has_unsafe_syntax = true;
                    i += if i + 1 < len { 2 } else { 1 };
                    continue;
                }
                // Here-strings `@'` / `@"`
                if b == b'@' && i + 1 < len && (bytes[i + 1] == b'\'' || bytes[i + 1] == b'"') {
                    info.has_unsafe_syntax = true;
                    let delim = bytes[i + 1];
                    i += 2;
                    let nl_len = if i < len && bytes[i] == b'\n' {
                        1
                    } else if i + 1 < len && bytes[i] == b'\r' && bytes[i + 1] == b'\n' {
                        2
                    } else {
                        0
                    };
                    if nl_len == 0 {
                        continue;
                    }
                    i += nl_len;
                    let mut closed = false;
                    while i < len {
                        let at_line_start = bytes[i - 1] == b'\n';
                        if at_line_start && i + 1 < len && bytes[i] == delim && bytes[i + 1] == b'@'
                        {
                            i += 2;
                            closed = true;
                            break;
                        }
                        i += 1;
                    }
                    if !closed {
                        info.unbalanced = true;
                    }
                    continue;
                }
                if b == b'\'' || b == b'"' {
                    quote = Some(b);
                    i += 1;
                    continue;
                }
                if b == b'$' && i + 1 < len && bytes[i + 1] == b'(' {
                    info.has_subexpr = true;
                    subexpr_stack.push((i + 2, paren_depth));
                    paren_depth += 1;
                    i += 2;
                    continue;
                }
                if b == b'@' && i + 1 < len && bytes[i + 1] == b'(' {
                    info.has_subexpr = true;
                    subexpr_stack.push((i + 2, paren_depth));
                    paren_depth += 1;
                    i += 2;
                    continue;
                }
                if b == b'{' {
                    brace_depth += 1;
                    i += 1;
                    continue;
                }
                if b == b'}' {
                    if brace_depth == 0 {
                        info.unbalanced = true;
                    } else {
                        brace_depth -= 1;
                    }
                    i += 1;
                    continue;
                }
                if b == b'(' {
                    paren_depth += 1;
                    i += 1;
                    continue;
                }
                if b == b')' {
                    if paren_depth == 0 {
                        info.unbalanced = true;
                    } else {
                        paren_depth -= 1;
                        if let Some((start, entry_depth)) = subexpr_stack.last().copied()
                            && paren_depth == entry_depth
                        {
                            subexpr_stack.pop();
                            info.nested_scripts.push(input[start..i].to_string());
                        }
                    }
                    i += 1;
                    continue;
                }
                if b == b'>' || b == b'<' {
                    info.has_redirection = true;
                    i += 1;
                    continue;
                }
                if b == b':' && i + 1 < len && bytes[i + 1] == b':' {
                    info.has_dotnet_call = true;
                    i += 2;
                    continue;
                }
                if brace_depth == 0 && paren_depth == 0 {
                    if b == b';' || b == b'\n' || b == b'|' {
                        let seg = input[seg_start..i].trim();
                        if !seg.is_empty() {
                            info.segments.push(seg.to_string());
                            info.separators.push(pending_sep);
                        }
                        let sep = if b == b'|' && i + 1 < len && bytes[i + 1] == b'|' {
                            i += 2;
                            "||"
                        } else if b == b'|' {
                            i += 1;
                            "|"
                        } else {
                            i += 1;
                            ";"
                        };
                        pending_sep = Some(sep);
                        seg_start = i;
                        continue;
                    }
                    if b == b'&' {
                        if i + 1 < len && bytes[i + 1] == b'&' {
                            let seg = input[seg_start..i].trim();
                            if !seg.is_empty() {
                                info.segments.push(seg.to_string());
                                info.separators.push(pending_sep);
                            }
                            i += 2;
                            pending_sep = Some("&&");
                            seg_start = i;
                            continue;
                        }
                        info.has_call_operator = true;
                    }
                }
                i += 1;
            }
        }
    }

    if quote.is_some() || brace_depth != 0 || paren_depth != 0 {
        info.unbalanced = true;
    }
    let tail = input[seg_start..].trim();
    if !tail.is_empty() {
        info.segments.push(tail.to_string());
        info.separators.push(pending_sep);
    }
    info
}

fn extract_balanced_paren(input: &str, open_idx: usize) -> Option<(String, usize)> {
    let bytes = input.as_bytes();
    if bytes.get(open_idx) != Some(&b'(') {
        return None;
    }
    let mut i = open_idx + 1;
    let mut depth = 1usize;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(b'\'') => {
                if b == b'\'' {
                    if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                        i += 2;
                        continue;
                    }
                    quote = None;
                }
                i += 1;
            }
            Some(b'"') => {
                if b == b'`' {
                    i += if i + 1 < bytes.len() { 2 } else { 1 };
                    continue;
                }
                if b == b'"' {
                    if i + 1 < bytes.len() && bytes[i + 1] == b'"' {
                        i += 2;
                        continue;
                    }
                    quote = None;
                }
                i += 1;
            }
            _ => {
                if b == b'\'' || b == b'"' {
                    quote = Some(b);
                } else if b == b'(' {
                    depth += 1;
                } else if b == b')' {
                    depth -= 1;
                    if depth == 0 {
                        return Some((input[open_idx + 1..i].to_string(), i + 1));
                    }
                }
                i += 1;
            }
        }
    }
    None
}

fn tokenize_segment(seg: &str) -> Option<Vec<PsToken>> {
    let mut tokens = Vec::new();
    let bytes = seg.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len {
            break;
        }
        if bytes[i] == b'#' {
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'{' {
            let start = i + 1;
            let mut depth = 1usize;
            let mut quote: Option<u8> = None;
            i += 1;
            while i < len && depth > 0 {
                let b = bytes[i];
                match quote {
                    Some(b'\'') => {
                        if b == b'\'' {
                            if i + 1 < len && bytes[i + 1] == b'\'' {
                                i += 2;
                                continue;
                            }
                            quote = None;
                        }
                    }
                    Some(b'"') => {
                        if b == b'`' {
                            i += if i + 1 < len { 2 } else { 1 };
                            continue;
                        }
                        if b == b'"' {
                            if i + 1 < len && bytes[i + 1] == b'"' {
                                i += 2;
                                continue;
                            }
                            quote = None;
                        }
                    }
                    _ => {
                        if b == b'\'' || b == b'"' {
                            quote = Some(b);
                        } else if b == b'{' {
                            depth += 1;
                        } else if b == b'}' {
                            depth -= 1;
                        }
                    }
                }
                i += 1;
            }
            if depth != 0 {
                return None;
            }
            let inner = seg[start..i - 1].to_string();
            tokens.push(PsToken {
                raw: seg[start - 1..i].to_string(),
                unquoted: inner.clone(),
                kind: PsTokenKind::Brace(inner),
            });
            continue;
        }
        if bytes[i] == b'(' {
            let (inner, end) = extract_balanced_paren(seg, i)?;
            // If immediately followed by `.Method` or index `[`, keep scanning as a single raw word so caller rejects `.Method(`.
            let mut j = end;
            if j < len && !bytes[j].is_ascii_whitespace() {
                while j < len && !bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                let raw = seg[i..j].to_string();
                tokens.push(PsToken {
                    unquoted: raw.clone(),
                    raw,
                    kind: PsTokenKind::Word,
                });
                i = j;
                continue;
            }
            tokens.push(PsToken {
                raw: seg[i..end].to_string(),
                unquoted: inner.clone(),
                kind: PsTokenKind::Paren(inner),
            });
            i = end;
            continue;
        }

        // Regular word or quoted token.
        let start = i;
        let mut unquoted = String::new();
        let mut only_quoted = true;
        let mut saw_quote = false;
        while i < len && !bytes[i].is_ascii_whitespace() {
            let b = bytes[i];
            if b == b'\'' {
                saw_quote = true;
                i += 1;
                while i < len {
                    if bytes[i] == b'\'' {
                        if i + 1 < len && bytes[i + 1] == b'\'' {
                            unquoted.push('\'');
                            i += 2;
                            continue;
                        }
                        i += 1;
                        break;
                    }
                    let ch = seg[i..].chars().next()?;
                    unquoted.push(ch);
                    i += ch.len_utf8();
                }
            } else if b == b'"' {
                saw_quote = true;
                i += 1;
                while i < len {
                    if bytes[i] == b'`' && i + 1 < len {
                        let ch = seg[i + 1..].chars().next()?;
                        unquoted.push(ch);
                        i += 1 + ch.len_utf8();
                        continue;
                    }
                    if bytes[i] == b'"' {
                        if i + 1 < len && bytes[i + 1] == b'"' {
                            unquoted.push('"');
                            i += 2;
                            continue;
                        }
                        i += 1;
                        break;
                    }
                    let ch = seg[i..].chars().next()?;
                    unquoted.push(ch);
                    i += ch.len_utf8();
                }
            } else {
                only_quoted = false;
                if b == b'(' {
                    // e.g. `$x.Method(`
                    let (_, end) = extract_balanced_paren(seg, i)?;
                    unquoted.push_str(&seg[i..end]);
                    i = end;
                } else {
                    let ch = seg[i..].chars().next()?;
                    unquoted.push(ch);
                    i += ch.len_utf8();
                }
            }
        }
        let kind = if saw_quote && only_quoted {
            PsTokenKind::Quoted
        } else {
            PsTokenKind::Word
        };
        tokens.push(PsToken {
            raw: seg[start..i].to_string(),
            unquoted,
            kind,
        });
    }
    Some(tokens)
}

fn normalize_ps_cmd(word: &str) -> String {
    let base = word.rsplit(['/', '\\']).next().unwrap_or(word);
    let lower = base.to_ascii_lowercase();
    lower.strip_suffix(".exe").unwrap_or(&lower).to_string()
}

fn is_ps_critical_target(target: &str) -> bool {
    let mut t = target.trim();
    if t.is_empty() {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    // The home folder written in full.
    if let Some(home) = dirs::home_dir()
        && let Some(home) = home.to_str().map(str::to_ascii_lowercase)
        && let Some(rest) = lower.strip_prefix(&home)
        && rest.trim_end_matches(['/', '\\', '*', '.']).is_empty()
    {
        return true;
    }
    for env_prefix in [
        "$home",
        "${home}",
        "$env:home",
        "$env:userprofile",
        "$env:systemroot",
        "$env:windir",
        "~",
    ] {
        if let Some(rest) = lower.strip_prefix(env_prefix) {
            let trimmed = rest.trim_end_matches(['/', '\\', '*', '.']);
            return trimmed.is_empty();
        }
    }
    // Windows drive root: `C:`, `C:\`, `C:/`, `C:\*`, `C:/*`
    let b = lower.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        let rest = lower[2..].trim_end_matches(['/', '\\', '*', '.']);
        if rest.is_empty() {
            return true;
        }
    }
    // Unix root or bare backslash: `/`, `/*`, `/.`, `\`
    t = t.trim_end_matches(['*', '.']);
    !t.is_empty() && t.chars().all(|c| c == '/' || c == '\\')
}

fn is_ps_recursive_flag(flag: &str) -> bool {
    let lower = flag.to_ascii_lowercase();
    if matches!(lower.as_str(), "--recursive" | "/s") {
        return true;
    }
    if let Some(rest) = lower.strip_prefix('-') {
        if rest.starts_with('-') {
            return false;
        }
        if "recurse".starts_with(rest) && !rest.is_empty() {
            return true;
        }
        if rest.contains('r') && rest.chars().all(|c| matches!(c, 'r' | 'f' | 'v' | 'i')) {
            return true;
        }
    }
    false
}

const RAW_DISK: &str = "raw disk operation";

fn command_and_args(tokens: &[PsToken]) -> Option<(String, &[PsToken])> {
    let mut idx = 0;
    while idx < tokens.len() && matches!(tokens[idx].unquoted.as_str(), "&" | ".") {
        idx += 1;
    }
    let first = tokens.get(idx)?;
    let raw_first = first.unquoted.as_str();
    let stripped = raw_first
        .strip_prefix('&')
        .or_else(|| {
            (first.raw.starts_with(".'") || first.raw.starts_with(".\""))
                .then(|| raw_first.strip_prefix('.'))
                .flatten()
        })
        .unwrap_or(raw_first);
    Some((normalize_ps_cmd(stripped), &tokens[idx + 1..]))
}

/// The obvious accident a segment would cause, if any (see
/// `bash_safety`: the root or home folder, a raw disk).
fn segment_catastrophe(tokens: &[PsToken]) -> Option<&'static str> {
    let (cmd, args) = command_and_args(tokens)?;

    match cmd.as_str() {
        // The privileges are the system's business, not the accident they run.
        "sudo" | "doas" | "pkexec" | "su" => {
            // Bash knows their options and the native programs; the cmdlets
            // they run are looked for here.
            let native = bash_safety::is_catastrophic(&as_bash_line(&cmd, args));
            native.or_else(|| {
                let mut program = 0;
                while let Some(a) = args.get(program)
                    && a.unquoted.starts_with('-')
                {
                    let takes_value = matches!(a.unquoted.as_str(), "-u" | "-g" | "-D" | "-h");
                    program += if takes_value { 2 } else { 1 };
                }
                segment_catastrophe(args.get(program..)?)
            })
        }
        "bash" | "sh" | "zsh" | "env" | "find" | "diskutil" => {
            bash_safety::is_catastrophic(&as_bash_line(&cmd, args))
        }
        "pwsh" | "powershell" => {
            let script = args.iter().position(|a| {
                let flag = a.unquoted.to_ascii_lowercase();
                flag.len() > 1 && "-command".starts_with(&flag)
            })?;
            let line: Vec<&str> = args[script + 1..]
                .iter()
                .map(|a| a.unquoted.as_str())
                .collect();
            catastrophe_of(&line.join(" "))
        }
        "format"
            if args.iter().any(|a| {
                let drive = a.unquoted.as_bytes();
                drive.len() == 2 && drive[0].is_ascii_alphabetic() && drive[1] == b':'
            }) =>
        {
            Some(RAW_DISK)
        }
        "format-volume" | "clear-disk" | "initialize-disk" | "remove-partition"
        | "reset-physicaldisk" | "diskpart" | "dd" => Some(RAW_DISK),
        c if c.starts_with("mkfs") => Some(RAW_DISK),
        "remove-item" | "rm" | "ri" | "del" | "erase" | "rd" | "rmdir" => {
            let recursive = args
                .iter()
                .any(|a| a.kind == PsTokenKind::Word && is_ps_recursive_flag(&a.unquoted));
            let has_critical = args.iter().any(|a| {
                let u = a.unquoted.trim();
                if u.starts_with('-')
                    || u.starts_with('/') && u.len() <= 3 && !is_ps_critical_target(u)
                {
                    // Check `-Path:/` or `-LiteralPath=...`
                    if let Some((_, rhs)) = u.split_once([':', '=']) {
                        return is_ps_critical_target(rhs);
                    }
                    return false;
                }
                is_ps_critical_target(u)
            });
            (recursive && has_critical).then_some("recursive deletion of the root or home folder")
        }
        _ => None,
    }
}

fn is_safe_ps_predicate(inner: &str) -> bool {
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return false;
    }
    let scan = scan_powershell(trimmed);
    if scan.unbalanced
        || scan.has_redirection
        || scan.has_subexpr
        || scan.has_dotnet_call
        || scan.has_call_operator
        || scan.has_unsafe_syntax
        || scan.segments.len() != 1
    {
        return false;
    }
    let Some(tokens) = tokenize_segment(trimmed) else {
        return false;
    };
    if tokens.is_empty() {
        return false;
    }
    tokens.iter().all(|tok| match &tok.kind {
        PsTokenKind::Quoted => true,
        PsTokenKind::Paren(sub) => is_safe_ps_predicate(sub),
        PsTokenKind::Brace(_) => false,
        PsTokenKind::Word => {
            let w = tok.unquoted.as_str();
            let lower = w.to_ascii_lowercase();
            if lower == "$_" || lower == "$psitem" {
                return true;
            }
            if let Some(prop) = lower
                .strip_prefix("$_.")
                .or_else(|| lower.strip_prefix("$psitem."))
            {
                return !prop.is_empty()
                    && prop
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.');
            }
            if matches!(lower.as_str(), "$true" | "$false" | "$null" | "!") {
                return true;
            }
            if matches!(
                lower.as_str(),
                "-eq"
                    | "-ne"
                    | "-gt"
                    | "-ge"
                    | "-lt"
                    | "-le"
                    | "-like"
                    | "-notlike"
                    | "-clike"
                    | "-cnotlike"
                    | "-ilike"
                    | "-inotlike"
                    | "-match"
                    | "-notmatch"
                    | "-cmatch"
                    | "-cnotmatch"
                    | "-imatch"
                    | "-inotmatch"
                    | "-contains"
                    | "-notcontains"
                    | "-ccontains"
                    | "-cnotcontains"
                    | "-icontains"
                    | "-inotcontains"
                    | "-in"
                    | "-notin"
                    | "-cin"
                    | "-cnotin"
                    | "-iin"
                    | "-inotin"
                    | "-is"
                    | "-isnot"
                    | "-and"
                    | "-or"
                    | "-not"
                    | "-xor"
            ) {
                return true;
            }
            // Numeric literals (e.g. 100, -1, 10MB)
            let num = lower
                .strip_suffix("kb")
                .or_else(|| lower.strip_suffix("mb"))
                .or_else(|| lower.strip_suffix("gb"))
                .or_else(|| lower.strip_suffix("tb"))
                .unwrap_or(&lower);
            let num = num.strip_prefix('-').unwrap_or(num);
            !num.is_empty() && num.chars().all(|c| c.is_ascii_digit() || c == '.')
        }
    })
}

fn has_unsafe_word_syntax(word: &str) -> bool {
    if word == "--%" {
        return true;
    }
    // Reject assignment / increment / decrement operators outside quotes.
    if word.contains("+=")
        || word.contains("-=")
        || word.contains("*=")
        || word.contains("/=")
        || word.contains("%=")
        || word.contains("++")
    {
        return true;
    }
    if word != "--" && (word.ends_with("--") || word.starts_with("--$")) {
        return true;
    }
    if let Some((lhs, _rhs)) = word.split_once('=') {
        // Only allow `--flag=value` (with safe flag chars on lhs).
        let is_cli_flag = lhs.starts_with("--")
            && lhs.len() > 2
            && lhs[2..]
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !is_cli_flag {
            return true;
        }
    }
    // Reject method invocations like `$x.Delete()` or `foo.Bar(...)`.
    if word.contains('(') {
        return true;
    }
    false
}

/// A native program and its arguments as one bash line, so that both shells
/// judge the same program the same way.
fn as_bash_line(cmd: &str, args: &[PsToken]) -> String {
    let words = args.iter().map(|a| bash_safety::shell_quote(&a.unquoted));
    std::iter::once(cmd.to_string())
        .chain(words)
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_segment_readonly(tokens: &[PsToken]) -> bool {
    let Some(first) = tokens.first() else {
        return false;
    };
    if first.kind != PsTokenKind::Word {
        return false;
    }
    let raw_cmd = first.unquoted.as_str();
    if raw_cmd.is_empty()
        || raw_cmd.contains(['/', '\\', '$'])
        || has_unsafe_word_syntax(&first.raw)
    {
        return false;
    }
    let cmd_lower = raw_cmd.to_ascii_lowercase();
    let cmd_no_exe = cmd_lower.strip_suffix(".exe").unwrap_or(&cmd_lower);
    let args = &tokens[1..];

    let allows_predicate_block = matches!(
        cmd_lower.as_str(),
        "where-object"
            | "where"
            | "?"
            | "sort-object"
            | "sort"
            | "select-object"
            | "select"
            | "group-object"
            | "group"
            | "format-table"
            | "ft"
            | "format-list"
            | "fl"
    );

    for arg in args {
        match &arg.kind {
            PsTokenKind::Quoted => {}
            PsTokenKind::Word => {
                if has_unsafe_word_syntax(&arg.raw) {
                    return false;
                }
            }
            PsTokenKind::Brace(inner) => {
                if !allows_predicate_block || !is_safe_ps_predicate(inner) {
                    return false;
                }
            }
            PsTokenKind::Paren(inner) => {
                if !is_read_only_command(inner) {
                    return false;
                }
            }
        }
    }

    match cmd_lower.as_str() {
        // Read-only PowerShell cmdlets & aliases
        "get-content"
        | "gc"
        | "cat"
        | "type"
        | "get-childitem"
        | "gci"
        | "ls"
        | "dir"
        | "select-string"
        | "sls"
        | "get-location"
        | "pwd"
        | "gl"
        | "test-path"
        | "resolve-path"
        | "rvpa"
        | "convert-path"
        | "cvpa"
        | "split-path"
        | "join-path"
        | "get-item"
        | "gi"
        | "get-itemproperty"
        | "gp"
        | "get-itempropertyvalue"
        | "gpv"
        | "get-command"
        | "gcm"
        | "write-output"
        | "echo"
        | "select-object"
        | "select"
        | "where-object"
        | "where"
        | "?"
        | "group-object"
        | "group"
        | "measure-object"
        | "measure"
        | "format-table"
        | "ft"
        | "format-list"
        | "fl"
        | "format-wide"
        | "fw"
        | "out-string"
        | "out-null"
        | "get-process"
        | "gps"
        | "ps"
        | "get-date"
        | "get-variable"
        | "gv"
        | "get-alias"
        | "gal"
        | "get-service"
        | "gsv"
        | "get-filehash"
        | "compare-object"
        | "diff"
        | "compare"
        | "convertto-json"
        | "convertfrom-json"
        | "convertto-csv"
        | "convertfrom-csv" => true,
        "get-help" | "help" => !args
            .iter()
            .any(|a| a.unquoted.eq_ignore_ascii_case("-online")),
        "sort-object" => true,
        // `sort` is the native program where there is one.
        "sort" => bash_safety::is_read_only(&as_bash_line("sort", args)),
        // Native read-only CLI tools (allowing .exe suffix on Windows)
        _ => match cmd_no_exe {
            "head" | "tail" | "wc" | "which" | "uname" | "whoami" | "printenv" | "id" | "date"
            | "file" | "stat" | "basename" | "dirname" | "realpath" | "readlink" | "cut" | "tr"
            | "nl" | "rev" | "column" | "seq" | "jq" | "grep" | "egrep" | "fgrep" | "ag" | "rg"
            | "fd" | "fdfind" | "git" | "env" | "hostname" | "du" | "df" | "md5" | "md5sum"
            | "shasum" | "sha256sum" | "true" | "false" => {
                bash_safety::is_read_only(&as_bash_line(cmd_no_exe, args))
            }
            "findstr" => true,
            _ => false,
        },
    }
}

/// Whether every program of a PowerShell command only reads.
pub fn is_read_only_command(command: &str) -> bool {
    let scan = scan_powershell(command);
    !scan.segments.is_empty()
        && !scan.unbalanced
        && !scan.has_redirection
        && !scan.has_subexpr
        && !scan.has_dotnet_call
        && !scan.has_call_operator
        && !scan.has_unsafe_syntax
        && scan.segments.iter().all(|seg| {
            tokenize_segment(seg)
                .is_some_and(|tokens| !tokens.is_empty() && is_segment_readonly(&tokens))
        })
}

/// The obvious accident a PowerShell command would cause, if any, nested
/// blocks and subexpressions included.
pub fn catastrophe_of(command: &str) -> Option<&'static str> {
    let scan = scan_powershell(command);
    let nested = scan.nested_scripts.iter().find_map(|n| catastrophe_of(n));
    nested.or_else(|| {
        scan.segments.iter().find_map(|seg| {
            let tokens = tokenize_segment(seg)?;
            segment_catastrophe(&tokens).or_else(|| {
                tokens.iter().find_map(|tok| match &tok.kind {
                    PsTokenKind::Brace(inner) | PsTokenKind::Paren(inner) => catastrophe_of(inner),
                    _ => None,
                })
            })
        })
    })
}

fn only_reads(input: &Value) -> bool {
    if input.get("background").and_then(Value::as_bool) == Some(true) {
        return false;
    }
    input
        .get("command")
        .and_then(Value::as_str)
        .is_some_and(is_read_only_command)
}

fn is_ps_shell_cmd(cmd: &str) -> bool {
    matches!(
        cmd,
        "pwsh" | "powershell" | "bash" | "sh" | "zsh" | "cmd" | "eval"
    )
}

/// Whether `command` invokes an interactive shell (`pwsh`, `powershell`,
/// `bash`, `sh`, `zsh`, `cmd`, `eval`, or wrappers/nested blocks invoking one),
/// so `Job` `send_input` can inspect stdin written to it.
pub fn runs_shell(command: &str) -> bool {
    runs_shell_at(command, 0)
}

fn runs_shell_at(command: &str, depth: usize) -> bool {
    if depth > 4 {
        return false;
    }
    let scan = scan_powershell(command);
    if scan
        .nested_scripts
        .iter()
        .any(|n| runs_shell_at(n, depth + 1))
    {
        return true;
    }
    for seg in &scan.segments {
        let Some(tokens) = tokenize_segment(seg) else {
            continue;
        };
        if tokens.iter().any(|tok| {
            matches!(&tok.kind, PsTokenKind::Brace(inner) | PsTokenKind::Paren(inner) if runs_shell_at(inner, depth + 1))
        }) {
            return true;
        }
        if segment_runs_shell(&tokens, depth) {
            return true;
        }
    }
    false
}

fn segment_runs_shell(tokens: &[PsToken], depth: usize) -> bool {
    if depth > 4 {
        return false;
    }
    let Some((cmd, args)) = command_and_args(tokens) else {
        return false;
    };
    if is_ps_shell_cmd(&cmd) {
        return true;
    }
    match cmd.as_str() {
        "sudo" | "doas" | "pkexec" | "su" => {
            if bash_safety::runs_shell(&as_bash_line(&cmd, args)) {
                return true;
            }
            let mut program = 0;
            while let Some(a) = args.get(program)
                && a.unquoted.starts_with('-')
            {
                let takes_value = matches!(a.unquoted.as_str(), "-u" | "-g" | "-D" | "-h");
                program += if takes_value { 2 } else { 1 };
            }
            args.get(program..)
                .is_some_and(|rest| segment_runs_shell(rest, depth + 1))
        }
        "env" => {
            if bash_safety::runs_shell(&as_bash_line(&cmd, args)) {
                return true;
            }
            let mut program = 0;
            while let Some(a) = args.get(program) {
                let u = a.unquoted.as_str();
                if u == "-u" || u == "-C" {
                    program += 2;
                } else if u.starts_with('-') || u.contains('=') {
                    program += 1;
                } else {
                    break;
                }
            }
            args.get(program..)
                .is_some_and(|rest| segment_runs_shell(rest, depth + 1))
        }
        _ => bash_safety::runs_shell(&as_bash_line(&cmd, args)),
    }
}

fn find_bricks_python_in_powershell(command: &str) -> Option<bash_safety::BricksPythonCall> {
    let mut out = bash_safety::BricksPythonCall::default();
    let mut found = false;
    collect_bricks_python_ps(command, 0, &mut out, &mut found);
    found.then_some(out)
}

fn collect_bricks_python_ps(
    command: &str,
    depth: usize,
    out: &mut bash_safety::BricksPythonCall,
    found: &mut bool,
) {
    if depth > 4 {
        return;
    }
    let scan = scan_powershell(command);
    for nested in &scan.nested_scripts {
        collect_bricks_python_ps(nested, depth + 1, out, found);
    }
    for seg in &scan.segments {
        let Some(tokens) = tokenize_segment(seg) else {
            continue;
        };
        for tok in &tokens {
            if let PsTokenKind::Brace(inner) | PsTokenKind::Paren(inner) = &tok.kind {
                collect_bricks_python_ps(inner, depth + 1, out, found);
            }
        }
        if let Some((cmd, args)) = command_and_args(&tokens)
            && cmd == "bricks-python"
        {
            *found = true;
            let arg_strs: Vec<&str> = args.iter().map(|t| t.unquoted.as_str()).collect();
            bash_safety::collect_bricks_python_args(&arg_strs, out);
        }
    }
}

pub(crate) fn is_rg_no_match(command: &str, exit_code: i32, stderr: &str) -> bool {
    exit_code == 1 && stderr.trim().is_empty() && is_trailing_ripgrep(command)
}

const POWERSHELL_FLAVOR: crate::shell::runner::ShellFlavor = crate::shell::runner::ShellFlavor {
    tool_name: "PowerShell",
    resolve_program: |cfg| {
        crate::shell::pwsh_path(cfg).map(crate::shell::background::ShellProgram::PowerShell)
    },
    is_rg_no_match,
    not_found_suggestion: || {
        if cfg!(windows) {
            "Check that PowerShell is available on PATH."
        } else {
            "Install PowerShell (pwsh) or use the Bash tool."
        }
    },
};

#[async_trait]
impl Tool for PowerShellTool {
    fn name(&self) -> &str {
        "PowerShell"
    }
    fn description(&self) -> &str {
        "Run a PowerShell command in a fresh, isolated PowerShell process (no state carries over \
         between calls; use `Set-Location dir; cmd` or absolute paths). Prefer rg for code search. \
         Commands wait up to `wait_ms` (default and max 10000 ms) and auto-background as a job if \
         still running: its result then reaches you automatically, so never launch a duplicate or \
         run `Start-Sleep` to wait for it. Use `background: true` only for long-lived servers \
         that must stay up (with optional `ready_pattern`, which waits up to 10s). `description` \
         names what the command does in 2 to 5 words: the person reads it instead of the command."
    }
    fn is_read_only(&self, input: &Value, _ctx: &ToolContext) -> bool {
        only_reads(input)
    }
    fn catastrophe_guard(&self, input: &Value) -> Option<String> {
        let command = input.get("command")?.as_str()?;
        if let Some(reason) = catastrophe_of(command) {
            return Some(reason.to_string());
        }
        if let Some(stdin_text) = input.get("input").and_then(Value::as_str)
            && (runs_shell(command) || bash_safety::runs_shell(command))
            && let Some(reason) =
                catastrophe_of(stdin_text).or_else(|| bash_safety::is_catastrophic(stdin_text))
        {
            return Some(reason.to_string());
        }
        None
    }
    fn is_concurrent_safe(&self, input: &Value) -> bool {
        only_reads(input)
    }
    fn is_concurrent_safe_ctx(&self, input: &Value, ctx: &ToolContext) -> bool {
        self.is_read_only(input, ctx)
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Shell
    }
    fn job_registry(&self) -> Option<Arc<crate::jobs::JobRegistry>> {
        self.jobs.clone()
    }
    fn on_job_registry(&self, registry: &Arc<crate::jobs::JobRegistry>) -> Option<Box<dyn Tool>> {
        Some(Box::new(PowerShellTool::with_jobs(Arc::clone(registry))))
    }

    async fn permission_details(&self, input: &Value, _ctx: &ToolContext) -> Option<String> {
        let command = input.get("command").and_then(Value::as_str)?;
        let call = find_bricks_python_in_powershell(command)?;
        let stdin_input = input.get("input").and_then(Value::as_str);
        Some(
            crate::shell::runner::format_bricks_python_permission_details(
                command,
                &call,
                stdin_input,
            ),
        )
    }

    async fn preview(
        &self,
        input: &Value,
        _ctx: &ToolContext,
    ) -> Option<crate::preview::ChangePreview> {
        crate::shell::runner::preview(self, input)
    }

    fn strict_schema(&self) -> bool {
        true
    }

    fn input_schema(&self) -> Value {
        crate::shell::runner::shell_input_schema("The PowerShell command to execute")
    }

    async fn execute(&self, input: Value, ctx: &ToolContext) -> ToolResult {
        crate::shell::runner::execute_shell(
            self,
            &POWERSHELL_FLAVOR,
            self.jobs.as_ref(),
            input,
            ctx,
        )
        .await
    }
}

fn segment_cmd(seg: &str) -> Option<String> {
    let tokens = tokenize_segment(seg)?;
    let first = tokens.first()?;
    if first.kind != PsTokenKind::Word {
        return None;
    }
    Some(normalize_ps_cmd(&first.unquoted))
}

fn is_ps_dir_change(seg: &str) -> bool {
    matches!(
        segment_cmd(seg).as_deref(),
        Some("cd" | "sl" | "set-location" | "pushd" | "push-location" | "popd" | "pop-location")
    )
}

fn is_trailing_ripgrep(command: &str) -> bool {
    let scan = scan_powershell(command);
    if scan.unbalanced || scan.segments.is_empty() {
        return false;
    }
    let last_idx = scan.segments.len() - 1;
    if segment_cmd(&scan.segments[last_idx]).as_deref() != Some("rg") {
        return false;
    }
    // In `A && rg ...`, `rg` only produced exit 1 if `A` succeeded; reject if
    // `A` itself could fail silently (only allow location changes or `rg`).
    let mut idx = last_idx;
    while idx > 0 && scan.separators.get(idx).copied().flatten() == Some("&&") {
        let prev = &scan.segments[idx - 1];
        if !is_ps_dir_change(prev) && segment_cmd(prev).as_deref() != Some("rg") {
            return false;
        }
        idx -= 1;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::{JobOwner, JobRegistry, JobsHandle};
    use crate::tool_report::{ToolBody, ToolStatus};
    use std::path::PathBuf;
    use std::time::Duration;

    fn ctx(dir: &std::path::Path) -> ToolContext {
        ToolContext {
            working_dir: dir.to_path_buf(),
            session_id: format!("pwsh-tool-{}", uuid::Uuid::new_v4()),
            permissions: Arc::new(crate::permissions::AllowAll),
            cost_tracker: Arc::new(CostTracker::new()),
            mcp_manager: None,
            extensions: Extensions::default(),
        }
    }

    fn with_jobs(dir: &std::path::Path) -> (PowerShellTool, Arc<JobRegistry>, ToolContext) {
        let registry = JobRegistry::new(Default::default(), None);
        let c = ctx(dir);
        c.extensions.insert(JobsHandle(Arc::clone(&registry)));
        c.extensions.insert(JobOwner {
            agent_id: "agent-pwsh-test".into(),
            root_run_id: "run-pwsh-test".into(),
            workspace: dir.to_path_buf(),
        });
        (
            PowerShellTool::with_jobs(Arc::clone(&registry)),
            registry,
            c,
        )
    }

    #[test]
    fn default_and_with_jobs_wire_registry() {
        let plain = PowerShellTool::default();
        assert!(plain.registry().is_none());
        assert!(plain.job_registry().is_none());

        let registry = JobRegistry::new(Default::default(), None);
        let wired = PowerShellTool::with_jobs(Arc::clone(&registry));
        assert!(wired.registry().is_some());
        assert!(wired.job_registry().is_some());

        let rebound = plain
            .on_job_registry(&registry)
            .expect("on_job_registry returns PowerShellTool");
        assert!(rebound.job_registry().is_some());
    }

    #[test]
    fn description_and_schema_document_isolated_powershell_surface() {
        let tool = PowerShellTool::default();
        let desc = tool.description();
        assert!(desc.contains("isolated"), "{desc}");
        assert!(desc.contains("no state carries over"), "{desc}");
        assert!(desc.contains("rg"), "{desc}");
        assert!(desc.contains("wait_ms"), "{desc}");
        assert!(desc.contains("10000"), "{desc}");
        assert!(desc.contains("background: true"), "{desc}");
        assert!(desc.contains("ready_pattern"), "{desc}");
        assert!(desc.contains("description"), "{desc}");
        assert!(!desc.contains("timeout_secs"), "{desc}");

        let schema = tool.input_schema();
        assert!(schema["properties"].get("timeout_secs").is_none());
        assert!(schema["properties"].get("timeout").is_none());
        assert!(schema["properties"].get("description").is_some());
        assert!(schema["properties"].get("command").is_some());
        assert!(schema["properties"].get("wait_ms").is_some());
        assert!(schema["properties"].get("background").is_some());
        assert!(schema["properties"].get("input").is_some());
        assert!(schema["properties"].get("ready_pattern").is_some());
        assert_eq!(
            schema["required"],
            serde_json::json!(["description", "command"])
        );
        assert_eq!(schema["additionalProperties"], false);
        assert!(tool.strict_schema());
        assert_eq!(schema["properties"]["wait_ms"]["maximum"], 10_000);
    }

    #[test]
    fn powershell_classifier_covers_reads_accidents_and_the_rest() {
        let tool = PowerShellTool::default();
        let classify = |cmd: &str| (is_read_only_command(cmd), catastrophe_of(cmd).is_some());

        for cmd in [
            "Get-Content Cargo.toml",
            "gc README.md",
            "cat README.md",
            "type README.md",
            "Get-ChildItem",
            "gci -Recurse src",
            "ls -la",
            "dir",
            "Select-String -Pattern 'foo|bar' Cargo.toml",
            "sls main crates/",
            "Get-Location",
            "pwd",
            "gl",
            "Test-Path Cargo.toml",
            "Resolve-Path .",
            "Get-Item Cargo.toml",
            "gi Cargo.toml",
            "Get-ItemProperty Cargo.toml",
            "gp Cargo.toml",
            "Get-Command git",
            "gcm rg",
            "Get-Help Get-Content",
            "Write-Output 'hello > world'",
            "echo '$(rm -rf /)'",
            "Get-ChildItem | Where-Object { $_.Length -gt 100 -and $_.Name -like '*.rs' } | Sort-Object Length | Select-Object -First 5 Name",
            "Get-Process | Format-Table Name, Id | Out-String",
            "Get-Process | Measure-Object",
            "Get-Process | Format-List -Property Name",
            "Get-Date",
            "rg --color=never fn crates/",
            "rg --files -g '*.rs'",
            "rg -n -- 'pattern' \"dir with spaces\"",
            "rg -n -- --pre src/",
            "fd -e rs",
            "head -n 5 Cargo.toml",
            "tail -n 5 Cargo.toml",
            "wc -l Cargo.toml",
            "which cargo",
            "uname -a",
            "whoami",
            "env",
            "git status",
            "git log --oneline -n 5",
            "git diff --stat",
            "git show HEAD",
            "git branch",
            "git rev-parse HEAD",
            "Get-Content Cargo.toml; Get-Location\npwd",
        ] {
            assert_eq!(
                classify(cmd),
                (true, false),
                "expected read-only for {cmd:?}"
            );
            assert!(
                tool.is_concurrent_safe(&serde_json::json!({ "command": cmd })),
                "concurrent safe for {cmd:?}"
            );
        }

        for cmd in [
            "Remove-Item -Recurse -Force /",
            "rm -rf /",
            "ri -r ~",
            "del -Recurse $HOME",
            "Remove-Item -Recurse C:\\",
            "Format-Volume -DriveLetter C",
            "Clear-Disk -Number 0",
            "sudo rm -rf /",
            "sudo -u root rm -rf /",
            "sudo Remove-Item -Recurse /",
            "bash -c 'rm -rf /'",
            "pwsh -Command \"Remove-Item -Recurse -Force /\"",
            "env rm -rf /",
            "format C:",
            "diskutil eraseDisk JHFS+ X disk2",
            "Get-ChildItem | ForEach-Object { Remove-Item -Recurse -Force / }",
            "&'Remove-Item' -Recurse -Force /",
            "$s = @\"\nhello\n\"@\nRemove-Item -Recurse -Force /",
        ] {
            assert_eq!(
                classify(cmd),
                (false, true),
                "expected an accident for {cmd:?}"
            );
            assert!(!tool.is_concurrent_safe(&serde_json::json!({ "command": cmd })));
        }

        for cmd in [
            "",
            "   ",
            "sudo ls",
            "sudo",
            "sudo man dd",
            "sort -uo out f",
            "fd -Hx rm",
            "git grep -O./x foo",
            "rg --hostname-bin ./x foo",
            "Remove-Item -Recurse -Force target",
            "Set-Location src",
            "cd src",
            "$env:FOO = 'bar'",
            "$x = 1",
            "$x += 1",
            "Write-Output hi > out.txt",
            "echo hi >> out.txt",
            "Get-Content $(whoami)",
            "echo \"$(whoami)\"",
            "Get-ChildItem | Where-Object { Remove-Item $_ }",
            "(Get-Item foo).Delete()",
            "[System.IO.File]::Delete('foo')",
            "& 'Get-ChildItem'",
            ". ./script.ps1",
            "New-Item foo.txt",
            "Set-Content foo.txt bar",
            "git push origin main",
            "git -c core.pager=cat status",
            "rg --pre cat foo",
            "rg --pre=cat foo",
            "rg.exe --pre=cat foo",
            "rg '--pre' foo",
            "fd -x rm",
            "fd --exec=rm",
            "env rm foo",
            "env -S 'rm foo'",
            "Get-Help Get-Content -Online",
        ] {
            assert_eq!(
                classify(cmd),
                (false, false),
                "expected neither for {cmd:?}"
            );
            assert!(!tool.is_concurrent_safe(&serde_json::json!({ "command": cmd })));
        }

        assert_eq!(tool.catastrophe_guard(&serde_json::json!({})), None);
        assert!(!tool.is_concurrent_safe(&serde_json::json!({})));
    }

    #[tokio::test]
    async fn preview_and_execute_refuse_invalid_inputs_and_precancelled_run_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let c = ctx(dir.path());
        let tool = PowerShellTool::default();
        for bad in [
            serde_json::json!({ "command": "Get-Location" }),
            serde_json::json!({ "command": "Get-Location", "description": "  " }),
            serde_json::json!({ "command": "Get-Location", "description": "Get cwd", "timeout_secs": 10 }),
            serde_json::json!({ "command": "Get-Location", "description": "Get cwd", "timeout": 1000 }),
            serde_json::json!({ "command": "Get-Location", "description": "Get cwd", "wait_ms": 0 }),
            serde_json::json!({ "command": "Get-Location", "description": "Get cwd", "wait_ms": 10_001 }),
            serde_json::json!({ "command": "Get-Location", "description": "Get cwd", "background": true, "wait_ms": 100 }),
            serde_json::json!({ "command": "Get-Location", "description": "Get cwd", "ready_pattern": "ready" }),
        ] {
            let refusal = tool.preview(&bad, &c).await.and_then(|p| p.refusal);
            assert!(refusal.is_some(), "{bad}: should refuse in preview");
            let res = tool.execute(bad.clone(), &c).await;
            assert!(res.is_error, "{bad}: should fail in execute");
        }

        let nulls = serde_json::json!({
            "command": "Get-Location",
            "description": "Get location",
            "wait_ms": null,
            "background": null,
            "input": null,
            "ready_pattern": null,
        });
        assert!(tool.preview(&nulls, &c).await.is_none());

        let token = tokio_util::sync::CancellationToken::new();
        token.cancel();
        c.extensions.insert(crate::RunCancel(token));
        let cancelled = tool
            .execute(
                serde_json::json!({ "description": "Get location", "command": "Get-Location" }),
                &c,
            )
            .await;
        assert_eq!(
            cancelled.report.expect("report").status,
            ToolStatus::Cancelled
        );
    }

    #[test]
    fn only_reads_returns_false_for_background_runs() {
        let dir = tempfile::tempdir().unwrap();
        let c = ctx(dir.path());
        let tool = PowerShellTool::default();
        let fg = serde_json::json!({ "description": "List files", "command": "Get-ChildItem" });
        let bg = serde_json::json!({
            "description": "List files",
            "command": "Get-ChildItem",
            "background": true
        });
        assert!(tool.is_read_only(&fg, &c));
        assert!(tool.is_concurrent_safe(&fg));
        assert!(tool.is_concurrent_safe_ctx(&fg, &c));

        assert!(!tool.is_read_only(&bg, &c));
        assert!(!tool.is_concurrent_safe(&bg));
        assert!(!tool.is_concurrent_safe_ctx(&bg, &c));
    }

    #[test]
    fn catastrophe_guard_checks_stdin_when_command_runs_shell() {
        let tool = PowerShellTool::default();
        for cmd in ["pwsh -NoProfile", "powershell", "bash"] {
            for dangerous in ["Remove-Item -Recurse -Force /", "rm -rf /"] {
                let input = serde_json::json!({
                    "description": "Run shell stdin",
                    "command": cmd,
                    "input": dangerous,
                });
                assert!(
                    tool.catastrophe_guard(&input).is_some(),
                    "expected catastrophe_guard for cmd={cmd:?} input={dangerous:?}"
                );
            }
        }
        let non_shell = serde_json::json!({
            "description": "Echo text",
            "command": "Write-Output ok",
            "input": "Remove-Item -Recurse -Force /",
        });
        assert!(tool.catastrophe_guard(&non_shell).is_none());
    }

    #[test]
    fn runs_shell_detects_nested_and_direct_shells() {
        for yes in [
            "pwsh",
            "pwsh.exe -NoProfile",
            "C:\\PowerShell\\7\\pwsh.exe",
            "& 'C:\\Program Files\\PowerShell\\7\\pwsh.exe'",
            "powershell",
            "powershell.exe",
            "bash",
            "sh",
            "zsh",
            "cmd",
            "cmd.exe /c echo hi",
            "eval 'echo hi'",
            "& 'pwsh'",
            "sudo pwsh",
            "env bash",
            "Get-ChildItem | ForEach-Object { bash }",
            "Write-Output \"$(pwsh)\"",
        ] {
            assert!(runs_shell(yes), "expected runs_shell true for {yes:?}");
        }

        for no in [
            "Get-Location",
            "Get-ChildItem",
            "Write-Output \"pwsh\"",
            "echo '$(bash)'",
            "rg pwsh src/",
        ] {
            assert!(!runs_shell(no), "expected runs_shell false for {no:?}");
        }
    }

    #[tokio::test]
    async fn launch_failure_returns_english_error_and_suggestion() {
        let dir = tempfile::tempdir().unwrap();
        let c = ctx(dir.path());
        c.extensions.insert(crate::shell::ShellConfig {
            pwsh_path: Some(PathBuf::from("bricks-nonexistent-pwsh-binary")),
            ..Default::default()
        });
        let res = PowerShellTool::default()
            .execute(
                serde_json::json!({
                    "description": "Write output",
                    "command": "Write-Output ok"
                }),
                &c,
            )
            .await;
        assert!(res.is_error);
        let report = res.report.expect("report");
        let term = report.termination.as_deref().unwrap_or("");
        assert!(term.starts_with("cannot launch:"), "{term}");
        let suggestion = report.suggestion.as_deref().unwrap_or("");
        if cfg!(windows) {
            assert_eq!(suggestion, "Check that PowerShell is available on PATH.");
        } else {
            assert_eq!(
                suggestion,
                "Install PowerShell (pwsh) or use the Bash tool."
            );
        }
    }

    #[test]
    fn is_rg_no_match_only_matches_trailing_rg_with_empty_stderr() {
        for cmd in [
            "rg -n -- 'pattern' \"dir with spaces\"",
            "rg.exe --files -g '*.rs'",
            "Set-Location sub; rg NOMATCH",
            "cd sub && rg NOMATCH",
        ] {
            assert!(is_rg_no_match(cmd, 1, ""), "{cmd}");
            assert!(!is_rg_no_match(cmd, 2, ""), "{cmd} exit 2");
            assert!(!is_rg_no_match(cmd, 0, ""), "{cmd} exit 0");
            assert!(
                !is_rg_no_match(cmd, 1, "some error\n"),
                "{cmd} non-empty stderr"
            );
        }

        for cmd in [
            "grep NOMATCH Cargo.toml",
            "cargo test",
            "rg foo && cargo test",
            "rg foo | grep bar",
        ] {
            assert!(!is_rg_no_match(cmd, 1, ""), "{cmd}");
        }
    }

    #[tokio::test]
    async fn task_result_report_handles_powershell_background_task() {
        if !crate::powershell_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (tool, reg, c) = with_jobs(dir.path());
        let bg = tool
            .execute(
                serde_json::json!({
                    "description": "Echo from PowerShell",
                    "command": "Write-Output 'PS_TASK_OK'",
                    "background": true
                }),
                &c,
            )
            .await;
        assert!(!bg.is_error, "{}", bg.content);
        let id = bg.metadata.as_ref().expect("metadata")["job_id"]
            .as_str()
            .expect("job_id")
            .to_string();
        let task = reg.view(&id, Some("agent-pwsh-test")).unwrap().task;
        assert!(task.wait_finished(Duration::from_secs(10)).await);
        let report = crate::shell::runner::task_result_report(&task);
        assert_eq!(report.status, ToolStatus::Success);
        assert_eq!(report.exit_code, Some(0));
        match report.body {
            ToolBody::Streams { stdout, .. } => {
                assert!(stdout.contains("PS_TASK_OK"), "{stdout}");
            }
            other => panic!("expected streams, got {other:?}"),
        }
        reg.stop_all().await;
        crate::shell::close_session(&c.session_id).await;
    }

    #[test]
    fn bricks_python_is_never_read_only_in_powershell() {
        let tool = PowerShellTool::default();
        let ctx = ToolContext {
            working_dir: PathBuf::from("."),
            session_id: "pwsh-bricks-python-ro".into(),
            permissions: Arc::new(crate::permissions::AllowAll),
            cost_tracker: Arc::new(CostTracker::new()),
            mcp_manager: None,
            extensions: Extensions::default(),
        };
        for cmd in [
            "bricks-python -",
            "bricks-python --with openpyxl -",
            "bricks-python -c \"print(1)\"",
            "bricks-python script.py",
            "bricks-python.exe script.py",
            "BRICKS-PYTHON.EXE -c \"1\"",
            "/Applications/Bricks.app/Contents/MacOS/bricks-python script.py",
            r#"C:\Bricks\python-launcher\bin\bricks-python.exe -c "1""#,
            r#"& "C:\Bricks\python-launcher\bin\bricks-python.exe" --with openpyxl -c "print(1)""#,
        ] {
            let input = serde_json::json!({ "command": cmd });
            assert!(!is_read_only_command(cmd), "{cmd} must not be read-only");
            assert!(!tool.is_read_only(&input, &ctx), "{cmd}");
            assert!(!tool.is_concurrent_safe(&input), "{cmd}");
        }
    }

    #[tokio::test]
    async fn permission_details_surfaces_bricks_python_in_powershell() {
        let tool = PowerShellTool::default();
        let ctx = ToolContext {
            working_dir: PathBuf::from("."),
            session_id: "pwsh-bricks-python-pd".into(),
            permissions: Arc::new(crate::permissions::AllowAll),
            cost_tracker: Arc::new(CostTracker::new()),
            mcp_manager: None,
            extensions: Extensions::default(),
        };

        assert!(
            tool.permission_details(&serde_json::json!({ "command": "Get-Location" }), &ctx)
                .await
                .is_none()
        );

        let details = tool
            .permission_details(
                &serde_json::json!({
                    "command": r#"& "C:\Bricks\python-launcher\bin\bricks-python.exe" --with openpyxl --with=pandas report.py"#
                }),
                &ctx,
            )
            .await
            .expect("details for bricks-python.exe");
        assert!(details.contains(r#"C:\Bricks\python-launcher\bin\bricks-python.exe"#));
        assert!(details.contains("Packages: openpyxl, pandas"));
        assert!(details.contains("Script: report.py"));
        assert!(details.contains("May download Bricks Python on first use."));

        let stdin_details = tool
            .permission_details(
                &serde_json::json!({
                    "command": "bricks-python --with openpyxl -",
                    "input": "import openpyxl\nprint('ok')"
                }),
                &ctx,
            )
            .await
            .expect("details for bricks-python stdin");
        assert!(stdin_details.contains("Packages: openpyxl"));
        assert!(stdin_details.contains("May download Bricks Python on first use."));
        assert!(stdin_details.contains("Source (stdin):\nimport openpyxl\nprint('ok')"));
    }
}
