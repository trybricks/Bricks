//! Execution engine for the unified `Browser` tool's actions.

use super::super::cdp::{DEFAULT_CDP_TIMEOUT, TabCdpClient};
use super::super::snapshot;
use super::super::{
    BrowserService, OriginTrust, check_redirect_ssrf, classify_url_origin, validate_browser_url,
};
use super::overlay::{self, AnnotateItem, CoordSpace};
use super::policy::{origin_label, resolve_upload_files, with_host_facts, wrap_untrusted};
use base64::Engine as _;
use bricks_tools::image_prep::{ImagePrepOptions, MAX_IMAGE_RAW_BYTES, prepare_image_bytes};
use bricks_tools::tool_feedback::strip_null_fields;
use bricks_tools::{RunCancel, ToolContext, ToolImage, ToolResult};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_WAIT_MS: u64 = 30_000;
const DEFAULT_WAIT_TIMEOUT_MS: u64 = 10_000;
const DEFAULT_SNAPSHOT_MAX_NODES: usize = 250;
const DEFAULT_SNAPSHOT_MAX_CHARS: usize = 16_000;
const DEFAULT_SCREENSHOT_MAX_LABELS: usize = 40;
const DEFAULT_SCROLL_AMOUNT: f64 = 600.0;
const MAX_BATCH_STEPS: usize = 30;
const MAX_OBSERVATION_LOG_ITEMS: usize = 5;
const MAX_RESPONSE_BODY_CHARS: usize = 16_000;
const DEFAULT_HANDOFF_TIMEOUT_SECS: u64 = 300;

/// Dispatches a `Browser` tool call and always attaches `host_facts` metadata.
pub async fn execute_browser_action(
    browser: &Arc<BrowserService>,
    input: Value,
    ctx: &ToolContext,
) -> ToolResult {
    let clean = strip_null_fields(&input);
    let preferred_tab = opt_str_nonempty(&clean, &["tab_id"]).map(String::from);
    let result = dispatch_action(browser, &clean, ctx, false).await;
    with_host_facts(result, browser, preferred_tab.as_deref())
}

async fn dispatch_action(
    browser: &Arc<BrowserService>,
    input: &Value,
    ctx: &ToolContext,
    in_batch: bool,
) -> ToolResult {
    let Some(action) = opt_str_nonempty(input, &["action"]).map(|s| s.to_ascii_lowercase()) else {
        return ToolResult::error(
            "Missing required parameter 'action'. Valid actions: open, navigate, tabs, snapshot, \
             screenshot, zoom, click, hover, drag, fill, type, press, scroll, wait, dialog, \
             upload, viewport, eval, logs, handoff, batch.",
        );
    };

    match action.as_str() {
        "open" => handle_open(browser, input, ctx).await,
        "navigate" => handle_navigate(browser, input, ctx).await,
        "tabs" => handle_tabs(browser, input, ctx),
        "snapshot" => handle_snapshot(browser, input, ctx).await,
        "screenshot" => handle_screenshot(browser, input, ctx).await,
        "zoom" => handle_zoom(browser, input, ctx).await,
        "click" => handle_click(browser, input, ctx, in_batch).await,
        "hover" => handle_hover(browser, input, ctx, in_batch).await,
        "drag" => handle_drag(browser, input, ctx, in_batch).await,
        "fill" => handle_fill(browser, input, ctx, in_batch).await,
        "type" => handle_type(browser, input, ctx, in_batch).await,
        "press" => handle_press(browser, input, ctx, in_batch).await,
        "scroll" => handle_scroll(browser, input, ctx, in_batch).await,
        "wait" => handle_wait(browser, input, ctx).await,
        "dialog" => handle_dialog(browser, input, ctx, in_batch).await,
        "upload" => handle_upload(browser, input, ctx, in_batch).await,
        "viewport" => handle_viewport(browser, input, ctx, in_batch).await,
        "eval" => handle_eval(browser, input, ctx).await,
        "logs" => handle_logs(browser, input, ctx).await,
        "handoff" => handle_handoff(browser, input, ctx).await,
        "batch" => handle_batch(browser, input, ctx, in_batch).await,
        other => ToolResult::error(format!(
            "Unknown Browser action '{other}'. Valid actions: open, navigate, tabs, snapshot, \
             screenshot, zoom, click, hover, drag, fill, type, press, scroll, wait, dialog, \
             upload, viewport, eval, logs, handoff, batch."
        )),
    }
}

// ─── Navigation & Tab Management ─────────────────────────────────────────────

async fn handle_open(
    browser: &Arc<BrowserService>,
    input: &Value,
    ctx: &ToolContext,
) -> ToolResult {
    if let Err(err) = browser.ensure_agent_allowed() {
        return ToolResult::error(err);
    }
    let raw_url = opt_str_nonempty(input, &["url"]).unwrap_or("about:blank");
    let parsed = match validate_browser_url(raw_url) {
        Ok(u) => u,
        Err(e) => return ToolResult::error(e),
    };
    let activate = opt_bool(input, &["activate"], true);
    let prev_active = if !activate {
        browser.state().active_tab_id
    } else {
        None
    };

    if let OriginTrust::External(origin) = classify_url_origin(parsed.as_str()) {
        browser.approve_origin(origin);
    }

    let state = match browser.create_tab(Some(parsed.to_string())) {
        Ok(s) => s,
        Err(e) => return ToolResult::error(e.message),
    };
    let new_tab_id = state.active_tab_id.unwrap_or_default();

    if !activate
        && let Some(prev) = prev_active
        && prev != new_tab_id
    {
        let _ = browser.activate_tab(&prev);
    }
    browser.mark_agent_tab_controlled(&new_tab_id, &ctx.session_id);

    let pre = sample_pre_action(browser, &new_tab_id);
    if parsed.as_str() != "about:blank" {
        browser
            .settle_after_action(&new_tab_id, Duration::from_millis(1200))
            .await;
    }

    if let Some(final_url) = tab_url(browser, &new_tab_id)
        && let Err(ssrf_err) = check_redirect_ssrf(parsed.as_str(), &final_url)
    {
        let _ = browser.close_tab(&new_tab_id);
        return ToolResult::error(ssrf_err);
    }

    let summary = format!(
        "Opened tab {new_tab_id} ({}, activate={activate}).",
        tab_url(browser, &new_tab_id).unwrap_or_else(|| parsed.to_string())
    );
    finish_observed_action(browser, &new_tab_id, pre, summary, input, ctx, false).await
}

async fn handle_navigate(
    browser: &Arc<BrowserService>,
    input: &Value,
    ctx: &ToolContext,
) -> ToolResult {
    if let Err(err) = browser.ensure_agent_allowed() {
        return ToolResult::error(err);
    }
    let Some(raw_url) = opt_str_nonempty(input, &["url"]) else {
        return ToolResult::error(
            "'url' is required for Browser(action=\"navigate\") — pass an http(s) URL, 'about:blank', 'back', 'forward', or 'reload'.",
        );
    };
    let tab_id_opt = opt_str_nonempty(input, &["tab_id"]);

    enum NavMode<'a> {
        Back,
        Forward,
        Reload,
        Goto(&'a str),
    }

    let mode = match raw_url.to_ascii_lowercase().as_str() {
        "back" => NavMode::Back,
        "forward" => NavMode::Forward,
        "reload" => NavMode::Reload,
        _ => NavMode::Goto(raw_url),
    };

    let initial_url_for_ssrf = match mode {
        NavMode::Goto(u) => match validate_browser_url(u) {
            Ok(parsed) => {
                if let OriginTrust::External(origin) = classify_url_origin(parsed.as_str()) {
                    browser.approve_origin(origin);
                }
                parsed.to_string()
            }
            Err(e) => return ToolResult::error(e),
        },
        _ => tab_id_opt
            .and_then(|id| tab_url(browser, id))
            .or_else(|| {
                let s = browser.state();
                s.active_tab_id
                    .as_deref()
                    .and_then(|id| s.tabs.iter().find(|t| t.id == id))
                    .map(|t| t.url.clone())
            })
            .unwrap_or_else(|| "about:blank".to_string()),
    };

    let target_hint = tab_id_opt
        .map(String::from)
        .or_else(|| browser.state().active_tab_id);
    let pre = target_hint
        .as_deref()
        .and_then(|id| sample_pre_action(browser, id));

    let res = match mode {
        NavMode::Back => browser.go_back(tab_id_opt).map_err(|e| e.message),
        NavMode::Forward => browser.go_forward(tab_id_opt).map_err(|e| e.message),
        NavMode::Reload => browser.reload(tab_id_opt).map_err(|e| e.message),
        NavMode::Goto(_) => browser
            .navigate(tab_id_opt, &initial_url_for_ssrf)
            .map_err(|e| e.message),
    };

    let state = match res {
        Ok(s) => s,
        Err(e) => return ToolResult::error(e),
    };
    browser.mark_agent_panel_requested(&ctx.session_id);

    let target_id = tab_id_opt
        .map(String::from)
        .or(state.active_tab_id)
        .unwrap_or_default();

    browser
        .settle_after_action(&target_id, Duration::from_millis(1200))
        .await;

    if matches!(mode, NavMode::Goto(_) | NavMode::Reload)
        && let Some(final_url) = tab_url(browser, &target_id)
        && let Err(ssrf_err) = check_redirect_ssrf(&initial_url_for_ssrf, &final_url)
    {
        let _ = browser.navigate(Some(&target_id), "about:blank");
        return ToolResult::error(ssrf_err);
    }

    let verb = match mode {
        NavMode::Back => "back",
        NavMode::Forward => "forward",
        NavMode::Reload => "reload",
        NavMode::Goto(_) => "goto",
    };
    let current = browser.state();
    let tab_info = current.tabs.iter().find(|t| t.id == target_id);
    let summary = match tab_info {
        Some(t) => format!(
            "Tab {} navigated ({verb}): {} (loading: {}).",
            t.id, t.url, t.loading
        ),
        None => format!("Navigation '{verb}' dispatched."),
    };
    finish_observed_action(browser, &target_id, pre, summary, input, ctx, false).await
}

fn handle_tabs(browser: &Arc<BrowserService>, input: &Value, ctx: &ToolContext) -> ToolResult {
    if let Err(err) = browser.ensure_agent_allowed() {
        return ToolResult::error(err);
    }
    let op = opt_str_nonempty(input, &["tab_action", "op"])
        .unwrap_or("list")
        .to_ascii_lowercase();

    match op.as_str() {
        "list" => {
            browser.mark_agent_panel_requested(&ctx.session_id);
            let state = browser.state();
            if state.tabs.is_empty() {
                return ToolResult::success("No browser tabs are open.");
            }
            let lines: Vec<String> = state
                .tabs
                .iter()
                .map(|t| {
                    let active = if state.active_tab_id.as_deref() == Some(t.id.as_str()) {
                        " [active]"
                    } else {
                        ""
                    };
                    let loading = if t.loading { " (loading)" } else { "" };
                    let origin = origin_label(&t.url);
                    let framed_title = wrap_untrusted(&origin, &t.title);
                    format!("- {}{active}: {} ({}){loading}", t.id, t.url, framed_title)
                })
                .collect();
            ToolResult::success(lines.join("\n"))
        }
        "activate" => {
            let Some(tab_id) = opt_str_nonempty(input, &["tab_id"]) else {
                return ToolResult::error(
                    "'tab_id' is required for tabs(tab_action=\"activate\").",
                );
            };
            match browser.activate_tab(tab_id) {
                Ok(_) => {
                    browser.mark_agent_panel_requested(&ctx.session_id);
                    ToolResult::success(format!("Activated browser tab {tab_id}."))
                }
                Err(e) => ToolResult::error(e.message),
            }
        }
        "close" => {
            let Some(tab_id) = opt_str_nonempty(input, &["tab_id"]) else {
                return ToolResult::error("'tab_id' is required for tabs(tab_action=\"close\").");
            };
            match browser.close_tab(tab_id) {
                Ok(_) => ToolResult::success(format!("Closed browser tab {tab_id}.")),
                Err(e) => ToolResult::error(e.message),
            }
        }
        other => ToolResult::error(format!(
            "Unknown tab_action '{other}'. Use 'list', 'activate', or 'close'."
        )),
    }
}

// ─── Observation: snapshot, screenshot, zoom, logs ───────────────────────────

async fn handle_snapshot(
    browser: &Arc<BrowserService>,
    input: &Value,
    ctx: &ToolContext,
) -> ToolResult {
    let tab = match browser.begin_agent_action(
        &ctx.session_id,
        opt_str_nonempty(input, &["tab_id"]),
        false,
    ) {
        Ok(t) => t,
        Err(e) => return ToolResult::error(e),
    };

    let interactive = opt_bool(input, &["interactive", "interactive_only"], true);
    let max_nodes = opt_u64(input, &["max_nodes"])
        .map(|n| (n as usize).clamp(1, 1000))
        .unwrap_or(DEFAULT_SNAPSHOT_MAX_NODES);
    let max_chars = opt_u64(input, &["max_chars"])
        .map(|n| (n as usize).clamp(500, 40_000))
        .unwrap_or(DEFAULT_SNAPSHOT_MAX_CHARS);
    let include_bounds = opt_bool(input, &["include_bounds"], false);
    let include_text = opt_bool(input, &["include_text"], false);

    let generation = tab.cdp.generation();
    let ax_res = match tab
        .cdp
        .call(
            "Accessibility.getFullAXTree",
            json!({}),
            DEFAULT_CDP_TIMEOUT,
        )
        .await
    {
        Ok(v) => v,
        Err(e) => return ToolResult::error(e),
    };
    let nodes = ax_res
        .get("nodes")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let (tree, mut refs, truncated) =
        snapshot::build_ax_snapshot(nodes, interactive, max_nodes, max_chars, generation);

    let bounds_map = if include_bounds && !refs.is_empty() {
        let collected = snapshot::collect_ref_bounds(&tab.cdp, &refs, max_nodes.min(100)).await;
        for (k, b) in &collected {
            if let Some(target) = refs.get_mut(k) {
                target.bounds = Some(*b);
            }
        }
        collected
    } else {
        HashMap::new()
    };

    let page_text = if include_text {
        read_page_text(&tab.cdp).await
    } else {
        None
    };

    let ref_count = refs.len();
    browser.store_tab_refs(&tab.id, refs);

    let origin = origin_label(&tab.url);
    let mut body = String::new();
    body.push_str(&format!("Title: {}\n", tab.title));
    body.push_str("Accessibility tree:\n");
    body.push_str(if tree.is_empty() { "(empty)" } else { &tree });
    if truncated {
        body.push_str("\n[tree truncated to budget; adjust max_nodes/max_chars or scroll]");
    }
    if include_bounds && !bounds_map.is_empty() {
        let vp = browser
            .viewport_dimensions(&tab.id)
            .await
            .unwrap_or((1280.0, 800.0));
        body.push_str("\n\nElement bounds:");
        let mut keys: Vec<&String> = bounds_map.keys().collect();
        keys.sort_by_key(|k| ref_sort_num(k));
        for k in keys {
            if let Some(b) = bounds_map.get(k) {
                let (nx, ny) =
                    overlay::viewport_to_normalized(b.x + b.width / 2.0, b.y + b.height / 2.0, vp);
                body.push_str(&format!(
                    "\n- [{k}] center_norm=({nx},{ny}) px=({:.0},{:.0},{:.0},{:.0})",
                    b.x, b.y, b.width, b.height
                ));
            }
        }
    }
    if let Some(text) = page_text {
        body.push_str("\n\nPage text:\n");
        body.push_str(&text);
    }

    let framed = wrap_untrusted(&origin, &body);
    let out = format!(
        "Tab: {}\nURL: {}\nRefs: {}\n\n{}",
        tab.id, tab.url, ref_count, framed
    );

    ToolResult::success(out).with_metadata(json!({
        "tab_id": tab.id,
        "url": tab.url,
        "title": tab.title,
        "ref_count": ref_count,
        "truncated": truncated,
        "generation": generation,
    }))
}

async fn handle_screenshot(
    browser: &Arc<BrowserService>,
    input: &Value,
    ctx: &ToolContext,
) -> ToolResult {
    let tab = match browser.begin_agent_action(
        &ctx.session_id,
        opt_str_nonempty(input, &["tab_id"]),
        false,
    ) {
        Ok(t) => t,
        Err(e) => return ToolResult::error(e),
    };
    let full_page = opt_bool(input, &["full_page"], false);
    let annotate = opt_bool(input, &["annotate"], false);
    let max_labels = opt_u64(input, &["max_labels"])
        .map(|n| (n as usize).clamp(1, 100))
        .unwrap_or(DEFAULT_SCREENSHOT_MAX_LABELS);

    let png_bytes = match capture_png_bytes(&tab.cdp, full_page).await {
        Ok(b) => b,
        Err(e) => return ToolResult::error(e),
    };

    if !annotate {
        let image = match build_tool_image(&png_bytes, "browser-screenshot.png") {
            Ok(i) => i,
            Err(e) => return ToolResult::error(e),
        };
        let summary = format!(
            "Captured PNG screenshot of tab {} ({}, {} bytes).",
            tab.id, tab.url, image.bytes
        );
        return ToolResult::success(summary).with_images(vec![image]);
    }

    let generation = tab.cdp.generation();
    let ax_res = match tab
        .cdp
        .call(
            "Accessibility.getFullAXTree",
            json!({}),
            DEFAULT_CDP_TIMEOUT,
        )
        .await
    {
        Ok(v) => v,
        Err(e) => return ToolResult::error(e),
    };
    let nodes = ax_res
        .get("nodes")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let (_, mut refs, _) = snapshot::build_ax_snapshot(
        nodes,
        true,
        DEFAULT_SNAPSHOT_MAX_NODES,
        DEFAULT_SNAPSHOT_MAX_CHARS,
        generation,
    );

    let bounds_map = snapshot::collect_ref_bounds(&tab.cdp, &refs, max_labels).await;
    for (k, b) in &bounds_map {
        if let Some(target) = refs.get_mut(k) {
            target.bounds = Some(*b);
        }
    }

    let mut items: Vec<AnnotateItem> = bounds_map
        .iter()
        .filter_map(|(ref_id, bounds)| {
            let target = refs.get(ref_id)?;
            Some(AnnotateItem {
                ref_id: ref_id.clone(),
                role: target.role.clone(),
                name: target.name.clone(),
                bounds: *bounds,
            })
        })
        .collect();
    items.sort_by(|a, b| ref_sort_num(&a.ref_id).cmp(&ref_sort_num(&b.ref_id)));
    items.truncate(max_labels);

    browser.store_tab_refs(&tab.id, refs);
    let viewport = browser
        .viewport_dimensions(&tab.id)
        .await
        .unwrap_or((1280.0, 800.0));

    let overlay_res =
        match overlay::annotate_screenshot_png(&png_bytes, viewport, &items, full_page) {
            Ok(r) => r,
            Err(e) => return ToolResult::error(e),
        };

    let image = match build_tool_image(&overlay_res.png_bytes, "browser-screenshot-annotated.png") {
        Ok(i) => i,
        Err(e) => return ToolResult::error(e),
    };

    let origin = origin_label(&tab.url);
    let legend_body = if overlay_res.legend_lines.is_empty() {
        "(no visible interactive elements with bounding boxes found)".to_string()
    } else {
        overlay_res.legend_lines.join("\n")
    };
    let summary = format!(
        "Captured Set-of-Marks annotated screenshot of tab {} ({}, {} labels, {} bytes).\n\n{}",
        tab.id,
        tab.url,
        overlay_res.labeled_count,
        image.bytes,
        wrap_untrusted(&origin, &legend_body)
    );
    ToolResult::success(summary)
        .with_images(vec![image])
        .with_metadata(json!({
            "tab_id": tab.id,
            "labeled_count": overlay_res.labeled_count,
            "generation": generation,
        }))
}

async fn handle_zoom(
    browser: &Arc<BrowserService>,
    input: &Value,
    ctx: &ToolContext,
) -> ToolResult {
    let Some(region) = opt_region(input) else {
        return ToolResult::error(
            "'region' is required for Browser(action=\"zoom\") as [x0, y0, x1, y1].",
        );
    };
    let coord_space = match CoordSpace::parse(opt_str_nonempty(input, &["coord_space"])) {
        Ok(c) => c,
        Err(e) => return ToolResult::error(e),
    };
    let full_page = opt_bool(input, &["full_page"], false);

    let tab = match browser.begin_agent_action(
        &ctx.session_id,
        opt_str_nonempty(input, &["tab_id"]),
        false,
    ) {
        Ok(t) => t,
        Err(e) => return ToolResult::error(e),
    };

    let png_bytes = match capture_png_bytes(&tab.cdp, full_page).await {
        Ok(b) => b,
        Err(e) => return ToolResult::error(e),
    };
    let viewport = browser
        .viewport_dimensions(&tab.id)
        .await
        .unwrap_or((1280.0, 800.0));

    let cropped = match overlay::crop_screenshot_png(&png_bytes, viewport, region, coord_space) {
        Ok(c) => c,
        Err(e) => return ToolResult::error(e),
    };
    let image = match build_tool_image(&cropped.png_bytes, "browser-zoom.png") {
        Ok(i) => i,
        Err(e) => return ToolResult::error(e),
    };
    let summary = format!(
        "Zoomed screenshot of tab {} cropped to x={}..{}, y={}..{} ({}x{} px from {}x{} px, {} bytes).",
        tab.id,
        cropped.crop_x,
        cropped.crop_x + cropped.crop_w,
        cropped.crop_y,
        cropped.crop_y + cropped.crop_h,
        cropped.crop_w,
        cropped.crop_h,
        cropped.src_w,
        cropped.src_h,
        image.bytes
    );
    ToolResult::success(summary).with_images(vec![image])
}

async fn handle_logs(
    browser: &Arc<BrowserService>,
    input: &Value,
    ctx: &ToolContext,
) -> ToolResult {
    let tab = match browser.begin_agent_action(
        &ctx.session_id,
        opt_str_nonempty(input, &["tab_id"]),
        false,
    ) {
        Ok(t) => t,
        Err(e) => return ToolResult::error(e),
    };
    let origin = origin_label(&tab.url);

    if let Some(request_id) = opt_str_nonempty(input, &["request_id"]) {
        return match tab.cdp.get_response_body(request_id).await {
            Ok((body, base64_encoded)) => {
                let (display_body, truncated) = clip_body(&body, MAX_RESPONSE_BODY_CHARS);
                let header = if base64_encoded {
                    format!(
                        "Response body for request '{request_id}' (base64Encoded=true, {} chars{}):",
                        body.chars().count(),
                        if truncated { ", truncated" } else { "" }
                    )
                } else {
                    format!(
                        "Response body for request '{request_id}' ({} chars{}):",
                        body.chars().count(),
                        if truncated { ", truncated" } else { "" }
                    )
                };
                ToolResult::success(format!(
                    "{header}\n{}",
                    wrap_untrusted(&origin, &display_body)
                ))
            }
            Err(e) => ToolResult::error(e),
        };
    }

    let kind = opt_str_nonempty(input, &["kind"])
        .unwrap_or("console")
        .to_ascii_lowercase();
    if !matches!(kind.as_str(), "console" | "network" | "all") {
        return ToolResult::error(format!(
            "Unknown logs kind '{kind}'. Use 'console', 'network', or 'all'."
        ));
    }

    let level = opt_str_nonempty(input, &["level"]);
    let search = opt_str_nonempty(input, &["search"]).map(|s| s.to_ascii_lowercase());
    let limit = opt_u64(input, &["limit"])
        .map(|n| (n as usize).clamp(1, 200))
        .unwrap_or(50);
    let clear = opt_bool(input, &["clear"], false);

    let mut sections = Vec::new();
    if kind == "console" || kind == "all" {
        let entries = tab.cdp.console_logs(level, 200, clear);
        let mut lines: Vec<String> = entries
            .iter()
            .map(|e| {
                let loc = match (&e.url, e.line_number) {
                    (Some(u), Some(l)) => format!(" ({u}:{l})"),
                    (Some(u), None) => format!(" ({u})"),
                    _ => String::new(),
                };
                format!("[{}] {}{loc}", e.level, e.text)
            })
            .filter(|line| matches_search(line, search.as_deref()))
            .collect();
        if lines.len() > limit {
            lines.drain(0..(lines.len() - limit));
        }
        if lines.is_empty() {
            sections.push(format!("Console logs (tab {}): (none)", tab.id));
        } else {
            sections.push(format!(
                "Console logs (tab {}, {} entry/entries):\n{}",
                tab.id,
                lines.len(),
                wrap_untrusted(&origin, &lines.join("\n"))
            ));
        }
    }

    if kind == "network" || kind == "all" {
        let entries = tab.cdp.network_logs(None, None, 200, clear);
        let mut lines: Vec<String> = entries
            .iter()
            .map(|e| {
                let status = match (e.status, &e.error) {
                    (Some(code), _) => format!("{code}"),
                    (None, Some(err)) => format!("FAILED({err})"),
                    (None, None) => "pending".into(),
                };
                let rtype = e
                    .resource_type
                    .as_deref()
                    .map(|t| format!(" [{t}]"))
                    .unwrap_or_default();
                format!(
                    "[id={}] {} {} -> {}{rtype}",
                    e.request_id, e.method, e.url, status
                )
            })
            .filter(|line| matches_search(line, search.as_deref()))
            .collect();
        if lines.len() > limit {
            lines.drain(0..(lines.len() - limit));
        }
        if lines.is_empty() {
            sections.push(format!("Network logs (tab {}): (none)", tab.id));
        } else {
            sections.push(format!(
                "Network logs (tab {}, {} entry/entries):\n{}",
                tab.id,
                lines.len(),
                wrap_untrusted(&origin, &lines.join("\n"))
            ));
        }
    }

    ToolResult::success(sections.join("\n\n"))
}

// ─── Interactive Pointer & Input Actions ─────────────────────────────────────

async fn handle_click(
    browser: &Arc<BrowserService>,
    input: &Value,
    ctx: &ToolContext,
    in_batch: bool,
) -> ToolResult {
    let tab = match browser.begin_agent_action(
        &ctx.session_id,
        opt_str_nonempty(input, &["tab_id"]),
        false,
    ) {
        Ok(t) => t,
        Err(e) => return ToolResult::error(e),
    };
    let pre = (!in_batch)
        .then(|| sample_pre_action(browser, &tab.id))
        .flatten();

    let (x, y) = match resolve_target_point(
        browser,
        &tab.id,
        &tab.cdp,
        input,
        &["ref", "ref_id"],
        &["x"],
        &["y"],
    )
    .await
    {
        Ok(c) => c,
        Err(e) => return ToolResult::error(e),
    };

    let button = opt_str_nonempty(input, &["button"]).unwrap_or("left");
    if !matches!(button, "left" | "right" | "middle") {
        return ToolResult::error(format!(
            "Unknown mouse button '{button}'. Use 'left', 'right', or 'middle'."
        ));
    }
    let click_count = opt_u64(input, &["click_count"]).unwrap_or(1).clamp(1, 3);
    if let Err(e) = dispatch_mouse_click(&tab.cdp, x, y, button, click_count).await {
        return ToolResult::error(e);
    }

    let summary = format!(
        "Clicked ({button}, count={click_count}, x={x:.1}, y={y:.1}) in tab {}.",
        tab.id
    );
    finish_observed_action(browser, &tab.id, pre, summary, input, ctx, in_batch).await
}

async fn handle_hover(
    browser: &Arc<BrowserService>,
    input: &Value,
    ctx: &ToolContext,
    in_batch: bool,
) -> ToolResult {
    let tab = match browser.begin_agent_action(
        &ctx.session_id,
        opt_str_nonempty(input, &["tab_id"]),
        false,
    ) {
        Ok(t) => t,
        Err(e) => return ToolResult::error(e),
    };
    let pre = (!in_batch)
        .then(|| sample_pre_action(browser, &tab.id))
        .flatten();

    let (x, y) = match resolve_target_point(
        browser,
        &tab.id,
        &tab.cdp,
        input,
        &["ref", "ref_id"],
        &["x"],
        &["y"],
    )
    .await
    {
        Ok(c) => c,
        Err(e) => return ToolResult::error(e),
    };

    if let Err(e) = tab
        .cdp
        .call(
            "Input.dispatchMouseEvent",
            json!({ "type": "mouseMoved", "x": x, "y": y }),
            DEFAULT_CDP_TIMEOUT,
        )
        .await
    {
        return ToolResult::error(e);
    }

    let summary = format!("Hovered at ({x:.1}, {y:.1}) in tab {}.", tab.id);
    finish_observed_action(browser, &tab.id, pre, summary, input, ctx, in_batch).await
}

async fn handle_drag(
    browser: &Arc<BrowserService>,
    input: &Value,
    ctx: &ToolContext,
    in_batch: bool,
) -> ToolResult {
    let tab = match browser.begin_agent_action(
        &ctx.session_id,
        opt_str_nonempty(input, &["tab_id"]),
        false,
    ) {
        Ok(t) => t,
        Err(e) => return ToolResult::error(e),
    };
    let pre = (!in_batch)
        .then(|| sample_pre_action(browser, &tab.id))
        .flatten();

    let (sx, sy) = match resolve_target_point(
        browser,
        &tab.id,
        &tab.cdp,
        input,
        &["from_ref", "from_ref_id", "ref", "ref_id"],
        &["from_x", "x"],
        &["from_y", "y"],
    )
    .await
    {
        Ok(c) => c,
        Err(e) => return ToolResult::error(format!("Drag start: {e}")),
    };

    let (ex, ey) = match resolve_target_point(
        browser,
        &tab.id,
        &tab.cdp,
        input,
        &["to_ref", "to_ref_id"],
        &["to_x"],
        &["to_y"],
    )
    .await
    {
        Ok(c) => c,
        Err(e) => return ToolResult::error(format!("Drag destination: {e}")),
    };

    if let Err(e) = dispatch_mouse_drag(&tab.cdp, (sx, sy), (ex, ey)).await {
        return ToolResult::error(e);
    }

    let summary = format!(
        "Dragged from ({sx:.1}, {sy:.1}) to ({ex:.1}, {ey:.1}) in tab {}.",
        tab.id
    );
    finish_observed_action(browser, &tab.id, pre, summary, input, ctx, in_batch).await
}

async fn handle_fill(
    browser: &Arc<BrowserService>,
    input: &Value,
    ctx: &ToolContext,
    in_batch: bool,
) -> ToolResult {
    let value_str = opt_str_raw(input, &["value", "text"]);
    let checked = opt_bool_opt(input, &["checked"]);
    if value_str.is_none() && checked.is_none() {
        return ToolResult::error(
            "Provide 'value' (or 'text') or 'checked' for Browser(action=\"fill\").",
        );
    }
    let clear = opt_bool(input, &["clear"], true);

    let tab = match browser.begin_agent_action(
        &ctx.session_id,
        opt_str_nonempty(input, &["tab_id"]),
        false,
    ) {
        Ok(t) => t,
        Err(e) => return ToolResult::error(e),
    };
    let pre = (!in_batch)
        .then(|| sample_pre_action(browser, &tab.id))
        .flatten();

    let object_id = match resolve_element_object_id(browser, &tab.id, &tab.cdp, input).await {
        Ok(id) => id,
        Err(e) => return ToolResult::error(e),
    };

    let res = match tab
        .cdp
        .call(
            "Runtime.callFunctionOn",
            json!({
                "objectId": object_id,
                "arguments": [
                    { "value": value_str },
                    { "value": checked },
                    { "value": clear }
                ],
                "functionDeclaration": r#"function(val, checkedArg, clearFirst) {
                    if (!this) return { ok: false, error: 'Target element not found.' };
                    if (this.scrollIntoView) this.scrollIntoView({ block: 'center', inline: 'center' });
                    if (this.focus) this.focus();
                    const tag = (this.tagName || '').toUpperCase();
                    if (tag === 'SELECT') {
                        const wanted = val === null || val === undefined ? '' : String(val);
                        const opts = Array.from(this.options || []);
                        const match = opts.find(o => o.value === wanted || (o.textContent || o.label || '').trim() === wanted);
                        if (!match) return { ok: false, error: 'No matching <option> found for value/label.' };
                        this.value = match.value;
                        match.selected = true;
                        this.dispatchEvent(new Event('input', { bubbles: true }));
                        this.dispatchEvent(new Event('change', { bubbles: true }));
                        return { ok: true, kind: 'select', value: match.value };
                    }
                    const inputType = (this.type || '').toLowerCase();
                    if (tag === 'INPUT' && (inputType === 'checkbox' || inputType === 'radio')) {
                        let desired;
                        if (typeof checkedArg === 'boolean') {
                            desired = checkedArg;
                        } else if (val !== null && val !== undefined) {
                            const s = String(val).trim().toLowerCase();
                            if (s === 'true' || s === '1' || s === 'yes' || s === 'on') desired = true;
                            else if (s === 'false' || s === '0' || s === 'no' || s === 'off') desired = false;
                            else desired = inputType === 'radio' ? true : !this.checked;
                        } else {
                            desired = inputType === 'radio' ? true : !this.checked;
                        }
                        if (Boolean(this.checked) !== desired) {
                            this.click();
                            if (Boolean(this.checked) !== desired) {
                                this.checked = desired;
                                this.dispatchEvent(new Event('input', { bubbles: true }));
                                this.dispatchEvent(new Event('change', { bubbles: true }));
                            }
                        }
                        return { ok: true, kind: inputType, checked: Boolean(this.checked) };
                    }
                    if (tag === 'INPUT' || tag === 'TEXTAREA') {
                        const textVal = val === null || val === undefined ? '' : String(val);
                        const nextVal = clearFirst ? textVal : (String(this.value || '') + textVal);
                        const proto = tag === 'TEXTAREA'
                            ? window.HTMLTextAreaElement && window.HTMLTextAreaElement.prototype
                            : window.HTMLInputElement && window.HTMLInputElement.prototype;
                        const desc = proto && Object.getOwnPropertyDescriptor(proto, 'value');
                        if (desc && typeof desc.set === 'function') {
                            desc.set.call(this, nextVal);
                        } else {
                            this.value = nextVal;
                        }
                        try {
                            this.dispatchEvent(new InputEvent('input', { bubbles: true, inputType: 'insertText', data: textVal }));
                        } catch (_) {
                            this.dispatchEvent(new Event('input', { bubbles: true }));
                        }
                        this.dispatchEvent(new Event('change', { bubbles: true }));
                        return { ok: true, kind: tag.toLowerCase(), length: nextVal.length };
                    }
                    if (this.isContentEditable) {
                        const textVal = val === null || val === undefined ? '' : String(val);
                        if (clearFirst) this.textContent = textVal;
                        else this.textContent = (this.textContent || '') + textVal;
                        try {
                            this.dispatchEvent(new InputEvent('input', { bubbles: true, inputType: 'insertText', data: textVal }));
                        } catch (_) {
                            this.dispatchEvent(new Event('input', { bubbles: true }));
                        }
                        return { ok: true, kind: 'contenteditable', length: (this.textContent || '').length };
                    }
                    return { ok: false, error: 'Target element is not an editable input, textarea, select, checkbox, radio, or contenteditable.' };
                }"#,
                "returnByValue": true
            }),
            DEFAULT_CDP_TIMEOUT,
        )
        .await
    {
        Ok(v) => v,
        Err(e) => return ToolResult::error(e),
    };

    let val = res.get("result").and_then(|r| r.get("value"));
    if val.and_then(|v| v.get("ok")).and_then(Value::as_bool) != Some(true) {
        let err = val
            .and_then(|v| v.get("error"))
            .and_then(Value::as_str)
            .unwrap_or("failed to fill element");
        return ToolResult::error(err);
    }

    let kind = val
        .and_then(|v| v.get("kind"))
        .and_then(Value::as_str)
        .unwrap_or("element");
    let summary = format!("Filled {kind} in tab {}.", tab.id);
    finish_observed_action(browser, &tab.id, pre, summary, input, ctx, in_batch).await
}

async fn handle_type(
    browser: &Arc<BrowserService>,
    input: &Value,
    ctx: &ToolContext,
    in_batch: bool,
) -> ToolResult {
    let Some(text) = opt_str_raw(input, &["text", "value"]) else {
        return ToolResult::error("'text' is required for Browser(action=\"type\").");
    };

    let tab = match browser.begin_agent_action(
        &ctx.session_id,
        opt_str_nonempty(input, &["tab_id"]),
        false,
    ) {
        Ok(t) => t,
        Err(e) => return ToolResult::error(e),
    };
    let pre = (!in_batch)
        .then(|| sample_pre_action(browser, &tab.id))
        .flatten();

    let has_target = opt_ref(input, &["ref", "ref_id"]).is_some()
        || (opt_f64(input, &["x"]).is_some() && opt_f64(input, &["y"]).is_some());

    if has_target {
        let (x, y) = match resolve_target_point(
            browser,
            &tab.id,
            &tab.cdp,
            input,
            &["ref", "ref_id"],
            &["x"],
            &["y"],
        )
        .await
        {
            Ok(c) => c,
            Err(e) => return ToolResult::error(e),
        };
        if let Err(e) = dispatch_mouse_click(&tab.cdp, x, y, "left", 1).await {
            return ToolResult::error(e);
        }
        if let Some(ref_id) = opt_ref(input, &["ref", "ref_id"])
            && let Ok(target) = browser.lookup_tab_ref(&tab.id, &ref_id)
        {
            let _ = tab
                .cdp
                .call(
                    "DOM.focus",
                    json!({ "backendNodeId": target.backend_dom_node_id }),
                    DEFAULT_CDP_TIMEOUT,
                )
                .await;
        }
    }

    if opt_bool(input, &["clear"], false) {
        let select_all_mod = if cfg!(target_os = "macos") { 4 } else { 2 };
        let _ = dispatch_key_press_raw(&tab.cdp, "a", select_all_mod, Some(&["selectAll"])).await;
        if let Err(e) = dispatch_key_press_raw(&tab.cdp, "Backspace", 0, None).await {
            return ToolResult::error(e);
        }
    }

    if !text.is_empty()
        && let Err(e) = tab
            .cdp
            .call(
                "Input.insertText",
                json!({ "text": text }),
                DEFAULT_CDP_TIMEOUT,
            )
            .await
    {
        return ToolResult::error(e);
    }

    if opt_bool(input, &["submit"], false)
        && let Err(e) = dispatch_key_press_raw(&tab.cdp, "Enter", 0, None).await
    {
        return ToolResult::error(e);
    }

    let summary = format!(
        "Typed {} character(s) into tab {}.",
        text.chars().count(),
        tab.id
    );
    finish_observed_action(browser, &tab.id, pre, summary, input, ctx, in_batch).await
}

async fn handle_press(
    browser: &Arc<BrowserService>,
    input: &Value,
    ctx: &ToolContext,
    in_batch: bool,
) -> ToolResult {
    let Some(raw_key) = opt_str_nonempty(input, &["key"]) else {
        return ToolResult::error("'key' is required for Browser(action=\"press\").");
    };
    let tab = match browser.begin_agent_action(
        &ctx.session_id,
        opt_str_nonempty(input, &["tab_id"]),
        false,
    ) {
        Ok(t) => t,
        Err(e) => return ToolResult::error(e),
    };
    let pre = (!in_batch)
        .then(|| sample_pre_action(browser, &tab.id))
        .flatten();

    let explicit_modifiers = opt_string_list(input, &["modifiers"]);
    let (key, mask, commands) = parse_key_combo(raw_key, &explicit_modifiers);
    if let Err(e) = dispatch_key_press_raw(&tab.cdp, &key, mask, commands).await {
        return ToolResult::error(e);
    }

    let summary = format!("Pressed '{raw_key}' in tab {}.", tab.id);
    finish_observed_action(browser, &tab.id, pre, summary, input, ctx, in_batch).await
}

async fn handle_scroll(
    browser: &Arc<BrowserService>,
    input: &Value,
    ctx: &ToolContext,
    in_batch: bool,
) -> ToolResult {
    let tab = match browser.begin_agent_action(
        &ctx.session_id,
        opt_str_nonempty(input, &["tab_id"]),
        false,
    ) {
        Ok(t) => t,
        Err(e) => return ToolResult::error(e),
    };
    let pre = (!in_batch)
        .then(|| sample_pre_action(browser, &tab.id))
        .flatten();

    let amount = opt_f64(input, &["amount"])
        .unwrap_or(DEFAULT_SCROLL_AMOUNT)
        .abs()
        .min(10_000.0);
    let (dx, dy) = if input.get("delta_x").is_some() || input.get("delta_y").is_some() {
        (
            opt_f64(input, &["delta_x"]).unwrap_or(0.0),
            opt_f64(input, &["delta_y"]).unwrap_or(0.0),
        )
    } else {
        match opt_str_nonempty(input, &["direction"])
            .unwrap_or("down")
            .to_ascii_lowercase()
            .as_str()
        {
            "up" => (0.0, -amount),
            "down" => (0.0, amount),
            "left" => (-amount, 0.0),
            "right" => (amount, 0.0),
            other => {
                return ToolResult::error(format!(
                    "Unknown scroll direction '{other}'. Use up, down, left, or right."
                ));
            }
        }
    };

    let has_target = opt_ref(input, &["ref", "ref_id"]).is_some()
        || (opt_f64(input, &["x"]).is_some() && opt_f64(input, &["y"]).is_some());
    let (x, y) = if has_target {
        match resolve_target_point(
            browser,
            &tab.id,
            &tab.cdp,
            input,
            &["ref", "ref_id"],
            &["x"],
            &["y"],
        )
        .await
        {
            Ok(c) => c,
            Err(e) => return ToolResult::error(e),
        }
    } else {
        let (vw, vh) = browser
            .viewport_dimensions(&tab.id)
            .await
            .unwrap_or((1280.0, 800.0));
        (vw / 2.0, vh / 2.0)
    };

    if let Err(e) = tab
        .cdp
        .call(
            "Input.dispatchMouseEvent",
            json!({
                "type": "mouseWheel",
                "x": x,
                "y": y,
                "deltaX": dx,
                "deltaY": dy
            }),
            DEFAULT_CDP_TIMEOUT,
        )
        .await
    {
        return ToolResult::error(e);
    }

    let summary = format!(
        "Scrolled (delta_x={dx:.0}, delta_y={dy:.0}) in tab {}.",
        tab.id
    );
    finish_observed_action(browser, &tab.id, pre, summary, input, ctx, in_batch).await
}

// ─── Wait, Dialog, Upload, Viewport, Eval, Handoff, Batch ────────────────────

async fn handle_wait(
    browser: &Arc<BrowserService>,
    input: &Value,
    ctx: &ToolContext,
) -> ToolResult {
    let tab = match browser.begin_agent_action(
        &ctx.session_id,
        opt_str_nonempty(input, &["tab_id"]),
        false,
    ) {
        Ok(t) => t,
        Err(e) => return ToolResult::error(e),
    };

    let selector = opt_str_nonempty(input, &["selector"]).map(String::from);
    let text = opt_str_raw(input, &["text"])
        .filter(|s| !s.is_empty())
        .map(String::from);
    let url_needle = opt_str_nonempty(input, &["url"]).map(String::from);
    let network_idle = opt_bool(input, &["network_idle"], false);
    let wait_load = opt_bool(input, &["load"], false);
    let fixed_ms = opt_u64(input, &["ms"]).map(|m| m.min(MAX_WAIT_MS));
    let timeout_ms = opt_u64(input, &["timeout_ms"])
        .unwrap_or(DEFAULT_WAIT_TIMEOUT_MS)
        .min(MAX_WAIT_MS);

    let cancel = ctx.extensions.get::<RunCancel>();

    if selector.is_none() && text.is_none() && url_needle.is_none() && !network_idle && !wait_load {
        let sleep_ms = fixed_ms.unwrap_or(1000);
        if sleep_with_cancel(Duration::from_millis(sleep_ms), cancel.as_deref()).await {
            return ToolResult::error("Browser wait cancelled.");
        }
        return ToolResult::success(format!("Waited {sleep_ms}ms on tab {}.", tab.id));
    }

    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut idle_since: Option<(u64, Instant)> = None;

    loop {
        if cancel.as_ref().is_some_and(|c| c.0.is_cancelled()) {
            return ToolResult::error("Browser wait cancelled.");
        }

        let mut ready = true;

        if wait_load
            && (browser.is_tab_loading(&tab.id)
                || !eval_bool(&tab.cdp, "document.readyState === 'complete'").await)
        {
            ready = false;
        }

        if ready && let Some(expected_url) = &url_needle {
            let current_url = tab_url(browser, &tab.id).unwrap_or_default();
            if !current_url
                .to_ascii_lowercase()
                .contains(&expected_url.to_ascii_lowercase())
            {
                ready = false;
            }
        }

        if ready && let Some(sel) = &selector {
            let sel_json = serde_json::to_string(sel).unwrap_or_else(|_| "\"\"".into());
            let expr = format!(
                "(() => {{ try {{ return document.querySelector({sel_json}) !== null; }} catch (_) {{ return false; }} }})()"
            );
            if !eval_bool(&tab.cdp, &expr).await {
                ready = false;
            }
        }

        if ready && let Some(needle) = &text {
            let needle_json = serde_json::to_string(needle).unwrap_or_else(|_| "\"\"".into());
            let expr = format!(
                "(() => ((document.body && document.body.innerText) || '').includes({needle_json}))()"
            );
            if !eval_bool(&tab.cdp, &expr).await {
                ready = false;
            }
        }

        if ready && network_idle {
            let loading = browser.is_tab_loading(&tab.id);
            let pending_reqs = tab
                .cdp
                .network_logs(None, None, 100, false)
                .into_iter()
                .filter(|e| {
                    e.status.is_none()
                        && e.error.is_none()
                        && !matches!(
                            e.resource_type.as_deref(),
                            Some("WebSocket" | "EventSource")
                        )
                })
                .count();
            let cursor = tab.cdp.network_cursor();
            if loading || pending_reqs > 0 {
                idle_since = None;
                ready = false;
            } else {
                let now = Instant::now();
                match idle_since {
                    Some((prev_cursor, since))
                        if prev_cursor == cursor
                            && now.duration_since(since) >= Duration::from_millis(300) => {}
                    Some((prev_cursor, _)) if prev_cursor == cursor => {
                        ready = false;
                    }
                    _ => {
                        idle_since = Some((cursor, now));
                        ready = false;
                    }
                }
            }
        }

        if ready {
            return ToolResult::success(format!("Wait condition satisfied on tab {}.", tab.id));
        }
        if Instant::now() >= deadline {
            return ToolResult::error(format!(
                "Timed out after {timeout_ms}ms waiting for condition on tab {}.",
                tab.id
            ));
        }
        if sleep_with_cancel(Duration::from_millis(100), cancel.as_deref()).await {
            return ToolResult::error("Browser wait cancelled.");
        }
    }
}

async fn handle_dialog(
    browser: &Arc<BrowserService>,
    input: &Value,
    ctx: &ToolContext,
    in_batch: bool,
) -> ToolResult {
    let tab = match browser.begin_agent_action(
        &ctx.session_id,
        opt_str_nonempty(input, &["tab_id"]),
        false,
    ) {
        Ok(t) => t,
        Err(e) => return ToolResult::error(e),
    };
    let pre = (!in_batch)
        .then(|| sample_pre_action(browser, &tab.id))
        .flatten();

    let accept = opt_bool(input, &["accept"], true);
    let prompt_text = opt_str_raw(input, &["prompt_text", "text"]);
    let tracked = tab.cdp.pending_dialog();

    let mut params = json!({ "accept": accept });
    if let Some(pt) = prompt_text {
        params["promptText"] = Value::String(pt.to_string());
    }

    if let Err(e) = tab
        .cdp
        .call("Page.handleJavaScriptDialog", params, DEFAULT_CDP_TIMEOUT)
        .await
    {
        return ToolResult::error(e);
    }
    tab.cdp.clear_pending_dialog();

    let verb = if accept { "Accepted" } else { "Dismissed" };
    let detail = match tracked {
        Some(d) => format!(
            "{verb} {} dialog in tab {}: {}",
            d.dialog_type,
            tab.id,
            wrap_untrusted(&origin_label(&d.url), &d.message)
        ),
        None => format!("{verb} JavaScript dialog in tab {}.", tab.id),
    };
    finish_observed_action(browser, &tab.id, pre, detail, input, ctx, in_batch).await
}

async fn handle_upload(
    browser: &Arc<BrowserService>,
    input: &Value,
    ctx: &ToolContext,
    in_batch: bool,
) -> ToolResult {
    let Some(ref_id) = opt_ref(input, &["ref", "ref_id"]) else {
        return ToolResult::error(
            "'ref' (or 'ref_id') is required for Browser(action=\"upload\").",
        );
    };
    let raw_files = opt_string_list(input, &["files"]);
    let canonical_files = match resolve_upload_files(&raw_files, &ctx.working_dir) {
        Ok(f) => f,
        Err(e) => return ToolResult::error(e),
    };

    let tab = match browser.begin_agent_action(
        &ctx.session_id,
        opt_str_nonempty(input, &["tab_id"]),
        false,
    ) {
        Ok(t) => t,
        Err(e) => return ToolResult::error(e),
    };
    let pre = (!in_batch)
        .then(|| sample_pre_action(browser, &tab.id))
        .flatten();

    let target = match browser.lookup_tab_ref(&tab.id, &ref_id) {
        Ok(t) => t,
        Err(e) => return ToolResult::error(e),
    };
    if let Err(e) = snapshot::ensure_fresh_ref(&tab.cdp, &ref_id, &target) {
        return ToolResult::error(e);
    }

    if let Err(e) = tab
        .cdp
        .call(
            "DOM.setFileInputFiles",
            json!({
                "backendNodeId": target.backend_dom_node_id,
                "files": canonical_files,
            }),
            DEFAULT_CDP_TIMEOUT,
        )
        .await
    {
        return ToolResult::error(e);
    }

    let summary = format!(
        "Uploaded {} file(s) to {ref_id} in tab {}.",
        canonical_files.len(),
        tab.id
    );
    finish_observed_action(browser, &tab.id, pre, summary, input, ctx, in_batch).await
}

async fn handle_viewport(
    browser: &Arc<BrowserService>,
    input: &Value,
    ctx: &ToolContext,
    in_batch: bool,
) -> ToolResult {
    let tab = match browser.begin_agent_action(
        &ctx.session_id,
        opt_str_nonempty(input, &["tab_id"]),
        false,
    ) {
        Ok(t) => t,
        Err(e) => return ToolResult::error(e),
    };
    let pre = (!in_batch)
        .then(|| sample_pre_action(browser, &tab.id))
        .flatten();

    let preset = opt_str_nonempty(input, &["preset"]).map(|s| s.to_ascii_lowercase());
    if preset.as_deref() == Some("reset") {
        if let Err(e) = tab
            .cdp
            .call(
                "Emulation.clearDeviceMetricsOverride",
                json!({}),
                DEFAULT_CDP_TIMEOUT,
            )
            .await
        {
            return ToolResult::error(e);
        }
        let summary = format!("Reset viewport overrides in tab {}.", tab.id);
        return finish_observed_action(browser, &tab.id, pre, summary, input, ctx, in_batch).await;
    }

    let (default_w, default_h, default_mobile) = match preset.as_deref() {
        Some("desktop") => (Some(1440u64), Some(900u64), false),
        Some("tablet") => (Some(768u64), Some(1024u64), false),
        Some("mobile") => (Some(390u64), Some(844u64), true),
        Some(other) => {
            return ToolResult::error(format!(
                "Unknown viewport preset '{other}'. Use 'desktop', 'tablet', 'mobile', or 'reset'."
            ));
        }
        None => (None, None, false),
    };

    let width = opt_u64(input, &["width"]).or(default_w);
    let height = opt_u64(input, &["height"]).or(default_h);
    let (Some(w), Some(h)) = (width, height) else {
        return ToolResult::error(
            "Provide 'preset' ('desktop'|'tablet'|'mobile'|'reset') or explicit 'width' and 'height'.",
        );
    };
    if !(100..=8000).contains(&w) || !(100..=8000).contains(&h) {
        return ToolResult::error("Viewport 'width' and 'height' must be between 100 and 8000 px.");
    }
    let dsf = opt_f64(input, &["device_scale_factor"])
        .unwrap_or(1.0)
        .clamp(0.5, 4.0);
    let mobile = opt_bool_opt(input, &["mobile"]).unwrap_or(default_mobile);

    if let Err(e) = tab
        .cdp
        .call(
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": w,
                "height": h,
                "deviceScaleFactor": dsf,
                "mobile": mobile,
            }),
            DEFAULT_CDP_TIMEOUT,
        )
        .await
    {
        return ToolResult::error(e);
    }

    let summary = format!(
        "Set viewport to {w}x{h} (dsf={dsf}, mobile={mobile}) in tab {}.",
        tab.id
    );
    finish_observed_action(browser, &tab.id, pre, summary, input, ctx, in_batch).await
}

async fn handle_eval(
    browser: &Arc<BrowserService>,
    input: &Value,
    ctx: &ToolContext,
) -> ToolResult {
    let Some(expression) = opt_str_nonempty(input, &["expression", "script"]) else {
        return ToolResult::error(
            "'expression' (or 'script') is required for Browser(action=\"eval\").",
        );
    };
    let tab = match browser.begin_agent_action(
        &ctx.session_id,
        opt_str_nonempty(input, &["tab_id"]),
        false,
    ) {
        Ok(t) => t,
        Err(e) => return ToolResult::error(e),
    };

    let res = match tab
        .cdp
        .call(
            "Runtime.evaluate",
            json!({
                "expression": expression,
                "returnByValue": true,
                "awaitPromise": true,
            }),
            DEFAULT_CDP_TIMEOUT,
        )
        .await
    {
        Ok(v) => v,
        Err(e) => return ToolResult::error(e),
    };

    let origin = origin_label(&tab.url);
    if let Some(exc) = res.get("exceptionDetails") {
        let msg = exc
            .get("exception")
            .and_then(|e| e.get("description"))
            .and_then(Value::as_str)
            .or_else(|| exc.get("text").and_then(Value::as_str))
            .unwrap_or("JavaScript evaluation threw an exception");
        return ToolResult::error(format!(
            "JS evaluation failed in tab {}:\n{}",
            tab.id,
            wrap_untrusted(&origin, msg)
        ));
    }

    let rendered = format_eval_result(res.get("result"));
    ToolResult::success(format!(
        "Evaluated JS in tab {}:\n{}",
        tab.id,
        wrap_untrusted(&origin, &rendered)
    ))
}

async fn handle_handoff(
    browser: &Arc<BrowserService>,
    input: &Value,
    ctx: &ToolContext,
) -> ToolResult {
    let Some(reason) = opt_str_nonempty(input, &["reason"]) else {
        return ToolResult::error(
            "'reason' is required for Browser(action=\"handoff\") so the user knows what action to take.",
        );
    };
    let wait = opt_bool(input, &["wait"], true);
    let timeout_secs = opt_u64(input, &["timeout_secs"])
        .unwrap_or(DEFAULT_HANDOFF_TIMEOUT_SECS)
        .clamp(1, 1800);

    let _state = browser.request_handoff(reason);
    if !wait {
        return ToolResult::success(format!(
            "Requested human handoff in Bricks Browser ({reason}). Automation is paused until the user clicks Resume."
        ));
    }

    let cancel = ctx.extensions.get::<RunCancel>();
    let resume_res = match cancel {
        Some(c) => {
            tokio::select! {
                res = browser.wait_for_handoff_resume(Duration::from_secs(timeout_secs)) => res,
                _ = c.0.cancelled() => {
                    return ToolResult::error("Browser handoff cancelled.");
                }
            }
        }
        None => {
            browser
                .wait_for_handoff_resume(Duration::from_secs(timeout_secs))
                .await
        }
    };

    match resume_res {
        Ok(resumed_state) => {
            let active_desc = resumed_state
                .active_tab_id
                .as_deref()
                .and_then(|id| resumed_state.tabs.iter().find(|t| t.id == id))
                .map(|t| format!(" Active tab {}: {}.", t.id, t.url))
                .unwrap_or_default();
            ToolResult::success(format!(
                "User resumed browser automation after handoff ({reason}).{active_desc}"
            ))
        }
        Err(e) => ToolResult::error(e),
    }
}

async fn handle_batch(
    browser: &Arc<BrowserService>,
    input: &Value,
    ctx: &ToolContext,
    in_batch: bool,
) -> ToolResult {
    if in_batch {
        return ToolResult::error("Nested 'batch' actions are not allowed.");
    }
    let Some(steps) = input.get("steps").and_then(Value::as_array) else {
        return ToolResult::error("'steps' array is required for Browser(action=\"batch\").");
    };
    if steps.is_empty() {
        return ToolResult::error("Batch 'steps' cannot be empty.");
    }
    if steps.len() > MAX_BATCH_STEPS {
        return ToolResult::error(format!(
            "Batch has {} steps, exceeding maximum of {MAX_BATCH_STEPS}.",
            steps.len()
        ));
    }

    // Validate step shapes & reject nested batch upfront before mutating browser state.
    for (idx, step) in steps.iter().enumerate() {
        let Some(act) = opt_str_nonempty(step, &["action"]).map(|s| s.to_ascii_lowercase()) else {
            return ToolResult::error(format!(
                "Batch step {idx} is missing a valid 'action' string."
            ));
        };
        if act == "batch" {
            return ToolResult::error(format!("Batch step {idx} cannot invoke nested 'batch'."));
        }
    }

    let initial_tab_id = opt_str_nonempty(input, &["tab_id"])
        .map(String::from)
        .or_else(|| browser.state().active_tab_id);
    let pre = initial_tab_id
        .as_deref()
        .and_then(|id| sample_pre_action(browser, id));

    let mut completed_lines = Vec::new();
    let mut collected_images: Vec<ToolImage> = Vec::new();

    for (idx, step) in steps.iter().enumerate() {
        let mut step_val = step.clone();
        if let Value::Object(ref mut map) = step_val
            && !map.contains_key("tab_id")
            && let Some(tid) = opt_str_nonempty(input, &["tab_id"])
        {
            map.insert("tab_id".to_string(), Value::String(tid.to_string()));
        }

        let step_action = opt_str_nonempty(&step_val, &["action"]).unwrap_or("");
        let step_res = Box::pin(dispatch_action(browser, &step_val, ctx, true)).await;
        if !step_res.images.is_empty() {
            collected_images.extend(step_res.images.clone());
        }

        if step_res.is_error {
            let active_id = opt_str_nonempty(&step_val, &["tab_id"])
                .map(String::from)
                .or_else(|| browser.state().active_tab_id)
                .unwrap_or_default();
            let mut msg = format!(
                "Batch stopped at step {idx} ({step_action}): {}",
                step_res.content
            );
            if !completed_lines.is_empty() {
                msg.push_str("\n\nCompleted steps:\n");
                msg.push_str(&completed_lines.join("\n"));
            }
            let obs = if !active_id.is_empty() {
                finish_observed_action(browser, &active_id, pre, msg, input, ctx, false).await
            } else {
                ToolResult::error(msg)
            };
            return ToolResult::error(obs.content).with_images(if collected_images.is_empty() {
                obs.images
            } else {
                let mut imgs = collected_images;
                imgs.extend(obs.images);
                imgs
            });
        }

        completed_lines.push(format!("- [{idx}] {step_action}: {}", step_res.content));
    }

    let final_tab_id = opt_str_nonempty(input, &["tab_id"])
        .map(String::from)
        .or_else(|| browser.state().active_tab_id)
        .unwrap_or_default();
    let summary = format!(
        "Executed {} batch step(s):\n{}",
        steps.len(),
        completed_lines.join("\n")
    );
    if final_tab_id.is_empty() {
        return ToolResult::success(summary).with_images(collected_images);
    }

    let mut out =
        finish_observed_action(browser, &final_tab_id, pre, summary, input, ctx, false).await;
    if !collected_images.is_empty() {
        collected_images.extend(out.images);
        out.images = collected_images;
    }
    out
}

// ─── Post-Action Observation ─────────────────────────────────────────────────

struct PreActionSnap {
    tab_id: String,
    url: String,
    title: String,
    console_cursor: u64,
    network_cursor: u64,
}

fn sample_pre_action(browser: &BrowserService, tab_id: &str) -> Option<PreActionSnap> {
    let inner = browser.inner.lock();
    let tab = inner.find_tab(tab_id)?;
    Some(PreActionSnap {
        tab_id: tab_id.to_string(),
        url: tab.info.url.clone(),
        title: tab.info.title.clone(),
        console_cursor: tab.cdp.console_cursor(),
        network_cursor: tab.cdp.network_cursor(),
    })
}

async fn finish_observed_action(
    browser: &Arc<BrowserService>,
    tab_id: &str,
    pre: Option<PreActionSnap>,
    mut summary: String,
    input: &Value,
    ctx: &ToolContext,
    in_batch: bool,
) -> ToolResult {
    if in_batch {
        return ToolResult::success(summary);
    }

    browser
        .settle_after_action(tab_id, Duration::from_millis(1200))
        .await;

    let mut notes = Vec::new();
    let mut images = Vec::new();

    let delta = {
        let inner = browser.inner.lock();
        inner.find_tab(tab_id).map(|tab| {
            let cc = pre.as_ref().map(|p| p.console_cursor).unwrap_or(u64::MAX);
            let nc = pre.as_ref().map(|p| p.network_cursor).unwrap_or(u64::MAX);
            let (new_console, _) = tab.cdp.console_since(cc);
            let (new_network, _) = tab.cdp.network_since(nc);
            (
                tab.info.url.clone(),
                tab.info.title.clone(),
                tab.cdp.pending_dialog(),
                new_console,
                new_network,
            )
        })
    };

    if let Some((now_url, now_title, pending_dialog, new_console, new_network)) = delta {
        let origin = origin_label(&now_url);
        if let Some(p) = &pre
            && p.tab_id == tab_id
        {
            if p.url != now_url {
                if let Err(ssrf_err) = check_redirect_ssrf(&p.url, &now_url) {
                    let _ = browser.navigate(Some(tab_id), "about:blank");
                    return ToolResult::error(ssrf_err);
                }
                notes.push(format!("URL changed: {} -> {now_url}", p.url));
            }
            if p.title != now_title {
                notes.push(format!(
                    "Title changed: {}",
                    wrap_untrusted(&origin, &now_title)
                ));
            }
        }
        if let Some(dlg) = pending_dialog {
            notes.push(format!(
                "Open JS {} dialog (call Browser(action=\"dialog\") to handle): {}",
                dlg.dialog_type,
                wrap_untrusted(&origin_label(&dlg.url), &dlg.message)
            ));
        }

        let err_console: Vec<String> = new_console
            .into_iter()
            .filter(|e| {
                e.level.eq_ignore_ascii_case("error") || e.level.eq_ignore_ascii_case("exception")
            })
            .take(MAX_OBSERVATION_LOG_ITEMS)
            .map(|e| format!("[{}] {}", e.level, e.text))
            .collect();
        if !err_console.is_empty() {
            notes.push(format!(
                "New console errors:\n{}",
                wrap_untrusted(&origin, &err_console.join("\n"))
            ));
        }

        let bad_network: Vec<String> = new_network
            .into_iter()
            .filter(|e| e.error.is_some() || e.status.is_some_and(|s| s >= 400))
            .take(MAX_OBSERVATION_LOG_ITEMS)
            .map(|e| {
                let st = match (e.status, &e.error) {
                    (Some(code), _) => code.to_string(),
                    (None, Some(err)) => format!("FAILED({err})"),
                    (None, None) => "pending".into(),
                };
                format!("{} {} -> {st}", e.method, e.url)
            })
            .collect();
        if !bad_network.is_empty() {
            notes.push(format!(
                "New network errors:\n{}",
                wrap_untrusted(&origin, &bad_network.join("\n"))
            ));
        }
    }

    if opt_bool(input, &["include_snapshot"], false) {
        let snap_res = handle_snapshot(
            browser,
            &json!({ "tab_id": tab_id, "interactive": true }),
            ctx,
        )
        .await;
        if !snap_res.is_error {
            notes.push(format!("Snapshot:\n{}", snap_res.content));
        }
    }

    if opt_bool(input, &["include_screenshot"], false) {
        let shot_res = handle_screenshot(browser, &json!({ "tab_id": tab_id }), ctx).await;
        if !shot_res.is_error {
            images.extend(shot_res.images);
        }
    }

    if !notes.is_empty() {
        summary.push_str("\n\n--- observation ---\n");
        summary.push_str(&notes.join("\n"));
    }

    ToolResult::success(summary).with_images(images)
}

// ─── Low-level CDP & Target Resolution Helpers ────────────────────────────────

async fn resolve_target_point(
    browser: &BrowserService,
    tab_id: &str,
    cdp: &TabCdpClient,
    input: &Value,
    ref_keys: &[&str],
    x_keys: &[&str],
    y_keys: &[&str],
) -> Result<(f64, f64), String> {
    if let Some(ref_id) = opt_ref(input, ref_keys) {
        let target = browser.lookup_tab_ref(tab_id, &ref_id)?;
        return snapshot::resolve_ref_center(cdp, &ref_id, &target).await;
    }

    let (Some(x), Some(y)) = (opt_f64(input, x_keys), opt_f64(input, y_keys)) else {
        return Err(
            "Provide either an element 'ref'/'ref_id' (from snapshot) or numeric 'x' and 'y' coordinates."
                .to_string(),
        );
    };
    let coord_space = CoordSpace::parse(opt_str_nonempty(input, &["coord_space"]))?;
    let viewport = browser
        .viewport_dimensions(tab_id)
        .await
        .unwrap_or((1280.0, 800.0));
    overlay::to_viewport_coords(x, y, coord_space, viewport)
}

async fn resolve_element_object_id(
    browser: &BrowserService,
    tab_id: &str,
    cdp: &TabCdpClient,
    input: &Value,
) -> Result<String, String> {
    if let Some(ref_id) = opt_ref(input, &["ref", "ref_id"]) {
        let target = browser.lookup_tab_ref(tab_id, &ref_id)?;
        return snapshot::resolve_ref_object_id(cdp, &ref_id, &target).await;
    }

    let (Some(x), Some(y)) = (opt_f64(input, &["x"]), opt_f64(input, &["y"])) else {
        return Err(
            "Provide either an element 'ref'/'ref_id' (from snapshot) or numeric 'x' and 'y' coordinates."
                .to_string(),
        );
    };
    let coord_space = CoordSpace::parse(opt_str_nonempty(input, &["coord_space"]))?;
    let viewport = browser
        .viewport_dimensions(tab_id)
        .await
        .unwrap_or((1280.0, 800.0));
    let (vx, vy) = overlay::to_viewport_coords(x, y, coord_space, viewport)?;

    if let Ok(loc) = cdp
        .call(
            "DOM.getNodeForLocation",
            json!({
                "x": vx.round() as i64,
                "y": vy.round() as i64,
                "includeUserAgentShadowDOM": true,
            }),
            DEFAULT_CDP_TIMEOUT,
        )
        .await
        && let Some(backend_id) = loc.get("backendNodeId").and_then(Value::as_i64)
        && let Ok(resolved) = cdp
            .call(
                "DOM.resolveNode",
                json!({ "backendNodeId": backend_id }),
                DEFAULT_CDP_TIMEOUT,
            )
            .await
        && let Some(oid) = resolved
            .get("object")
            .and_then(|o| o.get("objectId"))
            .and_then(Value::as_str)
    {
        return Ok(oid.to_string());
    }

    let eval_res = cdp
        .call(
            "Runtime.evaluate",
            json!({
                "expression": format!("document.elementFromPoint({vx}, {vy})"),
                "returnByValue": false,
            }),
            DEFAULT_CDP_TIMEOUT,
        )
        .await?;
    eval_res
        .get("result")
        .and_then(|r| r.get("objectId"))
        .and_then(Value::as_str)
        .map(String::from)
        .ok_or_else(|| format!("No DOM element found at ({vx:.1}, {vy:.1})."))
}

async fn dispatch_mouse_click(
    cdp: &TabCdpClient,
    x: f64,
    y: f64,
    button: &str,
    click_count: u64,
) -> Result<(), String> {
    cdp.call(
        "Input.dispatchMouseEvent",
        json!({ "type": "mouseMoved", "x": x, "y": y }),
        DEFAULT_CDP_TIMEOUT,
    )
    .await?;

    let count = click_count.clamp(1, 3);
    for step in 1..=count {
        cdp.call(
            "Input.dispatchMouseEvent",
            json!({
                "type": "mousePressed",
                "x": x,
                "y": y,
                "button": button,
                "clickCount": step
            }),
            DEFAULT_CDP_TIMEOUT,
        )
        .await?;
        cdp.call(
            "Input.dispatchMouseEvent",
            json!({
                "type": "mouseReleased",
                "x": x,
                "y": y,
                "button": button,
                "clickCount": step
            }),
            DEFAULT_CDP_TIMEOUT,
        )
        .await?;
    }
    Ok(())
}

async fn dispatch_mouse_drag(
    cdp: &TabCdpClient,
    start: (f64, f64),
    end: (f64, f64),
) -> Result<(), String> {
    let (sx, sy) = start;
    let (ex, ey) = end;
    cdp.call(
        "Input.dispatchMouseEvent",
        json!({ "type": "mouseMoved", "x": sx, "y": sy }),
        DEFAULT_CDP_TIMEOUT,
    )
    .await?;
    cdp.call(
        "Input.dispatchMouseEvent",
        json!({
            "type": "mousePressed",
            "x": sx,
            "y": sy,
            "button": "left",
            "clickCount": 1,
            "buttons": 1,
        }),
        DEFAULT_CDP_TIMEOUT,
    )
    .await?;

    const STEPS: usize = 6;
    for i in 1..=STEPS {
        let t = (i as f64) / (STEPS as f64);
        let mx = sx + (ex - sx) * t;
        let my = sy + (ey - sy) * t;
        cdp.call(
            "Input.dispatchMouseEvent",
            json!({
                "type": "mouseMoved",
                "x": mx,
                "y": my,
                "button": "left",
                "buttons": 1,
            }),
            DEFAULT_CDP_TIMEOUT,
        )
        .await?;
    }

    cdp.call(
        "Input.dispatchMouseEvent",
        json!({
            "type": "mouseReleased",
            "x": ex,
            "y": ey,
            "button": "left",
            "clickCount": 1,
        }),
        DEFAULT_CDP_TIMEOUT,
    )
    .await?;
    Ok(())
}

pub(crate) struct KeySpec {
    pub key: String,
    pub code: String,
    pub vk: i64,
    pub text: Option<String>,
}

pub(crate) fn resolve_key_spec(raw: &str) -> KeySpec {
    match raw {
        "Enter" | "Return" => KeySpec {
            key: "Enter".into(),
            code: "Enter".into(),
            vk: 13,
            text: Some("\r".into()),
        },
        "Tab" => KeySpec {
            key: "Tab".into(),
            code: "Tab".into(),
            vk: 9,
            text: None,
        },
        "Escape" | "Esc" => KeySpec {
            key: "Escape".into(),
            code: "Escape".into(),
            vk: 27,
            text: None,
        },
        "Backspace" => KeySpec {
            key: "Backspace".into(),
            code: "Backspace".into(),
            vk: 8,
            text: None,
        },
        "Delete" => KeySpec {
            key: "Delete".into(),
            code: "Delete".into(),
            vk: 46,
            text: None,
        },
        "Space" | " " => KeySpec {
            key: " ".into(),
            code: "Space".into(),
            vk: 32,
            text: Some(" ".into()),
        },
        "ArrowUp" => KeySpec {
            key: "ArrowUp".into(),
            code: "ArrowUp".into(),
            vk: 38,
            text: None,
        },
        "ArrowDown" => KeySpec {
            key: "ArrowDown".into(),
            code: "ArrowDown".into(),
            vk: 40,
            text: None,
        },
        "ArrowLeft" => KeySpec {
            key: "ArrowLeft".into(),
            code: "ArrowLeft".into(),
            vk: 37,
            text: None,
        },
        "ArrowRight" => KeySpec {
            key: "ArrowRight".into(),
            code: "ArrowRight".into(),
            vk: 39,
            text: None,
        },
        "Home" => KeySpec {
            key: "Home".into(),
            code: "Home".into(),
            vk: 36,
            text: None,
        },
        "End" => KeySpec {
            key: "End".into(),
            code: "End".into(),
            vk: 35,
            text: None,
        },
        "PageUp" => KeySpec {
            key: "PageUp".into(),
            code: "PageUp".into(),
            vk: 33,
            text: None,
        },
        "PageDown" => KeySpec {
            key: "PageDown".into(),
            code: "PageDown".into(),
            vk: 34,
            text: None,
        },
        other => {
            let mut chars = other.chars();
            if let (Some(ch), None) = (chars.next(), chars.next()) {
                let (code, vk) = if ch.is_ascii_alphabetic() {
                    let upper = ch.to_ascii_uppercase();
                    (format!("Key{upper}"), upper as i64)
                } else if ch.is_ascii_digit() {
                    (format!("Digit{ch}"), ch as i64)
                } else {
                    (String::new(), ch as i64)
                };
                KeySpec {
                    key: other.to_string(),
                    code,
                    vk,
                    text: Some(other.to_string()),
                }
            } else {
                KeySpec {
                    key: other.to_string(),
                    code: other.to_string(),
                    vk: 0,
                    text: None,
                }
            }
        }
    }
}

pub(crate) fn modifier_bitmask(modifiers: &[String]) -> i64 {
    let mut mask = 0i64;
    for m in modifiers {
        mask |= single_modifier_bit(m);
    }
    mask
}

fn single_modifier_bit(m: &str) -> i64 {
    match m.trim().to_ascii_lowercase().as_str() {
        "alt" | "option" => 1,
        "ctrl" | "control" => 2,
        "meta" | "cmd" | "command" | "super" => 4,
        "shift" => 8,
        _ => 0,
    }
}

pub(crate) fn parse_key_combo(
    raw: &str,
    explicit_modifiers: &[String],
) -> (String, i64, Option<&'static [&'static str]>) {
    let mut mask = modifier_bitmask(explicit_modifiers);
    let mut base_key = raw.trim().to_string();

    if raw.contains('+') && raw.trim() != "+" {
        let parts: Vec<&str> = raw.split('+').map(str::trim).collect();
        if parts.len() > 1 {
            let prefix = &parts[..parts.len() - 1];
            let last = parts[parts.len() - 1];
            if !last.is_empty() && prefix.iter().all(|p| single_modifier_bit(p) != 0) {
                for p in prefix {
                    mask |= single_modifier_bit(p);
                }
                base_key = last.to_string();
            }
        }
    }

    let commands = if base_key.eq_ignore_ascii_case("a") && (mask & (2 | 4)) != 0 {
        Some(&["selectAll"][..])
    } else {
        None
    };

    (base_key, mask, commands)
}

async fn dispatch_key_press_raw(
    cdp: &TabCdpClient,
    key: &str,
    modifiers: i64,
    commands: Option<&[&str]>,
) -> Result<(), String> {
    let spec = resolve_key_spec(key);
    let send_text = (modifiers & (1 | 2 | 4)) == 0;

    let mut down = json!({
        "type": "rawKeyDown",
        "key": spec.key,
        "modifiers": modifiers,
    });
    if !spec.code.is_empty() {
        down["code"] = Value::String(spec.code.clone());
    }
    if spec.vk != 0 {
        down["windowsVirtualKeyCode"] = json!(spec.vk);
        down["nativeVirtualKeyCode"] = json!(spec.vk);
    }
    if send_text && let Some(t) = &spec.text {
        down["text"] = Value::String(t.clone());
        down["unmodifiedText"] = Value::String(t.clone());
    }
    if let Some(cmds) = commands {
        down["commands"] = json!(cmds);
    }

    cdp.call("Input.dispatchKeyEvent", down, DEFAULT_CDP_TIMEOUT)
        .await?;

    if send_text
        && let Some(t) = &spec.text
        && spec.key != "Enter"
    {
        cdp.call(
            "Input.dispatchKeyEvent",
            json!({
                "type": "char",
                "text": t,
                "unmodifiedText": t,
                "modifiers": modifiers
            }),
            DEFAULT_CDP_TIMEOUT,
        )
        .await?;
    }

    let mut up = json!({
        "type": "keyUp",
        "key": spec.key,
        "modifiers": modifiers,
    });
    if !spec.code.is_empty() {
        up["code"] = Value::String(spec.code);
    }
    if spec.vk != 0 {
        up["windowsVirtualKeyCode"] = json!(spec.vk);
        up["nativeVirtualKeyCode"] = json!(spec.vk);
    }
    cdp.call("Input.dispatchKeyEvent", up, DEFAULT_CDP_TIMEOUT)
        .await?;
    Ok(())
}

async fn capture_png_bytes(cdp: &TabCdpClient, full_page: bool) -> Result<Vec<u8>, String> {
    let res = cdp
        .call(
            "Page.captureScreenshot",
            json!({
                "format": "png",
                "captureBeyondViewport": full_page
            }),
            Duration::from_secs(15),
        )
        .await?;
    let data_base64 = res
        .get("data")
        .and_then(Value::as_str)
        .ok_or_else(|| "Page.captureScreenshot returned no image data.".to_string())?;
    base64::engine::general_purpose::STANDARD
        .decode(data_base64)
        .map_err(|e| format!("Invalid screenshot base64: {e}"))
}

pub(crate) fn build_tool_image(png_bytes: &[u8], path_label: &str) -> Result<ToolImage, String> {
    if png_bytes.len() > MAX_IMAGE_RAW_BYTES {
        let prepared = prepare_image_bytes(png_bytes, ImagePrepOptions::default())
            .map_err(|e| format!("Failed to compress screenshot: {e}"))?;
        let bytes = prepared.bytes.len();
        return Ok(ToolImage {
            media_type: prepared.media_type.to_string(),
            data_base64: base64::engine::general_purpose::STANDARD.encode(&prepared.bytes),
            path: Some(path_label.to_string()),
            bytes,
        });
    }
    Ok(ToolImage {
        media_type: "image/png".to_string(),
        data_base64: base64::engine::general_purpose::STANDARD.encode(png_bytes),
        path: Some(path_label.to_string()),
        bytes: png_bytes.len(),
    })
}

async fn read_page_text(cdp: &TabCdpClient) -> Option<String> {
    let eval = cdp
        .call(
            "Runtime.evaluate",
            json!({
                "expression": format!(
                    "(() => {{ const el = document.querySelector('main') || document.body; const raw = el ? (el.innerText || '') : ''; return raw.replace(/\\n{{3,}}/g, '\\n\\n').trim().slice(0, {}); }})()",
                    snapshot::MAX_PAGE_TEXT_CHARS
                ),
                "returnByValue": true,
                "awaitPromise": false
            }),
            DEFAULT_CDP_TIMEOUT,
        )
        .await
        .ok()?;
    eval.get("result")
        .and_then(|r| r.get("value"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

async fn eval_bool(cdp: &TabCdpClient, expression: &str) -> bool {
    cdp.call(
        "Runtime.evaluate",
        json!({ "expression": expression, "returnByValue": true }),
        Duration::from_secs(3),
    )
    .await
    .ok()
    .and_then(|v| v.get("result")?.get("value")?.as_bool())
    .unwrap_or(false)
}

async fn sleep_with_cancel(duration: Duration, cancel: Option<&RunCancel>) -> bool {
    match cancel {
        Some(c) => {
            tokio::select! {
                _ = tokio::time::sleep(duration) => false,
                _ = c.0.cancelled() => true,
            }
        }
        None => {
            tokio::time::sleep(duration).await;
            false
        }
    }
}

fn tab_url(browser: &BrowserService, tab_id: &str) -> Option<String> {
    browser
        .state()
        .tabs
        .into_iter()
        .find(|t| t.id == tab_id)
        .map(|t| t.url)
}

fn format_eval_result(result: Option<&Value>) -> String {
    let Some(r) = result else {
        return "undefined".to_string();
    };
    if let Some(val) = r.get("value") {
        return match val {
            Value::String(s) => s.clone(),
            other => serde_json::to_string_pretty(other).unwrap_or_else(|_| other.to_string()),
        };
    }
    if let Some(desc) = r.get("description").and_then(Value::as_str) {
        return desc.to_string();
    }
    r.get("type")
        .and_then(Value::as_str)
        .unwrap_or("undefined")
        .to_string()
}

fn matches_search(line: &str, needle_lower: Option<&str>) -> bool {
    let Some(needle) = needle_lower else {
        return true;
    };
    line.to_ascii_lowercase().contains(needle)
}

fn clip_body(s: &str, max_chars: usize) -> (String, bool) {
    let count = s.chars().count();
    if count <= max_chars {
        return (s.to_string(), false);
    }
    let clipped: String = s.chars().take(max_chars).collect();
    (clipped, true)
}

fn ref_sort_num(key: &str) -> (u64, &str) {
    let num = key
        .strip_prefix("ref_")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(u64::MAX);
    (num, key)
}

// ─── Tolerant Field Extractors ───────────────────────────────────────────────

pub(crate) fn opt_str_nonempty<'a>(input: &'a Value, keys: &[&str]) -> Option<&'a str> {
    for key in keys {
        if let Some(s) = input
            .get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(s);
        }
    }
    None
}

pub(crate) fn opt_str_raw<'a>(input: &'a Value, keys: &[&str]) -> Option<&'a str> {
    for key in keys {
        if let Some(s) = input.get(*key).and_then(Value::as_str) {
            return Some(s);
        }
    }
    None
}

pub(crate) fn opt_ref(input: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        let Some(v) = input.get(*key) else {
            continue;
        };
        match v {
            Value::String(s) => {
                let norm = snapshot::normalize_ref_key(s);
                if !norm.is_empty() {
                    return Some(norm);
                }
            }
            Value::Number(n) => {
                if let Some(u) = n.as_u64() {
                    return Some(snapshot::normalize_ref_key(&u.to_string()));
                }
            }
            _ => {}
        }
    }
    None
}

pub(crate) fn opt_bool(input: &Value, keys: &[&str], default: bool) -> bool {
    opt_bool_opt(input, keys).unwrap_or(default)
}

pub(crate) fn opt_bool_opt(input: &Value, keys: &[&str]) -> Option<bool> {
    for key in keys {
        let Some(v) = input.get(*key) else {
            continue;
        };
        if let Some(b) = v.as_bool() {
            return Some(b);
        }
        if let Some(s) = v.as_str() {
            match s.trim().to_ascii_lowercase().as_str() {
                "true" => return Some(true),
                "false" => return Some(false),
                _ => {}
            }
        }
    }
    None
}

pub(crate) fn opt_u64(input: &Value, keys: &[&str]) -> Option<u64> {
    for key in keys {
        let Some(v) = input.get(*key) else {
            continue;
        };
        if let Some(u) = v.as_u64() {
            return Some(u);
        }
        if let Some(s) = v.as_str()
            && let Ok(u) = s.trim().parse::<u64>()
        {
            return Some(u);
        }
    }
    None
}

pub(crate) fn opt_f64(input: &Value, keys: &[&str]) -> Option<f64> {
    for key in keys {
        let Some(v) = input.get(*key) else {
            continue;
        };
        if let Some(f) = v.as_f64() {
            return Some(f);
        }
        if let Some(s) = v.as_str()
            && let Ok(f) = s.trim().parse::<f64>()
        {
            return Some(f);
        }
    }
    None
}

pub(crate) fn opt_string_list(input: &Value, keys: &[&str]) -> Vec<String> {
    for key in keys {
        let Some(v) = input.get(*key) else {
            continue;
        };
        match v {
            Value::String(s) => {
                let t = s.trim();
                if !t.is_empty() {
                    return vec![t.to_string()];
                }
            }
            Value::Array(arr) => {
                let items: Vec<String> = arr
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect();
                if !items.is_empty() {
                    return items;
                }
            }
            _ => {}
        }
    }
    Vec::new()
}

pub(crate) fn opt_region(input: &Value) -> Option<[f64; 4]> {
    let v = input.get("region")?;
    if let Some(arr) = v.as_array()
        && arr.len() == 4
    {
        let mut out = [0.0; 4];
        for (i, item) in arr.iter().enumerate() {
            out[i] = item
                .as_f64()
                .or_else(|| item.as_str().and_then(|s| s.trim().parse::<f64>().ok()))?;
        }
        return Some(out);
    }
    if let Some(obj) = v.as_object() {
        let x0 = obj.get("x0").and_then(Value::as_f64)?;
        let y0 = obj.get("y0").and_then(Value::as_f64)?;
        let x1 = obj.get("x1").and_then(Value::as_f64)?;
        let y1 = obj.get("y1").and_then(Value::as_f64)?;
        return Some([x0, y0, x1, y1]);
    }
    None
}
