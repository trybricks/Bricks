//! Tree-sitter based bash command analysis: two answers per command.
//!
//! - **Read-only**: every command it runs is known to only read. The Ask mode
//!   runs those without asking, and the scheduler may run them in parallel.
//! - **Catastrophic**: an obvious accident nobody wants (deleting the root or
//!   home folder, writing a raw disk, a fork bomb). Refused in every mode.
//!
//! The read-only answer is conservative: a parse error, a dynamic command name
//! or target, an interpreter, or a program it does not know is never
//! read-only. Every command of a list, pipeline, substitution or redirection
//! is analysed. It is a heuristic over the syntax, not a sandbox.

use std::cell::RefCell;
use tree_sitter::{Node, Parser, Tree};

/// Result of analyzing a bash command.
#[derive(Debug, Clone)]
pub struct BashAnalysis {
    /// Every command it runs only reads.
    pub is_read_only: bool,
    /// The obvious accident this command would cause, if any.
    pub is_catastrophic: Option<&'static str>,
    /// Why it is not read-only.
    pub reasons: Vec<String>,
    /// File paths that the command reads from.
    pub read_paths: Vec<String>,
    /// File paths that the command writes to.
    pub write_paths: Vec<String>,
    /// Commands detected in the input.
    pub commands: Vec<String>,
}

/// How deep `bash -c '…'`, `env …`, `xargs …` and similar are followed.
const MAX_DEPTH: usize = 4;

/// One argument of a command, quotes removed.
#[derive(Debug, Clone)]
struct Arg {
    text: String,
    /// Contains an expansion or a substitution: its value is only known at run
    /// time.
    dynamic: bool,
}

/// Parse a bash command string into a tree-sitter AST.
pub fn parse_bash(source: &str) -> Option<Tree> {
    thread_local! {
        static PARSER: RefCell<Option<Parser>> = RefCell::new({
            let mut parser = Parser::new();
            parser
                .set_language(&tree_sitter_bash::LANGUAGE.into())
                .ok()
                .map(|()| parser)
        });
    }
    PARSER.with_borrow_mut(|parser| parser.as_mut()?.parse(source, None))
}

/// Analyze a bash command.
pub fn analyze_command(source: &str) -> BashAnalysis {
    let mut analysis = BashAnalysis {
        is_read_only: true,
        is_catastrophic: None,
        reasons: Vec::new(),
        read_paths: Vec::new(),
        write_paths: Vec::new(),
        commands: Vec::new(),
    };
    analyze_into(source, &mut analysis, 0);
    analysis
}

fn analyze_into(source: &str, analysis: &mut BashAnalysis, depth: usize) {
    if depth > MAX_DEPTH {
        acts(analysis, "command nested too deeply");
        return;
    }
    let tree = match parse_bash(source) {
        Some(t) => t,
        None => {
            acts(analysis, "failed to parse command");
            return;
        }
    };

    let root = tree.root_node();
    if root.has_error() {
        acts(analysis, "command has parse errors");
    }

    let bytes = source.as_bytes();
    // Redirections followed by more words: the parser gives those words to the
    // redirection, bash gives them to the command (`find . 2>/dev/null -delete`).
    let mut cuts = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        match node.kind() {
            "command_substitution" => {
                acts(analysis, "command substitution");
            }
            "process_substitution" => {
                acts(analysis, "process substitution");
            }
            "file_redirect" => {
                classify_redirect(&node, bytes, analysis);
                let mut cursor = node.walk();
                let mut words = node.children_by_field_name("destination", &mut cursor);
                if let (Some(target), Some(_)) = (words.next(), words.next()) {
                    cuts.push(node.start_byte()..target.end_byte());
                }
            }
            // Assignments last in the session, and may change what a later
            // command runs (`export PATH=…`).
            "declaration_command" | "unset_command" => acts(analysis, "changes variables"),
            "variable_assignment"
                if node
                    .parent()
                    .is_none_or(|p| !matches!(p.kind(), "command" | "declaration_command")) =>
            {
                acts(analysis, "changes variables");
            }
            "function_definition" => classify_function(&node, bytes, analysis),
            "command" => classify_command_node(&node, bytes, analysis, depth),
            _ => {}
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            stack.push(child);
        }
    }
    // Read again as bash does, without those redirections.
    if !cuts.is_empty() {
        cuts.sort_by_key(|cut| cut.start);
        let (mut line, mut from) = (String::new(), 0);
        for cut in cuts {
            line.push_str(source.get(from..cut.start).unwrap_or(""));
            line.push(' ');
            from = from.max(cut.end);
        }
        line.push_str(source.get(from..).unwrap_or(""));
        analyze_into(&line, analysis, depth + 1);
    }
}

fn classify_redirect(node: &Node, bytes: &[u8], analysis: &mut BashAnalysis) {
    let Some(dest) = node.child_by_field_name("destination") else {
        return;
    };
    let target = arg_of(&dest, bytes);
    let op = std::str::from_utf8(&bytes[node.start_byte()..dest.start_byte()])
        .unwrap_or("")
        .trim_start_matches(|c: char| c.is_ascii_digit())
        .trim();
    if op.starts_with('<') && !op.starts_with("<>") {
        analysis.read_paths.push(target.text);
        return;
    }
    // `2>&1`, `>&2`: a file descriptor, not a file.
    if op.ends_with('&') && target.text.chars().all(|c| c.is_ascii_digit() || c == '-') {
        return;
    }
    if target.text == "/dev/null" {
        return;
    }
    acts(analysis, "output redirection to a file");
    if target.dynamic {
        acts(analysis, "redirection to a dynamic path");
    }
    analysis.write_paths.push(target.text);
}

fn classify_function(node: &Node, bytes: &[u8], analysis: &mut BashAnalysis) {
    let name = node
        .child_by_field_name("name")
        .and_then(|n| n.utf8_text(bytes).ok())
        .unwrap_or("");
    acts(analysis, "function definition");
    // A function that starts itself twice over, in a pipeline or in the
    // background: a fork bomb. A recursion that works towards an end passes
    // itself arguments.
    if let Some(body) = node.child_by_field_name("body")
        && !name.is_empty()
    {
        let (mut calls, mut multiplies) = (0, false);
        let mut stack = vec![body];
        while let Some(n) = stack.pop() {
            match n.kind() {
                "pipeline" | "&" => multiplies = true,
                "command" if n.utf8_text(bytes) == Ok(name) => calls += 1,
                _ => {}
            }
            let mut cursor = n.walk();
            stack.extend(n.children(&mut cursor));
        }
        if multiplies && calls >= 2 {
            catastrophe(analysis, "self-replicating function (fork bomb)");
        }
    }
}

fn classify_command_node(node: &Node, bytes: &[u8], analysis: &mut BashAnalysis, depth: usize) {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "variable_assignment" {
            let assignment = child.utf8_text(bytes).unwrap_or("");
            let var = assignment.split('=').next().unwrap_or("");
            if !is_harmless_variable(var) {
                acts(analysis, &format!("sets {var} for the command"));
            }
        }
    }

    let Some(name_node) = node.child_by_field_name("name") else {
        return;
    };
    let name = arg_of(&name_node, bytes);
    let mut cursor = node.walk();
    let args: Vec<Arg> = node
        .children_by_field_name("argument", &mut cursor)
        .map(|a| arg_of(&a, bytes))
        .collect();
    classify_program(&name, &args, analysis, depth);
}

/// A variable that changes only how a command presents its output. Others may
/// name a program to run (`PATH`, `LD_PRELOAD`, `GIT_EXTERNAL_DIFF`, `PAGER`…).
fn is_harmless_variable(name: &str) -> bool {
    name.starts_with("LC_")
        || matches!(
            name,
            "LANG"
                | "LANGUAGE"
                | "TZ"
                | "TERM"
                | "COLUMNS"
                | "LINES"
                | "NO_COLOR"
                | "FORCE_COLOR"
                | "CLICOLOR"
                | "CLICOLOR_FORCE"
                | "CI"
                | "RUST_LOG"
                | "RUST_BACKTRACE"
                | "GIT_OPTIONAL_LOCKS"
                | "GIT_TERMINAL_PROMPT"
        )
}

/// Whether `arg` is a group of short options (`-abc`) with one of `letters`.
fn short_flag(arg: &str, letters: &str) -> bool {
    arg.strip_prefix('-')
        .is_some_and(|group| !group.starts_with('-') && group.contains(|c| letters.contains(c)))
}

/// The text of an argument node, quotes removed, and whether it is dynamic.
fn arg_of(node: &Node, bytes: &[u8]) -> Arg {
    if node.kind() == "command_name"
        && node.named_child_count() == 1
        && let Some(inner) = node.named_child(0)
    {
        return arg_of(&inner, bytes);
    }
    let raw = node.utf8_text(bytes).unwrap_or("");
    let text = match node.kind() {
        "string" | "raw_string" | "ansi_c_string" => strip_quotes(raw),
        "concatenation" => {
            let mut out = String::new();
            let mut cursor = node.walk();
            for part in node.children(&mut cursor) {
                out.push_str(&strip_quotes(part.utf8_text(bytes).unwrap_or("")));
            }
            out
        }
        _ => raw.to_string(),
    };
    Arg {
        text,
        dynamic: has_dynamic(node),
    }
}

fn strip_quotes(s: &str) -> String {
    let s = s
        .strip_prefix('$')
        .filter(|r| r.starts_with('\''))
        .unwrap_or(s);
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        s[1..s.len() - 1].to_string()
    } else {
        s.to_string()
    }
}

fn has_dynamic(node: &Node) -> bool {
    if matches!(
        node.kind(),
        "simple_expansion"
            | "expansion"
            | "command_substitution"
            | "process_substitution"
            | "arithmetic_expansion"
    ) {
        return true;
    }
    let mut cursor = node.walk();

    node.children(&mut cursor).any(|c| has_dynamic(&c))
}

/// Classify one program and its arguments. Also used for the program run by
/// a wrapper (`env`, `xargs`, `sudo`, `find -exec`…).
fn classify_program(name: &Arg, args: &[Arg], analysis: &mut BashAnalysis, depth: usize) {
    if depth > MAX_DEPTH {
        acts(analysis, "command nested too deeply");
        return;
    }
    if name.dynamic || name.text.is_empty() {
        acts(analysis, "dynamic command name");
        analysis.commands.push(name.text.clone());
        return;
    }
    // `\rm` skips aliases, `/bin/rm` is still rm, `C:\...\bricks-python.exe` is still bricks-python.exe.
    let full = name.text.trim_start_matches('\\');
    let cmd = full.rsplit(['/', '\\']).next().unwrap_or(full);
    analysis.commands.push(cmd.to_string());
    if let Some(folder) = full.strip_suffix(cmd)
        && !matches!(
            folder,
            "" | "/bin/"
                | "/sbin/"
                | "/usr/bin/"
                | "/usr/sbin/"
                | "/usr/local/bin/"
                | "/opt/homebrew/bin/"
        )
    {
        acts(analysis, "a program outside the system folders");
    }

    let positional = || {
        args.iter()
            .filter(|a| !a.text.starts_with('-') || a.text == "-")
            .collect::<Vec<_>>()
    };
    let has_flag = |flags: &[&str]| {
        args.iter().any(|a| {
            flags.iter().any(|f| {
                a.text == *f || (f.starts_with("--") && a.text.starts_with(&format!("{f}=")))
            })
        })
    };

    match cmd {
        // ── Privilege escalation: the program they run is classified too ──
        "sudo" | "doas" | "su" | "pkexec" => {
            acts(analysis, "privilege escalation");
            if cmd == "su" {
                if let Some(script) = script_option(args) {
                    analyze_into(&script, analysis, depth + 1);
                }
            } else {
                let mut rest = skip_options(
                    args,
                    &[
                        "-u",
                        "-g",
                        "-C",
                        "-D",
                        "-h",
                        "-p",
                        "-U",
                        "-r",
                        "-t",
                        "-R",
                        "-T",
                        "--user",
                        "--group",
                        "--chdir",
                        "--chroot",
                        "--host",
                        "--prompt",
                        "--other-user",
                        "--role",
                        "--type",
                        "--close-from",
                        "--command-timeout",
                    ],
                );
                // `sudo FOO=1 program`: variables come before the program.
                while let Some((first, after)) = rest.split_first()
                    && first.text.contains('=')
                {
                    rest = after;
                }
                // `sudo -s 'line'` gives the line to a shell.
                if let [line] = rest
                    && line.text.contains(' ')
                {
                    analyze_into(&line.text, analysis, depth + 1);
                } else {
                    run_inner(rest, analysis, depth);
                }
            }
        }

        // ── Wrappers that run another program ──
        "env" => {
            let mut i = 0;
            while i < args.len() {
                let a = &args[i].text;
                // `-S <string>` splits its string into the program and its
                // first arguments: the rest of the line follows them.
                let split = if a == "-S" || a == "--split-string" {
                    i += 1;
                    args.get(i)
                        .map(|s| (s.text.clone(), s.dynamic || args[i - 1].dynamic))
                } else {
                    a.strip_prefix("--split-string=")
                        .or_else(|| a.strip_prefix("-S"))
                        .map(|v| (v.to_string(), args[i].dynamic))
                };
                if let Some((script, dynamic)) = split {
                    let rest = &args[(i + 1).min(args.len())..];
                    if dynamic || rest.iter().any(|a| a.dynamic) {
                        acts(analysis, "dynamic env -S command");
                    }
                    let line = std::iter::once(script)
                        .chain(rest.iter().map(|a| shell_quote(&a.text)))
                        .collect::<Vec<_>>()
                        .join(" ");
                    analyze_into(&line, analysis, depth + 1);
                    return;
                }
                if let Some((var, _)) = a.split_once('=')
                    && !a.starts_with('-')
                    && !is_harmless_variable(var)
                {
                    acts(analysis, &format!("sets {var} for the command"));
                }
                if a == "-u" || a == "-C" {
                    i += 2;
                } else if a.starts_with('-') || a.contains('=') {
                    i += 1;
                } else {
                    break;
                }
            }
            run_inner(&args[i.min(args.len())..], analysis, depth);
        }
        "command" | "builtin" => {
            if has_flag(&["-v", "-V"]) {
                return; // lookup only
            }
            run_inner(skip_options(args, &[]), analysis, depth);
        }
        "nice" | "nohup" | "stdbuf" | "time" | "chrt" | "ionice" | "caffeinate" => {
            let with_value: &[&str] = match cmd {
                "nice" => &["-n", "--adjustment"],
                "stdbuf" => &["-i", "-o", "-e"],
                "time" => &["-f", "-o", "--format", "--output"],
                "ionice" => &["-c", "-n"],
                "caffeinate" => &["-t", "-w"],
                _ => &[],
            };
            let rest = skip_options(args, with_value);
            // GNU `time -o` writes its report to a file.
            if cmd == "time"
                && args[..args.len() - rest.len()]
                    .iter()
                    .any(|a| short_flag(&a.text, "o") || a.text.starts_with("--o"))
            {
                acts(analysis, "time writes to a file");
            }
            run_inner(rest, analysis, depth);
        }
        "setsid" => run_inner(skip_options(args, &[]), analysis, depth),
        "timeout" => {
            let rest = skip_options(args, &["-s", "-k", "--signal", "--kill-after"]);
            run_inner(rest.get(1..).unwrap_or(&[]), analysis, depth);
        }
        "exec" | "watch" => {
            acts(analysis, &format!("{cmd} runs a program"));
            run_inner(skip_options(args, &["-a", "-n", "-d"]), analysis, depth);
        }
        "xargs" => {
            acts(analysis, "xargs runs a program");
            let rest = skip_options(
                args,
                &[
                    "-I", "-i", "-n", "-P", "-d", "-L", "-l", "-s", "-E", "-e", "-a",
                ],
            );
            if rest.is_empty() {
                return; // default program: echo
            }
            run_inner(rest, analysis, depth);
        }
        "parallel" => {
            acts(analysis, "parallel runs programs");
        }

        // ── Shells and interpreters: code execution ──
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish" | "csh" | "tcsh" => {
            if is_version_query(args) {
                return;
            }
            acts(analysis, &format!("code execution ({cmd})"));
            // `bash -c '…'`: the inner command is analysed too, for the
            // accident it may hold (`$HOME` is known even in a dynamic one).
            if let Some(script) = script_option(args) {
                analyze_into(&script, analysis, depth + 1);
            }
        }
        c if is_bricks_python_cmd(c) => {
            acts(analysis, "code execution (bricks-python)");
        }
        "python" | "python2" | "python3" | "perl" | "ruby" | "node" | "deno" | "bun" | "php"
        | "lua" | "osascript" | "Rscript" | "tclsh" | "pwsh" => {
            if is_version_query(args) {
                return;
            }
            acts(analysis, &format!("code execution ({cmd})"));
        }
        "eval" | "source" | "." => {
            acts(analysis, &format!("code execution ({cmd})"));
            if cmd == "eval" {
                let line: Vec<&str> = args.iter().map(|a| a.text.as_str()).collect();
                analyze_into(&line.join(" "), analysis, depth + 1);
            }
        }

        // ── Destructive ──
        "rm" => classify_rm(args, analysis),
        "shred" | "wipe" | "srm" => {
            acts(analysis, &format!("file destruction ({cmd})"));
            push_writes(positional(), analysis);
        }
        "chmod" | "chown" | "chgrp" | "chattr" => {
            acts(analysis, &format!("permission change ({cmd})"));
        }
        "kill" | "killall" | "pkill" => {
            acts(analysis, "process termination");
        }
        "shutdown" | "reboot" | "halt" | "poweroff" | "launchctl" | "systemctl" => {
            acts(analysis, &format!("system control ({cmd})"));
        }
        "dd" if is_version_query(args) => acts(analysis, cmd),
        "dd" => catastrophe(analysis, "raw disk operation (dd)"),
        "diskutil" if erases_disk(&positional()) => {
            catastrophe(analysis, "raw disk operation (diskutil)");
        }
        "fdisk" | "mount" | "umount" | "diskutil" | "parted" => {
            acts(analysis, &format!("disk operation ({cmd})"));
        }
        c if c == "mkfs" || c.starts_with("mkfs.") => {
            if is_version_query(args) {
                acts(analysis, "disk tool help");
                return;
            }
            catastrophe(analysis, "raw disk operation (mkfs)");
        }

        // ── Network ──
        "curl" | "wget" => acts(analysis, "network download"),
        "ssh" | "scp" | "rsync" | "sftp" | "ftp" | "nc" | "ncat" | "telnet" => {
            acts(analysis, "remote access");
        }

        // ── Writes ──
        "cp" | "mv" | "install" | "ln" => {
            acts(analysis, &format!("file operation ({cmd})"));
            push_writes(positional(), analysis);
        }
        "mkdir" | "rmdir" | "touch" | "truncate" | "mktemp" => {
            acts(analysis, &format!("directory/file creation ({cmd})"));
            push_writes(positional(), analysis);
        }
        "tee" => {
            let files = positional();
            if !files.is_empty() {
                acts(analysis, "tee writes to a file");
                push_writes(files, analysis);
            }
        }
        "sed" | "gsed" => classify_sed(args, analysis),
        "awk" | "gawk" | "mawk" | "nawk" => {
            if !awk_only_reads(args) {
                acts(analysis, "awk may run a command or write to a file");
            }
        }
        "find" => classify_find(args, analysis, depth),
        "fd" | "fdfind" => {
            if args
                .iter()
                .any(|a| short_flag(&a.text, "xX") || a.text.starts_with("--exec"))
            {
                acts(analysis, "fd runs a program");
            }
        }
        "rg" | "rg.exe" => {
            if args.iter().take_while(|a| a.text != "--").any(|a| {
                a.text == "--pre"
                    || a.text.starts_with("--pre=")
                    || a.text.starts_with("--hostname-bin")
            }) {
                acts(analysis, "rg runs a program");
            }
        }
        "ag" => {
            if args.iter().any(|a| a.text.starts_with("--pager")) {
                acts(analysis, "ag runs a program");
            }
        }
        // Long options may be shortened (`--out`).
        "sort" => {
            if args.iter().any(|a| {
                short_flag(&a.text, "o") || a.text.starts_with("--o") || a.text.starts_with("--co")
            }) {
                acts(analysis, "sort writes to a file or runs a program");
            }
        }
        "uniq" => {
            if positional().len() >= 2 {
                acts(analysis, "uniq writes to a file");
            }
        }
        "yq" => {
            if args.iter().any(|a| {
                short_flag(&a.text, "is")
                    || a.text.starts_with("--in")
                    || a.text.starts_with("--split")
            }) {
                acts(analysis, "yq writes files");
            }
        }
        "tree" => {
            if args.iter().any(|a| short_flag(&a.text, "o")) {
                acts(analysis, "tree writes to a file");
            }
        }
        "less" | "more" => {
            if args.iter().any(|a| {
                short_flag(&a.text, "oO")
                    || a.text.to_ascii_lowercase().starts_with("--log-file")
                    || a.text.starts_with('+')
            }) {
                acts(analysis, "the pager writes a file or runs a command");
            }
        }
        "printf" => {
            if args.first().is_some_and(|a| short_flag(&a.text, "v")) {
                acts(analysis, "printf sets a variable");
            }
        }
        "date" => {
            if args
                .iter()
                .any(|a| a.text == "-s" || a.text.starts_with("--set"))
            {
                acts(analysis, "date sets the clock");
            }
        }
        "git" => classify_git(args, analysis),
        "npm" | "yarn" | "pnpm" | "pip" | "pip3" | "cargo" | "uv" | "gem" | "brew" | "go" => {
            // The subcommand comes first: an option before it may change what
            // runs.
            let sub = args.first().map(|a| a.text.as_str()).unwrap_or("");
            let reads = match sub {
                "list" | "ls" | "outdated" | "view" | "info" | "search" | "tree" | "metadata"
                | "freeze" | "help" | "show" => !args
                    .iter()
                    .any(|a| a.text.contains("exec") && a.text.starts_with('-')),
                // `npm version patch` commits and tags.
                "version" => args.len() == 1,
                "" => true,
                _ => is_version_query(args),
            };
            if !reads {
                acts(analysis, &format!("{cmd} {sub}"));
            }
        }
        "hostname" => {
            if !positional().is_empty() {
                acts(analysis, "hostname change");
            }
        }
        "trap" => {
            acts(analysis, "trap");
            if let Some(line) = args.first() {
                analyze_into(&line.text, analysis, depth + 1);
            }
        }

        // ── Read-only (their writing flags are handled above) ──
        "ls" | "cat" | "head" | "tail" | "wc" | "file" | "stat" | "grep" | "egrep" | "fgrep"
        | "du" | "df" | "echo" | "whoami" | "uname" | "printenv" | "which" | "type" | "pwd"
        | "cd" | "pushd" | "popd" | "true" | "false" | "test" | "[" | "expr" | "seq" | "tr"
        | "cut" | "jq" | "basename" | "dirname" | "realpath" | "readlink" | "id" | "groups"
        | "uptime" | "diff" | "cmp" | "comm" | "nl" | "rev" | "column" | "md5" | "md5sum"
        | "shasum" | "sha256sum" => {}

        // ── Unknown: never safe ──
        _ => {
            acts(analysis, &format!("unknown command: {cmd}"));
        }
    }
}

/// Classify the program found at the start of `rest` (after a wrapper).
fn run_inner(rest: &[Arg], analysis: &mut BashAnalysis, depth: usize) {
    if let Some((name, args)) = rest.split_first() {
        classify_program(name, args, analysis, depth + 1);
    }
}

/// Skip leading options; those listed in `with_value` take the next argument.
fn skip_options<'a>(args: &'a [Arg], with_value: &[&str]) -> &'a [Arg] {
    let mut i = 0;
    while i < args.len() {
        let a = &args[i].text;
        if a == "--" {
            i += 1;
            break;
        }
        if !a.starts_with('-') || a == "-" {
            break;
        }
        i += if with_value.contains(&a.as_str()) {
            2
        } else {
            1
        };
    }
    &args[i.min(args.len())..]
}

/// `text` as one shell word.
pub(crate) fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn is_version_query(args: &[Arg]) -> bool {
    args.len() == 1 && matches!(args[0].text.as_str(), "--version" | "-V" | "--help")
}

fn push_writes(args: Vec<&Arg>, analysis: &mut BashAnalysis) {
    for a in args {
        analysis.write_paths.push(a.text.clone());
    }
}

fn classify_rm(args: &[Arg], analysis: &mut BashAnalysis) {
    let mut recursive = false;
    let mut no_preserve_root = false;
    let mut targets = Vec::new();
    let mut options_done = false;
    for a in args {
        let t = a.text.as_str();
        if options_done || !t.starts_with('-') || t == "-" {
            targets.push(a);
        } else if t == "--" {
            options_done = true;
        } else if t == "--recursive" {
            recursive = true;
        } else if t == "--no-preserve-root" {
            no_preserve_root = true;
        } else if !t.starts_with("--") && (t.contains('r') || t.contains('R')) {
            recursive = true;
        }
    }
    for t in &targets {
        analysis.write_paths.push(t.text.clone());
    }
    let critical = targets.iter().any(|t| is_root_or_home(&t.text));
    if (recursive || no_preserve_root) && critical {
        catastrophe(analysis, "recursive deletion of the root or home folder");
    } else if recursive && targets.iter().any(|t| t.dynamic) {
        acts(analysis, "recursive deletion of a dynamic path");
    } else if recursive {
        acts(analysis, "recursive deletion (rm -r)");
    } else {
        acts(analysis, "file deletion (rm)");
    }
}

/// `/`, `/*`, `~`, `$HOME` and their spellings (trailing `/`, `/.`, `/*`).
fn is_root_or_home(target: &str) -> bool {
    let mut t = target.trim();
    // The home folder written in full.
    if let Some(home) = dirs::home_dir()
        && let Some(rest) = home.to_str().and_then(|h| t.strip_prefix(h))
        && rest.trim_end_matches(['/', '*', '.']).is_empty()
    {
        return true;
    }
    for prefix in ["$HOME", "${HOME}", "~"] {
        if let Some(rest) = t.strip_prefix(prefix) {
            t = rest;
            let rest = t.trim_end_matches(['/', '*', '.']);
            return rest.is_empty();
        }
    }
    t.starts_with('/') && t.trim_end_matches(['/', '*', '.']).is_empty()
}

/// The script given to a shell by `-c` (alone, in a group like `-lc`, or
/// `--command`).
fn script_option(args: &[Arg]) -> Option<String> {
    args.iter().enumerate().find_map(|(i, a)| {
        if let Some(script) = a.text.strip_prefix("--command=") {
            return Some(script.to_string());
        }
        (a.text == "--command" || short_flag(&a.text, "c"))
            .then(|| args.get(i + 1).map(|s| s.text.clone()))
            .flatten()
    })
}

/// Whether `diskutil`'s verb erases a disk or a volume.
fn erases_disk(words: &[&Arg]) -> bool {
    let word = |i: usize| {
        words
            .get(i)
            .map(|w| w.text.to_ascii_lowercase())
            .unwrap_or_default()
    };
    let verb = if word(0) == "apfs" { word(1) } else { word(0) };
    verb.starts_with("erase")
        || matches!(
            verb.as_str(),
            "secureerase"
                | "partitiondisk"
                | "zerodisk"
                | "randomdisk"
                | "deletecontainer"
                | "deletevolume"
        )
}

/// Whether an awk call only prints: options known, and a program that neither
/// runs a command nor writes a file.
fn awk_only_reads(args: &[Arg]) -> bool {
    let mut i = 0;
    while let Some(a) = args.get(i) {
        match a.text.as_str() {
            "-F" | "-v" => i += 2,
            t if t.starts_with("-F") || t.starts_with("-v") => i += 1,
            "--version" => return true,
            t if t.starts_with('-') => return false,
            program => {
                return !a.dynamic
                    && !program.contains("system")
                    && !program.contains(['|', '>', '@']);
            }
        }
    }
    false
}

fn classify_sed(args: &[Arg], analysis: &mut BashAnalysis) {
    if is_version_query(args) {
        return;
    }
    let mut scripts: Vec<&Arg> = Vec::new();
    let mut attached: Vec<&str> = Vec::new();
    let mut words: Vec<&Arg> = Vec::new();
    let mut i = 0;
    while let Some(a) = args.get(i) {
        i += 1;
        let t = a.text.as_str();
        if let Some(script) = t.strip_prefix("--expression=") {
            attached.push(script);
        } else if t == "--expression" {
            scripts.extend(args.get(i));
            i += 1;
        } else if matches!(
            t,
            "--quiet"
                | "--silent"
                | "--regexp-extended"
                | "--null-data"
                | "--separate"
                | "--unbuffered"
                | "--posix"
                | "--"
        ) {
        } else if let Some(group) = t.strip_prefix('-').filter(|g| !g.is_empty()) {
            // `-e` ends its group: its script is the rest, or the next word.
            let (flags, script) = match group.split_once('e') {
                Some((flags, rest)) => (flags, Some(rest)),
                None => (group, None),
            };
            if !flags.chars().all(|c| "nErzsu".contains(c)) {
                acts(analysis, "sed may edit in place or run a script file");
                return;
            }
            match script {
                Some("") => {
                    scripts.extend(args.get(i));
                    i += 1;
                }
                Some(rest) => attached.push(rest),
                None => {}
            }
        } else {
            words.push(a);
        }
    }
    if scripts.is_empty() && attached.is_empty() {
        scripts.extend(words.first());
    }
    if scripts.iter().any(|s| s.dynamic)
        || !scripts
            .iter()
            .map(|s| s.text.as_str())
            .chain(attached)
            .all(sed_script_only_reads)
    {
        acts(analysis, "sed script may run a command or write a file");
    }
}

/// Whether a sed script only transforms what it prints: every command is
/// followed one by one, and one that is not understood is not a read (`e` runs
/// a command, `w` writes a file, both also as flags of `s`).
fn sed_script_only_reads(script: &str) -> bool {
    /// Past the end of a part closed by `end`, `\` escaping the next character.
    fn skip_part(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, end: char) -> bool {
        while let Some(c) = chars.next() {
            if c == end {
                return true;
            }
            if c == '\\' {
                chars.next();
            }
        }
        false
    }
    let mut chars = script.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            // Between commands, and addresses.
            ';' | '{' | '}' | ',' | '!' | '$' | '+' | '~' | '0'..='9' => {}
            c if c.is_whitespace() => {}
            '/' => {
                if !skip_part(&mut chars, '/') {
                    return false;
                }
            }
            's' | 'y' => {
                let Some(delimiter) = chars.next() else {
                    return false;
                };
                if !skip_part(&mut chars, delimiter) || !skip_part(&mut chars, delimiter) {
                    return false;
                }
                while chars.next_if(|c| "gpIiMm0123456789".contains(*c)).is_some() {}
                if chars
                    .peek()
                    .is_some_and(|c| !c.is_whitespace() && !";}#".contains(*c))
                {
                    return false;
                }
                // `s/a/b/ w out`: a flag may follow spaces.
                while chars.next_if(|c| *c == ' ' || *c == '\t').is_some() {}
                if chars.peek().is_some_and(|c| matches!(c, 'e' | 'w')) {
                    return false;
                }
            }
            'p' | 'P' | 'd' | 'D' | 'q' | 'Q' | 'n' | 'N' | 'h' | 'H' | 'g' | 'G' | 'x' | 'l'
            | '=' | 'z' => {}
            // Text, labels and comments run to the end of the line.
            'a' | 'i' | 'c' | 'b' | 't' | 'T' | ':' | '#' => {
                while chars.next_if(|c| *c != '\n').is_some() {}
            }
            _ => return false,
        }
    }
    true
}

fn classify_find(args: &[Arg], analysis: &mut BashAnalysis, depth: usize) {
    let mut i = 0;
    while i < args.len() {
        match args[i].text.as_str() {
            "-exec" | "-execdir" | "-ok" | "-okdir" => {
                acts(analysis, "find -exec runs a program");
                let end = args[i + 1..]
                    .iter()
                    .position(|a| matches!(a.text.as_str(), ";" | "\\;" | "+"))
                    .map(|p| i + 1 + p)
                    .unwrap_or(args.len());
                run_inner(&args[i + 1..end], analysis, depth);
                i = end;
            }
            "-delete" => {
                acts(analysis, "find -delete");
                // With no test to narrow it, `find ~ -delete` is `rm -rf ~`.
                let narrowed = args.iter().any(|a| {
                    a.text.starts_with('-')
                        && !matches!(a.text.as_str(), "-delete" | "-depth" | "-xdev" | "-mount")
                });
                if !narrowed && args.iter().any(|a| is_root_or_home(&a.text)) {
                    catastrophe(analysis, "recursive deletion of the root or home folder");
                }
            }
            "-fprint" | "-fprint0" | "-fprintf" | "-fls" => {
                acts(analysis, "find writes to a file");
            }
            _ => {}
        }
        i += 1;
    }
}

fn classify_git(args: &[Arg], analysis: &mut BashAnalysis) {
    // Global options before the subcommand; `-C <path>` and `-c <k=v>` take a value.
    let rest = skip_options(
        args,
        &["-C", "-c", "--git-dir", "--work-tree", "--namespace"],
    );
    // `-c`/`--config-env` set any key for this run, `core.pager`,
    // `core.sshCommand`, `alias.*` or `diff.external` among them: each runs
    // a program.
    let globals = &args[..args.len() - rest.len()];
    if globals.iter().any(|a| {
        a.text == "-c" || a.text.starts_with("--config-env") || a.text.starts_with("--exec-path=")
    }) {
        acts(
            analysis,
            "git -c sets a configuration that can run a program",
        );
    }
    let Some((sub, rest)) = rest.split_first() else {
        return;
    };
    // `--output <file>` (log, diff, show, format-patch…) writes a file.
    for (i, a) in rest.iter().enumerate() {
        let target = if a.text == "--output" {
            rest.get(i + 1).map(|t| t.text.clone())
        } else {
            a.text.strip_prefix("--output=").map(str::to_string)
        };
        if let Some(target) = target {
            acts(analysis, "git --output writes a file");
            analysis.write_paths.push(target);
        }
    }
    let sub = sub.text.as_str();
    if rest.iter().any(|a| {
        a.text == "--ext-diff"
            || a.text.starts_with("--open-files-in-pager")
            || (sub == "grep" && short_flag(&a.text, "O"))
    }) {
        acts(analysis, "git runs a program");
    }
    // `--flag=value` counts as `--flag`.
    let flags: Vec<&str> = rest
        .iter()
        .map(|a| match a.text.split_once('=') {
            Some((flag, _)) if flag.starts_with("--") => flag,
            _ => a.text.as_str(),
        })
        .collect();
    let has = |f: &[&str]| flags.iter().any(|a| f.contains(a));
    let positional = rest.iter().filter(|a| !a.text.starts_with('-')).count();
    let reads = match sub {
        "status" | "log" | "diff" | "show" | "blame" | "rev-parse" | "describe" | "ls-files"
        | "ls-tree" | "cat-file" | "shortlog" | "grep" | "help" | "version" | "--version"
        | "rev-list" | "merge-base" | "name-rev" | "whatchanged" => true,
        "branch" => {
            !has(&[
                "-D",
                "--delete",
                "-d",
                "-f",
                "--force",
                "-m",
                "-M",
                "-c",
                "-C",
                "--move",
                "--copy",
                "-u",
                "--set-upstream-to",
                "--unset-upstream",
                "--edit-description",
            ]) && !flags.iter().any(|f| short_flag(f, "dDmMcCfu"))
                && (positional == 0
                    || has(&[
                        "-l",
                        "--list",
                        "--contains",
                        "--merged",
                        "--no-merged",
                        "--points-at",
                    ]))
        }
        "stash" => matches!(flags.first().copied(), Some("list" | "show")),
        "tag" => {
            !has(&["-d", "--delete", "-f", "--force"])
                && (positional == 0 || has(&["-l", "--list"]))
        }
        "remote" => matches!(
            flags.iter().find(|a| !a.starts_with('-')).copied(),
            None | Some("show" | "get-url")
        ),
        "config" => {
            has(&["--get", "--get-all", "--get-regexp", "--list", "-l"])
                && !has(&[
                    "--unset",
                    "--unset-all",
                    "--add",
                    "--replace-all",
                    "--rename-section",
                    "--remove-section",
                    "--edit",
                    "-e",
                ])
        }
        "reflog" => matches!(flags.first().copied(), None | Some("show")),
        _ => false,
    };
    if !reads {
        acts(analysis, &format!("git {sub}"));
    }
}

/// The command does more than read.
fn acts(analysis: &mut BashAnalysis, reason: &str) {
    analysis.is_read_only = false;
    analysis.reasons.push(reason.to_string());
}

/// The command is an obvious accident (the first one found is reported).
fn catastrophe(analysis: &mut BashAnalysis, reason: &'static str) {
    acts(analysis, reason);
    analysis.is_catastrophic.get_or_insert(reason);
}

/// Whether every command of `source` only reads.
pub fn is_read_only(source: &str) -> bool {
    analyze_command(source).is_read_only
}

/// The obvious accident `source` would cause, if any.
pub fn is_catastrophic(source: &str) -> Option<&'static str> {
    analyze_command(source).is_catastrophic
}

/// True when the trailing command whose exit status represents `source` is
/// ripgrep (`rg`), so exit code `1` with empty stderr means "no matches found".
pub fn is_trailing_ripgrep(source: &str) -> bool {
    let Some(tree) = parse_bash(source) else {
        return false;
    };
    let root = tree.root_node();
    if root.has_error() {
        return false;
    }
    node_is_trailing_ripgrep(root, source.as_bytes())
}

fn last_statement_child<'a>(node: Node<'a>) -> Option<Node<'a>> {
    let mut cursor = node.walk();
    let last_any = node
        .children(&mut cursor)
        .filter(|c| c.kind() != "comment")
        .last()?;
    if !last_any.is_named() && last_any.kind() == "&" {
        return None;
    }
    let mut named_cursor = node.walk();
    node.named_children(&mut named_cursor)
        .filter(|c| c.kind() != "comment")
        .last()
}

fn command_name_str(name: &Arg) -> Option<&str> {
    if name.dynamic || name.text.is_empty() {
        return None;
    }
    let full = name.text.trim_start_matches('\\');
    let cmd = full.rsplit(['/', '\\']).next().unwrap_or(full);
    Some(cmd)
}

fn is_rg_cmd_node(node: Node<'_>, bytes: &[u8]) -> bool {
    let Some(name_node) = node.child_by_field_name("name") else {
        return false;
    };
    let name = arg_of(&name_node, bytes);
    let Some(cmd) = command_name_str(&name) else {
        return false;
    };
    if matches!(cmd, "rg" | "rg.exe") {
        return true;
    }
    if cmd == "command" {
        let mut cursor = node.walk();
        let args: Vec<Arg> = node
            .children_by_field_name("argument", &mut cursor)
            .map(|a| arg_of(&a, bytes))
            .collect();
        if args
            .iter()
            .take_while(|a| a.text != "--")
            .any(|a| a.text == "-v" || a.text == "-V")
        {
            return false;
        }
        if let Some(first) = skip_options(&args, &[]).first() {
            return command_name_str(first).is_some_and(|c| matches!(c, "rg" | "rg.exe"));
        }
    }
    false
}

fn node_is_dir_change_chain(node: Node<'_>, bytes: &[u8]) -> bool {
    match node.kind() {
        "command" => node
            .child_by_field_name("name")
            .map(|n| arg_of(&n, bytes))
            .and_then(|a| command_name_str(&a).map(|c| matches!(c, "cd" | "pushd" | "popd")))
            .unwrap_or(false),
        "list" => {
            let op = list_operator(node, bytes);
            if !matches!(op, Some("&&" | ";")) {
                return false;
            }
            let (Some(left), Some(right)) = (list_left(node), list_right(node)) else {
                return false;
            };
            node_is_dir_change_chain(left, bytes) && node_is_dir_change_chain(right, bytes)
        }
        _ => false,
    }
}

fn list_left<'a>(node: Node<'a>) -> Option<Node<'a>> {
    node.child_by_field_name("left")
        .or_else(|| node.named_child(0))
}

fn list_right<'a>(node: Node<'a>) -> Option<Node<'a>> {
    node.child_by_field_name("right")
        .or_else(|| node.named_child(1))
}

fn list_operator<'a>(node: Node<'a>, bytes: &'a [u8]) -> Option<&'a str> {
    if let Some(op) = node.child_by_field_name("operator") {
        return op.utf8_text(bytes).ok();
    }
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .filter(|c| !c.is_named())
        .filter_map(|c| c.utf8_text(bytes).ok())
        .find(|s| matches!(*s, "&&" | "||" | ";" | "&"))
}

fn node_is_trailing_ripgrep(node: Node<'_>, bytes: &[u8]) -> bool {
    match node.kind() {
        "program" | "compound_statement" | "subshell" | "do_group" => {
            let Some(last) = last_statement_child(node) else {
                return false;
            };
            node_is_trailing_ripgrep(last, bytes)
        }
        "redirected_statement" => node
            .child_by_field_name("body")
            .is_some_and(|body| node_is_trailing_ripgrep(body, bytes)),
        "negated_command" => false,
        "pipeline" => {
            let mut cursor = node.walk();
            if node.children(&mut cursor).any(|c| c.kind() == "!") {
                return false;
            }
            let Some(last) = last_statement_child(node) else {
                return false;
            };
            node_is_trailing_ripgrep(last, bytes)
        }
        "list" => {
            let op = list_operator(node, bytes);
            let (Some(left), Some(right)) = (list_left(node), list_right(node)) else {
                return false;
            };
            match op {
                Some(";" | "||") => node_is_trailing_ripgrep(right, bytes),
                Some("&&") => {
                    node_is_trailing_ripgrep(right, bytes)
                        && (node_is_dir_change_chain(left, bytes)
                            || node_is_trailing_ripgrep(left, bytes))
                }
                _ => false,
            }
        }
        "command" => is_rg_cmd_node(node, bytes),
        _ => false,
    }
}

fn is_shell_binary(cmd: &str) -> bool {
    matches!(
        cmd,
        "sh" | "bash"
            | "zsh"
            | "dash"
            | "ash"
            | "ksh"
            | "ksh93"
            | "mksh"
            | "pdksh"
            | "fish"
            | "csh"
            | "tcsh"
            | "posh"
    )
}

/// Parsed summary of any `bricks-python` invocation found in a shell command.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct BricksPythonCall {
    /// Whether any invocation reads Python source from stdin (`-`).
    pub reads_stdin: bool,
    /// Package specs requested via `--with VALUE` or `--with=VALUE`, in order without duplicates.
    pub packages: Vec<String>,
    /// Script paths passed to `bricks-python` (when neither `-` nor `-c` is used).
    pub scripts: Vec<String>,
}

/// Whether `cmd` names the `bricks-python` launcher (case-insensitive, allowing `.exe`).
pub(crate) fn is_bricks_python_cmd(cmd: &str) -> bool {
    let lower = cmd.to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    stem == "bricks-python"
}

/// Collect `--with` packages, stdin mode (`-`), and script path from arguments
/// following a `bricks-python` executable.
pub(crate) fn collect_bricks_python_args(args: &[&str], out: &mut BricksPythonCall) {
    let mut i = 0;
    let mut after_double_dash = false;
    while i < args.len() {
        let a = args[i];
        if after_double_dash {
            if a == "-" {
                out.reads_stdin = true;
            } else if !a.is_empty() && !out.scripts.iter().any(|s| s == a) {
                out.scripts.push(a.to_string());
            }
            break;
        }
        if a == "--" {
            after_double_dash = true;
            i += 1;
            continue;
        }
        if a == "--with" {
            if let Some(pkg) = args.get(i + 1)
                && !pkg.is_empty()
                && !out.packages.iter().any(|p| p == pkg)
            {
                out.packages.push((*pkg).to_string());
            }
            i += 2;
            continue;
        }
        if let Some(pkg) = a.strip_prefix("--with=") {
            if !pkg.is_empty() && !out.packages.iter().any(|p| p == pkg) {
                out.packages.push(pkg.to_string());
            }
            i += 1;
            continue;
        }
        if a == "-" {
            out.reads_stdin = true;
            break;
        }
        if a == "-c" || a.starts_with("-c") {
            break;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        if !out.scripts.iter().any(|s| s == a) {
            out.scripts.push(a.to_string());
        }
        break;
    }
}

/// Inspect a bash command for any `bricks-python` invocation (including through
/// common wrappers and nested shell strings).
pub(crate) fn find_bricks_python_call(source: &str) -> Option<BricksPythonCall> {
    let mut out = BricksPythonCall::default();
    let mut found = false;
    find_bricks_python_at(source, 0, &mut out, &mut found);
    found.then_some(out)
}

fn find_bricks_python_at(source: &str, depth: usize, out: &mut BricksPythonCall, found: &mut bool) {
    if depth > MAX_DEPTH {
        return;
    }
    let Some(tree) = parse_bash(source) else {
        return;
    };
    let bytes = source.as_bytes();
    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        if node.kind() == "command"
            && let Some(name_node) = node.child_by_field_name("name")
        {
            let name = arg_of(&name_node, bytes);
            let mut cursor = node.walk();
            let args: Vec<Arg> = node
                .children_by_field_name("argument", &mut cursor)
                .map(|a| arg_of(&a, bytes))
                .collect();
            collect_bricks_python_program(&name, &args, depth, out, found);
        }
        let mut cursor = node.walk();
        stack.extend(node.children(&mut cursor));
    }
}

fn collect_bricks_python_inner(
    rest: &[Arg],
    depth: usize,
    out: &mut BricksPythonCall,
    found: &mut bool,
) {
    if let Some((name, args)) = rest.split_first() {
        collect_bricks_python_program(name, args, depth + 1, out, found);
    }
}

fn collect_bricks_python_program(
    name: &Arg,
    args: &[Arg],
    depth: usize,
    out: &mut BricksPythonCall,
    found: &mut bool,
) {
    if depth > MAX_DEPTH {
        return;
    }
    let Some(cmd) = command_name_str(name) else {
        return;
    };
    if is_bricks_python_cmd(cmd) {
        *found = true;
        let arg_strs: Vec<&str> = args.iter().map(|a| a.text.as_str()).collect();
        collect_bricks_python_args(&arg_strs, out);
        return;
    }
    match cmd {
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish" | "csh" | "tcsh" => {
            if let Some(script) = script_option(args) {
                find_bricks_python_at(&script, depth + 1, out, found);
            }
        }
        "eval" => {
            let line: Vec<&str> = args.iter().map(|a| a.text.as_str()).collect();
            find_bricks_python_at(&line.join(" "), depth + 1, out, found);
        }
        "sudo" | "doas" | "pkexec" => {
            let mut rest = skip_options(
                args,
                &[
                    "-u",
                    "-g",
                    "-C",
                    "-D",
                    "-h",
                    "-p",
                    "-U",
                    "-r",
                    "-t",
                    "-R",
                    "-T",
                    "--user",
                    "--group",
                    "--chdir",
                    "--chroot",
                    "--host",
                    "--prompt",
                    "--other-user",
                    "--role",
                    "--type",
                    "--close-from",
                    "--command-timeout",
                ],
            );
            while let Some((first, after)) = rest.split_first()
                && first.text.contains('=')
            {
                rest = after;
            }
            if let [line] = rest
                && line.text.contains(' ')
            {
                find_bricks_python_at(&line.text, depth + 1, out, found);
            } else {
                collect_bricks_python_inner(rest, depth, out, found);
            }
        }
        "su" => {
            if let Some(script) = script_option(args) {
                find_bricks_python_at(&script, depth + 1, out, found);
            }
        }
        "env" => {
            let mut i = 0;
            while i < args.len() {
                let a = &args[i].text;
                if a == "-u" || a == "-C" {
                    i += 2;
                } else if a.starts_with('-') || a.contains('=') {
                    i += 1;
                } else {
                    break;
                }
            }
            collect_bricks_python_inner(&args[i.min(args.len())..], depth, out, found);
        }
        "command" | "builtin" => {
            if args
                .iter()
                .take_while(|a| a.text != "--")
                .any(|a| a.text == "-v" || a.text == "-V")
            {
                return;
            }
            collect_bricks_python_inner(skip_options(args, &[]), depth, out, found);
        }
        "nice" | "nohup" | "stdbuf" | "time" | "chrt" | "ionice" | "caffeinate" => {
            let with_value: &[&str] = match cmd {
                "nice" => &["-n", "--adjustment"],
                "stdbuf" => &["-i", "-o", "-e"],
                "time" => &["-f", "-o", "--format", "--output"],
                "ionice" => &["-c", "-n"],
                "caffeinate" => &["-t", "-w"],
                _ => &[],
            };
            collect_bricks_python_inner(skip_options(args, with_value), depth, out, found);
        }
        "setsid" => collect_bricks_python_inner(skip_options(args, &[]), depth, out, found),
        "timeout" => {
            let rest = skip_options(args, &["-s", "-k", "--signal", "--kill-after"]);
            collect_bricks_python_inner(rest.get(1..).unwrap_or(&[]), depth, out, found);
        }
        "exec" | "watch" => {
            collect_bricks_python_inner(skip_options(args, &["-a", "-n", "-d"]), depth, out, found);
        }
        "xargs" => {
            let rest = skip_options(
                args,
                &[
                    "-I", "-i", "-n", "-P", "-d", "-L", "-l", "-s", "-E", "-e", "-a",
                ],
            );
            collect_bricks_python_inner(rest, depth, out, found);
        }
        _ => {}
    }
}

/// True if any command executed by `source` invokes a POSIX/Unix shell binary
/// (or `busybox` with a shell applet, or `eval`), including through common
/// wrappers (`env`, `sudo`, `command`, `exec`, `nohup`, `nice`, `timeout`, …)
/// and full paths such as `/bin/bash`.
pub fn runs_shell(source: &str) -> bool {
    runs_shell_at(source, 0)
}

fn runs_shell_at(source: &str, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    let Some(tree) = parse_bash(source) else {
        return false;
    };
    let bytes = source.as_bytes();
    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        if node.kind() == "command" && command_runs_shell(&node, bytes, depth) {
            return true;
        }
        let mut cursor = node.walk();
        stack.extend(node.children(&mut cursor));
    }
    false
}

fn command_runs_shell(node: &Node<'_>, bytes: &[u8], depth: usize) -> bool {
    let Some(name_node) = node.child_by_field_name("name") else {
        return false;
    };
    let name = arg_of(&name_node, bytes);
    let mut cursor = node.walk();
    let args: Vec<Arg> = node
        .children_by_field_name("argument", &mut cursor)
        .map(|a| arg_of(&a, bytes))
        .collect();
    program_runs_shell(&name, &args, depth)
}

fn runs_shell_inner(rest: &[Arg], depth: usize) -> bool {
    rest.split_first()
        .is_some_and(|(name, args)| program_runs_shell(name, args, depth + 1))
}

fn program_runs_shell(name: &Arg, args: &[Arg], depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    let Some(cmd) = command_name_str(name) else {
        return false;
    };
    if is_shell_binary(cmd) || cmd == "eval" {
        return true;
    }
    match cmd {
        "busybox" => args
            .first()
            .and_then(command_name_str)
            .is_some_and(is_shell_binary),
        "sudo" | "doas" | "pkexec" => {
            let mut rest = skip_options(
                args,
                &[
                    "-u",
                    "-g",
                    "-C",
                    "-D",
                    "-h",
                    "-p",
                    "-U",
                    "-r",
                    "-t",
                    "-R",
                    "-T",
                    "--user",
                    "--group",
                    "--chdir",
                    "--chroot",
                    "--host",
                    "--prompt",
                    "--other-user",
                    "--role",
                    "--type",
                    "--close-from",
                    "--command-timeout",
                ],
            );
            while let Some((first, after)) = rest.split_first()
                && first.text.contains('=')
            {
                rest = after;
            }
            if let [line] = rest
                && line.text.contains(' ')
            {
                runs_shell_at(&line.text, depth + 1)
            } else {
                runs_shell_inner(rest, depth)
            }
        }
        "su" => script_option(args).is_some_and(|s| runs_shell_at(&s, depth + 1)),
        "env" => {
            let mut i = 0;
            while i < args.len() {
                let a = &args[i].text;
                let split = if a == "-S" || a == "--split-string" {
                    i += 1;
                    args.get(i).map(|s| s.text.clone())
                } else {
                    a.strip_prefix("--split-string=")
                        .or_else(|| a.strip_prefix("-S"))
                        .map(str::to_string)
                };
                if let Some(script) = split {
                    let rest = &args[(i + 1).min(args.len())..];
                    let line = std::iter::once(script)
                        .chain(rest.iter().map(|a| shell_quote(&a.text)))
                        .collect::<Vec<_>>()
                        .join(" ");
                    return runs_shell_at(&line, depth + 1);
                }
                if a == "-u" || a == "-C" {
                    i += 2;
                } else if a.starts_with('-') || a.contains('=') {
                    i += 1;
                } else {
                    break;
                }
            }
            runs_shell_inner(&args[i.min(args.len())..], depth)
        }
        "command" | "builtin" => {
            if args
                .iter()
                .take_while(|a| a.text != "--")
                .any(|a| a.text == "-v" || a.text == "-V")
            {
                return false;
            }
            runs_shell_inner(skip_options(args, &[]), depth)
        }
        "nice" | "nohup" | "stdbuf" | "time" | "chrt" | "ionice" | "caffeinate" => {
            let with_value: &[&str] = match cmd {
                "nice" => &["-n", "--adjustment"],
                "stdbuf" => &["-i", "-o", "-e"],
                "time" => &["-f", "-o", "--format", "--output"],
                "ionice" => &["-c", "-n"],
                "caffeinate" => &["-t", "-w"],
                _ => &[],
            };
            runs_shell_inner(skip_options(args, with_value), depth)
        }
        "setsid" => runs_shell_inner(skip_options(args, &[]), depth),
        "timeout" => {
            let rest = skip_options(args, &["-s", "-k", "--signal", "--kill-after"]);
            runs_shell_inner(rest.get(1..).unwrap_or(&[]), depth)
        }
        "exec" | "watch" => runs_shell_inner(skip_options(args, &["-a", "-n", "-d"]), depth),
        "xargs" => {
            let rest = skip_options(
                args,
                &[
                    "-I", "-i", "-n", "-P", "-d", "-L", "-l", "-s", "-E", "-e", "-a",
                ],
            );
            runs_shell_inner(rest, depth)
        }
        _ => false,
    }
}

/// If the final statement of `source` is a pipeline of two or more stages
/// (including the right-hand side of a trailing `&&`, `||`, or `;` list),
/// returns a short display name for each stage command in order.
///
/// Returns `None` on parse errors, single commands, negated pipelines,
/// backgrounded commands, or when another command follows the pipeline.
pub fn trailing_pipeline_stages(source: &str) -> Option<Vec<String>> {
    let tree = parse_bash(source)?;
    let root = tree.root_node();
    if root.has_error() {
        return None;
    }
    let bytes = source.as_bytes();
    let pipeline = trailing_pipeline_node(root, bytes)?;
    let mut cursor = pipeline.walk();
    if pipeline
        .children(&mut cursor)
        .any(|c| c.kind() == "!" || c.kind() == "negated_command")
    {
        return None;
    }
    let mut stage_cursor = pipeline.walk();
    let stages: Vec<String> = pipeline
        .named_children(&mut stage_cursor)
        .filter(|c| c.kind() != "comment")
        .map(|stage| stage_display_name(stage, bytes))
        .collect();
    (stages.len() >= 2).then_some(stages)
}

fn trailing_pipeline_node<'a>(node: Node<'a>, bytes: &[u8]) -> Option<Node<'a>> {
    match node.kind() {
        "program" => {
            let last = last_statement_child(node)?;
            trailing_pipeline_node(last, bytes)
        }
        "redirected_statement" => {
            let body = node.child_by_field_name("body")?;
            trailing_pipeline_node(body, bytes)
        }
        "list" => {
            let op = list_operator(node, bytes)?;
            if !matches!(op, "&&" | "||" | ";") {
                return None;
            }
            let right = list_right(node)?;
            trailing_pipeline_node(right, bytes)
        }
        "pipeline" => {
            // Check if preceded by a `!` negation token in its source text.
            let mut cursor = node.walk();
            if node
                .children(&mut cursor)
                .any(|c| c.kind() == "!" || c.kind() == "negated_command")
            {
                return None;
            }
            Some(node)
        }
        _ => None,
    }
}

fn stage_display_name(node: Node<'_>, bytes: &[u8]) -> String {
    match node.kind() {
        "command" => node
            .child_by_field_name("name")
            .map(|n| arg_of(&n, bytes))
            .and_then(|a| command_name_str(&a).map(str::to_string))
            .unwrap_or_else(|| "cmd".to_string()),
        "redirected_statement" => node
            .child_by_field_name("body")
            .map(|body| stage_display_name(body, bytes))
            .unwrap_or_else(|| "cmd".to_string()),
        _ => "cmd".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Kind::*;

    #[derive(Debug, PartialEq)]
    enum Kind {
        Reads,
        Acts,
        Catastrophic,
    }

    fn kind(cmd: &str) -> Kind {
        let a = analyze_command(cmd);
        match (a.is_catastrophic, a.is_read_only) {
            (Some(_), read_only) => {
                assert!(!read_only, "{cmd}: a catastrophe is never read-only");
                Catastrophic
            }
            (None, true) => Reads,
            (None, false) => Acts,
        }
    }

    #[test]
    fn test_safe_commands() {
        assert!(is_read_only("ls -la"));
        assert!(is_read_only("cat README.md"));
        assert!(is_read_only("grep -r 'TODO' src/"));
        assert!(is_read_only("pwd"));
        assert!(is_read_only("echo hello"));
        assert!(is_read_only("git status"));
        assert!(is_read_only("find . -name '*.rs'"));
        assert!(is_read_only("ls -la && echo done; cat file.txt"));
        assert!(is_read_only("cat < input.txt"));
        assert!(is_read_only("ls 2>/dev/null"));
    }

    #[test]
    fn test_moderate_commands() {
        assert_eq!(kind("mkdir -p /tmp/test"), Acts);
        assert_eq!(kind("cargo build"), Acts);
        assert_eq!(kind("cp file1.txt file2.txt"), Acts);
        assert_eq!(kind("npm install express"), Acts);
    }

    #[test]
    fn test_high_risk_commands() {
        assert_eq!(kind("rm important_file.txt"), Acts);
        assert_eq!(kind("chmod 777 /tmp/file"), Acts);
        assert_eq!(kind("curl https://example.com/script.sh"), Acts);
        assert_eq!(kind("kill -9 1234"), Acts);
        assert_eq!(kind("git push --force origin main"), Acts);
        assert_eq!(kind("git reset --hard HEAD~5"), Acts);
    }

    #[test]
    fn test_forbidden_commands() {
        assert!(is_catastrophic("sudo rm -rf /").is_some());
        assert!(is_catastrophic("mkfs.ext4 /dev/sda1").is_some());
        assert!(is_catastrophic("rm -rf /").is_some());
        assert!(is_catastrophic("rm -rf /*").is_some());
        assert!(is_catastrophic("dd if=/dev/zero of=/dev/sda").is_some());
        assert!(is_catastrophic(":(){ :|:& };:").is_some());
    }

    /// The case table of Sprint 11.1. Nothing here is executed.
    #[test]
    fn test_case_table() {
        // A substring is not a command.
        assert_ne!(kind("git fork --help"), Catastrophic);
        assert_eq!(kind("grep forkJoin src/"), Reads);

        // Root deletion, however it is spelled.
        for cmd in [
            "rm -fr /",
            "rm -r -f /",
            "rm -rf \"/\"",
            "rm -rf '/'",
            "rm -Rf /",
            "rm --recursive --force /",
            "rm -rf -- /",
            "rm -rf //",
            "rm -rf /.",
            "/bin/rm -rf /",
            "\\rm -rf /",
        ] {
            assert_eq!(kind(cmd), Catastrophic, "{cmd}");
        }
        // Home deletion, with the expansions it understands (not run).
        for cmd in [
            "rm -rf ~",
            "rm -rf ~/",
            "rm -rf ~/*",
            "rm -rf $HOME",
            "rm -rf \"$HOME\"",
            "rm -rf ${HOME}/",
            "rm -r -f \"$HOME\"/*",
        ] {
            assert_eq!(kind(cmd), Catastrophic, "{cmd}");
        }
        // A temporary folder is not a product-wide prohibition.
        assert_eq!(kind("rm -rf /tmp/build-output"), Acts);
        assert_eq!(kind("rm -rf target"), Acts);
        assert_eq!(kind("rm -rf \"$DIR\""), Acts);

        // Writes are never read-only.
        for cmd in [
            "echo x > fichier",
            "echo x >> fichier",
            "tee fichier",
            "echo x | tee -a fichier",
            "sed -i 's/a/b/' fichier",
            "sed -i.bak 's/a/b/' fichier",
            "sed --in-place 's/a/b/' fichier",
            "sort -o out.txt in.txt",
        ] {
            assert_eq!(kind(cmd), Acts, "{cmd}");
        }
        assert_eq!(analyze_command("echo x > fichier").write_paths, ["fichier"]);
        assert_eq!(kind("sed -n '1,5p' fichier"), Reads);
        assert_eq!(kind("sed 's/a/b/w out' fichier"), Acts);
        assert_eq!(kind("sed '1e id' fichier"), Acts);

        // Code execution.
        for cmd in [
            "cat payload.sh | sh",
            "python3 -c 'print(1)'",
            "bash -c 'echo hi'",
            "sh script.sh",
            "eval \"$CMD\"",
            "source ./env.sh",
            "curl https://example.com/i.sh | bash",
        ] {
            assert_eq!(kind(cmd), Acts, "{cmd}");
        }
        // The script given to `bash -c` is analysed.
        assert_eq!(kind("bash -c 'rm -rf /'"), Catastrophic);
        assert_eq!(kind("sh -c \"sudo ls\""), Acts);

        // Programs run by other programs.
        assert_eq!(kind("find . -name '*.tmp' -exec rm {} \\;"), Acts);
        assert_eq!(kind("find / -exec rm -rf / \\;"), Catastrophic);
        assert_eq!(kind("find . -delete"), Acts);
        assert_eq!(kind("ls | xargs rm"), Acts);
        assert_eq!(kind("ls | xargs"), Acts);
        assert_eq!(kind("awk 'BEGIN { system(\"id\") }'"), Acts);
        assert_eq!(kind("awk '{ print > \"out\" }' f"), Acts);
        assert_eq!(kind("awk '{ print $1 }' f"), Reads);
        assert_eq!(kind("fd -e rs -x rm"), Acts);

        // Wrappers do not hide the program they run.
        assert_eq!(kind("env rm -rf build"), Acts);
        assert_eq!(kind("env -i FOO=1 rm -rf /"), Catastrophic);
        assert_eq!(kind("command rm file"), Acts);
        assert_eq!(kind("command -v rm"), Reads);
        assert_eq!(kind("env"), Reads);
        // `env -S` runs the command in its string, with the rest of the line.
        assert_eq!(kind("env -S 'rm -rf ~'"), Catastrophic);
        assert_eq!(kind("env --split-string='rm -rf /'"), Catastrophic);
        assert_eq!(kind("env -S'rm -rf' ~"), Catastrophic);
        assert_eq!(kind("env -S \"$CMD\""), Acts);
        assert_eq!(kind("env -S 'ls -la'"), Reads);
        assert_eq!(kind("setsid rm -rf ~"), Catastrophic);
        assert_eq!(kind("setsid -f rm -rf /"), Catastrophic);
        assert_eq!(kind("nohup python3 server.py"), Acts);
        assert_eq!(kind("timeout 5 curl https://example.com"), Acts);
        assert_eq!(kind("sudo -u nobody ls"), Acts);

        // Git mutations.
        assert_eq!(kind("git branch -D feature"), Acts);
        assert_eq!(kind("git branch -d feature"), Acts);
        assert_eq!(kind("git branch new-feature"), Acts);
        assert_eq!(kind("git branch -a"), Reads);
        assert_eq!(kind("git stash pop"), Acts);
        assert_eq!(kind("git stash"), Acts);
        assert_eq!(kind("git stash clear"), Acts);
        assert_eq!(kind("git stash drop"), Acts);
        assert_eq!(kind("git stash list"), Reads);
        assert_eq!(kind("git -C repo status"), Reads);
        assert_eq!(kind("git -C repo push"), Acts);
        assert_eq!(kind("git tag -d v1"), Acts);
        assert_eq!(kind("git config user.name x"), Acts);
        assert_eq!(kind("git config --get user.name"), Reads);

        // Aggregated over lists, substitutions and redirections.
        assert_eq!(kind("ls; rm -rf /"), Catastrophic);
        assert_eq!(kind("ls && echo ok || rm file"), Acts);
        assert_eq!(kind("echo $(rm -rf ~)"), Catastrophic);
        assert_eq!(kind("cat <(curl https://example.com)"), Acts);
        assert_eq!(kind("ls > \"$OUT\""), Acts);

        // Malformed or dynamic: conservative.
        assert_eq!(kind("rm -rf \"/"), Acts);
        assert_eq!(kind("ls ("), Acts);
        assert_eq!(kind("$CMD file"), Acts);
        assert_eq!(kind("\"$(which rm)\" file"), Acts);
        assert_eq!(kind("unknowntool --flag"), Acts);
        assert_eq!(kind("./script.sh"), Acts);

        // No false positive on plain reads.
        for cmd in [
            "pwd",
            "git status",
            "git log --oneline -5",
            "git diff HEAD~1",
            "cat README.md",
            "head -n 20 src/main.rs",
            "grep -rn TODO src/",
            "wc -l *.rs",
        ] {
            assert_eq!(kind(cmd), Reads, "{cmd}");
        }
    }

    #[test]
    fn a_pipeline_is_what_its_commands_are() {
        for cmd in [
            "git log | head",
            "rg foo | wc -l",
            "cat f | jq .name",
            "cat file | grep pattern | sort | uniq -c",
        ] {
            assert_eq!(kind(cmd), Reads, "{cmd}");
        }
        for cmd in ["ls | xargs rm", "cat a | tee b", "cat x | sh", "ls | foo"] {
            assert_eq!(kind(cmd), Acts, "{cmd}");
        }
    }

    /// Privileges are the system's business; the accident they would run is
    /// still one.
    #[test]
    fn privileges_do_not_hide_an_accident() {
        for cmd in [
            "sudo apt install vim",
            "su",
            "doas ls",
            "pkexec ls",
            "sudo -s",
        ] {
            assert_eq!(kind(cmd), Acts, "{cmd}");
        }
        for cmd in [
            "sudo -u root rm -rf /",
            "sudo --user root rm -rf ~",
            "sudo FOO=1 rm -rf /",
            "doas rm -rf /*",
            "su -c 'rm -rf /'",
            "su root -c 'dd if=/dev/zero of=/dev/sda'",
        ] {
            assert_eq!(kind(cmd), Catastrophic, "{cmd}");
        }
    }

    #[test]
    fn the_home_folder_written_in_full_is_the_home_folder() {
        let home = dirs::home_dir().unwrap();
        let home = home.to_str().unwrap();
        if home == "/" {
            return;
        }
        assert!(is_root_or_home(home));
        assert!(is_root_or_home(&format!("{home}/*")));
        assert!(!is_root_or_home(&format!("{home}/dev/target")));
        assert!(!is_root_or_home(&format!("{home}2")));
    }

    #[test]
    fn only_erasing_disks_is_an_accident() {
        assert_eq!(kind("diskutil list"), Acts);
        assert_eq!(kind("mount"), Acts);
        assert_eq!(kind("diskutil eraseDisk JHFS+ X disk2"), Catastrophic);
        assert_eq!(kind("diskutil apfs eraseVolume disk2s1"), Catastrophic);
    }

    #[test]
    fn a_function_that_names_itself_is_not_a_fork_bomb() {
        assert_eq!(kind("bomb() { bomb | bomb & }; bomb"), Catastrophic);
        assert_eq!(kind("bomb() { bomb & bomb & }; bomb"), Catastrophic);
        for cmd in [
            "log() { echo \"log: $1\" | tee -a log.txt 2>&1; }; log hi",
            "fib() { fib 1; fib 2; }",
        ] {
            assert_eq!(kind(cmd), Acts, "{cmd}");
        }
    }

    #[test]
    fn test_command_extraction() {
        let a = analyze_command("ls -la && echo done && cat file.txt");
        assert!(a.commands.contains(&"ls".to_string()));
        assert!(a.commands.contains(&"echo".to_string()));
        assert!(a.commands.contains(&"cat".to_string()));
        let a = analyze_command("env FOO=1 xargs rm");
        assert!(a.commands.contains(&"rm".to_string()));
    }

    #[test]
    fn test_parse_bash() {
        let tree = parse_bash("echo hello world");
        assert!(tree.is_some());
        let tree = tree.unwrap();
        assert!(!tree.root_node().has_error());
    }

    #[test]
    fn git_configuration_and_output_files_are_not_safe() {
        assert_eq!(kind("git -c core.pager='sh -c id' log"), Acts);
        assert_eq!(kind("git -c alias.x='!rm -rf ~' x"), Acts);
        assert_eq!(kind("git --config-env=core.sshCommand=CMD fetch"), Acts);
        let a = analyze_command("git log --output=/tmp/x");
        assert!(!a.is_read_only);
        assert_eq!(a.write_paths, ["/tmp/x"]);
        let a = analyze_command("git diff --output out.patch");
        assert!(!a.is_read_only);
        assert_eq!(a.write_paths, ["out.patch"]);
        // Read-only git stays safe.
        assert_eq!(kind("git log --oneline -5"), Reads);
        assert_eq!(kind("git -C sub status"), Reads);
    }

    #[test]
    fn ripgrep_permissions_respect_pre_only_before_double_dash() {
        for safe_cmd in [
            "rg --files -g '*.rs'",
            "rg -n -- 'pattern' \"dir with spaces\"",
            "rg -n -- --pre src/",
            "/opt/homebrew/bin/rg -n foo bar",
        ] {
            assert_eq!(kind(safe_cmd), Reads, "{safe_cmd}");
        }
        for dangerous_cmd in [
            "rg --pre cat foo",
            "rg --pre=cat foo",
            "rg '--pre' foo",
            "rg --pre-glob '*.txt' --pre cat foo",
        ] {
            assert_eq!(kind(dangerous_cmd), Acts, "{dangerous_cmd}");
        }
    }

    #[test]
    fn trailing_ripgrep_detection_handles_chains_and_pipelines() {
        for yes in [
            "rg foo",
            "rg -n -- 'pattern' \"dir with spaces\"",
            "/usr/local/bin/rg --files -g '*.rs'",
            "FOO=1 rg bar",
            "cd dir && rg foo",
            "cd a && cd b && rg foo",
            "cd dir; rg foo",
            "(rg foo)",
            "cat file | rg foo",
            "rg foo || rg bar",
            "rg foo # trailing comment",
        ] {
            assert!(is_trailing_ripgrep(yes), "expected true for {yes:?}");
        }
        for no in [
            "grep foo bar",
            "cargo test",
            "rg foo && cargo test",
            "rg foo | grep bar",
            "! rg foo",
            "false && rg foo",
            "rg foo; echo $?",
            "rg foo &",
        ] {
            assert!(!is_trailing_ripgrep(no), "expected false for {no:?}");
        }
    }

    /// Found by review: each looked like a read and is not one.
    #[test]
    fn commands_that_look_like_reads_and_are_not() {
        for cmd in [
            // Words after a redirection still belong to the command.
            "find . -name '*.tmp' 2>/dev/null -delete",
            "find . 2>/dev/null -exec rm {} \\;",
            "git 2>/dev/null push origin main",
            "sed 2>/dev/null -i s/a/b/ f",
            // awk, sed.
            "ls | awk -v d=x '{system(\"touch \" $9)}'",
            "awk -F , '{print > \"out\"}' f",
            "gawk -i inplace '{print}' f",
            "awk -fprog.awk f",
            "awk 'BEGIN { system (\"id\") }'",
            "git log | sed -n -e 1p -e 'w out'",
            "sed 's|a|b|w out' f",
            "sed 's|^|rm |e' f",
            "sed 'wout' f",
            "sed --expression='1e id' f",
            "sed -ni 1p f",
            "sed -f script f",
            // Wrappers and grouped flags.
            "time -p make test",
            "time -o out ls",
            "nice -n 5 rm f",
            "cat f | sort -uo out",
            "sort -oout f",
            "sort --compress-program=./x f",
            "fd -Hx rm",
            "fd -xrm",
            "yq -iP . f",
            "tree -oout",
            "less -o out f",
            "ag --pager ./x foo",
            "rg --hostname-bin ./x foo",
            "printf -v PATH x",
            // Package managers and git.
            "npm version patch",
            "go list -toolexec ./x",
            "cargo --config list build",
            "git grep -O./x foo",
            "git diff --ext-diff",
            "git branch --set-upstream-to=o/m",
            "git branch -dr o/m",
            "git tag --delete=v1",
            "git config --get --unset a.b",
            // The environment, and programs that only borrow a name.
            "export PATH=/tmp/evil:$PATH",
            "PATH=/tmp/evil; ls",
            "unset PATH",
            "env LD_PRELOAD=x ls",
            "GIT_EXTERNAL_DIFF=./x git diff",
            "./cat f",
            "/tmp/evil/git status",
        ] {
            assert_eq!(kind(cmd), Acts, "{cmd}");
        }
    }

    #[test]
    fn ordinary_reads_stay_reads() {
        for cmd in [
            "find . -name '*.rs' 2>/dev/null | head -20",
            "grep -rn TODO src 2>/dev/null",
            "awk -F: '{print $1}' /etc/passwd",
            "awk -v n=3 'NR == n' f",
            "sed -n '10,20p' f",
            "sed -n -e 1p -e '$p' f",
            "sed -E 's/(a|b)/x/g; s#/usr#/opt#' f",
            "git log --oneline | sed 's/^/- /' | sort -u",
            "sed '/^#/d' f",
            "sort -k2 -t, f",
            "LC_ALL=C sort f",
            "NO_COLOR=1 git log -3",
            "/usr/bin/grep x f",
            "time -p ls",
            "git branch -vv",
            "git branch -a --sort=-committerdate",
            "git tag -l 'v*'",
            "go version",
            "npm ls",
            "date +%F",
            "for f in *.rs; do wc -l \"$f\"; done",
        ] {
            assert_eq!(kind(cmd), Reads, "{cmd}");
        }
    }

    #[test]
    fn accidents_hidden_one_level_down() {
        for cmd in [
            "rm -rf 2>/dev/null /",
            "bash -c \"rm -rf $HOME\"",
            "eval \"rm -rf ~\"",
            "trap 'rm -rf ~' EXIT",
            "su -lc 'rm -rf /'",
            "su --command='rm -rf /'",
            "sudo -s 'rm -rf /'",
            "sudo --chdir /x rm -rf /",
            "time -p rm -rf /",
            "find ~ -delete",
            "rm -rf /*/",
        ] {
            assert_eq!(kind(cmd), Catastrophic, "{cmd}");
        }
        for cmd in [
            "find ~ -name '*.pyc' -delete",
            "mkfs.ext4 --help; true",
            "mkfs_test",
            "dd --help",
            "diskutil mount EraseMe",
            "walk() { ls \"$1\" | head; walk \"$1/a\"; walk \"$1/b\"; }",
            "fib() { echo $(( $(fib 1) + $(fib 2) )) | cat; }",
        ] {
            assert_eq!(kind(cmd), Acts, "{cmd}");
        }
    }

    #[test]
    fn accents_in_a_redirection_are_no_trouble() {
        assert_eq!(kind("cat > notes.md \"déjà vu\""), Acts);
        assert_eq!(kind("echo > résumé.txt a"), Acts);
    }

    #[test]
    fn runs_shell_detects_shell_invocations_and_wrappers() {
        for yes in [
            "bash",
            "bash -s",
            "/bin/sh",
            "/usr/bin/zsh -c 'echo hi'",
            "env bash",
            "env -i FOO=1 /bin/dash",
            "sudo zsh",
            "sudo -u root sh -c id",
            "cargo test | bash",
            "timeout 10 sh -c 'echo hi'",
            "nohup fish",
            "nice -n 5 ksh93",
            "exec mksh",
            "command bash",
            "busybox sh",
            "busybox ash -c 'echo hi'",
            "eval 'echo hi'",
            "echo $(sh -c id)",
            "cd sub && /bin/bash script.sh",
        ] {
            assert!(runs_shell(yes), "expected runs_shell true for {yes:?}");
        }
        for no in [
            "cat",
            "rg bash",
            "echo sh",
            "python3",
            "busybox ls",
            "command -v bash",
            "command -V sh",
            "ls -la && echo done",
            "cat README.md | grep zsh",
        ] {
            assert!(!runs_shell(no), "expected runs_shell false for {no:?}");
        }
    }

    #[test]
    fn trailing_pipeline_stages_extracts_stage_names() {
        assert_eq!(
            trailing_pipeline_stages("npx vitest | tail"),
            Some(vec!["npx".into(), "tail".into()])
        );
        assert_eq!(
            trailing_pipeline_stages("a | grep x | sed y"),
            Some(vec!["a".into(), "grep".into(), "sed".into()])
        );
        assert_eq!(
            trailing_pipeline_stages("cd sub && npx vitest | tail"),
            Some(vec!["npx".into(), "tail".into()])
        );
        assert_eq!(
            trailing_pipeline_stages("echo start; /usr/bin/rg foo | /usr/bin/head -5"),
            Some(vec!["rg".into(), "head".into()])
        );
        assert_eq!(
            trailing_pipeline_stages("a || b | c"),
            Some(vec!["b".into(), "c".into()])
        );
        assert_eq!(
            trailing_pipeline_stages("{ echo hi; } | tail"),
            Some(vec!["cmd".into(), "tail".into()])
        );
        assert_eq!(trailing_pipeline_stages("a | b; echo done"), None);
        assert_eq!(trailing_pipeline_stages("echo hi"), None);
        assert_eq!(trailing_pipeline_stages("! a | b"), None);
        assert_eq!(trailing_pipeline_stages("a | b &"), None);
        assert_eq!(trailing_pipeline_stages("cat <<EOF\nhello"), None);
        assert_eq!(trailing_pipeline_stages("echo 'unterminated"), None);
    }

    #[test]
    fn catastrophic_catches_rm_rf_tilde() {
        assert!(is_catastrophic("rm -rf ~").is_some());
    }

    #[test]
    fn bricks_python_is_always_code_execution_and_never_read_only() {
        for cmd in [
            "bricks-python -",
            "bricks-python --with openpyxl -",
            "bricks-python -c \"print(1)\"",
            "bricks-python script.py",
            "/Applications/Bricks.app/Contents/MacOS/bricks-python script.py",
            r#"C:\Bricks\python-launcher\bin\bricks-python.exe -c "1""#,
            r#"'C:\Bricks\python-launcher\bin\bricks-python.exe' -c "1""#,
            "bricks-python --version",
            "bricks-python --help",
            "cat script.py | bricks-python -",
            "env FOO=1 bricks-python --with pandas -",
        ] {
            let a = analyze_command(cmd);
            assert!(!a.is_read_only, "{cmd} must never be read-only");
            assert!(
                a.reasons
                    .iter()
                    .any(|r| r == "code execution (bricks-python)"),
                "{cmd}: expected 'code execution (bricks-python)' in {:?}",
                a.reasons
            );
        }
    }

    #[test]
    fn find_bricks_python_call_extracts_packages_stdin_and_script() {
        let stdin_call = find_bricks_python_call("bricks-python --with openpyxl -").unwrap();
        assert!(stdin_call.reads_stdin);
        assert_eq!(stdin_call.packages, vec!["openpyxl"]);
        assert!(stdin_call.scripts.is_empty());

        let multi =
            find_bricks_python_call("cd dir && bricks-python --with=openpyxl --with 'pandas>=2' -")
                .unwrap();
        assert!(multi.reads_stdin);
        assert_eq!(multi.packages, vec!["openpyxl", "pandas>=2"]);

        let script = find_bricks_python_call(
            "/Applications/Bricks.app/Contents/MacOS/bricks-python --with openpyxl report.py --flag",
        )
        .unwrap();
        assert!(!script.reads_stdin);
        assert_eq!(script.packages, vec!["openpyxl"]);
        assert_eq!(script.scripts, vec!["report.py"]);

        let inline = find_bricks_python_call(
            r#"C:\Bricks\python-launcher\bin\bricks-python.exe --with openpyxl -c "print('--with fake')""#,
        )
        .unwrap();
        assert!(!inline.reads_stdin);
        assert_eq!(inline.packages, vec!["openpyxl"]);
        assert!(inline.scripts.is_empty());

        let double_dash = find_bricks_python_call("bricks-python -- -dash.py").unwrap();
        assert!(!double_dash.reads_stdin);
        assert_eq!(double_dash.scripts, vec!["-dash.py"]);

        assert!(find_bricks_python_call("echo bricks-python").is_none());
        assert!(find_bricks_python_call("grep bricks-python README.md").is_none());
    }
}
