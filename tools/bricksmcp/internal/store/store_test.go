package store

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func makeFixture(t *testing.T) string {
	t.Helper()
	home := t.TempDir()
	mustMkdir := func(rel string) {
		t.Helper()
		if err := os.MkdirAll(filepath.Join(home, rel), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	mustWrite := func(rel, content string, mode os.FileMode) {
		t.Helper()
		p := filepath.Join(home, rel)
		if err := os.WriteFile(p, []byte(content), mode); err != nil {
			t.Fatal(err)
		}
	}

	mustMkdir("desktop/run-records")
	mustMkdir("sessions/s1.files")
	mustMkdir("memory/global")
	mustMkdir("memory/projects/p1")
	mustMkdir("skills/demo-skill")

	cfg, _ := json.Marshal(map[string]any{
		"schema_version": 1,
		"preferences":    map[string]any{"theme": "dark", "language": "fr", "memory_enabled": true},
		"providers": []map[string]any{
			{
				"id":       "prov-a",
				"name":     "Provider A",
				"protocol": "chat_completions",
				"endpoint": "https://example.invalid/v1",
				"auth":     "bearer",
				"api_key":  "sk-super-secret",
				"models": []map[string]any{
					{
						"id":        "fast",
						"name":      "Fast Model",
						"enabled":   true,
						"limits":    map[string]any{"max_input_tokens": 100000, "max_output_tokens": 8000},
						"reasoning": map[string]any{"profiles": []map[string]any{{"id": "low"}, {"id": "high"}}},
					},
					{"id": "slow", "name": "Slow Model", "enabled": false},
				},
			},
		},
	})
	mustWrite("config.json", string(cfg), 0o600)

	proj, _ := json.Marshal(map[string]any{
		"schema":   1,
		"projects": []map[string]any{{"id": "p1", "name": "Demo", "path": home, "added_at": 1, "last_opened_at": 2}},
	})
	mustWrite("desktop/projects.json", string(proj), 0o644)

	meta, _ := json.Marshal(map[string]any{
		"schema":        1,
		"id":            "s1",
		"title":         "Fix MCP bug",
		"created_at":    1000,
		"updated_at":    2000,
		"working_dir":   home,
		"model":         "prov-a/fast",
		"reasoning":     "low",
		"side_question": false,
	})
	mustWrite("sessions/s1.files/session.json", string(meta), 0o644)

	sessionLines := []map[string]any{
		{"bricks_checkpoint": 1},
		{"role": "user", "content": "Please inspect hello world"},
		{
			"role":     "assistant",
			"id":       "a1",
			"metadata": map[string]any{"model": "prov-a/fast"},
			"content": []map[string]any{
				{"type": "thinking", "thinking": "Let me check files"},
				{"type": "tool_use", "id": "c1", "name": "Bash", "input": map[string]any{"command": "ls"}},
			},
		},
		{
			"role": "user",
			"content": []map[string]any{
				{"type": "tool_result", "tool_use_id": "c1", "is_error": false, "content": "README.md\n"},
			},
		},
		{
			"role": "assistant",
			"id":   "a2",
			"content": []map[string]any{
				{"type": "tool_use", "id": "c2", "name": "Read", "input": map[string]any{"path": "missing.txt"}},
			},
		},
		{
			"role": "user",
			"content": []map[string]any{
				{"type": "tool_result", "tool_use_id": "c2", "is_error": true, "content": "ENOENT"},
			},
		},
		{"role": "assistant", "id": "a3", "content": "Done inspecting hello world."},
	}
	var sb strings.Builder
	for _, l := range sessionLines {
		b, _ := json.Marshal(l)
		sb.Write(b)
		sb.WriteByte('\n')
	}
	mustWrite("sessions/s1.jsonl", sb.String(), 0o644)

	run1, _ := json.Marshal(map[string]any{
		"run_id":      "run_1",
		"user_index":  0,
		"started_at":  1000,
		"finished_at": 2500,
		"outcome":     "succeeded",
		"files":       []map[string]any{{"path": "src/a.rs", "kind": "edit", "added": 2, "removed": 1}},
		"commands": []map[string]any{
			{"tool_call_id": "c1", "name": "Bash", "command": "ls", "status": "success", "is_error": false, "duration_ms": 42},
		},
		"assistant_text": "Done inspecting hello world.",
		"usage":          map[string]any{"input_tokens": 100, "output_tokens": 20, "cache_read_input_tokens": 50, "cost_usd": 0.001},
	})
	mustWrite("desktop/run-records/s1.jsonl", string(run1)+"\n", 0o644)

	usage, _ := json.Marshal(map[string]any{
		"at":                   time.Now().UnixMilli(),
		"session_id":           "s1",
		"provider":             "prov-a",
		"model":                "fast",
		"input_tokens":         100,
		"output_tokens":        20,
		"input_token_details":  map[string]any{"cache_read_tokens": 50},
		"output_token_details": map[string]any{"reasoning_tokens": 5},
		"cost_usd":             0.001,
		"billing":              map[string]any{"list_usd": 0.002},
	})
	mustWrite("desktop/usage.jsonl", string(usage)+"\n", 0o644)

	mustWrite("memory/global/MEMORY.md", "# Global\nAlways use nextest.\n", 0o644)
	mustWrite("memory/projects/p1/MEMORY.md", "# Demo\nPrefer small patches.\n", 0o644)
	mustWrite("memory/projects/p1.json", `{"name":"Demo"}`, 0o644)
	mustWrite("skills/demo-skill/SKILL.md", "---\nname: demo-skill\ndescription: \"A test skill\"\n---\n# Body\n", 0o644)

	return home
}

func TestRedactSecrets(t *testing.T) {
	out := RedactSecrets(map[string]any{
		"api_key":      "secret",
		"input_tokens": 123,
		"nested":       map[string]any{"token": "abc"},
	}).(map[string]any)
	if out["api_key"] != "<redacted>" {
		t.Fatalf("expected api_key redacted, got %v", out["api_key"])
	}
	if out["input_tokens"] != 123 {
		t.Fatalf("expected input_tokens preserved, got %v", out["input_tokens"])
	}
	if out["nested"].(map[string]any)["token"] != "<redacted>" {
		t.Fatalf("expected nested token redacted")
	}
}

func TestModelsListAndTogglePreserveSecretsAndMode(t *testing.T) {
	home := makeFixture(t)
	listed, err := ListModels(home, ListModelsOptions{})
	if err != nil {
		t.Fatal(err)
	}
	if len(listed.Models) != 2 {
		t.Fatalf("expected 2 models, got %d", len(listed.Models))
	}
	rawListed, _ := json.Marshal(listed)
	if strings.Contains(string(rawListed), "sk-super-secret") {
		t.Fatal("secret leaked in ListModels output")
	}

	toggled, err := SetModelEnabled(home, "prov-a/slow", true)
	if err != nil {
		t.Fatal(err)
	}
	if toggled.PreviousEnabled || !toggled.Enabled {
		t.Fatalf("unexpected toggle result: %+v", toggled)
	}

	cfgPath := filepath.Join(home, "config.json")
	info, err := os.Stat(cfgPath)
	if err != nil {
		t.Fatal(err)
	}
	if info.Mode().Perm() != 0o600 {
		t.Fatalf("expected mode 0600 preserved, got %o", info.Mode().Perm())
	}
	cfg, err := ReadConfig(home)
	if err != nil {
		t.Fatal(err)
	}
	p0 := asMap(asSlice(cfg["providers"])[0])
	if asString(p0["api_key"]) != "sk-super-secret" {
		t.Fatal("api_key was not preserved")
	}
	m1 := asMap(asSlice(p0["models"])[1])
	if !asBool(m1["enabled"]) {
		t.Fatal("expected model enabled to be true")
	}
}

func TestSessionsMessagesSearchToolCallsRunsUsageAndSwitch(t *testing.T) {
	home := makeFixture(t)
	if got := len(ListProjects(home)); got != 1 {
		t.Fatalf("expected 1 project, got %d", got)
	}
	sessions := ListSessions(home, ListSessionsOptions{ProjectID: "p1", IncludeCounts: true})
	if len(sessions) != 1 {
		t.Fatalf("expected 1 session, got %d", len(sessions))
	}
	if *sessions[0].ToolCallCount != 2 || *sessions[0].ToolErrorCount != 1 {
		t.Fatalf("unexpected counts: %+v", sessions[0])
	}

	info, err := GetSessionInfo(home, "s1")
	if err != nil {
		t.Fatal(err)
	}
	if info.RunCount != 1 || info.ToolCountsByName["Bash"] != 1 || info.FilesModifiedCount != 1 {
		t.Fatalf("unexpected session info: %+v", info)
	}

	msgs, err := GetSessionMessages(home, "s1", SessionMessagesOptions{FromEnd: true, Limit: 2, IncludeToolIO: true})
	if err != nil {
		t.Fatal(err)
	}
	if msgs.Returned != 2 || msgs.Messages[1].Blocks[0]["text"] != "Done inspecting hello world." {
		t.Fatalf("unexpected messages: %+v", msgs)
	}

	search, err := SearchSessions(home, "hello world", "", 30)
	if err != nil || search.Count != 1 {
		t.Fatalf("unexpected search: %+v, err=%v", search, err)
	}

	allCalls, err := GetToolCalls(home, "s1", GetToolCallsOptions{})
	if err != nil {
		t.Fatal(err)
	}
	if allCalls.TotalToolCalls != 2 || *allCalls.ToolCalls[0].DurationMs != 42 || *allCalls.ToolCalls[0].RunID != "run_1" || !allCalls.ToolCalls[1].IsError {
		t.Fatalf("unexpected tool calls: %+v", allCalls)
	}

	errCalls, err := GetToolCalls(home, "s1", GetToolCallsOptions{ErrorsOnly: true})
	if err != nil || errCalls.FilteredCount != 1 || *errCalls.ToolCalls[0].Name != "Read" {
		t.Fatalf("unexpected error calls: %+v, err=%v", errCalls, err)
	}

	runs, err := GetRuns(home, "s1", 50)
	if err != nil || runs.Total != 1 || *runs.Runs[0].DurationMs != 1500 {
		t.Fatalf("unexpected runs: %+v, err=%v", runs, err)
	}

	usage, err := GetUsageStats(home, GetUsageStatsOptions{SessionID: "s1"})
	if err != nil || usage.Requests != 1 || usage.Totals.InputTokens != 100 {
		t.Fatalf("unexpected usage: %+v, err=%v", usage, err)
	}

	model := "prov-a/slow"
	reasoning := "high"
	switched, err := SetSessionModelOffline(home, "s1", &model, true, &reasoning, true)
	if err != nil {
		t.Fatal(err)
	}
	if *switched.Current["model"] != "prov-a/slow" || *switched.Current["reasoning"] != "high" {
		t.Fatalf("unexpected switch: %+v", switched)
	}

	// Clearing reasoning to nil should persist null.
	cleared, err := SetSessionModelOffline(home, "s1", nil, false, nil, true)
	if err != nil {
		t.Fatal(err)
	}
	if cleared.Current["reasoning"] != nil {
		t.Fatalf("expected reasoning cleared to nil, got %v", *cleared.Current["reasoning"])
	}
}

func TestRunRecordsDeduplicationByRunID(t *testing.T) {
	home := makeFixture(t)
	runsFile := filepath.Join(home, "desktop", "run-records", "s1.jsonl")
	lines := []map[string]any{
		{
			"run_id":     "run_1",
			"started_at": 1000,
			"outcome":    "incomplete",
			"commands":   []map[string]any{{"tool_call_id": "c1", "name": "Bash", "command": "ls", "status": "running", "duration_ms": 10}},
			"usage":      map[string]any{"input_tokens": 100, "output_tokens": 20, "cache_read_input_tokens": 10, "cost_usd": 0.01},
		},
		{
			"run_id":      "run_2",
			"started_at":  2000,
			"finished_at": 2500,
			"outcome":     "succeeded",
			"usage":       map[string]any{"input_tokens": 50, "output_tokens": 5, "cost_usd": 0.005},
		},
		{
			// Updated version of run_1: must replace line 0 in place (order preserved: run_1, run_2).
			"run_id":      "run_1",
			"started_at":  1000,
			"finished_at": 3000,
			"outcome":     "succeeded",
			"commands":    []map[string]any{{"tool_call_id": "c1", "name": "Bash", "command": "ls", "status": "success", "duration_ms": 99}},
			"usage":       map[string]any{"input_tokens": 200, "output_tokens": 40, "cache_read_input_tokens": 30, "cost_usd": 0.02},
		},
	}
	var sb strings.Builder
	for _, l := range lines {
		b, _ := json.Marshal(l)
		sb.Write(b)
		sb.WriteByte('\n')
	}
	if err := os.WriteFile(runsFile, []byte(sb.String()), 0o644); err != nil {
		t.Fatal(err)
	}

	info, err := GetSessionInfo(home, "s1")
	if err != nil {
		t.Fatal(err)
	}
	if info.RunCount != 2 {
		t.Fatalf("expected 2 deduped runs, got %d", info.RunCount)
	}
	if info.UsageTotals.InputTokens != 250 || info.UsageTotals.OutputTokens != 45 || info.UsageTotals.CacheReadInputTokens != 30 {
		t.Fatalf("expected deduped token totals 250/45/30, got %+v", info.UsageTotals)
	}
	if info.UsageTotals.CostUSD != 0.025 {
		t.Fatalf("expected deduped cost 0.025, got %v", info.UsageTotals.CostUSD)
	}

	runs, err := GetRuns(home, "s1", 50)
	if err != nil {
		t.Fatal(err)
	}
	if runs.Total != 2 || runs.Runs[0].RunID != "run_1" || runs.Runs[1].RunID != "run_2" {
		t.Fatalf("expected first-seen order [run_1, run_2], got %+v", runs.Runs)
	}
	if runs.Runs[0].Outcome != "succeeded" || *runs.Runs[0].DurationMs != 2000 {
		t.Fatalf("expected latest run_1 version, got %+v", runs.Runs[0])
	}

	calls, err := GetToolCalls(home, "s1", GetToolCallsOptions{ToolName: "Bash"})
	if err != nil {
		t.Fatal(err)
	}
	if *calls.ToolCalls[0].DurationMs != 99 || *calls.ToolCalls[0].Status != "success" {
		t.Fatalf("expected enriched tool call from latest run_1, got %+v", calls.ToolCalls[0])
	}
}

func TestSessionProjectIDPrecedenceOverWorkingDir(t *testing.T) {
	home := makeFixture(t)
	if err := os.MkdirAll(filepath.Join(home, "sessions", "s2.files"), 0o755); err != nil {
		t.Fatal(err)
	}
	meta, _ := json.Marshal(map[string]any{
		"schema":      1,
		"id":          "s2",
		"title":       "Moved folder session",
		"created_at":  1000,
		"updated_at":  3000,
		"working_dir": "/nonexistent/relocated/path",
		"project_id":  "p1",
		"model":       "prov-a/fast",
	})
	if err := os.WriteFile(filepath.Join(home, "sessions", "s2.files", "session.json"), meta, 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(home, "sessions", "s2.jsonl"), []byte(`{"role":"user","content":"hi"}`+"\n"), 0o644); err != nil {
		t.Fatal(err)
	}

	sessions := ListSessions(home, ListSessionsOptions{ProjectID: "p1"})
	if len(sessions) != 2 || sessions[0].ID != "s2" {
		t.Fatalf("expected s2 matched by project_id first, got %+v", sessions)
	}
	if sessions[0].ProjectName == nil || *sessions[0].ProjectName != "Demo" {
		t.Fatalf("expected project name Demo, got %+v", sessions[0].ProjectName)
	}
}

func TestCheckpointParsesActiveAndRawSeparately(t *testing.T) {
	home := makeFixture(t)
	lines := []map[string]any{
		{"bricks_checkpoint": map[string]any{"version": 1, "generation": 2, "active": 2, "raw": 3, "digest": "unused"}},
		{"role": "user", "content": "active question"},
		{"role": "assistant", "content": []map[string]any{{"type": "tool_use", "id": "t1", "name": "Bash", "input": map[string]any{"command": "echo hi"}}}},
		{"role": "user", "content": "raw old question"},
		{"role": "assistant", "content": []map[string]any{{"type": "tool_use", "id": "t1", "name": "Bash", "input": map[string]any{"command": "echo hi"}}}},
		{"role": "assistant", "content": "raw extra reply"},
	}
	var sb strings.Builder
	for _, l := range lines {
		b, _ := json.Marshal(l)
		sb.Write(b)
		sb.WriteByte('\n')
	}
	if err := os.WriteFile(filepath.Join(home, "sessions", "s1.jsonl"), []byte(sb.String()), 0o644); err != nil {
		t.Fatal(err)
	}

	info, err := GetSessionInfo(home, "s1")
	if err != nil {
		t.Fatal(err)
	}
	if info.MessageCount != 2 || info.ToolCallCount != 1 {
		t.Fatalf("expected active 2 msgs / 1 tool call, got msgs=%d calls=%d", info.MessageCount, info.ToolCallCount)
	}
	if info.RawMessageCount == nil || *info.RawMessageCount != 3 {
		t.Fatalf("expected raw_message_count=3, got %v", info.RawMessageCount)
	}

	activeMsgs, err := GetSessionMessages(home, "s1", SessionMessagesOptions{Limit: 10})
	if err != nil || activeMsgs.Total != 2 || activeMsgs.Messages[0].Blocks[0]["text"] != "active question" {
		t.Fatalf("unexpected active messages: %+v, err=%v", activeMsgs, err)
	}

	rawMsgs, err := GetSessionMessages(home, "s1", SessionMessagesOptions{History: "raw", Limit: 10})
	if err != nil || rawMsgs.Total != 3 || rawMsgs.Messages[0].Blocks[0]["text"] != "raw old question" {
		t.Fatalf("unexpected raw messages: %+v, err=%v", rawMsgs, err)
	}

	calls, err := GetToolCalls(home, "s1", GetToolCallsOptions{})
	if err != nil || calls.TotalToolCalls != 1 {
		t.Fatalf("expected 1 active tool call, got %+v, err=%v", calls, err)
	}

	search, err := SearchSessions(home, "raw old question", "", 10)
	if err != nil || search.Count != 0 {
		t.Fatalf("expected search to scan active history only, got %+v, err=%v", search, err)
	}
}

func TestLargeJSONLLineSupport(t *testing.T) {
	home := makeFixture(t)
	bigText := strings.Repeat("a", 200*1024)
	line, _ := json.Marshal(map[string]any{"role": "user", "content": bigText})
	if err := os.WriteFile(filepath.Join(home, "sessions", "s1.jsonl"), append(line, '\n'), 0o644); err != nil {
		t.Fatal(err)
	}

	msgs, err := GetSessionMessages(home, "s1", SessionMessagesOptions{Limit: 10, MaxTextChars: 300000})
	if err != nil {
		t.Fatal(err)
	}
	if msgs.Returned != 1 || len(msgs.Messages[0].Blocks[0]["text"].(string)) != 200*1024 {
		t.Fatalf("expected 200 KiB message preserved, got %d bytes", len(msgs.Messages[0].Blocks[0]["text"].(string)))
	}
}

func TestMemoryAndSkills(t *testing.T) {
	home := makeFixture(t)
	ov := GetMemoryOverview(home)
	if ov.Global.Bytes == 0 || len(ov.Projects) != 1 || ov.Projects[0].Name != "Demo" {
		t.Fatalf("unexpected overview: %+v", ov)
	}
	g, err := ReadMemory(home, "global", "", "")
	if err != nil || !strings.Contains(g.Content, "nextest") {
		t.Fatalf("unexpected global memory: %+v, err=%v", g, err)
	}
	if _, err := WriteMemory(home, "project", "p1", "", "Extra line.\n", true); err != nil {
		t.Fatal(err)
	}
	p, err := ReadMemory(home, "project", "p1", "")
	if err != nil || !strings.Contains(p.Content, "Extra line") {
		t.Fatalf("unexpected project memory: %+v, err=%v", p, err)
	}
	found, err := SearchMemory(home, "extra line")
	if err != nil || found.Count != 1 {
		t.Fatalf("unexpected search: %+v, err=%v", found, err)
	}
	del, err := DeleteMemory(home, "project", "p1", "")
	if err != nil || !del.Deleted {
		t.Fatalf("unexpected delete: %+v, err=%v", del, err)
	}
	skills := ListSkills(home)
	if len(skills) != 1 || skills[0].Description != "A test skill" {
		t.Fatalf("unexpected skills: %+v", skills)
	}
}
