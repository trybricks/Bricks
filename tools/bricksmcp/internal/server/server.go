package server

import (
	"bytes"
	"context"
	"encoding/json"
	"time"

	"github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/trybricks/Bricks/tools/bricksmcp/internal/bridge"
	"github.com/trybricks/Bricks/tools/bricksmcp/internal/store"
)

// ServerConfig allows overriding store directories (used by tests).
type ServerConfig struct {
	BricksHome string
	BenchDir   string
}

func jsonText(v any) (string, error) {
	var buf bytes.Buffer
	enc := json.NewEncoder(&buf)
	enc.SetEscapeHTML(false)
	enc.SetIndent("", "  ")
	if err := enc.Encode(v); err != nil {
		return "", err
	}
	return buf.String(), nil
}

func toolJSON(v any) (*mcp.CallToolResult, any, error) {
	text, err := jsonText(v)
	if err != nil {
		return nil, nil, err
	}
	return &mcp.CallToolResult{
		Content: []mcp.Content{
			&mcp.TextContent{Text: text},
		},
	}, nil, nil
}

// hasRawKey reports whether a JSON object explicitly contains key (even when null).
func hasRawKey(raw json.RawMessage, key string) bool {
	if len(raw) == 0 {
		return false
	}
	var m map[string]json.RawMessage
	if err := json.Unmarshal(raw, &m); err != nil {
		return false
	}
	_, ok := m[key]
	return ok
}

// New builds and configures the Bricks developer MCP server with all tools and resources.
func New(cfg ServerConfig) *mcp.Server {
	s := mcp.NewServer(&mcp.Implementation{
		Name:    "bricksmcp",
		Version: "0.2.0",
	}, nil)

	bricksHome := func() string {
		return store.GetBricksHome(cfg.BricksHome)
	}
	benchDir := func() string {
		return store.GetBenchDir(cfg.BenchDir)
	}

	readOnly := &mcp.ToolAnnotations{ReadOnlyHint: true}

	// ─── Status, Config, Models, Projects, Skills ───────────────────────────

	type EmptyInput struct{}

	mcp.AddTool(s, &mcp.Tool{
		Name:        "bricks_status",
		Description: "Get Bricks status: bricks_home path, live CTauri bridge connection status, counts of models/providers/projects/sessions/memories, and current preferences summary.",
		Annotations: readOnly,
	}, func(ctx context.Context, _ *mcp.CallToolRequest, _ EmptyInput) (*mcp.CallToolResult, any, error) {
		home := bricksHome()
		health := bridge.CheckHealth(ctx, "")
		models, err := store.ListModels(home, store.ListModelsOptions{})
		if err != nil {
			return nil, nil, err
		}
		projects := store.ListProjects(home)
		sessions := store.ListSessions(home, store.ListSessionsOptions{Limit: 1000, IncludeCounts: false})
		mem := store.GetMemoryOverview(home)
		prefs, err := store.GetPreferences(home)
		if err != nil {
			return nil, nil, err
		}
		enabledCount := 0
		for _, m := range models.Models {
			if m.Enabled {
				enabledCount++
			}
		}
		return toolJSON(map[string]any{
			"bricks_home": home,
			"live_bridge": health,
			"counts": map[string]any{
				"providers":        len(models.Providers),
				"models":           len(models.Models),
				"enabled_models":   enabledCount,
				"projects":         len(projects),
				"sessions":         len(sessions),
				"project_memories": len(mem.Projects),
				"retired_memories": len(mem.Retired),
			},
			"preferences": map[string]any{
				"theme":             prefs["theme"],
				"language":          prefs["language"],
				"memory_enabled":    prefs["memory_enabled"],
				"compression_level": prefs["compression_level"],
				"last_project_id":   prefs["last_project_id"],
				"last_session_id":   prefs["last_session_id"],
			},
		})
	})

	type ListModelsInput struct {
		Provider    string `json:"provider,omitempty" jsonschema:"Optional provider id or name filter."`
		EnabledOnly bool   `json:"enabled_only,omitempty" jsonschema:"If true, only return enabled models."`
		Query       string `json:"query,omitempty" jsonschema:"Optional case-insensitive substring filter."`
	}

	mcp.AddTool(s, &mcp.Tool{
		Name:        "bricks_list_models",
		Description: "List all providers and models configured in Bricks (without exposing API keys). Supports filtering by provider, enabled_only, or search query.",
		Annotations: readOnly,
	}, func(ctx context.Context, _ *mcp.CallToolRequest, in ListModelsInput) (*mcp.CallToolResult, any, error) {
		local, err := store.ListModels(bricksHome(), store.ListModelsOptions{
			Provider:    in.Provider,
			EnabledOnly: in.EnabledOnly,
			Query:       in.Query,
		})
		if err != nil {
			return nil, nil, err
		}
		var liveModels any
		source := "config.json"
		if bridge.PickBricksBridge("") != nil {
			if lm, err := bridge.InvokeBricks(ctx, "models_list", map[string]any{}, bridge.Options{Timeout: 3 * time.Second}); err == nil {
				liveModels = lm
				source = "config+live_bridge"
			}
		}
		return toolJSON(map[string]any{
			"source":      source,
			"providers":   local.Providers,
			"models":      local.Models,
			"live_models": liveModels,
		})
	})

	type SetModelEnabledInput struct {
		Model   string `json:"model" jsonschema:"Model ref like 'provider/model' or model id."`
		Enabled bool   `json:"enabled" jsonschema:"True to enable, false to disable."`
	}

	mcp.AddTool(s, &mcp.Tool{
		Name:        "bricks_set_model_enabled",
		Description: "Enable or disable a model in Bricks (~/.bricks/config.json) safely with a file lock and atomic write without exposing or modifying API keys.",
	}, func(_ context.Context, _ *mcp.CallToolRequest, in SetModelEnabledInput) (*mcp.CallToolResult, any, error) {
		res, err := store.SetModelEnabled(bricksHome(), in.Model, in.Enabled)
		if err != nil {
			return nil, nil, err
		}
		return toolJSON(res)
	})

	type SetSessionModelInput struct {
		SessionID string  `json:"session_id" jsonschema:"Bricks session id."`
		Model     *string `json:"model,omitempty" jsonschema:"Model ref (provider/model)."`
		Reasoning *string `json:"reasoning,omitempty" jsonschema:"Optional reasoning profile id, or null for default."`
	}

	mcp.AddTool(s, &mcp.Tool{
		Name:        "bricks_set_session_model",
		Description: "Select or switch the model and/or reasoning profile for a Bricks session. Uses live session_command(set_model) when CTauri bridge is connected; falls back to updating session.json when offline.",
	}, func(ctx context.Context, req *mcp.CallToolRequest, in SetSessionModelInput) (*mcp.CallToolResult, any, error) {
		hasModel := hasRawKey(req.Params.Arguments, "model")
		hasReasoning := hasRawKey(req.Params.Arguments, "reasoning")

		if br := bridge.PickBricksBridge(""); br != nil {
			cmd := map[string]any{"type": "set_model"}
			if hasModel {
				if in.Model == nil {
					cmd["model"] = nil
				} else {
					cmd["model"] = *in.Model
				}
			}
			if hasReasoning {
				if in.Reasoning == nil {
					cmd["reasoning"] = nil
				} else {
					cmd["reasoning"] = *in.Reasoning
				}
			}
			_, err := bridge.InvokeBricks(ctx, "session_command", map[string]any{
				"sessionId": in.SessionID,
				"command":   cmd,
				"display":   nil,
			}, bridge.Options{})
			if err == nil {
				return toolJSON(map[string]any{
					"mode":       "live_bridge",
					"bridge":     br.PublicInfo(),
					"session_id": in.SessionID,
					"applied":    cmd,
				})
			}
			offline, offErr := store.SetSessionModelOffline(bricksHome(), in.SessionID, in.Model, hasModel, in.Reasoning, hasReasoning)
			if offErr != nil {
				return nil, nil, offErr
			}
			return toolJSON(map[string]any{
				"mode":       "offline_fallback",
				"live_error": err.Error(),
				"session_id": offline.SessionID,
				"previous":   offline.Previous,
				"current":    offline.Current,
				"meta_path":  offline.MetaPath,
			})
		}

		offline, err := store.SetSessionModelOffline(bricksHome(), in.SessionID, in.Model, hasModel, in.Reasoning, hasReasoning)
		if err != nil {
			return nil, nil, err
		}
		return toolJSON(map[string]any{
			"mode":       "offline",
			"session_id": offline.SessionID,
			"previous":   offline.Previous,
			"current":    offline.Current,
			"meta_path":  offline.MetaPath,
		})
	})

	mcp.AddTool(s, &mcp.Tool{
		Name:        "bricks_list_projects",
		Description: "List all projects configured in Bricks desktop.",
		Annotations: readOnly,
	}, func(_ context.Context, _ *mcp.CallToolRequest, _ EmptyInput) (*mcp.CallToolResult, any, error) {
		return toolJSON(map[string]any{"projects": store.ListProjects(bricksHome())})
	})

	mcp.AddTool(s, &mcp.Tool{
		Name:        "bricks_get_preferences",
		Description: "Read Bricks desktop preferences (theme, language, memory_enabled, compression_level, last_session_id, etc.).",
		Annotations: readOnly,
	}, func(_ context.Context, _ *mcp.CallToolRequest, _ EmptyInput) (*mcp.CallToolResult, any, error) {
		prefs, err := store.GetPreferences(bricksHome())
		if err != nil {
			return nil, nil, err
		}
		return toolJSON(prefs)
	})

	// ─── Sessions, Messages, Search, Tool Calls, Runs, Usage ────────────────

	type ListSessionsInput struct {
		ProjectID  string `json:"project_id,omitempty" jsonschema:"Optional project id filter."`
		WorkingDir string `json:"working_dir,omitempty" jsonschema:"Optional working directory substring filter."`
		Model      string `json:"model,omitempty" jsonschema:"Optional model substring filter."`
		Query      string `json:"query,omitempty" jsonschema:"Optional search filter on id/title/model/working_dir."`
		Limit      int    `json:"limit,omitempty" jsonschema:"Maximum sessions to return (default 30)."`
	}

	mcp.AddTool(s, &mcp.Tool{
		Name:        "bricks_list_sessions",
		Description: "List Bricks sessions sorted by updated_at descending, with model, project, message count, tool call count, and error count.",
		Annotations: readOnly,
	}, func(_ context.Context, _ *mcp.CallToolRequest, in ListSessionsInput) (*mcp.CallToolResult, any, error) {
		limit := in.Limit
		if limit <= 0 {
			limit = 30
		}
		sessions := store.ListSessions(bricksHome(), store.ListSessionsOptions{
			ProjectID:     in.ProjectID,
			WorkingDir:    in.WorkingDir,
			Model:         in.Model,
			Query:         in.Query,
			Limit:         limit,
			IncludeCounts: true,
		})
		return toolJSON(map[string]any{"sessions": sessions})
	})

	type SessionIDInput struct {
		SessionID string `json:"session_id" jsonschema:"Bricks session id."`
	}

	mcp.AddTool(s, &mcp.Tool{
		Name:        "bricks_get_session",
		Description: "Get detailed session metadata, stats (deduplicated runs, tool calls by name, errors, modified files, token usage/cost), last messages, and live engine snapshot if connected.",
		Annotations: readOnly,
	}, func(ctx context.Context, _ *mcp.CallToolRequest, in SessionIDInput) (*mcp.CallToolResult, any, error) {
		info, err := store.GetSessionInfo(bricksHome(), in.SessionID)
		if err != nil {
			return nil, nil, err
		}
		if bridge.PickBricksBridge("") != nil {
			if snap, err := bridge.InvokeBricks(ctx, "session_snapshot", map[string]any{"sessionId": in.SessionID}, bridge.Options{Timeout: 3 * time.Second}); err == nil {
				info.LiveSnapshot = snap
			}
		}
		return toolJSON(info)
	})

	type GetMessagesInput struct {
		SessionID       string `json:"session_id" jsonschema:"Bricks session id."`
		History         string `json:"history,omitempty" jsonschema:"Which checkpoint history to read: active (default) or raw."`
		Offset          int    `json:"offset,omitempty" jsonschema:"Message offset (default 0)."`
		Limit           int    `json:"limit,omitempty" jsonschema:"Number of messages to return (default 30, max 200)."`
		FromEnd         bool   `json:"from_end,omitempty" jsonschema:"If true, read from the most recent messages backwards."`
		IncludeThinking bool   `json:"include_thinking,omitempty" jsonschema:"Include thinking/reasoning blocks (default false)."`
		IncludeToolIO   *bool  `json:"include_tool_io,omitempty" jsonschema:"Include tool inputs and outputs (default true)."`
		MaxTextChars    int    `json:"max_text_chars,omitempty" jsonschema:"Truncate long text blocks to this many chars (default 4000)."`
	}

	mcp.AddTool(s, &mcp.Tool{
		Name:        "bricks_get_session_messages",
		Description: "Read conversation messages from a Bricks session transcript (active checkpoint history by default; paginated, supports from_end).",
		Annotations: readOnly,
	}, func(_ context.Context, _ *mcp.CallToolRequest, in GetMessagesInput) (*mcp.CallToolResult, any, error) {
		includeToolIO := true
		if in.IncludeToolIO != nil {
			includeToolIO = *in.IncludeToolIO
		}
		res, err := store.GetSessionMessages(bricksHome(), in.SessionID, store.SessionMessagesOptions{
			History:         in.History,
			Offset:          in.Offset,
			Limit:           in.Limit,
			FromEnd:         in.FromEnd,
			IncludeThinking: in.IncludeThinking,
			IncludeToolIO:   includeToolIO,
			MaxTextChars:    in.MaxTextChars,
		})
		if err != nil {
			return nil, nil, err
		}
		return toolJSON(res)
	})

	type SearchSessionsInput struct {
		Query     string `json:"query" jsonschema:"Search text (case-insensitive)."`
		ProjectID string `json:"project_id,omitempty" jsonschema:"Optional project id filter."`
		Limit     int    `json:"limit,omitempty" jsonschema:"Maximum hits to return (default 30)."`
	}

	mcp.AddTool(s, &mcp.Tool{
		Name:        "bricks_search_sessions",
		Description: "Full-text search across Bricks session titles and message contents.",
		Annotations: readOnly,
	}, func(_ context.Context, _ *mcp.CallToolRequest, in SearchSessionsInput) (*mcp.CallToolResult, any, error) {
		res, err := store.SearchSessions(bricksHome(), in.Query, in.ProjectID, in.Limit)
		if err != nil {
			return nil, nil, err
		}
		return toolJSON(res)
	})

	type GetToolCallsInput struct {
		SessionID      string `json:"session_id" jsonschema:"Bricks session id."`
		ToolName       string `json:"tool_name,omitempty" jsonschema:"Optional case-insensitive tool name filter."`
		ErrorsOnly     bool   `json:"errors_only,omitempty" jsonschema:"If true, return only failed tool calls."`
		RunID          string `json:"run_id,omitempty" jsonschema:"Optional run_id filter."`
		Offset         int    `json:"offset,omitempty" jsonschema:"Pagination offset (default 0)."`
		Limit          int    `json:"limit,omitempty" jsonschema:"Max calls to return (default 50, max 200)."`
		MaxOutputChars int    `json:"max_output_chars,omitempty" jsonschema:"Truncate each tool output (default 2000)."`
	}

	mcp.AddTool(s, &mcp.Tool{
		Name:        "bricks_get_tool_calls",
		Description: "List tool calls and their paired results for a Bricks session, enriched with deduplicated run-record durations and statuses.",
		Annotations: readOnly,
	}, func(_ context.Context, _ *mcp.CallToolRequest, in GetToolCallsInput) (*mcp.CallToolResult, any, error) {
		res, err := store.GetToolCalls(bricksHome(), in.SessionID, store.GetToolCallsOptions{
			ToolName:       in.ToolName,
			ErrorsOnly:     in.ErrorsOnly,
			RunID:          in.RunID,
			Offset:         in.Offset,
			Limit:          in.Limit,
			MaxOutputChars: in.MaxOutputChars,
		})
		if err != nil {
			return nil, nil, err
		}
		return toolJSON(res)
	})

	type GetRunsInput struct {
		SessionID string `json:"session_id" jsonschema:"Bricks session id."`
		Limit     int    `json:"limit,omitempty" jsonschema:"Max most recent runs to return (default 50)."`
	}

	mcp.AddTool(s, &mcp.Tool{
		Name:        "bricks_get_runs",
		Description: "List deduplicated execution run records for a Bricks session (timing, outcome, files modified, commands, token usage).",
		Annotations: readOnly,
	}, func(_ context.Context, _ *mcp.CallToolRequest, in GetRunsInput) (*mcp.CallToolResult, any, error) {
		res, err := store.GetRuns(bricksHome(), in.SessionID, in.Limit)
		if err != nil {
			return nil, nil, err
		}
		return toolJSON(res)
	})

	type GetUsageInput struct {
		SessionID string  `json:"session_id,omitempty" jsonschema:"Optional session id filter."`
		Model     string  `json:"model,omitempty" jsonschema:"Optional model substring filter."`
		SinceDays float64 `json:"since_days,omitempty" jsonschema:"Optional lookback window in days."`
	}

	mcp.AddTool(s, &mcp.Tool{
		Name:        "bricks_get_usage",
		Description: "Aggregate token and cost usage across Bricks from usage.jsonl, grouped by provider/model.",
		Annotations: readOnly,
	}, func(_ context.Context, _ *mcp.CallToolRequest, in GetUsageInput) (*mcp.CallToolResult, any, error) {
		res, err := store.GetUsageStats(bricksHome(), store.GetUsageStatsOptions{
			SessionID: in.SessionID,
			Model:     in.Model,
			SinceDays: in.SinceDays,
		})
		if err != nil {
			return nil, nil, err
		}
		return toolJSON(res)
	})

	// ─── Memory & Skills ────────────────────────────────────────────────────

	mcp.AddTool(s, &mcp.Tool{
		Name:        "bricks_memory_overview",
		Description: "Overview of Bricks global memory, all project memories, secondary memory note files, and retired project stores.",
		Annotations: readOnly,
	}, func(_ context.Context, _ *mcp.CallToolRequest, _ EmptyInput) (*mcp.CallToolResult, any, error) {
		return toolJSON(store.GetMemoryOverview(bricksHome()))
	})

	type MemoryReadInput struct {
		Scope     string `json:"scope" jsonschema:"Memory scope: global or project."`
		ProjectID string `json:"project_id,omitempty" jsonschema:"Required when scope is project."`
		File      string `json:"file,omitempty" jsonschema:"Filename inside the memory folder (default MEMORY.md)."`
	}

	mcp.AddTool(s, &mcp.Tool{
		Name:        "bricks_memory_read",
		Description: "Read a Bricks MEMORY.md (or secondary note file) from global or project scope.",
		Annotations: readOnly,
	}, func(_ context.Context, _ *mcp.CallToolRequest, in MemoryReadInput) (*mcp.CallToolResult, any, error) {
		res, err := store.ReadMemory(bricksHome(), in.Scope, in.ProjectID, in.File)
		if err != nil {
			return nil, nil, err
		}
		return toolJSON(res)
	})

	type MemoryWriteInput struct {
		Scope     string `json:"scope" jsonschema:"Memory scope: global or project."`
		ProjectID string `json:"project_id,omitempty" jsonschema:"Required when scope is project."`
		File      string `json:"file,omitempty" jsonschema:"Filename (default MEMORY.md)."`
		Content   string `json:"content" jsonschema:"Markdown content to write or append."`
		Append    bool   `json:"append,omitempty" jsonschema:"If true, append to existing content instead of overwriting."`
	}

	mcp.AddTool(s, &mcp.Tool{
		Name:        "bricks_memory_write",
		Description: "Save (overwrite or append) a Bricks MEMORY.md document. Uses live memory_save IPC for MEMORY.md when connected.",
	}, func(ctx context.Context, _ *mcp.CallToolRequest, in MemoryWriteInput) (*mcp.CallToolResult, any, error) {
		file := in.File
		if file == "" {
			file = "MEMORY.md"
		}
		if file == "MEMORY.md" && !in.Append && bridge.PickBricksBridge("") != nil {
			var pid any
			if in.Scope == "project" {
				pid = in.ProjectID
			}
			if doc, err := bridge.InvokeBricks(ctx, "memory_save", map[string]any{
				"scope":     in.Scope,
				"projectId": pid,
				"content":   in.Content,
			}, bridge.Options{}); err == nil {
				out := map[string]any{
					"mode":       "live_bridge",
					"scope":      in.Scope,
					"project_id": pid,
				}
				if dm, ok := doc.(map[string]any); ok {
					for k, v := range dm {
						out[k] = v
					}
				}
				return toolJSON(out)
			}
		}
		res, err := store.WriteMemory(bricksHome(), in.Scope, in.ProjectID, file, in.Content, in.Append)
		if err != nil {
			return nil, nil, err
		}
		res.Mode = "offline"
		return toolJSON(res)
	})

	type MemoryDeleteInput struct {
		Scope     string `json:"scope" jsonschema:"Memory scope: global or project."`
		ProjectID string `json:"project_id,omitempty" jsonschema:"Required when scope is project."`
		File      string `json:"file,omitempty" jsonschema:"Filename (default MEMORY.md)."`
	}

	mcp.AddTool(s, &mcp.Tool{
		Name:        "bricks_memory_delete",
		Description: "Clear/delete a Bricks memory document from global or project scope.",
	}, func(ctx context.Context, _ *mcp.CallToolRequest, in MemoryDeleteInput) (*mcp.CallToolResult, any, error) {
		file := in.File
		if file == "" {
			file = "MEMORY.md"
		}
		if file == "MEMORY.md" && bridge.PickBricksBridge("") != nil {
			var pid any
			if in.Scope == "project" {
				pid = in.ProjectID
			}
			if _, err := bridge.InvokeBricks(ctx, "memory_delete", map[string]any{
				"scope":     in.Scope,
				"projectId": pid,
			}, bridge.Options{}); err == nil {
				return toolJSON(map[string]any{
					"mode":       "live_bridge",
					"scope":      in.Scope,
					"project_id": pid,
					"deleted":    true,
				})
			}
		}
		res, err := store.DeleteMemory(bricksHome(), in.Scope, in.ProjectID, file)
		if err != nil {
			return nil, nil, err
		}
		res.Mode = "offline"
		return toolJSON(res)
	})

	type MemorySearchInput struct {
		Query string `json:"query" jsonschema:"Case-insensitive search text."`
	}

	mcp.AddTool(s, &mcp.Tool{
		Name:        "bricks_memory_search",
		Description: "Search text across global and all project Bricks memory files.",
		Annotations: readOnly,
	}, func(_ context.Context, _ *mcp.CallToolRequest, in MemorySearchInput) (*mcp.CallToolResult, any, error) {
		res, err := store.SearchMemory(bricksHome(), in.Query)
		if err != nil {
			return nil, nil, err
		}
		return toolJSON(res)
	})

	mcp.AddTool(s, &mcp.Tool{
		Name:        "bricks_list_skills",
		Description: "List installed Bricks skills in ~/.bricks/skills/.",
		Annotations: readOnly,
	}, func(_ context.Context, _ *mcp.CallToolRequest, _ EmptyInput) (*mcp.CallToolResult, any, error) {
		return toolJSON(map[string]any{"skills": store.ListSkills(bricksHome())})
	})

	// ─── Shell Benchmark Tools (read-only) ──────────────────────────────────

	type BenchRunsInput struct {
		Run   *string `json:"run,omitempty" jsonschema:"Optional run directory name to read its summary.json."`
		Limit int     `json:"limit,omitempty" jsonschema:"Maximum runs to list when run is omitted (default 50, max 100)."`
	}

	mcp.AddTool(s, &mcp.Tool{
		Name:        "bricks_bench_runs",
		Description: "Read-only: List shell benchmark runs in BRICKS_BENCH_DIR (default ~/dev/benchmarks/shell/runs), or fetch summary.json when run is provided.",
		Annotations: readOnly,
	}, func(_ context.Context, _ *mcp.CallToolRequest, in BenchRunsInput) (*mcp.CallToolResult, any, error) {
		res, err := store.GetBenchRuns(benchDir(), in.Run, in.Limit)
		if err != nil {
			return nil, nil, err
		}
		return toolJSON(res)
	})

	type BenchTrialsInput struct {
		Run    string `json:"run" jsonschema:"Benchmark run directory name."`
		Shell  string `json:"shell,omitempty" jsonschema:"Optional exact shell filter (e.g. zsh, bash32)."`
		Task   string `json:"task,omitempty" jsonschema:"Optional exact task filter."`
		Offset int    `json:"offset,omitempty" jsonschema:"Pagination offset (default 0)."`
		Limit  int    `json:"limit,omitempty" jsonschema:"Maximum trials to return (default 100, max 200)."`
	}

	mcp.AddTool(s, &mcp.Tool{
		Name:        "bricks_bench_trials",
		Description: "Read-only: List trials for a shell benchmark run with concise metrics (score, exactness, turns, tokens, time, shell errors). Supports filtering by shell and task.",
		Annotations: readOnly,
	}, func(_ context.Context, _ *mcp.CallToolRequest, in BenchTrialsInput) (*mcp.CallToolResult, any, error) {
		res, err := store.GetBenchTrials(benchDir(), in.Run, in.Shell, in.Task, in.Offset, in.Limit)
		if err != nil {
			return nil, nil, err
		}
		return toolJSON(res)
	})

	type BenchTimelineInput struct {
		Run         string `json:"run" jsonschema:"Benchmark run directory name."`
		Trial       string `json:"trial" jsonschema:"Trial id directory name."`
		Offset      int    `json:"offset,omitempty" jsonschema:"Pagination offset (default 0)."`
		Limit       int    `json:"limit,omitempty" jsonschema:"Maximum commands to return (default 100, max 200)."`
		MaxCmdChars int    `json:"max_cmd_chars,omitempty" jsonschema:"Truncate each command snippet to this many chars (default 120, max 500)."`
	}

	mcp.AddTool(s, &mcp.Tool{
		Name:        "bricks_bench_timeline",
		Description: "Read-only: Return ordered command timeline for a shell benchmark trial (start time, wait before, latency, exit code, output_bytes, shell error flag/detail, and truncated command snippet).",
		Annotations: readOnly,
	}, func(_ context.Context, _ *mcp.CallToolRequest, in BenchTimelineInput) (*mcp.CallToolResult, any, error) {
		res, err := store.GetBenchTimeline(benchDir(), in.Run, in.Trial, in.Offset, in.Limit, in.MaxCmdChars)
		if err != nil {
			return nil, nil, err
		}
		return toolJSON(res)
	})

	// ─── Live Bridge Interaction Tools ──────────────────────────────────────

	type OpenSessionInput struct {
		ProjectID string  `json:"project_id" jsonschema:"Bricks project id."`
		SessionID *string `json:"session_id,omitempty" jsonschema:"Existing session id to resume, or null to create a new session."`
		Model     *string `json:"model,omitempty" jsonschema:"Optional model ref (provider/model)."`
		Reasoning *string `json:"reasoning,omitempty" jsonschema:"Optional reasoning profile id."`
	}

	mcp.AddTool(s, &mcp.Tool{
		Name:        "bricks_open_session",
		Description: "Live only (requires CTAURI_MCP_BRIDGE=1): Open an existing session or start a new session in the running Bricks desktop app.",
	}, func(ctx context.Context, _ *mcp.CallToolRequest, in OpenSessionInput) (*mcp.CallToolResult, any, error) {
		res, err := bridge.InvokeBricks(ctx, "session_open", map[string]any{
			"request": map[string]any{
				"project_id": in.ProjectID,
				"session_id": in.SessionID,
				"model":      in.Model,
				"reasoning":  in.Reasoning,
			},
		}, bridge.Options{})
		if err != nil {
			return nil, nil, err
		}
		return toolJSON(res)
	})

	type SendMessageInput struct {
		SessionID string   `json:"session_id" jsonschema:"Open Bricks session id."`
		Text      string   `json:"text" jsonschema:"Prompt text to send."`
		Model     *string  `json:"model,omitempty" jsonschema:"Optional model ref to switch to before sending."`
		Reasoning *string  `json:"reasoning,omitempty" jsonschema:"Optional reasoning profile id."`
		Skills    []string `json:"skills,omitempty" jsonschema:"Optional skill names to activate."`
		WaitMs    int      `json:"wait_ms,omitempty" jsonschema:"If > 0, wait up to this many ms (max 180000) for the run to finish and return the new reply + snapshot."`
	}

	mcp.AddTool(s, &mcp.Tool{
		Name:        "bricks_send_message",
		Description: "Live only (requires CTAURI_MCP_BRIDGE=1): Send a prompt to a running Bricks session, optionally switching model/reasoning first, and optionally wait for completion.",
	}, func(ctx context.Context, req *mcp.CallToolRequest, in SendMessageInput) (*mcp.CallToolResult, any, error) {
		hasModel := hasRawKey(req.Params.Arguments, "model")
		hasReasoning := hasRawKey(req.Params.Arguments, "reasoning")

		if hasModel || hasReasoning {
			setModelCmd := map[string]any{"type": "set_model"}
			if hasModel {
				setModelCmd["model"] = in.Model
			}
			if hasReasoning {
				setModelCmd["reasoning"] = in.Reasoning
			}
			if _, err := bridge.InvokeBricks(ctx, "session_command", map[string]any{
				"sessionId": in.SessionID,
				"command":   setModelCmd,
				"display":   nil,
			}, bridge.Options{}); err != nil {
				return nil, nil, err
			}
		}

		home := bricksHome()
		beforeCount := 0
		if info, err := store.GetSessionInfo(home, in.SessionID); err == nil {
			beforeCount = info.MessageCount
		}

		prompt := map[string]any{
			"blocks": []map[string]any{
				{"kind": "text", "text": in.Text},
			},
		}
		if len(in.Skills) > 0 {
			prompt["skills"] = in.Skills
		}
		if _, err := bridge.InvokeBricks(ctx, "session_command", map[string]any{
			"sessionId": in.SessionID,
			"command":   map[string]any{"type": "submit", "prompt": prompt},
			"display":   nil,
		}, bridge.Options{}); err != nil {
			return nil, nil, err
		}

		waitMs := in.WaitMs
		if waitMs < 0 {
			waitMs = 0
		}
		if waitMs > 180_000 {
			waitMs = 180_000
		}
		if waitMs == 0 {
			return toolJSON(map[string]any{
				"submitted":  true,
				"session_id": in.SessionID,
			})
		}

		deadline := time.Now().Add(time.Duration(waitMs) * time.Millisecond)
		var snap any
		sawRunning := false
		for time.Now().Before(deadline) {
			select {
			case <-ctx.Done():
				return nil, nil, ctx.Err()
			case <-time.After(500 * time.Millisecond):
			}
			s, err := bridge.InvokeBricks(ctx, "session_snapshot", map[string]any{"sessionId": in.SessionID}, bridge.Options{})
			if err != nil {
				return nil, nil, err
			}
			snap = s
			if bridge.IsRunningSnapshot(snap) {
				sawRunning = true
			} else if sawRunning || time.Now().Add(time.Second).After(deadline) {
				break
			} else if info, err := store.GetSessionInfo(home, in.SessionID); err == nil && info.MessageCount > beforeCount+1 {
				break
			}
		}

		var recent any
		if msgs, err := store.GetSessionMessages(home, in.SessionID, store.SessionMessagesOptions{
			FromEnd:       true,
			Limit:         6,
			IncludeToolIO: true,
			MaxTextChars:  3000,
		}); err == nil {
			recent = msgs
		}

		return toolJSON(map[string]any{
			"submitted":       true,
			"session_id":      in.SessionID,
			"still_running":   bridge.IsRunningSnapshot(snap),
			"snapshot":        snap,
			"recent_messages": recent,
		})
	})

	type SessionCommandInput struct {
		SessionID string         `json:"session_id" jsonschema:"Open Bricks session id."`
		Command   map[string]any `json:"command" jsonschema:"Engine Command object with a type field."`
		Display   *string        `json:"display,omitempty" jsonschema:"Optional display string for submit commands."`
	}

	mcp.AddTool(s, &mcp.Tool{
		Name:        "bricks_session_command",
		Description: "Live only (requires CTAURI_MCP_BRIDGE=1): Send any engine Command JSON (cancel, inject, dequeue, compact, clear_context, set_model, set_reasoning, approve, answer_question, agent_control, set_permission_policy, etc.) to a running Bricks session.",
	}, func(ctx context.Context, _ *mcp.CallToolRequest, in SessionCommandInput) (*mcp.CallToolResult, any, error) {
		if _, err := bridge.InvokeBricks(ctx, "session_command", map[string]any{
			"sessionId": in.SessionID,
			"command":   in.Command,
			"display":   in.Display,
		}, bridge.Options{}); err != nil {
			return nil, nil, err
		}
		var cmdType any
		if in.Command != nil {
			cmdType = in.Command["type"]
		}
		return toolJSON(map[string]any{
			"ok":         true,
			"session_id": in.SessionID,
			"command":    cmdType,
		})
	})

	mcp.AddTool(s, &mcp.Tool{
		Name:        "bricks_session_snapshot",
		Description: "Live only (requires CTAURI_MCP_BRIDGE=1): Read the live engine Snapshot for an open Bricks session (activity, pending approvals/questions, active model, context status).",
		Annotations: readOnly,
	}, func(ctx context.Context, _ *mcp.CallToolRequest, in SessionIDInput) (*mcp.CallToolResult, any, error) {
		snap, err := bridge.InvokeBricks(ctx, "session_snapshot", map[string]any{"sessionId": in.SessionID}, bridge.Options{})
		if err != nil {
			return nil, nil, err
		}
		return toolJSON(snap)
	})

	type SessionCloseInput struct {
		SessionID string `json:"session_id" jsonschema:"Open Bricks session id."`
		Cancel    bool   `json:"cancel,omitempty" jsonschema:"If true, cancel any active run before closing (default false)."`
	}

	mcp.AddTool(s, &mcp.Tool{
		Name:        "bricks_session_close",
		Description: "Live only (requires CTAURI_MCP_BRIDGE=1): Close a session controller in the running Bricks desktop app.",
	}, func(ctx context.Context, _ *mcp.CallToolRequest, in SessionCloseInput) (*mcp.CallToolResult, any, error) {
		if _, err := bridge.InvokeBricks(ctx, "session_close", map[string]any{
			"sessionId": in.SessionID,
			"cancel":    in.Cancel,
		}, bridge.Options{}); err != nil {
			return nil, nil, err
		}
		return toolJSON(map[string]any{
			"ok":         true,
			"session_id": in.SessionID,
		})
	})

	type InvokeInput struct {
		Command string         `json:"command" jsonschema:"Tauri IPC command name."`
		Args    map[string]any `json:"args,omitempty" jsonschema:"Command arguments in camelCase."`
	}

	mcp.AddTool(s, &mcp.Tool{
		Name:        "bricks_invoke",
		Description: "Live only (requires CTAURI_MCP_BRIDGE=1): Call any Bricks desktop Tauri IPC command directly (e.g. session_tools, session_mcp, session_config, session_agents, slash_commands, app_info).",
	}, func(ctx context.Context, _ *mcp.CallToolRequest, in InvokeInput) (*mcp.CallToolResult, any, error) {
		res, err := bridge.InvokeBricks(ctx, in.Command, in.Args, bridge.Options{})
		if err != nil {
			return nil, nil, err
		}
		return toolJSON(res)
	})

	// ─── Resources ──────────────────────────────────────────────────────────

	registerResource := func(uri, name, mime, desc string, handler func(context.Context) (string, error)) {
		s.AddResource(&mcp.Resource{
			URI:         uri,
			Name:        name,
			MIMEType:    mime,
			Description: desc,
		}, func(ctx context.Context, req *mcp.ReadResourceRequest) (*mcp.ReadResourceResult, error) {
			if req.Params.URI != uri {
				return nil, mcp.ResourceNotFoundError(req.Params.URI)
			}
			text, err := handler(ctx)
			if err != nil {
				return nil, err
			}
			return &mcp.ReadResourceResult{
				Contents: []*mcp.ResourceContents{
					{URI: uri, MIMEType: mime, Text: text},
				},
			}, nil
		})
	}

	registerResource("bricks://status", "Bricks Status", "application/json", "Bricks home, live bridge status, counts, and preferences.", func(ctx context.Context) (string, error) {
		home := bricksHome()
		health := bridge.CheckHealth(ctx, "")
		models, err := store.ListModels(home, store.ListModelsOptions{})
		if err != nil {
			return "", err
		}
		projects := store.ListProjects(home)
		sessions := store.ListSessions(home, store.ListSessionsOptions{Limit: 1000, IncludeCounts: false})
		mem := store.GetMemoryOverview(home)
		prefs, err := store.GetPreferences(home)
		if err != nil {
			return "", err
		}
		enabledCount := 0
		for _, m := range models.Models {
			if m.Enabled {
				enabledCount++
			}
		}
		return jsonText(map[string]any{
			"bricks_home": home,
			"live_bridge": health,
			"counts": map[string]any{
				"providers":        len(models.Providers),
				"models":           len(models.Models),
				"enabled_models":   enabledCount,
				"projects":         len(projects),
				"sessions":         len(sessions),
				"project_memories": len(mem.Projects),
				"retired_memories": len(mem.Retired),
			},
			"preferences": map[string]any{
				"theme":             prefs["theme"],
				"language":          prefs["language"],
				"memory_enabled":    prefs["memory_enabled"],
				"compression_level": prefs["compression_level"],
				"last_project_id":   prefs["last_project_id"],
				"last_session_id":   prefs["last_session_id"],
			},
		})
	})

	registerResource("bricks://models", "Bricks Models", "application/json", "Configured providers and models (redacted).", func(_ context.Context) (string, error) {
		res, err := store.ListModels(bricksHome(), store.ListModelsOptions{})
		if err != nil {
			return "", err
		}
		return jsonText(res)
	})

	registerResource("bricks://projects", "Bricks Projects", "application/json", "Configured Bricks projects.", func(_ context.Context) (string, error) {
		return jsonText(store.ListProjects(bricksHome()))
	})

	registerResource("bricks://sessions", "Bricks Recent Sessions", "application/json", "30 most recent Bricks sessions.", func(_ context.Context) (string, error) {
		return jsonText(store.ListSessions(bricksHome(), store.ListSessionsOptions{Limit: 30, IncludeCounts: true}))
	})

	registerResource("bricks://memory/global", "Bricks Global Memory", "text/markdown", "Global MEMORY.md document.", func(_ context.Context) (string, error) {
		doc, err := store.ReadMemory(bricksHome(), "global", "", "MEMORY.md")
		if err != nil {
			return "", err
		}
		return doc.Content, nil
	})

	return s
}
