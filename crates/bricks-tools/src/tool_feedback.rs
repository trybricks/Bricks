//! Model-facing failure text.
//!
//! Every message produced here is read by a language model — often a weak 7B
//! one — and is the *only* thing it has to work from when a call fails. The
//! audit measured this directly: two 7-8B models given the same bad `Read`
//! call recovered 6/12 times from Cersei's old `Invalid input: {serde error}`
//! and 12/12 times from a message that named the tool, echoed the arguments,
//! and included the schema. So these strings are load-bearing, not cosmetic.
//!
//! Three rules, in order:
//!
//! 1. **Name the tool.** With parallel tool calls in flight, a nameless
//!    `Invalid input: ...` cannot be attributed to a call, and the model
//!    retries the wrong one.
//! 2. **Echo what the model actually sent**, elided so a failed `Write` does
//!    not re-inject a whole file into the conversation.
//! 3. **Say what to send instead**, concretely — the parameter list, and where
//!    possible a corrected copy of the call itself.
//!
//! Size discipline is a correctness constraint here, not taste: this text
//! lands in history on every retry, and the runner's output compressor only
//! cuts outputs far larger than these messages. See [`MAX_MESSAGE_CHARS`].

use crate::{Tool, ToolResult};
use serde_json::Value;
use std::fmt::Display;

// ─── Budgets ─────────────────────────────────────────────────────────────────

/// Hard ceiling on any message this module produces (well below the
/// runner's output cap, which would otherwise be the only limit).
pub const MAX_MESSAGE_CHARS: usize = 1200;
/// Cap on the echoed raw text from a wire-level JSON failure.
const MAX_RAW_ECHO_CHARS: usize = 400;
/// Cap on any single string value inside the echo of what the model sent.
const MAX_STRING_VALUE_CHARS: usize = 200;
/// Cap on the serialized echo as a whole.
const MAX_ECHO_CHARS: usize = 420;
/// Include the verbatim JSON schema only when it is at most this long;
/// otherwise the Required/Optional table carries the information alone.
const MAX_SCHEMA_JSON_CHARS: usize = 600;
/// Cap on the underlying deserializer message.
const MAX_ERR_CHARS: usize = 240;
/// Cap on a rendered parameter table.
const MAX_PARAM_TABLE_CHARS: usize = 300;
/// Cap on an enumerated "available values" list.
const MAX_AVAILABLE_LIST_CHARS: usize = 600;
/// Strings longer than this are not reproduced in a suggested example call —
/// a truncated body copied back verbatim would corrupt the caller's data.
const MAX_EXAMPLE_STRING_CHARS: usize = 80;

// ─── Phase 1 wire markers ────────────────────────────────────────────────────

/// Key written by `bricks-provider`'s stream accumulator when the model's
/// tool-call arguments failed to parse as JSON on the wire. Its presence means
/// a serde "expected struct Input" message is meaningless — the JSON never
/// parsed at all — so we report the raw text instead.
pub const PARSE_ERROR_KEY: &str = "__parse_error";
/// Key carrying the original argument text that failed to parse.
pub const RAW_KEY: &str = "__raw";

/// True when `input` is the marker object the provider emits for arguments
/// that were malformed on the wire.
pub fn is_wire_parse_failure(input: &Value) -> bool {
    input.get(PARSE_ERROR_KEY).and_then(Value::as_str).is_some()
        && input.get(RAW_KEY).and_then(Value::as_str).is_some()
}

/// Metadata key set on [`ToolResult`] when a tool rejects its arguments due to
/// schema, shape, or validation errors before execution.
pub const VALIDATION_ERROR_METADATA_KEY: &str = "validation_error";

/// Mark a [`ToolResult`] as an argument validation error in structured metadata
/// (`metadata["validation_error"] = true`), preserving any existing metadata
/// object fields.
pub fn mark_validation_error(mut res: ToolResult) -> ToolResult {
    match &mut res.metadata {
        Some(Value::Object(map)) => {
            map.insert(VALIDATION_ERROR_METADATA_KEY.to_string(), Value::Bool(true));
        }
        slot => {
            let mut map = serde_json::Map::new();
            map.insert(VALIDATION_ERROR_METADATA_KEY.to_string(), Value::Bool(true));
            *slot = Some(Value::Object(map));
        }
    }
    res
}

/// Deterministically repair a malformed JSON object string (strips surrounding
/// Markdown fences, extracts the outermost balanced JSON object from surrounding
/// conversational prose if present, removes trailing commas before `}` or `]`
/// outside string literals, and balances unclosed quotes and missing closing
/// brackets/braces).
///
/// Returns `Some(Value::Object(_))` when repair succeeds, or `None` when the
/// text still cannot be parsed or is not a JSON object.
pub fn repair_raw_json(raw: &str) -> Option<Value> {
    let stripped = strip_markdown_fences(raw);
    if stripped.is_empty() {
        return None;
    }
    if let Ok(val) = serde_json::from_str::<Value>(stripped) {
        return match val {
            Value::Object(_) => Some(val),
            _ => None,
        };
    }

    let mut cursor = 0usize;
    while let Some(rel_start) = stripped[cursor..].find('{') {
        let start = cursor + rel_start;
        match extract_balanced_object(&stripped[start..]) {
            BalancedObject::Complete(end_rel) => {
                let candidate = &stripped[start..start + end_rel];
                if let Some(obj) = repair_object_slice(candidate) {
                    return Some(obj);
                }
                cursor = start + end_rel;
            }
            BalancedObject::Truncated { in_string } => {
                let mut candidate = &stripped[start..];
                if !in_string
                    && stripped[..start].contains("```")
                    && let Some(without_fence) = candidate.trim_end().strip_suffix("```")
                {
                    candidate = without_fence;
                }
                return repair_object_slice(candidate);
            }
        }
    }
    None
}

/// Attempt deterministic, lossless repair on a tool input before rejection:
///
/// 1. If `input` is a wire parse-failure marker (`__parse_error` + `__raw`),
///    try [`repair_raw_json`] on `__raw` and then apply recursive schema-driven
///    key repair and value coercion to the recovered object.
/// 2. Otherwise, recursively repair misspelled object keys (when unambiguous,
///    unused, and collision-free) and coerce mis-typed scalar/stringified
///    values according to `schema` across nested objects and array items.
///
/// Note: this runs in the agent dispatcher before tool execution. Direct calls
/// to [`Tool::execute`] / [`parse_input`] / [`reject_unknown_keys`] still
/// strictly reject undeclared keys (for example `path` on `Edit`) so invalid
/// direct calls teach the canonical parameter names.
///
/// Returns `Some(repaired)` only when at least one repair, coercion, or key
/// rename changed the input cleanly (or when a wire parse failure was
/// recovered); otherwise returns `None`.
pub fn repair_tool_input(schema: &Value, input: &Value) -> Option<Value> {
    if is_wire_parse_failure(input) {
        let raw = input.get(RAW_KEY).and_then(Value::as_str)?;
        let recovered = repair_raw_json(raw)?;
        return Some(repair_value_with_schema(schema, &recovered));
    }
    let repaired = repair_value_with_schema(schema, input);
    (repaired != *input).then_some(repaired)
}

// ─── Public API ──────────────────────────────────────────────────────────────

/// Deserialize a tool's `Input` struct, or produce a model-actionable failure.
///
/// Takes the input **by reference** on purpose: `serde_json::from_value`
/// consumes the `Value`, which is exactly why no existing call site could echo
/// what the model sent. `T::deserialize(&Value)` leaves it alive for the echo.
///
/// ```ignore
/// let input: Input = match tool_feedback::parse_input(self, &input) {
///     Ok(i) => i,
///     Err(e) => return e,
/// };
/// ```
pub fn strip_null_fields(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                if !v.is_null() {
                    out.insert(k.clone(), strip_null_fields(v));
                }
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(strip_null_fields).collect()),
        other => other.clone(),
    }
}

pub fn parse_input<T, S>(tool: &S, input: &Value) -> Result<T, ToolResult>
where
    T: serde::de::DeserializeOwned,
    S: Tool + ?Sized,
{
    match T::deserialize(input) {
        Ok(v) => Ok(v),
        Err(first_err) => {
            let stripped = strip_null_fields(input);
            if stripped != *input
                && let Ok(v) = T::deserialize(&stripped)
            {
                return Ok(v);
            }
            Err(invalid_input(tool, input, first_err))
        }
    }
}

/// Build the "your arguments were rejected" message for a tool that validated
/// its input by hand rather than through serde.
pub fn invalid_input<S: Tool + ?Sized>(tool: &S, sent: &Value, err: impl Display) -> ToolResult {
    mark_validation_error(ToolResult::error(invalid_input_message(
        tool.name(),
        &tool.input_schema(),
        sent,
        err,
    )))
}

/// [`invalid_input`] without the [`Tool`] indirection — for tests and for
/// callers that hold a name and schema but not the tool itself.
pub fn invalid_input_message(
    name: &str,
    schema: &Value,
    sent: &Value,
    err: impl Display,
) -> String {
    let (req, opt) = schema_params(schema);
    let known: Vec<String> = req
        .iter()
        .chain(opt.iter())
        .map(|(n, _)| n.clone())
        .collect();

    let mut head = String::new();
    let wire_failure = is_wire_parse_failure(sent);
    tracing::debug!(
        tool = name,
        kind = if wire_failure {
            "wire_parse"
        } else {
            "invalid_shape"
        },
        "tool input rejected"
    );
    let mut renames: Vec<(String, String)> = Vec::new();

    if wire_failure {
        // BRANCH A — the model's JSON never parsed. A serde type error about a
        // Rust struct it has never seen would be actively misleading here.
        let parse_err = sent
            .get(PARSE_ERROR_KEY)
            .and_then(Value::as_str)
            .unwrap_or("unknown parse error");
        let raw = sent.get(RAW_KEY).and_then(Value::as_str).unwrap_or("");
        head.push_str(&format!(
            "Tool '{name}' did not run: the arguments you sent were not valid JSON, so they could not be read at all.\n\n"
        ));
        head.push_str(&format!(
            "JSON parse error: {}\n",
            truncate(parse_err, MAX_ERR_CHARS)
        ));
        head.push_str(&format!(
            "This is the exact text you sent:\n{}\n\n",
            truncate(raw, MAX_RAW_ECHO_CHARS)
        ));
    } else {
        // BRANCH B — well-formed JSON, wrong shape.
        head.push_str(&format!(
            "Tool '{name}' rejected your arguments: {}\n\n",
            truncate(&err.to_string(), MAX_ERR_CHARS)
        ));
        head.push_str(&format!("You sent: {}\n", echo(sent)));

        let misses = near_misses(sent, &known);
        for (sent_key, matched) in &misses {
            match matched {
                Some(param) => {
                    head.push_str(&format!(
                        "You used '{sent_key}', but this tool's parameter is named '{param}'. Rename it.\n"
                    ));
                    renames.push((sent_key.clone(), param.clone()));
                }
                None => head.push_str(&format!(
                    "'{sent_key}' is not a parameter of '{name}'. Remove it.\n"
                )),
            }
        }
        head.push('\n');
    }

    // Parameter table — the part a weak model actually acts on.
    if req.is_empty() && opt.is_empty() {
        head.push_str(&format!(
            "'{name}' takes no parameters: send an empty JSON object.\n"
        ));
    } else {
        head.push_str(&format!(
            "Required parameters: {}\n",
            if req.is_empty() {
                "(none)".to_string()
            } else {
                truncate(&param_list(&req), MAX_PARAM_TABLE_CHARS)
            }
        ));
        if !opt.is_empty() {
            head.push_str(&format!(
                "Optional parameters: {}\n",
                truncate(&param_list(&opt), MAX_PARAM_TABLE_CHARS)
            ));
        }
    }

    let schema_json = serde_json::to_string(schema).unwrap_or_default();
    let with_schema = if schema_json.chars().count() <= MAX_SCHEMA_JSON_CHARS {
        format!("Full schema for '{name}': {schema_json}\n")
    } else {
        String::new()
    };

    // Tail: the imperative. Never truncated — it is the whole point.
    let mut tail = String::new();
    let example = example_call(sent, &req, &opt, &renames, wire_failure);
    tail.push_str(&format!(
        "\nRetry '{name}' now, sending exactly this JSON object (fill in any placeholder):\n{example}\n"
    ));
    if wire_failure {
        tail.push_str(
            "Use double quotes around every key and every string value. No markdown fences, no trailing commas, no single quotes.\n",
        );
    }

    assemble(head, with_schema, tail)
}

/// Reject any key the tool does not declare, phrased exactly as serde phrases it.
///
/// `Edit` parses its arguments by hand — it coerces numbers and stringified
/// booleans that a derived `Deserialize` would refuse — so it
/// cannot inherit `#[serde(deny_unknown_fields)]`. Reusing serde's exact wording
/// keeps one policy readable as one policy, at the wire and in tests, rather
/// than as two rules that happen to agree today.
pub fn reject_unknown_keys(input: &Value, known: &[&str]) -> std::result::Result<(), String> {
    let Some(obj) = input.as_object() else {
        return Ok(()); // shape errors are the caller's to report, with better context
    };
    for key in obj.keys() {
        if known.contains(&key.as_str()) {
            continue;
        }
        return Err(format!("unknown field `{key}`, {}", expected_one_of(known)));
    }
    Ok(())
}

/// serde's `OneOf` phrasing, which branches on arity: one field renders as
/// "expected `a`", two as "expected `a` or `b`", and only three or more as
/// "expected one of `a`, `b`, `c`". Reproducing the branching keeps the
/// hand-rolled path reading exactly like the serde tools (`Write`, `Bash`,
/// …) for the same arity.
fn expected_one_of(known: &[&str]) -> String {
    let q: Vec<String> = known.iter().map(|k| format!("`{k}`")).collect();
    match q.len() {
        0 => "there are no fields".to_string(),
        1 => format!("expected {}", q[0]),
        2 => format!("expected {} or {}", q[0], q[1]),
        _ => format!("expected one of {}", q.join(", ")),
    }
}

/// Build a "not found, and here is what does exist" message.
///
/// This is the pattern `skill_tool.rs` already got right; every other
/// not-found site in the tree now routes through here so they cannot drift.
/// `kind` is a lowercase singular noun (`"tool"`, `"task"`, `"cron job"`).
pub fn not_found(kind: &str, id: &str, available: &[String], how_to_list: &str) -> ToolResult {
    ToolResult::error(not_found_message(kind, id, available, how_to_list))
}

/// [`not_found`] as a plain string.
pub fn not_found_message(kind: &str, id: &str, available: &[String], how_to_list: &str) -> String {
    // The literal substring "not found" is depended upon by callers and tests.
    let mut msg = format!("{} '{}' not found.", capitalize(kind), id);

    let candidates: Vec<&str> = available.iter().map(String::as_str).collect();
    if let Some(best) = closest(id, &candidates) {
        msg.push_str(&format!("\n\nDid you mean: {best}?"));
    }

    if available.is_empty() {
        msg.push_str(&format!("\n\nThere are no {kind}s available right now."));
    } else {
        let (list, shown) = join_capped(&candidates, MAX_AVAILABLE_LIST_CHARS);
        if shown < available.len() {
            msg.push_str(&format!(
                "\n\nAvailable {kind}s ({} total): {list}, … and {} more.",
                available.len(),
                available.len() - shown
            ));
        } else {
            msg.push_str(&format!(
                "\n\nAvailable {kind}s ({}): {list}",
                available.len()
            ));
        }
    }

    if !how_to_list.is_empty() {
        msg.push_str(&format!("\n\n{how_to_list}"));
    }
    truncate(&msg, MAX_MESSAGE_CHARS)
}

/// Describe a windowed result so the model can tell truncation from EOF.
///
/// Returns `None` only when the window genuinely covered everything from the
/// start, in which case silence is correct. `offset` is the number of units
/// skipped (0 for the first); the notice speaks in 1-based positions, as the
/// numbered lines do. `unit` is a plural noun (`"lines"`). `how_to_continue`
/// is an imperative telling the model how to fetch the rest.
pub fn window_notice(
    offset: usize,
    returned: usize,
    total: usize,
    unit: &str,
    how_to_continue: &str,
) -> Option<String> {
    if returned == 0 {
        if total == 0 {
            return Some(format!("[This file is empty — 0 {unit}.]"));
        }
        // Offset past the end currently yields a blank success: the model sees
        // nothing at all and concludes the file is empty.
        return Some(format!(
            "[No {unit} returned. You asked to start at offset {}, but there are only {total} {unit} (valid offsets are 1 to {total}). Retry with a smaller offset.]",
            offset + 1
        ));
    }

    let first = offset + 1;
    let last = offset + returned;

    if last < total {
        let remaining = total - last;
        return Some(format!(
            "[Showing {unit} {first}-{last} of {total}. This is NOT the end of the file — {remaining} more {unit} were not shown. Do not assume content ends here. {how_to_continue}]"
        ));
    }

    if offset > 0 {
        return Some(format!(
            "[Showing {unit} {first}-{last} of {total}. This is the end of the file.]"
        ));
    }

    None
}

/// Best fuzzy match for `target` among `candidates`, or `None`.
///
/// Case-insensitive exact match, then separator-insensitive match
/// (`filePath` → `file_path`), then containment (the heuristic
/// `skill_tool.rs` already used), then edit distance ≤ 2.
pub fn closest<'a>(target: &str, candidates: &[&'a str]) -> Option<&'a str> {
    if target.is_empty() {
        return None;
    }
    let t = target.to_lowercase();

    if let Some(c) = candidates.iter().find(|c| c.to_lowercase() == t) {
        return Some(c);
    }

    let tn = normalize(target);
    if !tn.is_empty()
        && let Some(c) = candidates.iter().find(|c| normalize(c) == tn)
    {
        return Some(c);
    }

    if let Some(c) = candidates.iter().find(|c| {
        let cl = c.to_lowercase();
        !cl.is_empty() && (cl.contains(&t) || t.contains(&cl))
    }) {
        return Some(c);
    }

    let mut best: Option<(usize, &'a str)> = None;
    for c in candidates {
        let d = levenshtein(&t, &c.to_lowercase());
        if d <= 2 && best.map(|(bd, _)| d < bd).unwrap_or(true) {
            best = Some((d, c));
        }
    }
    best.map(|(_, c)| c)
}

// ─── Internals ───────────────────────────────────────────────────────────────

/// Fit head + optional schema + tail inside [`MAX_MESSAGE_CHARS`], dropping
/// the verbatim schema first and truncating the head only as a last resort.
/// The tail is never cut: it holds the instruction.
fn assemble(head: String, schema_section: String, tail: String) -> String {
    let full_len = head.chars().count() + schema_section.chars().count() + tail.chars().count();
    if full_len <= MAX_MESSAGE_CHARS {
        return format!("{head}{schema_section}{tail}");
    }
    // Drop the verbatim schema: the Required/Optional table is what a weak
    // model needs, and it is already in `head`.
    let without = head.chars().count() + tail.chars().count();
    if without <= MAX_MESSAGE_CHARS {
        return format!("{head}{tail}");
    }
    let room = MAX_MESSAGE_CHARS.saturating_sub(tail.chars().count());
    format!("{}{tail}", truncate(&head, room))
}

/// Split a flat JSON-Schema object into (required, optional) `(name, type)`
/// pairs. Every shipped schema is a hand-written flat `json!` object, so no
/// `$ref` resolution is needed.
/// `(name, type)` pairs of schema parameters.
type Params = Vec<(String, String)>;

fn schema_params(schema: &Value) -> (Params, Params) {
    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();

    let Some(props) = schema.get("properties").and_then(Value::as_object) else {
        return (
            required
                .iter()
                .map(|n| ((*n).to_string(), "any".to_string()))
                .collect(),
            Vec::new(),
        );
    };

    // Required first, in the schema's own `required` order.
    let mut req = Vec::new();
    for name in &required {
        let ty = props
            .get(*name)
            .map(type_of)
            .unwrap_or_else(|| "any".into());
        req.push(((*name).to_string(), ty));
    }
    let mut opt = Vec::new();
    for (name, p) in props {
        if !required.contains(&name.as_str()) {
            opt.push((name.clone(), type_of(p)));
        }
    }
    (req, opt)
}

fn type_of(p: &Value) -> String {
    if let Some(e) = p.get("enum").and_then(Value::as_array) {
        let vals: Vec<String> = e
            .iter()
            .take(8)
            .map(|v| match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .collect();
        return format!("one of: {}", vals.join(" | "));
    }
    match p.get("type") {
        Some(Value::String(s)) => {
            if s == "array"
                && let Some(it) = p
                    .get("items")
                    .and_then(|i| i.get("type"))
                    .and_then(Value::as_str)
            {
                return format!("array of {it}");
            }
            s.clone()
        }
        Some(Value::Array(a)) => {
            let joined: Vec<&str> = a.iter().filter_map(Value::as_str).collect();
            if joined.is_empty() {
                "any".to_string()
            } else {
                joined.join("|")
            }
        }
        _ => "any".to_string(),
    }
}

fn param_list(params: &[(String, String)]) -> String {
    params
        .iter()
        .map(|(n, t)| format!("{n} ({t})"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Keys the model sent that are not parameters of this tool, each paired with
/// the closest unused real parameter (if any).
fn near_misses(sent: &Value, known: &[String]) -> Vec<(String, Option<String>)> {
    near_misses_with_limit(sent, known, 3)
}

fn near_misses_with_limit(
    sent: &Value,
    known: &[String],
    limit: usize,
) -> Vec<(String, Option<String>)> {
    let Some(obj) = sent.as_object() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for key in obj.keys() {
        if key.starts_with("__") || known.iter().any(|k| k == key) {
            continue;
        }
        // Only suggest a rename onto a parameter the model has not already set.
        let unused: Vec<&str> = known
            .iter()
            .filter(|k| !obj.contains_key(k.as_str()))
            .map(String::as_str)
            .collect();
        out.push((key.clone(), closest(key, &unused).map(str::to_string)));
        if out.len() >= limit {
            break;
        }
    }
    out
}

fn strip_markdown_fences(raw: &str) -> &str {
    let mut s = raw.trim();
    if let Some(after_open) = s.strip_prefix("```") {
        if let Some(nl) = after_open.find('\n') {
            let tag = after_open[..nl].trim();
            if tag.is_empty()
                || tag
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                s = after_open[nl + 1..].trim();
            } else {
                s = after_open.trim();
            }
        } else if after_open
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("json"))
            && (after_open[4..].starts_with(char::is_whitespace)
                || after_open[4..].trim_start().starts_with('{'))
        {
            s = after_open[4..].trim();
        } else {
            s = after_open.trim();
        }
        if let Some(before_close) = s.strip_suffix("```") {
            s = before_close.trim();
        }
    }
    s
}

fn remove_trailing_commas(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_string = false;
    let mut escaped = false;

    for (idx, ch) in input.char_indices() {
        if in_string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        if ch == '"' {
            in_string = true;
            out.push(ch);
            continue;
        }
        if ch == ',' {
            let rest = &input[idx + ch.len_utf8()..];
            if let Some(next_non_ws) = rest.chars().find(|c| !c.is_ascii_whitespace())
                && matches!(next_non_ws, '}' | ']')
            {
                continue;
            }
        }
        out.push(ch);
    }
    out
}

fn unique_closest<'a>(target: &str, candidates: &[&'a str]) -> Option<&'a str> {
    if target.is_empty() || candidates.is_empty() {
        return None;
    }
    let t = target.to_lowercase();

    let exact_ci: Vec<&'a str> = candidates
        .iter()
        .copied()
        .filter(|c| c.to_lowercase() == t)
        .collect();
    if !exact_ci.is_empty() {
        return (exact_ci.len() == 1).then_some(exact_ci[0]);
    }

    let tn = normalize(target);
    if !tn.is_empty() {
        let norm: Vec<&'a str> = candidates
            .iter()
            .copied()
            .filter(|c| normalize(c) == tn)
            .collect();
        if !norm.is_empty() {
            return (norm.len() == 1).then_some(norm[0]);
        }
    }

    let contained: Vec<&'a str> = candidates
        .iter()
        .copied()
        .filter(|c| {
            let cl = c.to_lowercase();
            !cl.is_empty() && (cl.contains(&t) || t.contains(&cl))
        })
        .collect();
    if !contained.is_empty() {
        return (contained.len() == 1).then_some(contained[0]);
    }

    let mut best_dist = usize::MAX;
    let mut best_matches: Vec<&'a str> = Vec::new();
    for &c in candidates {
        let d = levenshtein(&t, &c.to_lowercase());
        if d <= 2 {
            if d < best_dist {
                best_dist = d;
                best_matches.clear();
                best_matches.push(c);
            } else if d == best_dist {
                best_matches.push(c);
            }
        }
    }
    (best_matches.len() == 1).then_some(best_matches[0])
}

enum BalancedObject {
    Complete(usize),
    Truncated { in_string: bool },
}

fn extract_balanced_object(s: &str) -> BalancedObject {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;

    for (idx, ch) in s.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => depth += 1,
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return BalancedObject::Complete(idx + ch.len_utf8());
                }
            }
            _ => {}
        }
    }
    BalancedObject::Truncated { in_string }
}

fn repair_object_slice(slice: &str) -> Option<Value> {
    if slice.is_empty() {
        return None;
    }
    if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(slice) {
        return Some(Value::Object(obj));
    }

    let mut balanced = String::with_capacity(slice.len() + 8);
    let mut in_string = false;
    let mut escaped = false;
    let mut stack: Vec<char> = Vec::new();

    for ch in slice.chars() {
        balanced.push(ch);
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => stack.push('}'),
            '[' => stack.push(']'),
            '}' if stack.last() == Some(&'}') => {
                stack.pop();
            }
            ']' if stack.last() == Some(&']') => {
                stack.pop();
            }
            _ => {}
        }
    }

    if in_string {
        if escaped {
            // Drop dangling trailing backslash so the closing quote closes the string.
            balanced.pop();
        }
        balanced.push('"');
    }
    while let Some(close) = stack.pop() {
        balanced.push(close);
    }

    let cleaned = remove_trailing_commas(&balanced);
    match serde_json::from_str::<Value>(&cleaned) {
        Ok(Value::Object(obj)) => Some(Value::Object(obj)),
        _ => None,
    }
}

#[derive(Default, Clone, Copy)]
struct SchemaTypes {
    string: bool,
    integer: bool,
    number: bool,
    boolean: bool,
    array: bool,
    object: bool,
    null: bool,
}

impl SchemaTypes {
    fn union(&mut self, other: Self) {
        self.string |= other.string;
        self.integer |= other.integer;
        self.number |= other.number;
        self.boolean |= other.boolean;
        self.array |= other.array;
        self.object |= other.object;
        self.null |= other.null;
    }

    fn is_unconstrained(&self) -> bool {
        !self.string
            && !self.integer
            && !self.number
            && !self.boolean
            && !self.array
            && !self.object
            && !self.null
    }

    fn add_type_name(&mut self, name: &str) {
        match name {
            "string" => self.string = true,
            "integer" => self.integer = true,
            "number" => self.number = true,
            "boolean" => self.boolean = true,
            "array" => self.array = true,
            "object" => self.object = true,
            "null" => self.null = true,
            _ => {}
        }
    }

    fn allows_value(&self, v: &Value) -> bool {
        if self.is_unconstrained() {
            return true;
        }
        match v {
            Value::Null => self.null,
            Value::Bool(_) => self.boolean,
            Value::Number(n) => {
                if n.is_i64() || n.is_u64() {
                    self.integer || self.number
                } else {
                    self.number
                }
            }
            Value::String(_) => self.string,
            Value::Array(_) => self.array,
            Value::Object(_) => self.object,
        }
    }
}

fn schema_types(schema: &Value) -> SchemaTypes {
    let mut types = SchemaTypes::default();
    match schema.get("type") {
        Some(Value::String(s)) => types.add_type_name(s),
        Some(Value::Array(arr)) => {
            for item in arr {
                if let Some(s) = item.as_str() {
                    types.add_type_name(s);
                }
            }
        }
        _ => {}
    }
    if schema.get("properties").is_some() {
        types.object = true;
    }
    if schema.get("items").is_some() {
        types.array = true;
    }
    if types.is_unconstrained()
        && let Some(values) = schema.get("enum").and_then(Value::as_array)
    {
        for v in values {
            match v {
                Value::String(_) => types.string = true,
                Value::Bool(_) => types.boolean = true,
                Value::Number(n) => {
                    if n.is_i64() || n.is_u64() {
                        types.integer = true;
                    } else {
                        types.number = true;
                    }
                }
                Value::Null => types.null = true,
                Value::Array(_) => types.array = true,
                Value::Object(_) => types.object = true,
            }
        }
    }
    for key in ["oneOf", "anyOf"] {
        if let Some(branches) = schema.get(key).and_then(Value::as_array) {
            for branch in branches {
                types.union(schema_types(branch));
            }
        }
    }
    types
}

fn select_object_schema<'a>(
    schema: &'a Value,
    obj: &serde_json::Map<String, Value>,
) -> Option<&'a Value> {
    if schema.get("properties").is_some() {
        return Some(schema);
    }
    let mut candidates: Vec<&'a Value> = Vec::new();
    for key in ["oneOf", "anyOf"] {
        if let Some(branches) = schema.get(key).and_then(Value::as_array) {
            for branch in branches {
                if branch.get("properties").is_some() {
                    candidates.push(branch);
                }
            }
        }
    }
    if candidates.len() == 1 {
        return Some(candidates[0]);
    }
    if candidates.len() > 1 {
        let mut best_score = 0usize;
        let mut best: Vec<&'a Value> = Vec::new();
        for branch in candidates {
            let Some(props) = branch.get("properties").and_then(Value::as_object) else {
                continue;
            };
            let score = obj.keys().filter(|k| props.contains_key(*k)).count();
            if score > best_score {
                best_score = score;
                best.clear();
                best.push(branch);
            } else if score == best_score && score > 0 {
                best.push(branch);
            }
        }
        if best.len() == 1 {
            return Some(best[0]);
        }
    }
    None
}

fn select_array_item_schema(schema: &Value) -> Option<&Value> {
    if let Some(items) = schema.get("items") {
        return Some(items);
    }
    let mut item_candidates: Vec<&Value> = Vec::new();
    for key in ["oneOf", "anyOf"] {
        if let Some(branches) = schema.get(key).and_then(Value::as_array) {
            for branch in branches {
                if let Some(items) = branch.get("items") {
                    item_candidates.push(items);
                }
            }
        }
    }
    (item_candidates.len() == 1).then_some(item_candidates[0])
}

fn has_array_branch_without_items(schema: &Value) -> bool {
    if schema.get("type").and_then(Value::as_str) == Some("array") && schema.get("items").is_none()
    {
        return true;
    }
    if let Some(arr) = schema.get("type").and_then(Value::as_array)
        && arr.iter().any(|v| v.as_str() == Some("array"))
        && schema.get("items").is_none()
    {
        return true;
    }
    for key in ["oneOf", "anyOf"] {
        if let Some(branches) = schema.get(key).and_then(Value::as_array)
            && branches.iter().any(has_array_branch_without_items)
        {
            return true;
        }
    }
    false
}

fn repair_value_with_schema(schema: &Value, value: &Value) -> Value {
    if value.is_null() {
        return Value::Null;
    }
    let types = schema_types(schema);

    // Step 1: coerce string values when `string` is not an allowed schema type.
    if let Value::String(s) = value
        && !types.string
    {
        let trimmed = s.trim();
        if types.boolean {
            if trimmed.eq_ignore_ascii_case("true") {
                return Value::Bool(true);
            }
            if trimmed.eq_ignore_ascii_case("false") {
                return Value::Bool(false);
            }
        }
        if types.integer
            && !trimmed.is_empty()
            && let Ok(i) = trimmed.parse::<i64>()
        {
            return Value::Number(i.into());
        }
        if types.number
            && !trimmed.is_empty()
            && let Ok(i) = trimmed.parse::<i64>()
        {
            return Value::Number(i.into());
        }
        if types.number
            && !trimmed.is_empty()
            && let Ok(f) = trimmed.parse::<f64>()
            && f.is_finite()
            && let Some(num) = serde_json::Number::from_f64(f)
        {
            return Value::Number(num);
        }
        if types.object
            && trimmed.starts_with('{')
            && let Some(parsed_obj) = serde_json::from_str::<Value>(trimmed)
                .ok()
                .filter(Value::is_object)
                .or_else(|| repair_raw_json(trimmed))
        {
            return repair_value_with_schema(schema, &parsed_obj);
        }
        if types.array && trimmed.starts_with('[') {
            let parsed_arr = serde_json::from_str::<Value>(trimmed)
                .ok()
                .filter(Value::is_array)
                .or_else(|| {
                    let cleaned = remove_trailing_commas(trimmed);
                    serde_json::from_str::<Value>(&cleaned)
                        .ok()
                        .filter(Value::is_array)
                });
            if let Some(arr) = parsed_arr {
                return repair_value_with_schema(schema, &arr);
            }
        }
    }

    // Step 2: wrap a scalar into a singleton array when schema expects `array`
    // (and does not accept the scalar directly) and `items` accepts it.
    if matches!(value, Value::String(_) | Value::Number(_) | Value::Bool(_))
        && types.array
        && !types.allows_value(value)
    {
        if let Some(items_schema) = select_array_item_schema(schema) {
            let item_types = schema_types(items_schema);
            let candidate = repair_value_with_schema(items_schema, value);
            if item_types.allows_value(&candidate) {
                return Value::Array(vec![candidate]);
            }
        } else if has_array_branch_without_items(schema) {
            return Value::Array(vec![value.clone()]);
        }
    }

    // Step 3: recurse into arrays.
    if let Value::Array(items) = value {
        if let Some(items_schema) = select_array_item_schema(schema) {
            return Value::Array(
                items
                    .iter()
                    .map(|item| repair_value_with_schema(items_schema, item))
                    .collect(),
            );
        }
        return value.clone();
    }

    // Step 4: rename unambiguous object keys and recurse into object properties.
    if let Value::Object(obj) = value {
        let Some(obj_schema) = select_object_schema(schema, obj) else {
            return value.clone();
        };
        let renames = compute_key_renames(obj_schema, obj);
        let props = obj_schema.get("properties").and_then(Value::as_object);
        let mut repaired = serde_json::Map::with_capacity(obj.len());
        for (k, v) in obj {
            let new_key = renames.get(k).cloned().unwrap_or_else(|| k.clone());
            let new_val = if let Some(prop_schema) = props.and_then(|p| p.get(&new_key)) {
                repair_value_with_schema(prop_schema, v)
            } else {
                v.clone()
            };
            repaired.insert(new_key, new_val);
        }
        return Value::Object(repaired);
    }

    value.clone()
}

fn compute_key_renames(
    schema: &Value,
    obj: &serde_json::Map<String, Value>,
) -> std::collections::HashMap<String, String> {
    let (req, opt) = schema_params(schema);
    let known: Vec<String> = req
        .iter()
        .chain(opt.iter())
        .map(|(n, _)| n.clone())
        .collect();
    if known.is_empty() {
        return std::collections::HashMap::new();
    }

    let misses = near_misses_with_limit(&Value::Object(obj.clone()), &known, usize::MAX);
    if misses.is_empty() {
        return std::collections::HashMap::new();
    }

    let unused: Vec<&str> = known
        .iter()
        .filter(|k| !obj.contains_key(k.as_str()))
        .map(String::as_str)
        .collect();

    let mut proposals: Vec<(String, String)> = Vec::new();
    let mut target_counts: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();

    for (sent_key, matched) in misses {
        let Some(matched_key) = matched else {
            continue;
        };
        let Some(unique_target) = unique_closest(&sent_key, &unused) else {
            continue;
        };
        if unique_target != matched_key || obj.contains_key(unique_target) {
            continue;
        }
        let target_key = unique_target.to_string();
        *target_counts.entry(target_key.clone()).or_insert(0) += 1;
        proposals.push((sent_key, target_key));
    }

    proposals
        .into_iter()
        .filter(|(_, target)| target_counts.get(target).copied().unwrap_or(0) == 1)
        .collect()
}

/// The corrected call to show the model: the arguments it actually sent, with
/// detected renames applied and any still-missing required parameter filled
/// with an obvious placeholder.
fn example_call(
    sent: &Value,
    req: &[(String, String)],
    opt: &[(String, String)],
    renames: &[(String, String)],
    wire_failure: bool,
) -> String {
    let mut m = serde_json::Map::new();
    let known: Vec<&str> = req
        .iter()
        .chain(opt.iter())
        .map(|(n, _)| n.as_str())
        .collect();

    if !wire_failure && let Some(obj) = sent.as_object() {
        for (k, v) in obj {
            if k.starts_with("__") {
                continue;
            }
            let target = if known.contains(&k.as_str()) {
                Some(k.clone())
            } else {
                renames
                    .iter()
                    .find(|(from, _)| from == k)
                    .map(|(_, to)| to.clone())
            };
            if let Some(t) = target {
                m.insert(t, example_value(v));
            }
        }
    }
    for (n, t) in req {
        if !m.contains_key(n) {
            m.insert(n.clone(), placeholder(t));
        }
    }
    let rendered = Value::Object(m).to_string();
    truncate(&rendered, MAX_ECHO_CHARS)
}

/// Values reproduced inside a suggested example. A long string is replaced
/// wholesale rather than truncated: a model that copies a truncated file body
/// back into a Write would destroy the file.
fn example_value(v: &Value) -> Value {
    match v {
        Value::String(s) if s.chars().count() > MAX_EXAMPLE_STRING_CHARS => {
            Value::String("<keep the same value you sent>".to_string())
        }
        Value::Array(_) | Value::Object(_) => {
            let rendered = v.to_string();
            if rendered.chars().count() > MAX_EXAMPLE_STRING_CHARS {
                Value::String("<keep the same value you sent>".to_string())
            } else {
                v.clone()
            }
        }
        other => other.clone(),
    }
}

fn placeholder(ty: &str) -> Value {
    if let Some(rest) = ty.strip_prefix("one of: ") {
        return Value::String(rest.split(" | ").next().unwrap_or("").to_string());
    }
    match ty {
        "integer" | "number" => Value::Number(0.into()),
        "boolean" => Value::Bool(false),
        "object" => Value::Object(serde_json::Map::new()),
        t if t.starts_with("array") => Value::Array(Vec::new()),
        _ => Value::String("<your value here>".to_string()),
    }
}

/// Compact rendering of what the model sent, with oversized string values
/// elided so a failed Write does not duplicate a whole file into history.
fn echo(sent: &Value) -> String {
    truncate(&elide(sent).to_string(), MAX_ECHO_CHARS)
}

fn elide(v: &Value) -> Value {
    match v {
        Value::String(s) => Value::String(truncate(s, MAX_STRING_VALUE_CHARS)),
        Value::Array(a) => {
            let mut out: Vec<Value> = a.iter().take(10).map(elide).collect();
            if a.len() > 10 {
                out.push(Value::String(format!("<… {} more items …>", a.len() - 10)));
            }
            Value::Array(out)
        }
        Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), elide(v))).collect()),
        other => other.clone(),
    }
}

fn truncate(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        return s.to_string();
    }
    let head: String = s.chars().take(max.saturating_sub(24)).collect();
    format!("{head}… <truncated, {n} chars total>")
}

fn join_capped(items: &[&str], max: usize) -> (String, usize) {
    let mut out = String::new();
    let mut shown = 0usize;
    for it in items {
        let add = if out.is_empty() {
            it.len()
        } else {
            it.len() + 2
        };
        if !out.is_empty() && out.len() + add > max {
            break;
        }
        if !out.is_empty() {
            out.push_str(", ");
        }
        out.push_str(it);
        shown += 1;
    }
    if shown == 0 && !items.is_empty() {
        out = truncate(items[0], max);
        shown = 1;
    }
    (out, shown)
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

fn normalize(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

// ─── Tests ───────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read_schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "file_path": { "type": "string", "description": "Path to the file, absolute or relative to the working directory" },
                "offset": { "type": "integer", "minimum": 0, "description": "1-based line number to start reading from (default 1)" },
                "limit": { "type": "integer", "description": "Number of lines to read" }
            },
            "required": ["file_path"]
        })
    }

    /// The measured Exp-2 case: `{"path": …}` instead of `{"file_path": …}`.
    #[test]
    fn wrong_param_name_names_the_real_param() {
        let sent = json!({ "path": "/x.rs" });
        let msg = invalid_input_message("Read", &read_schema(), &sent, "missing field `file_path`");
        assert!(msg.contains("'Read'"), "must name the tool: {msg}");
        assert!(msg.contains("file_path"), "must name the real param: {msg}");
        assert!(msg.contains("/x.rs"), "must echo what was sent: {msg}");
        assert!(
            msg.contains("You used 'path'"),
            "must call out the near miss: {msg}"
        );
        assert!(
            msg.contains(r#"{"file_path":"/x.rs"}"#),
            "must show the corrected call: {msg}"
        );
        assert!(
            msg.chars().count() <= MAX_MESSAGE_CHARS,
            "over budget: {msg}"
        );
    }

    #[test]
    fn wire_parse_failure_reports_raw_text_not_a_rust_type() {
        let sent = json!({
            PARSE_ERROR_KEY: "EOF while parsing a string at line 1 column 22",
            RAW_KEY: "{\"file_path\": \"/x/y.rs",
        });
        let msg = invalid_input_message(
            "Read",
            &read_schema(),
            &sent,
            "invalid type: map, expected struct Input",
        );
        assert!(msg.contains("not valid JSON"), "{msg}");
        assert!(msg.contains("EOF while parsing"), "{msg}");
        assert!(msg.contains("{\"file_path\": \"/x/y.rs"), "{msg}");
        assert!(
            !msg.contains("struct Input"),
            "must not leak a Rust type name here: {msg}"
        );
        assert!(msg.contains("double quotes"), "{msg}");
        assert!(msg.chars().count() <= MAX_MESSAGE_CHARS, "over budget");
    }

    #[test]
    fn no_arg_call_to_a_tool_with_required_params() {
        let sent = json!({});
        let msg = invalid_input_message("Read", &read_schema(), &sent, "missing field `file_path`");
        assert!(
            msg.contains("Required parameters: file_path (string)"),
            "{msg}"
        );
        assert!(msg.contains("Optional parameters:"), "{msg}");
        assert!(msg.contains("<your value here>"), "{msg}");
    }

    #[test]
    fn huge_payloads_do_not_blow_the_budget() {
        let big = "x".repeat(200_000);
        let schema = json!({
            "type": "object",
            "properties": {
                "file_path": {"type": "string"},
                "content": {"type": "string"}
            },
            "required": ["file_path", "content"]
        });
        let sent = json!({ "filePath": "/a.rs", "content": big });
        let msg = invalid_input_message("Write", &schema, &sent, "missing field `file_path`");
        assert!(
            msg.chars().count() <= MAX_MESSAGE_CHARS,
            "budget blown: {} chars",
            msg.chars().count()
        );
        // The file body must not be reproduced.
        assert!(!msg.contains(&"x".repeat(300)));
        assert!(msg.contains("keep the same value you sent"), "{msg}");
    }

    #[test]
    fn oversized_schema_is_dropped_but_the_table_survives() {
        let mut props = serde_json::Map::new();
        for i in 0..40 {
            props.insert(
                format!("param_{i}"),
                json!({"type": "string", "description": "a".repeat(60)}),
            );
        }
        let schema = json!({"type":"object","properties":props,"required":["param_0"]});
        let msg = invalid_input_message("Big", &schema, &json!({}), "missing field `param_0`");
        assert!(msg.chars().count() <= MAX_MESSAGE_CHARS);
        assert!(
            msg.contains("Required parameters: param_0 (string)"),
            "{msg}"
        );
        assert!(msg.contains("Retry 'Big' now"), "{msg}");
    }

    #[test]
    fn not_found_keeps_the_literal_substring_and_lists_values() {
        let avail = vec!["ab12".to_string(), "cd34".to_string()];
        let msg = not_found_message("job", "ab13", &avail, "Call Bash with action `list`.");
        assert!(msg.contains("not found"), "{msg}");
        assert!(msg.starts_with("Job 'ab13' not found."), "{msg}");
        assert!(msg.contains("Did you mean: ab12?"), "{msg}");
        assert!(msg.contains("Available jobs (2): ab12, cd34"), "{msg}");
        assert!(msg.contains("Call Bash with action `list`"), "{msg}");
    }

    #[test]
    fn not_found_with_nothing_available() {
        let msg = not_found_message("background task", "x", &[], "Check the task id.");
        assert!(msg.contains("Background task 'x' not found."), "{msg}");
        assert!(msg.contains("no background tasks available"), "{msg}");
    }

    #[test]
    fn not_found_caps_a_huge_list() {
        let avail: Vec<String> = (0..500).map(|i| format!("tool_number_{i}")).collect();
        let msg = not_found_message(
            "tool",
            "zzz",
            &avail,
            "Use one of the available tools above, with its exact name.",
        );
        assert!(msg.chars().count() <= MAX_MESSAGE_CHARS, "{}", msg.len());
        assert!(msg.contains("500 total"), "{msg}");
        assert!(msg.contains("more"), "{msg}");
    }

    #[test]
    fn window_notice_flags_truncation() {
        let n = window_notice(0, 2000, 5000, "lines", "Call Read again with offset=2001.")
            .expect("truncation must be reported");
        assert!(n.contains("Showing lines 1-2000 of 5000"), "{n}");
        assert!(n.contains("NOT the end"), "{n}");
        assert!(n.contains("3000 more lines"), "{n}");
        assert!(n.contains("offset=2001"), "{n}");
    }

    #[test]
    fn window_notice_is_silent_on_a_complete_read() {
        assert!(window_notice(0, 12, 12, "lines", "x").is_none());
    }

    #[test]
    fn window_notice_reports_the_tail_and_bad_offsets() {
        let tail = window_notice(4000, 1000, 5000, "lines", "x").unwrap();
        assert!(tail.contains("end of the file"), "{tail}");

        let past = window_notice(9000, 0, 5000, "lines", "x").unwrap();
        assert!(past.contains("No lines returned"), "{past}");
        assert!(past.contains("offset 9001"), "{past}");
        assert!(past.contains("1 to 5000"), "{past}");

        let empty = window_notice(0, 0, 0, "lines", "x").unwrap();
        assert!(empty.contains("empty"), "{empty}");
    }

    #[test]
    fn closest_handles_the_real_aliases() {
        let known = ["file_path", "offset", "limit"];
        assert_eq!(closest("path", &known), Some("file_path"));
        assert_eq!(closest("filePath", &known), Some("file_path"));
        assert_eq!(closest("ofset", &known), Some("offset"));
        assert_eq!(closest("completely_unrelated_xyz", &known), None);
    }

    #[test]
    fn parse_input_round_trips() {
        use crate::{PermissionLevel, ToolCategory};

        struct Fake;
        #[async_trait::async_trait]
        impl Tool for Fake {
            fn name(&self) -> &str {
                "Read"
            }
            fn description(&self) -> &str {
                "d"
            }
            fn input_schema(&self) -> Value {
                read_schema()
            }
            fn permission_level(&self) -> PermissionLevel {
                PermissionLevel::ReadOnly
            }
            fn category(&self) -> ToolCategory {
                ToolCategory::FileSystem
            }
            async fn execute(&self, _i: Value, _c: &crate::ToolContext) -> ToolResult {
                ToolResult::success("")
            }
        }

        #[derive(Debug, serde::Deserialize)]
        struct Input {
            file_path: String,
        }

        let ok: Input = parse_input(&Fake, &json!({"file_path": "/a"})).unwrap();
        assert_eq!(ok.file_path, "/a");

        let err: ToolResult = parse_input::<Input, _>(&Fake, &json!({"path": "/a"})).unwrap_err();
        assert!(err.is_error);
        assert!(err.content.contains("file_path"), "{}", err.content);
        assert!(err.content.contains("'Read'"), "{}", err.content);
    }

    #[test]
    fn repair_raw_json_handles_fences_trailing_commas_and_truncation() {
        let fenced = "```json\n{\"file_path\": \"/a.rs\", \"limit\": 10}\n```";
        assert_eq!(
            repair_raw_json(fenced),
            Some(json!({"file_path": "/a.rs", "limit": 10}))
        );

        let trailing = r#"{"file_path": "/a.rs", "tags": ["x", "y",],}"#;
        assert_eq!(
            repair_raw_json(trailing),
            Some(json!({"file_path": "/a.rs", "tags": ["x", "y"]}))
        );

        // Commas inside string literals must be preserved untouched.
        let in_string = r#"{"file_path": "a, }", "note": "x,]",}"#;
        assert_eq!(
            repair_raw_json(in_string),
            Some(json!({"file_path": "a, }", "note": "x,]"}))
        );

        // Unclosed quote and missing closing braces/brackets.
        let truncated = r#"{"items": [{"name": "hel"#;
        assert_eq!(
            repair_raw_json(truncated),
            Some(json!({"items": [{"name": "hel"}]}))
        );

        // Trailing escape inside an unclosed string must not escape the closing quote.
        let dangling_escape = r#"{"file_path": "/tmp/foo\"#;
        assert_eq!(
            repair_raw_json(dangling_escape),
            Some(json!({"file_path": "/tmp/foo"}))
        );

        // Non-object JSON, multi-byte fence header, and unparseable text return None.
        assert_eq!(repair_raw_json("[1, 2, 3]"), None);
        assert_eq!(repair_raw_json("```a😀```"), None);
        assert_eq!(repair_raw_json("not json at all"), None);
        assert_eq!(repair_raw_json(""), None);
    }

    #[test]
    fn repair_tool_input_renames_unambiguous_keys_and_recovers_wire_failures() {
        let repaired = repair_tool_input(&read_schema(), &json!({"filePath": "/x.rs", "ofset": 5}))
            .expect("should repair unambiguous typos");
        assert_eq!(repaired, json!({"file_path": "/x.rs", "offset": 5}));

        // Wire parse failure recovers raw JSON AND renames top-level keys.
        let wire_fail = json!({
            PARSE_ERROR_KEY: "EOF while parsing",
            RAW_KEY: "```json\n{\"filePath\": \"/y.rs\",}\n```",
        });
        assert_eq!(
            repair_tool_input(&read_schema(), &wire_fail),
            Some(json!({"file_path": "/y.rs"}))
        );

        // Valid raw JSON without key renames still recovers from wire failure.
        let wire_valid_keys = json!({
            PARSE_ERROR_KEY: "EOF",
            RAW_KEY: "{\"file_path\": \"/z.rs\"",
        });
        assert_eq!(
            repair_tool_input(&read_schema(), &wire_valid_keys),
            Some(json!({"file_path": "/z.rs"}))
        );

        // Already valid input returns None (no repair needed).
        assert_eq!(
            repair_tool_input(&read_schema(), &json!({"file_path": "/x.rs"})),
            None
        );
    }

    #[test]
    fn repair_tool_input_refuses_collisions_and_existing_targets() {
        // Two distinct unknown keys mapping to the same schema key -> refuse.
        let collision = json!({"filePath": "/a.rs", "path": "/b.rs"});
        assert_eq!(repair_tool_input(&read_schema(), &collision), None);

        // Target key already exists in the object -> refuse.
        let existing = json!({"file_path": "/real.rs", "filePath": "/other.rs"});
        assert_eq!(repair_tool_input(&read_schema(), &existing), None);

        // Ambiguous containment match across two schema keys -> refuse.
        let edit_schema = json!({
            "type": "object",
            "properties": {
                "file_path": {"type": "string"},
                "old_string": {"type": "string"},
                "new_string": {"type": "string"}
            },
            "required": ["file_path", "old_string", "new_string"]
        });
        assert_eq!(
            repair_tool_input(&edit_schema, &json!({"file_path": "a.rs", "string": "abc"})),
            None
        );
    }

    #[test]
    fn repair_raw_json_extracts_object_from_conversational_prose() {
        let wrapped = "Sure, I will read the file now:\n```json\n{\"file_path\": \"/a.rs\", \"limit\": 10,}\n```\nHope that helps!";
        assert_eq!(
            repair_raw_json(wrapped),
            Some(json!({"file_path": "/a.rs", "limit": 10}))
        );

        let prose_with_braces_in_string =
            "Calling tool: {\"file_path\": \"dir/{sub}/a.rs\", \"note\": \"} ok\"} done!";
        assert_eq!(
            repair_raw_json(prose_with_braces_in_string),
            Some(json!({"file_path": "dir/{sub}/a.rs", "note": "} ok"}))
        );

        let prose_plus_truncated = "Here is the call: {\"items\": [{\"name\": \"hel";
        assert_eq!(
            repair_raw_json(prose_plus_truncated),
            Some(json!({"items": [{"name": "hel"}]}))
        );

        let prose_with_non_json_brace =
            "Note {ignore}: calling {\"file_path\": \"/b.rs\"} afterwards.";
        assert_eq!(
            repair_raw_json(prose_with_non_json_brace),
            Some(json!({"file_path": "/b.rs"}))
        );

        let broken_outer_must_not_leak_inner =
            "{\"outer\": {\"inner\": 1}, \"broken\": invalid_bareword}";
        assert_eq!(repair_raw_json(broken_outer_must_not_leak_inner), None);
    }

    #[test]
    fn repair_tool_input_coerces_scalars_and_repairs_nested_arrays() {
        // Primitive coercions: integer, number, boolean, nullable type/anyOf.
        let scalar_schema = json!({
            "type": "object",
            "properties": {
                "limit": { "type": "integer" },
                "weight": { "type": ["number", "null"] },
                "flag": { "anyOf": [{ "type": "boolean" }, { "type": "null" }] },
                "flexible": { "anyOf": [{ "type": "string" }, { "type": "integer" }] },
                "exclude": { "type": "array", "items": { "type": "string" } },
                "nums": { "type": "array", "items": { "type": "integer" } }
            }
        });
        let repaired = repair_tool_input(
            &scalar_schema,
            &json!({
                "limit": "20",
                "weight": "-3.5",
                "flag": " TRUE ",
                "flexible": "20",
                "exclude": "*.lock",
                "nums": "42"
            }),
        )
        .expect("should coerce scalars");
        assert_eq!(
            repaired,
            json!({
                "limit": 20,
                "weight": -3.5,
                "flag": true,
                "flexible": "20",
                "exclude": ["*.lock"],
                "nums": [42]
            })
        );

        // Non-numeric strings for integer/number and non-matching scalars for array of objects are left untouched.
        assert_eq!(
            repair_tool_input(&scalar_schema, &json!({"limit": "-3.5", "weight": "NaN"})),
            None
        );

        // Recursive edits[*] key repair + boolean coercion.
        let edit_schema = json!({
            "type": "object",
            "properties": {
                "file_path": { "type": "string" },
                "edits": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "old_string": { "type": "string" },
                            "new_string": { "type": "string" },
                            "replace_all": { "type": "boolean" }
                        },
                        "required": ["old_string"]
                    }
                }
            },
            "required": ["file_path"]
        });
        let repaired_edits = repair_tool_input(
            &edit_schema,
            &json!({
                "filePath": "src/main.rs",
                "edits": [
                    { "oldString": "a", "newString": "b", "replaceAll": "false" }
                ]
            }),
        )
        .expect("should repair nested edits[*]");
        assert_eq!(
            repaired_edits,
            json!({
                "file_path": "src/main.rs",
                "edits": [
                    { "old_string": "a", "new_string": "b", "replace_all": false }
                ]
            })
        );

        // Stringified JSON arrays/objects + nested missions[*] and todos[*].
        let agent_schema = json!({
            "type": "object",
            "properties": {
                "missions": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "prompt": { "type": "string" },
                            "fork": { "type": "boolean" }
                        },
                        "required": ["prompt"]
                    }
                },
                "opts": {
                    "oneOf": [
                        {
                            "type": "object",
                            "properties": {
                                "max_steps": { "type": "integer" }
                            }
                        },
                        { "type": "null" }
                    ]
                }
            }
        });
        let repaired_agent = repair_tool_input(
            &agent_schema,
            &json!({
                "missions": "[{\"promt\": \"audit\", \"fork\": \"true\"}]",
                "opts": "{\"maxSteps\": \"12\"}"
            }),
        )
        .expect("should parse stringified JSON and recursively repair");
        assert_eq!(
            repaired_agent,
            json!({
                "missions": [{ "prompt": "audit", "fork": true }],
                "opts": { "max_steps": 12 }
            })
        );

        let todo_schema = json!({
            "type": "object",
            "properties": {
                "todos": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "content": { "type": "string" },
                            "status": { "type": "string" }
                        },
                        "required": ["content", "status"]
                    }
                }
            },
            "required": ["todos"]
        });
        let repaired_todos = repair_tool_input(
            &todo_schema,
            &json!({
                "todos": [{ "contnt": "Run tests", "stat": "pending" }]
            }),
        )
        .expect("should repair todos[*]");
        assert_eq!(
            repaired_todos,
            json!({
                "todos": [{ "content": "Run tests", "status": "pending" }]
            })
        );
    }

    #[test]
    fn mark_validation_error_sets_metadata_and_preserves_fields() {
        let marked = mark_validation_error(
            ToolResult::error("custom message").with_metadata(json!({"code": "E_BAD"})),
        );
        assert_eq!(
            marked.metadata,
            Some(json!({"code": "E_BAD", "validation_error": true}))
        );

        let empty_meta = mark_validation_error(ToolResult::error("bad"));
        assert_eq!(empty_meta.metadata, Some(json!({"validation_error": true})));

        let msg_only = invalid_input(&FakeTool, &json!({}), "missing");
        assert_eq!(
            msg_only
                .metadata
                .as_ref()
                .and_then(|m| m.get(VALIDATION_ERROR_METADATA_KEY))
                .and_then(Value::as_bool),
            Some(true)
        );
    }

    struct FakeTool;
    #[async_trait::async_trait]
    impl Tool for FakeTool {
        fn name(&self) -> &str {
            "Read"
        }
        fn description(&self) -> &str {
            "d"
        }
        fn input_schema(&self) -> Value {
            read_schema()
        }
        async fn execute(&self, _i: Value, _c: &crate::ToolContext) -> ToolResult {
            ToolResult::success("")
        }
    }
}
