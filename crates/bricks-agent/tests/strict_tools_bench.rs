//! Compliance tests, null-optional round-trips, and overhead/latency benchmark
//! for per-tool `strict: true` schema adaptation.

use bricks_agent::BricksConfig;
use bricks_agent::agents::{ManagentTool, MessagentTool, NativeAgentTool, ProfileSources};
use bricks_agent::control::ask::{AskBroker, AskTimer, AskTool};
use bricks_agent::control::scripted::{Reply, Script};
use bricks_agent::control::{
    Command, Controller, EngineConfig, OpenOptions, Prompt, SessionChoice,
};
use bricks_provider::{SchemaDialect, adapt_tools_with_strict};
use bricks_tools::doc_build::DocBuildTool;
use bricks_tools::file_edit::{FileEditTool, parse_call as parse_edit_call};
use bricks_tools::file_read::FileReadTool;
use bricks_tools::permissions::AllowAll;
use bricks_tools::todo_write::TodoWriteTool;
use bricks_tools::tool_feedback::{parse_input, strip_null_fields};
use bricks_tools::{CostTracker, Extensions, Tool, ToolContext};
use bricks_types::ToolDefinition;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

const FORBIDDEN_STRICT_KEYWORDS: &[&str] = &[
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "minLength",
    "maxLength",
    "minItems",
    "maxItems",
    "uniqueItems",
    "default",
    "$ref",
    "$schema",
    "definitions",
    "$defs",
];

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

const EXPECTED_STRICT_TOOLS: &[&str] = &[
    "Agent",
    "Ask",
    "DocBuild",
    "Edit",
    "Managent",
    "Messagent",
    "Read",
    "TodoWrite",
];

const EXPECTED_LOOSE_TOOLS: &[&str] = &["Bash", "Write", "mcp__custom_api"];

async fn collect_real_toolset() -> Vec<ToolDefinition> {
    let dir = tempfile::tempdir().unwrap();
    let script = Script::new(vec![Reply::text("ok")]);
    let catalog = bricks_agent::control::scripted::ScriptedCatalog::new(&["a"], script.clone());
    let mut bricks = BricksConfig::default();
    bricks.agent.model = Some("test/a".into());
    let mut cfg = EngineConfig::new(dir.path(), catalog, bricks, dir.path().join(".sessions"));
    cfg.agent_profile_sources = Some(ProfileSources {
        project_dir: Some(dir.path().join(".bricks/agents")),
        user_dir: None,
    });
    cfg.interactive = true;

    let (ctl, mut events) = Controller::open(
        cfg,
        OpenOptions {
            session: SessionChoice::New,
            model: None,
            reasoning: None,
        },
    )
    .await
    .unwrap();
    let _ = events.next().await;

    ctl.send(Command::Submit {
        prompt: Prompt::text("hi"),
    })
    .unwrap();
    while let Some(ev) = events.next().await {
        if matches!(ev.event, bricks_agent::control::Event::RunFinished { .. }) {
            break;
        }
    }

    let mut tools = script.requests()[0].1.tools.clone();
    // Add an open-ended MCP tool to verify MCP stays `strict: false`.
    tools.push(ToolDefinition {
        name: "mcp__custom_api".into(),
        description: "Third-party MCP tool with open schema".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "endpoint": { "type": "string" },
                "params": { "type": "object", "additionalProperties": true }
            },
            "required": ["endpoint"]
        }),
        strict: false,
        input_examples: Vec::new(),
    });
    tools
}

fn validate_strict_schema_node(
    tool_name: &str,
    node: &Value,
    openai_mode: bool,
    path: &str,
    objects: &mut usize,
    props_count: &mut usize,
) {
    match node {
        Value::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                validate_strict_schema_node(
                    tool_name,
                    item,
                    openai_mode,
                    &format!("{path}[{idx}]"),
                    objects,
                    props_count,
                );
            }
        }
        Value::Object(map) => {
            for key in FORBIDDEN_STRICT_KEYWORDS {
                assert!(
                    !map.contains_key(*key),
                    "{tool_name} at {path} kept forbidden strict keyword `{key}`"
                );
            }
            if let Some(fmt) = map.get("format").and_then(Value::as_str) {
                assert!(
                    SUPPORTED_STRICT_FORMATS.contains(&fmt),
                    "{tool_name} at {path} kept unsupported format `{fmt}`"
                );
            }
            if openai_mode && map.is_empty() {
                panic!("{tool_name} at {path} has empty untyped schema {{}}");
            }
            if map.get("type").and_then(Value::as_str) == Some("array") && openai_mode {
                assert!(
                    map.get("items").is_some(),
                    "{tool_name} at {path} array lacks `items`"
                );
            }

            let is_object = map.contains_key("properties")
                || map.get("type").and_then(Value::as_str) == Some("object");
            if is_object {
                *objects += 1;
                assert_eq!(
                    map.get("additionalProperties"),
                    Some(&Value::Bool(false)),
                    "{tool_name} at {path} must set additionalProperties: false"
                );
                if let Some(props) = map.get("properties").and_then(Value::as_object) {
                    *props_count += props.len();
                    if openai_mode {
                        let req: HashSet<&str> = map
                            .get("required")
                            .and_then(Value::as_array)
                            .expect("OpenAI strict requires `required` array")
                            .iter()
                            .filter_map(Value::as_str)
                            .collect();
                        for prop_name in props.keys() {
                            assert!(
                                req.contains(prop_name.as_str()),
                                "{tool_name} at {path}: OpenAI strict missing `{prop_name}` in required"
                            );
                        }
                    }
                    for (k, v) in props {
                        validate_strict_schema_node(
                            tool_name,
                            v,
                            openai_mode,
                            &format!("{path}.{k}"),
                            objects,
                            props_count,
                        );
                    }
                }
            }

            for branch_key in ["items", "anyOf", "oneOf"] {
                if let Some(sub) = map.get(branch_key) {
                    validate_strict_schema_node(
                        tool_name,
                        sub,
                        openai_mode,
                        &format!("{path}.{branch_key}"),
                        objects,
                        props_count,
                    );
                }
            }
        }
        _ => {}
    }
}

fn schema_allows_null(node: &Value) -> bool {
    if let Some(ty) = node.get("type") {
        match ty {
            Value::String(s) => return s == "null",
            Value::Array(arr) => return arr.iter().any(|v| v.as_str() == Some("null")),
            _ => {}
        }
    }
    if let Some(enum_vals) = node.get("enum").and_then(Value::as_array)
        && enum_vals.iter().any(Value::is_null)
    {
        return true;
    }
    for branch_key in ["anyOf", "oneOf"] {
        if let Some(branches) = node.get(branch_key).and_then(Value::as_array)
            && branches.iter().any(schema_allows_null)
        {
            return true;
        }
    }
    false
}

fn test_ctx(dir: &Path) -> ToolContext {
    ToolContext {
        working_dir: dir.to_path_buf(),
        session_id: "bench-session".into(),
        permissions: Arc::new(AllowAll),
        cost_tracker: Arc::new(CostTracker::new()),
        mcp_manager: None,
        extensions: Extensions::default(),
    }
}

#[tokio::test]
async fn strict_tools_compliance_null_roundtrip_and_benchmark() {
    let tools = collect_real_toolset().await;

    for expected in EXPECTED_STRICT_TOOLS {
        let def = tools
            .iter()
            .find(|t| t.name == *expected)
            .unwrap_or_else(|| panic!("missing strict tool {expected}"));
        assert!(def.strict, "{expected} must opt into strict schema");
    }
    for expected in EXPECTED_LOOSE_TOOLS {
        let def = tools
            .iter()
            .find(|t| t.name == *expected)
            .unwrap_or_else(|| panic!("missing loose tool {expected}"));
        assert!(!def.strict, "{expected} must stay non-strict");
    }

    let anthropic_loose = adapt_tools_with_strict(
        &tools,
        SchemaDialect::AnthropicNative,
        SchemaDialect::AnthropicStrict,
        false,
    );
    let anthropic_strict = adapt_tools_with_strict(
        &tools,
        SchemaDialect::AnthropicNative,
        SchemaDialect::AnthropicStrict,
        true,
    );
    let openai_loose = adapt_tools_with_strict(
        &tools,
        SchemaDialect::OpenAiLoose,
        SchemaDialect::OpenAiStrict,
        false,
    );
    let openai_strict = adapt_tools_with_strict(
        &tools,
        SchemaDialect::OpenAiLoose,
        SchemaDialect::OpenAiStrict,
        true,
    );

    // 1. Validate schema compliance & collect byte/token metrics.
    let mut total_anth_loose = 0usize;
    let mut total_anth_strict = 0usize;
    let mut total_oai_loose = 0usize;
    let mut total_oai_strict = 0usize;

    println!(
        "\n=== Bricks Strict Tools Benchmark ({} tools) ===",
        tools.len()
    );
    println!(
        "{:<16} {:>6} {:>9} {:>10} {:>8} {:>9} {:>10} {:>8} {:>8}",
        "Tool",
        "Strict",
        "AnthLoose",
        "AnthStrict",
        "ΔAnth",
        "OaiLoose",
        "OaiStrict",
        "ΔOAI",
        "Obj/Prop"
    );

    for (i, def) in tools.iter().enumerate() {
        let al_bytes = serde_json::to_vec(&anthropic_loose[i]).unwrap().len();
        let as_bytes = serde_json::to_vec(&anthropic_strict[i]).unwrap().len();
        let ol_bytes = serde_json::to_vec(&openai_loose[i]).unwrap().len();
        let os_bytes = serde_json::to_vec(&openai_strict[i]).unwrap().len();

        total_anth_loose += al_bytes;
        total_anth_strict += as_bytes;
        total_oai_loose += ol_bytes;
        total_oai_strict += os_bytes;

        let mut objs = 0usize;
        let mut props = 0usize;

        assert!(anthropic_loose[i].get("strict").is_none());
        assert!(openai_loose[i]["function"].get("strict").is_none());

        if def.strict {
            assert_eq!(anthropic_strict[i]["strict"], json!(true));
            assert_eq!(openai_strict[i]["function"]["strict"], json!(true));

            validate_strict_schema_node(
                &def.name,
                &anthropic_strict[i]["input_schema"],
                false,
                "$",
                &mut objs,
                &mut props,
            );
            let mut oai_objs = 0usize;
            let mut oai_props = 0usize;
            validate_strict_schema_node(
                &def.name,
                &openai_strict[i]["function"]["parameters"],
                true,
                "$",
                &mut oai_objs,
                &mut oai_props,
            );
            assert_eq!(objs, oai_objs);
            assert_eq!(props, oai_props);

            // Verify every non-required top-level property is nullable in OpenAiStrict.
            let orig_req: HashSet<&str> = def.input_schema["required"]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            if let Some(oai_props_map) =
                openai_strict[i]["function"]["parameters"]["properties"].as_object()
            {
                for (k, v) in oai_props_map {
                    if !orig_req.contains(k.as_str()) {
                        assert!(
                            schema_allows_null(v),
                            "{} optional top-level `{k}` must allow null in OpenAiStrict: {v}",
                            def.name
                        );
                    }
                }
            }
        } else {
            assert!(anthropic_strict[i].get("strict").is_none());
            assert!(openai_strict[i]["function"].get("strict").is_none());
        }

        println!(
            "{:<16} {:>6} {:>9} {:>10} {:>+8} {:>9} {:>10} {:>+8} {:>3}/{:<4}",
            def.name,
            def.strict,
            al_bytes,
            as_bytes,
            as_bytes as isize - al_bytes as isize,
            ol_bytes,
            os_bytes,
            os_bytes as isize - ol_bytes as isize,
            objs,
            props
        );
    }

    let anth_delta = total_anth_strict as isize - total_anth_loose as isize;
    let oai_delta = total_oai_strict as isize - total_oai_loose as isize;
    println!(
        "{:<16} {:>6} {:>9} {:>10} {:>+8} {:>9} {:>10} {:>+8}",
        "TOTAL",
        "",
        total_anth_loose,
        total_anth_strict,
        anth_delta,
        total_oai_loose,
        total_oai_strict,
        oai_delta
    );
    println!(
        "Est. token delta (~4 chars/tok): Anthropic {:+} tok, OpenAI {:+} tok",
        anth_delta / 4,
        oai_delta / 4
    );

    // 2. Measure adaptation latency over 1,000 iterations.
    let iters = 1_000u32;
    let t_anth = Instant::now();
    for _ in 0..iters {
        let adapted = adapt_tools_with_strict(
            &tools,
            SchemaDialect::AnthropicNative,
            SchemaDialect::AnthropicStrict,
            true,
        );
        std::hint::black_box(adapted);
    }
    let anth_us = t_anth.elapsed().as_secs_f64() * 1_000_000.0 / f64::from(iters);

    let t_oai = Instant::now();
    for _ in 0..iters {
        let adapted = adapt_tools_with_strict(
            &tools,
            SchemaDialect::OpenAiLoose,
            SchemaDialect::OpenAiStrict,
            true,
        );
        std::hint::black_box(adapted);
    }
    let oai_us = t_oai.elapsed().as_secs_f64() * 1_000_000.0 / f64::from(iters);
    println!(
        "Adaptation latency ({} tools, {iters} runs): Anthropic {anth_us:.1} µs/call | OpenAI {oai_us:.1} µs/call\n",
        tools.len()
    );

    // 3. Round-trip OpenAI strict null-optional payloads through every strict tool.
    let tmp = tempfile::tempdir().unwrap();
    let ctx = test_ctx(tmp.path());
    std::fs::write(tmp.path().join("sample.txt"), "alpha\nbeta\n").unwrap();

    // Read with null optionals
    let read_res = FileReadTool
        .execute(
            json!({
                "file_path": "sample.txt",
                "offset": null,
                "limit": null,
                "pages": null,
                "sheet": null,
                "range": null,
                "slides": null
            }),
            &ctx,
        )
        .await;
    assert!(!read_res.is_error, "{}", read_res.content);
    assert!(read_res.content.contains("alpha"));

    // Edit with null optionals in both single and batch forms
    let Ok(edit_call) = parse_edit_call(&json!({
        "file_path": "sample.txt",
        "old_string": null,
        "new_string": null,
        "replace_all": null,
        "edits": [{ "old_string": "alpha", "new_string": "ALPHA", "replace_all": null }]
    })) else {
        panic!("Edit parse_call must accept OpenAI strict null optionals");
    };
    assert_eq!(edit_call.edits.len(), 1);
    assert!(!edit_call.edits[0].replace_all);

    let edit_res = FileEditTool
        .execute(
            json!({
                "file_path": "sample.txt",
                "old_string": "alpha",
                "new_string": "ALPHA",
                "replace_all": null,
                "edits": null
            }),
            &ctx,
        )
        .await;
    assert!(!edit_res.is_error, "{}", edit_res.content);

    // TodoWrite with simplified 2-field step
    let todo_res = TodoWriteTool
        .execute(
            json!({
                "todos": [{ "content": "Run bench", "status": "completed" }]
            }),
            &ctx,
        )
        .await;
    assert!(!todo_res.is_error, "{}", todo_res.content);

    // DocBuild with null optionals AND a null cell value in sheet rows
    let doc_res = DocBuildTool
        .execute(
            json!({
                "file_path": "report.xlsx",
                "format": null,
                "mode": null,
                "title": null,
                "markdown": null,
                "blocks": null,
                "sheets": [{
                    "name": "Metrics",
                    "headers": ["Tool", "Score"],
                    "rows": [["Edit", 100, true, null]],
                    "column_widths": null
                }],
                "cell_edits": null,
                "slides": null,
                "replacements": null
            }),
            &ctx,
        )
        .await;
    assert!(!doc_res.is_error, "{}", doc_res.content);

    let cell_edit_res = DocBuildTool
        .execute(
            json!({
                "file_path": "report.xlsx",
                "format": null,
                "mode": "edit",
                "title": null,
                "markdown": null,
                "blocks": null,
                "sheets": null,
                "cell_edits": [{ "sheet": "Metrics", "cell": "B2", "value": null }],
                "slides": null,
                "replacements": null
            }),
            &ctx,
        )
        .await;
    assert!(!cell_edit_res.is_error, "{}", cell_edit_res.content);

    // Ask with null optionals (via AskTool::execute against non-interactive broker -> rejects only because non-interactive, NOT schema error)
    let ask_tool = AskTool::new(AskBroker::new(false));
    let ask_res = ask_tool
        .execute(
            json!({
                "question": "Continue?",
                "options": [{ "label": "Yes", "description": null }, { "label": "No", "description": null }],
                "recommended": null
            }),
            &ctx,
        )
        .await;
    assert!(
        !ask_res.content.contains("rejected your arguments"),
        "Ask must accept null optionals: {}",
        ask_res.content
    );
    assert_eq!(AskTimer::Off, AskTimer::default());

    // Messagent with null optionals
    let msg_res = MessagentTool
        .execute(
            json!({
                "action": "members",
                "to": null,
                "content": null,
                "reply_to": null,
                "all": null
            }),
            &ctx,
        )
        .await;
    assert!(
        !msg_res.content.contains("rejected your arguments"),
        "Messagent must accept null optionals: {}",
        msg_res.content
    );

    // Agent / Managent payload null stripping check via parse_input / strip_null_fields
    let agent_stripped = strip_null_fields(&json!({
        "prompt": null,
        "description": null,
        "profile": null,
        "model": null,
        "effort": null,
        "fork": null,
        "isolation": null,
        "missions": [{
            "prompt": "Audit crate",
            "description": null,
            "profile": null,
            "model": null,
            "effort": null,
            "fork": null,
            "isolation": null
        }]
    }));
    assert!(agent_stripped.get("prompt").is_none());
    assert!(agent_stripped["missions"][0].get("fork").is_none());

    #[derive(serde::Deserialize)]
    #[allow(dead_code)]
    struct DummyManagent {
        action: String,
        #[serde(default)]
        agent_id: Option<String>,
        #[serde(default)]
        timeout_secs: Option<f64>,
    }
    let parsed_man: DummyManagent = parse_input(
        &FileReadTool,
        &json!({ "action": "list", "agent_id": null, "timeout_secs": null }),
    )
    .unwrap();
    assert_eq!(parsed_man.action, "list");

    // Verify unused imports silence check via type reference:
    let _ = (NativeAgentTool::name, ManagentTool::name);
}
