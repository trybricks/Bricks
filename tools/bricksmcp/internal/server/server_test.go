package server

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/modelcontextprotocol/go-sdk/mcp"
)

func setupTestServerEnv(t *testing.T) (home, benchDir string) {
	t.Helper()
	home = t.TempDir()
	benchDir = t.TempDir()
	t.Setenv("CTAURI_MCP_DIR", filepath.Join(home, "empty-ctauri"))

	_ = os.MkdirAll(filepath.Join(home, "sessions", "s1.files"), 0o755)
	_ = os.MkdirAll(filepath.Join(home, "memory", "global"), 0o755)
	_ = os.MkdirAll(filepath.Join(benchDir, "run-1", "trials"), 0o755)

	_ = os.WriteFile(filepath.Join(home, "config.json"), []byte(`{
		"schema_version": 1,
		"providers": [{
			"id": "prov-a",
			"name": "Provider A",
			"auth": "bearer",
			"api_key": "sk-top-secret",
			"models": [{"id": "fast", "name": "Fast", "enabled": true}]
		}]
	}`), 0o600)
	_ = os.WriteFile(filepath.Join(home, "sessions", "s1.files", "session.json"), []byte(`{
		"schema": 1, "id": "s1", "title": "Test", "model": "prov-a/fast", "reasoning": "high"
	}`), 0o644)
	_ = os.WriteFile(filepath.Join(home, "sessions", "s1.jsonl"), []byte(`{"role":"user","content":"hi"}`+"\n"), 0o644)
	_ = os.WriteFile(filepath.Join(home, "memory", "global", "MEMORY.md"), []byte("# Global\nAlways use nextest.\n"), 0o644)
	_ = os.WriteFile(filepath.Join(benchDir, "run-1", "summary.json"), []byte(`{"shells":{"zsh":{}}}`), 0o644)

	return home, benchDir
}

func TestServerEndToEnd(t *testing.T) {
	home, benchDir := setupTestServerEnv(t)
	srv := New(ServerConfig{BricksHome: home, BenchDir: benchDir})
	client := mcp.NewClient(&mcp.Implementation{Name: "test-client", Version: "0.1.0"}, nil)

	ct, st := mcp.NewInMemoryTransports()
	ctx := context.Background()

	sSess, err := srv.Connect(ctx, st, nil)
	if err != nil {
		t.Fatal(err)
	}
	defer sSess.Close()

	cSess, err := client.Connect(ctx, ct, nil)
	if err != nil {
		t.Fatal(err)
	}
	defer cSess.Close()

	tools, err := cSess.ListTools(ctx, &mcp.ListToolsParams{})
	if err != nil {
		t.Fatal(err)
	}
	if len(tools.Tools) < 20 {
		t.Fatalf("expected >= 20 tools, got %d", len(tools.Tools))
	}

	// Verify redacted models listing.
	modelsRes, err := cSess.CallTool(ctx, &mcp.CallToolParams{Name: "bricks_list_models", Arguments: map[string]any{}})
	if err != nil || modelsRes.IsError {
		t.Fatalf("bricks_list_models failed: %+v, err=%v", modelsRes, err)
	}
	text := modelsRes.Content[0].(*mcp.TextContent).Text
	if strings.Contains(text, "sk-top-secret") {
		t.Fatal("secret leaked in bricks_list_models")
	}

	// Verify explicit null reasoning clears reasoning offline.
	switchRes, err := cSess.CallTool(ctx, &mcp.CallToolParams{
		Name:      "bricks_set_session_model",
		Arguments: map[string]any{"session_id": "s1", "reasoning": nil},
	})
	if err != nil || switchRes.IsError {
		t.Fatalf("bricks_set_session_model failed: %+v, err=%v", switchRes, err)
	}
	var switchOut map[string]any
	if err := json.Unmarshal([]byte(switchRes.Content[0].(*mcp.TextContent).Text), &switchOut); err != nil {
		t.Fatal(err)
	}
	if switchOut["current"].(map[string]any)["reasoning"] != nil {
		t.Fatalf("expected reasoning cleared to nil, got %+v", switchOut["current"])
	}

	// Verify benchmark traversal is returned as tool error.
	travRes, err := cSess.CallTool(ctx, &mcp.CallToolParams{
		Name:      "bricks_bench_runs",
		Arguments: map[string]any{"run": "../etc"},
	})
	if err != nil {
		t.Fatalf("expected tool error result, not protocol error: %v", err)
	}
	if !travRes.IsError {
		t.Fatal("expected IsError=true for path traversal")
	}

	// Verify resource read.
	res, err := cSess.ReadResource(ctx, &mcp.ReadResourceParams{URI: "bricks://memory/global"})
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(res.Contents[0].Text, "nextest") {
		t.Fatalf("unexpected resource content: %s", res.Contents[0].Text)
	}
}
