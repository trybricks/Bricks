//! The tool-serialization seam.
//!
//! Every protocol adapter turns a `ToolDefinition` into wire JSON through
//! [`adapt_tools`] or [`adapt_tools_with_strict`], instead of serializing
//! `input_schema` verbatim: tool names are sanitized to `^[a-zA-Z0-9_-]{1,64}$`
//! (collisions deduplicated) and `$ref`/`$schema`/`definitions` are inlined or
//! stripped.

use bricks_types::ToolDefinition;
use serde_json::{Map, Value, json};
use std::collections::HashSet;

/// Which provider schema dialect to serialize tools into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemaDialect {
    /// `{name, description, input_schema}`. Permissive; only the common
    /// cleanup (inline `$ref`, strip `$schema`/`definitions`) applies.
    AnthropicNative,
    /// `{name, description, input_schema, strict: true}`. Strict mode sets
    /// `additionalProperties: false` on every object, strips unsupported grammar
    /// constraints (preserving hints in `description`), and keeps optional
    /// properties omitted from `required`.
    AnthropicStrict,
    /// OpenAI `{type:"function", function:{..., strict:true}}`. Strict mode
    /// sets `additionalProperties: false`, converts optional properties to
    /// nullable, and lists every property in `required`.
    OpenAiStrict,
    /// OpenAI `{type:"function", function:{...}}` without `strict`. The
    /// schema passes through apart from the common cleanup — in particular
    /// `additionalProperties` is preserved exactly as written.
    OpenAiLoose,
}

impl SchemaDialect {
    fn is_strict(self) -> bool {
        matches!(self, Self::AnthropicStrict | Self::OpenAiStrict)
    }
}

pub fn adapt_tools(tools: &[ToolDefinition], dialect: SchemaDialect) -> Vec<Value> {
    adapt_tools_with(tools, |_| dialect)
}

/// Adapt a structured-output JSON schema to `dialect` (`OpenAiStrict`,
/// `OpenAiLoose`, `AnthropicStrict`, or `AnthropicNative`).
pub fn adapt_output_schema(schema: &Value, dialect: SchemaDialect) -> Value {
    adapt_schema(schema, dialect)
}

/// Adapt `tools`, picking `strict` for tools with `t.strict && enable_strict`
/// and `loose` for all others.
pub fn adapt_tools_with_strict(
    tools: &[ToolDefinition],
    loose: SchemaDialect,
    strict: SchemaDialect,
    enable_strict: bool,
) -> Vec<Value> {
    adapt_tools_with(tools, |t| {
        if enable_strict && t.strict {
            strict
        } else {
            loose
        }
    })
}

fn adapt_tools_with(
    tools: &[ToolDefinition],
    mut dialect_for: impl FnMut(&ToolDefinition) -> SchemaDialect,
) -> Vec<Value> {
    let mut used_names: HashSet<String> = HashSet::new();
    tools
        .iter()
        .map(|t| {
            let dialect = dialect_for(t);
            let name = unique_name(sanitize_name(&t.name), &mut used_names);
            let schema = adapt_schema(&t.input_schema, dialect);
            let mut adapted = match dialect {
                SchemaDialect::AnthropicNative => json!({
                    "name": name,
                    "description": t.description,
                    "input_schema": schema,
                }),
                SchemaDialect::AnthropicStrict => json!({
                    "name": name,
                    "description": t.description,
                    "input_schema": schema,
                    "strict": true,
                }),
                SchemaDialect::OpenAiLoose => json!({
                    "type": "function",
                    "function": {
                        "name": name,
                        "description": t.description,
                        "parameters": schema,
                    }
                }),
                SchemaDialect::OpenAiStrict => json!({
                    "type": "function",
                    "function": {
                        "name": name,
                        "description": t.description,
                        "parameters": schema,
                        "strict": true,
                    }
                }),
            };
            if !t.input_examples.is_empty()
                && matches!(
                    dialect,
                    SchemaDialect::AnthropicNative | SchemaDialect::AnthropicStrict
                )
            {
                adapted["input_examples"] = Value::Array(t.input_examples.clone());
            }
            adapted
        })
        .collect()
}

/// Map every character outside `[a-zA-Z0-9_-]` to `_`, cap at 64, and never
/// return the empty string (an empty name is rejected by every provider).
pub(crate) fn sanitize_name(raw: &str) -> String {
    let mut s: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    s.truncate(64);
    if s.is_empty() {
        s.push_str("tool");
    }
    s
}

/// Deduplicate post-sanitization collisions with `_2`, `_3`, … while keeping
/// the result within the 64-char cap.
fn unique_name(base: String, used: &mut HashSet<String>) -> String {
    if used.insert(base.clone()) {
        return base;
    }
    for n in 2u32.. {
        let suffix = format!("_{n}");
        let mut candidate = base.clone();
        candidate.truncate(64 - suffix.len());
        candidate.push_str(&suffix);
        if used.insert(candidate.clone()) {
            return candidate;
        }
    }
    unreachable!("u32 suffixes exhausted")
}

/// Adapt one `input_schema` for `dialect`. Non-object schemas (`true`,
/// `false`, or malformed) pass through untouched — there is nothing to strip
/// and inventing structure here would be worse than sending them as-is.
fn adapt_schema(schema: &Value, dialect: SchemaDialect) -> Value {
    let definitions = collect_definitions(schema);
    let mut stack: Vec<String> = Vec::new();
    rewrite(schema, dialect, &definitions, &mut stack)
}

/// The `$ref` targets reachable from the schema root: `definitions` (draft-07,
/// what schemars 0.8 emits) and `$defs` (2019-09+).
fn collect_definitions(schema: &Value) -> Map<String, Value> {
    let mut defs = Map::new();
    for key in ["definitions", "$defs"] {
        if let Some(Value::Object(m)) = schema.get(key) {
            for (k, v) in m {
                defs.insert(k.clone(), v.clone());
            }
        }
    }
    defs
}

const SUPPORTED_STRICT_FORMATS: &[&str] = &[
    "date-time",
    "date",
    "time",
    "email",
    "uri",
    "uuid",
    "ipv4",
    "ipv6",
];

fn is_stripped_strict_keyword(key: &str, val: &Value) -> bool {
    match key {
        "minimum" | "maximum" | "exclusiveMinimum" | "exclusiveMaximum" | "multipleOf"
        | "minLength" | "maxLength" | "minItems" | "maxItems" | "uniqueItems" | "default" => true,
        "format" => val
            .as_str()
            .is_none_or(|fmt| !SUPPORTED_STRICT_FORMATS.contains(&fmt)),
        _ => false,
    }
}

fn append_constraint_notes(out: &mut Map<String, Value>, notes: &[String]) {
    if notes.is_empty() {
        return;
    }
    let suffix = format!("Constraints: {}.", notes.join(", "));
    let updated = match out.get("description").and_then(Value::as_str) {
        Some(existing) if !existing.trim().is_empty() => format!("{existing} ({suffix})"),
        _ => suffix,
    };
    out.insert("description".to_string(), Value::String(updated));
}

fn make_nullable(schema: &mut Value) {
    let Some(obj) = schema.as_object_mut() else {
        return;
    };

    if let Some(enum_vals) = obj.get_mut("enum").and_then(Value::as_array_mut) {
        if !enum_vals.iter().any(Value::is_null) {
            enum_vals.push(Value::Null);
        }
        if !obj.contains_key("type") {
            return;
        }
    }

    if let Some(ty) = obj.get_mut("type") {
        match ty {
            Value::String(s) if s != "null" => {
                let first = std::mem::take(s);
                *ty = Value::Array(vec![Value::String(first), Value::String("null".into())]);
                return;
            }
            Value::String(_) => return,
            Value::Array(arr) => {
                if !arr.iter().any(|v| v.as_str() == Some("null")) {
                    arr.push(Value::String("null".into()));
                }
                return;
            }
            _ => {}
        }
    }

    for branch_key in ["anyOf", "oneOf"] {
        if let Some(branches) = obj.get_mut(branch_key).and_then(Value::as_array_mut) {
            let already_nullable = branches
                .iter()
                .any(|b| b.get("type").and_then(Value::as_str) == Some("null"));
            if !already_nullable {
                branches.push(json!({ "type": "null" }));
            }
            return;
        }
    }

    let original = Value::Object(obj.clone());
    obj.clear();
    obj.insert("anyOf".to_string(), json!([original, { "type": "null" }]));
}

fn rewrite(
    node: &Value,
    dialect: SchemaDialect,
    defs: &Map<String, Value>,
    stack: &mut Vec<String>,
) -> Value {
    match node {
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|v| rewrite(v, dialect, defs, stack))
                .collect(),
        ),
        Value::Object(map) => {
            if let Some(Value::String(r)) = map.get("$ref")
                && let Some(def_name) = local_def_name(r)
                && !stack.iter().any(|s| s == def_name)
                && let Some(target) = defs.get(def_name)
            {
                stack.push(def_name.to_string());
                let resolved = rewrite(target, dialect, defs, stack);
                stack.pop();
                return resolved;
            }

            let strict = dialect.is_strict();
            let mut out = Map::new();
            let mut stripped_notes = Vec::new();
            for (k, v) in map {
                if k == "$ref" || k == "$schema" || k == "definitions" || k == "$defs" {
                    continue;
                }
                if strict && is_stripped_strict_keyword(k, v) {
                    if !matches!(k.as_str(), "default" | "format") {
                        stripped_notes.push(format!("{k}: {v}"));
                    }
                    continue;
                }
                out.insert(k.clone(), rewrite(v, dialect, defs, stack));
            }
            if strict {
                append_constraint_notes(&mut out, &stripped_notes);
            }

            let is_object_node = out.contains_key("properties")
                || out.get("type").and_then(Value::as_str) == Some("object");
            if is_object_node && strict {
                out.insert("additionalProperties".to_string(), Value::Bool(false));
                if dialect == SchemaDialect::OpenAiStrict {
                    let orig_required: HashSet<String> = out
                        .get("required")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default();
                    let all_props: Vec<Value> = if let Some(props) =
                        out.get_mut("properties").and_then(Value::as_object_mut)
                    {
                        for (prop_name, prop_schema) in props.iter_mut() {
                            if !orig_required.contains(prop_name) {
                                make_nullable(prop_schema);
                            }
                        }
                        props.keys().cloned().map(Value::String).collect()
                    } else {
                        Vec::new()
                    };
                    out.insert("required".to_string(), Value::Array(all_props));
                }
            }

            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// `#/definitions/Name` or `#/$defs/Name` → `Name`. Anything else (external
/// URLs, JSON-pointer paths into the schema body) is not resolvable here.
fn local_def_name(r: &str) -> Option<&str> {
    r.strip_prefix("#/definitions/")
        .or_else(|| r.strip_prefix("#/$defs/"))
        .filter(|name| !name.is_empty() && !name.contains('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shape schemars 0.8's `schema_for!` emits: `$schema` at the root, a
    /// `$ref` inside `properties`, the target under `definitions`, plus
    /// constructs that must survive untouched.
    fn schemars_like_tool() -> ToolDefinition {
        ToolDefinition {
            name: "Read".to_string(),
            description: "Reads a file".to_string(),
            input_schema: json!({
                "$schema": "http://json-schema.org/draft-07/schema#",
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "file_path": { "type": "string", "format": "path", "default": "/" },
                    "mode": { "enum": ["full", "head"] },
                    "range": { "$ref": "#/definitions/Range" },
                    "variant": { "oneOf": [ { "type": "string" }, { "type": "integer" } ] },
                    "alt": { "anyOf": [ { "type": "string" }, { "type": "null" } ] },
                },
                "required": ["file_path"],
                "definitions": {
                    "Range": {
                        "type": "object",
                        "properties": {
                            "start": { "type": "integer", "minimum": 0 },
                            "end": { "type": "integer" },
                        },
                        "required": ["start"],
                    }
                }
            }),
            strict: true,
            input_examples: Vec::new(),
        }
    }

    fn adapt_one(dialect: SchemaDialect) -> Value {
        adapt_tools(&[schemars_like_tool()], dialect)
            .pop()
            .expect("one tool in, one tool out")
    }

    fn schema_of(tool: &Value, dialect: SchemaDialect) -> &Value {
        match dialect {
            SchemaDialect::AnthropicNative | SchemaDialect::AnthropicStrict => {
                &tool["input_schema"]
            }
            SchemaDialect::OpenAiLoose | SchemaDialect::OpenAiStrict => {
                &tool["function"]["parameters"]
            }
        }
    }

    /// True if `key` appears as an object key anywhere in the tree.
    fn contains_key(v: &Value, key: &str) -> bool {
        match v {
            Value::Object(m) => m.contains_key(key) || m.values().any(|v| contains_key(v, key)),
            Value::Array(items) => items.iter().any(|v| contains_key(v, key)),
            _ => false,
        }
    }

    // ─── OpenAiStrict ────────────────────────────────────────────────────────

    #[test]
    fn strict_forces_additional_properties_false_and_full_required_recursively() {
        let tool = adapt_one(SchemaDialect::OpenAiStrict);
        let schema = schema_of(&tool, SchemaDialect::OpenAiStrict);
        assert_eq!(schema["additionalProperties"], json!(false));
        let mut required: Vec<&str> = schema["required"]
            .as_array()
            .expect("strict requires a full required list")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        required.sort_unstable();
        assert_eq!(required, ["alt", "file_path", "mode", "range", "variant"]);
        // The inlined nested object gets the same treatment.
        let nested = &schema["properties"]["range"];
        assert_eq!(nested["additionalProperties"], json!(false));
        let mut nested_req: Vec<&str> = nested["required"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        nested_req.sort_unstable();
        assert_eq!(nested_req, ["end", "start"]);
        assert_eq!(nested["properties"]["start"]["type"], json!("integer"));
        assert_eq!(
            nested["properties"]["end"]["type"],
            json!(["integer", "null"])
        );
        assert!(nested["properties"]["start"].get("minimum").is_none());
        assert_eq!(schema["properties"]["file_path"]["type"], json!("string"));
        assert!(schema["properties"]["file_path"].get("format").is_none());
        assert!(schema["properties"]["file_path"].get("default").is_none());
        assert_eq!(
            schema["properties"]["mode"]["enum"],
            json!(["full", "head", null])
        );
        assert_eq!(tool["function"]["strict"], json!(true));
    }

    #[test]
    fn anthropic_strict_keeps_optional_fields_and_strips_unsupported_keywords() {
        let tool = adapt_one(SchemaDialect::AnthropicStrict);
        assert_eq!(tool["strict"], json!(true));
        let schema = schema_of(&tool, SchemaDialect::AnthropicStrict);
        assert_eq!(schema["additionalProperties"], json!(false));
        assert_eq!(schema["required"], json!(["file_path"]));
        let nested = &schema["properties"]["range"];
        assert_eq!(nested["additionalProperties"], json!(false));
        assert_eq!(nested["required"], json!(["start"]));
        assert!(nested["properties"]["start"].get("minimum").is_none());
        assert!(
            nested["properties"]["start"]["description"]
                .as_str()
                .is_some_and(|d| d.contains("minimum: 0"))
        );
        assert!(schema["properties"]["file_path"].get("format").is_none());
    }

    #[test]
    fn adapt_tools_with_strict_only_enables_strict_for_opt_in_tools() {
        let mut non_strict = schemars_like_tool();
        non_strict.name = "McpThing".to_string();
        non_strict.strict = false;
        let strict_tool = schemars_like_tool();

        let out = adapt_tools_with_strict(
            &[strict_tool, non_strict],
            SchemaDialect::AnthropicNative,
            SchemaDialect::AnthropicStrict,
            true,
        );
        assert_eq!(out[0]["strict"], json!(true));
        assert!(out[1].get("strict").is_none());

        let disabled = adapt_tools_with_strict(
            &[schemars_like_tool()],
            SchemaDialect::OpenAiLoose,
            SchemaDialect::OpenAiStrict,
            false,
        );
        assert!(disabled[0]["function"].get("strict").is_none());
    }

    // ─── OpenAiLoose / AnthropicNative: common cleanup only ──────────────────

    #[test]
    fn loose_and_native_inline_refs_strip_schema_and_touch_nothing_else() {
        for dialect in [SchemaDialect::OpenAiLoose, SchemaDialect::AnthropicNative] {
            let tool = adapt_one(dialect);
            let schema = schema_of(&tool, dialect);
            assert!(!contains_key(schema, "$schema"), "{dialect:?}: {schema:#}");
            assert!(!contains_key(schema, "$ref"), "{dialect:?}: {schema:#}");
            assert!(
                !contains_key(schema, "definitions"),
                "{dialect:?}: {schema:#}"
            );
            // Preserved exactly as written — loose must NOT invent strict
            // constraints, and the author's `required` list survives.
            assert_eq!(schema["additionalProperties"], json!(false), "{dialect:?}");
            assert_eq!(schema["required"], json!(["file_path"]), "{dialect:?}");
            assert_eq!(
                schema["properties"]["range"]["properties"]["end"]["type"], "integer",
                "{dialect:?}: the ref target must be inlined in place"
            );
        }
    }

    #[test]
    fn wrappers_match_each_provider_wire_shape() {
        let native = adapt_one(SchemaDialect::AnthropicNative);
        assert!(native.get("input_schema").is_some());
        assert!(native.get("type").is_none());

        let loose = adapt_one(SchemaDialect::OpenAiLoose);
        assert_eq!(loose["type"], "function");
        assert_eq!(loose["function"]["name"], "Read");
        assert!(loose["function"].get("strict").is_none());
    }

    // ─── Names ───────────────────────────────────────────────────────────────

    #[test]
    fn invalid_names_are_sanitized_and_collisions_deduped() {
        let tool = |name: &str| ToolDefinition {
            name: name.to_string(),
            description: String::new(),
            input_schema: json!({"type": "object"}),
            strict: false,
            input_examples: Vec::new(),
        };
        let tools = [tool("my.tool"), tool("my tool"), tool("my_tool"), tool("")];
        let out = adapt_tools(&tools, SchemaDialect::AnthropicNative);
        let names: Vec<&str> = out.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["my_tool", "my_tool_2", "my_tool_3", "tool"]);
        let re_valid = |n: &str| {
            !n.is_empty()
                && n.len() <= 64
                && n.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        };
        assert!(names.iter().all(|n| re_valid(n)), "{names:?}");
    }

    #[test]
    fn valid_names_pass_through_untouched_and_long_names_are_capped() {
        assert_eq!(sanitize_name("Read"), "Read");
        assert_eq!(sanitize_name("mcp__server-1_list"), "mcp__server-1_list");
        let long = "x".repeat(80);
        assert_eq!(sanitize_name(&long).len(), 64);
    }

    // ─── Degenerate schemas ──────────────────────────────────────────────────

    #[test]
    fn ref_cycle_terminates_and_the_ref_key_still_dies() {
        let tool = ToolDefinition {
            name: "cyclic".to_string(),
            description: String::new(),
            input_schema: json!({
                "type": "object",
                "properties": { "node": { "$ref": "#/definitions/Node" } },
                "definitions": {
                    "Node": {
                        "type": "object",
                        "properties": { "next": { "$ref": "#/definitions/Node" } }
                    }
                }
            }),
            strict: false,
            input_examples: Vec::new(),
        };
        let out = adapt_tools(&[tool], SchemaDialect::AnthropicNative);
        let schema = &out[0]["input_schema"];
        // One level inlined; the cyclic re-entry degraded to a permissive
        // node; and no `$ref` key survived anywhere.
        assert_eq!(schema["properties"]["node"]["type"], "object");
        assert!(!contains_key(schema, "$ref"), "{schema:#}");
        assert!(!contains_key(schema, "definitions"), "{schema:#}");
    }

    #[test]
    fn unresolvable_ref_is_dropped_not_kept() {
        let tool = ToolDefinition {
            name: "ext".to_string(),
            description: String::new(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "x": { "$ref": "https://example.com/schema.json", "description": "kept" }
                }
            }),
            strict: false,
            input_examples: Vec::new(),
        };
        let out = adapt_tools(&[tool], SchemaDialect::AnthropicNative);
        let schema = &out[0]["input_schema"];
        assert!(!contains_key(schema, "$ref"), "{schema:#}");
        assert_eq!(schema["properties"]["x"]["description"], "kept");
    }

    #[test]
    fn non_object_schema_passes_through() {
        let tool = ToolDefinition {
            name: "odd".to_string(),
            description: String::new(),
            input_schema: json!(true),
            strict: false,
            input_examples: Vec::new(),
        };
        let out = adapt_tools(&[tool], SchemaDialect::AnthropicNative);
        assert_eq!(out[0]["input_schema"], json!(true));
    }

    #[test]
    fn input_examples_are_emitted_only_for_anthropic_dialects() {
        let tool = ToolDefinition {
            name: "Read".into(),
            description: "Read file".into(),
            input_schema: json!({"type": "object", "properties": {"file_path": {"type": "string"}}}),
            strict: true,
            input_examples: vec![json!({"file_path": "src/lib.rs"})],
        };

        for dialect in [
            SchemaDialect::AnthropicNative,
            SchemaDialect::AnthropicStrict,
        ] {
            let out = adapt_tools(std::slice::from_ref(&tool), dialect);
            assert_eq!(
                out[0]["input_examples"],
                json!([{"file_path": "src/lib.rs"}]),
                "{dialect:?}"
            );
        }

        for dialect in [SchemaDialect::OpenAiLoose, SchemaDialect::OpenAiStrict] {
            let out = adapt_tools(std::slice::from_ref(&tool), dialect);
            assert!(out[0].get("input_examples").is_none(), "{dialect:?}");
            assert!(
                out[0]["function"].get("input_examples").is_none(),
                "{dialect:?}"
            );
        }
    }

    #[test]
    fn adapt_output_schema_applies_dialect_rules() {
        let raw = json!({
            "$schema": "http://json-schema.org/draft-07/schema#",
            "type": "object",
            "properties": {
                "status": { "type": "string" },
                "note": { "type": "string", "minLength": 1 }
            },
            "required": ["status"]
        });

        let openai_strict = adapt_output_schema(&raw, SchemaDialect::OpenAiStrict);
        assert!(openai_strict.get("$schema").is_none());
        assert_eq!(openai_strict["additionalProperties"], json!(false));
        assert_eq!(
            openai_strict["properties"]["note"]["type"],
            json!(["string", "null"])
        );

        let openai_loose = adapt_output_schema(&raw, SchemaDialect::OpenAiLoose);
        assert!(openai_loose.get("$schema").is_none());
        assert!(openai_loose.get("additionalProperties").is_none());
        assert_eq!(openai_loose["required"], json!(["status"]));

        let anth_strict = adapt_output_schema(&raw, SchemaDialect::AnthropicStrict);
        assert_eq!(anth_strict["additionalProperties"], json!(false));
        assert_eq!(anth_strict["required"], json!(["status"]));
        assert!(anth_strict["properties"]["note"].get("minLength").is_none());
    }
}
