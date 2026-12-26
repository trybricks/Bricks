package store

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func makeBenchFixture(t *testing.T) string {
	t.Helper()
	benchDir := t.TempDir()
	runDir := filepath.Join(benchDir, "run-2026-12-22")
	trialsDir := filepath.Join(runDir, "trials")

	makeTrial := func(id, shell, task string, pair int, inputTokens int, failure any, trace []map[string]any, metrics map[string]any) {
		dir := filepath.Join(trialsDir, id)
		if err := os.MkdirAll(dir, 0o755); err != nil {
			t.Fatal(err)
		}
		exactness := 1.0
		turns := 3
		if failure != nil {
			exactness = 0
			turns = 0
		}
		trialObj := map[string]any{
			"id":         id,
			"shell":      shell,
			"task":       task,
			"pair":       pair,
			"started_ms": 1000,
			"ended_ms":   11000,
			"agent": map[string]any{
				"run": map[string]any{
					"turns": turns,
					"usage": map[string]any{
						"input_tokens":         inputTokens,
						"output_tokens":        100,
						"input_token_details":  map[string]any{"cache_read_tokens": 5000},
						"output_token_details": map[string]any{"reasoning_tokens": 40},
					},
				},
			},
			"check":   map[string]any{"exactness": exactness},
			"failure": failure,
		}
		tb, _ := json.Marshal(trialObj)
		if err := os.WriteFile(filepath.Join(dir, "trial.json"), tb, 0o644); err != nil {
			t.Fatal(err)
		}
		if trace != nil {
			var sb strings.Builder
			for _, c := range trace {
				b, _ := json.Marshal(c)
				sb.Write(b)
				sb.WriteByte('\n')
			}
			if err := os.WriteFile(filepath.Join(dir, "trace.jsonl"), []byte(sb.String()), 0o644); err != nil {
				t.Fatal(err)
			}
		}
		if metrics != nil {
			mb, _ := json.Marshal(metrics)
			if err := os.WriteFile(filepath.Join(dir, "metrics.json"), mb, 0o644); err != nil {
				t.Fatal(err)
			}
		}
	}

	longCmd := "echo " + strings.Repeat("x", 300)
	makeTrial("zsh-tools-0", "zsh", "tools", 0, 2000, nil, []map[string]any{
		{"n": 3, "start_ms": 8000, "end_ms": 8500, "cmd": longCmd, "rc": 0, "output_bytes": 305, "output": ""},
		{"n": 1, "start_ms": 3000, "end_ms": 4000, "cmd": "ls *.x", "rc": 1, "output_bytes": 30, "output": "zsh:1: no matches found: *.x"},
		{"n": 2, "start_ms": 3500, "end_ms": 5000, "cmd": "rg a", "rc": 0, "output_bytes": 5, "output": "match"},
	}, map[string]any{
		"id":              "zsh-tools-0",
		"shell":           "zsh",
		"task":            "tools",
		"pair":            0,
		"exactness":       1.0,
		"mark":            75.0,
		"turns":           3,
		"tokens":          map[string]any{"input": 2000, "cache_read": 5000, "output": 100, "reasoning": 40, "total": 7100, "weighted": 2500},
		"time":            map[string]any{"total_ms": 10000, "commands_ms": 2500, "waiting_ms": 7500},
		"commands":        3,
		"failed_commands": 1,
		"shell_errors":    1,
		"calls":           []any{},
	})

	makeTrial("bash32-tools-0", "bash32", "tools", 0, 1000, nil, []map[string]any{
		{"n": 1, "start_ms": 2000, "end_ms": 3000, "cmd": "mapfile -t arr", "rc": 127, "output_bytes": 40, "output": "/bin/bash: mapfile: command not found"},
		{"n": 2, "start_ms": 5000, "end_ms": 6000, "cmd": "echo ok", "rc": 0, "output_bytes": 3, "output": "ok"},
	}, nil)

	makeTrial("zsh-glob-0", "zsh", "glob", 0, 1000, "provider timeout", []map[string]any{}, nil)

	summary, _ := json.Marshal(map[string]any{
		"weights": map[string]any{"exactness": 50, "shell_errors": 15, "tokens": 15, "time": 10, "turns": 10},
		"shells": map[string]any{
			"zsh":    map[string]any{"trials": 1, "mark": 75.0},
			"bash32": map[string]any{"trials": 1, "mark": 86.25},
		},
		"comparisons": map[string]any{
			"zsh - bash32": map[string]any{"pairs": 1, "mark_difference": -11.25},
		},
		"failures": []map[string]any{
			{"id": "zsh-glob-0", "shell": "zsh", "task": "glob", "pair": 0, "failure": "provider timeout"},
		},
	})
	if err := os.WriteFile(filepath.Join(runDir, "summary.json"), summary, 0o644); err != nil {
		t.Fatal(err)
	}
	return benchDir
}

func TestBenchMissingAndEmpty(t *testing.T) {
	missing := filepath.Join(t.TempDir(), "does-not-exist")
	res, err := GetBenchRuns(missing, nil, 0)
	if err != nil || res["exists"] != false || res["total"] != 0 {
		t.Fatalf("unexpected missing result: %+v, err=%v", res, err)
	}
	empty := t.TempDir()
	res, err = GetBenchRuns(empty, nil, 0)
	if err != nil || res["exists"] != true || res["total"] != 0 {
		t.Fatalf("unexpected empty result: %+v, err=%v", res, err)
	}
}

func TestBenchRunsTrialsTimeline(t *testing.T) {
	benchDir := makeBenchFixture(t)

	badRunDir := filepath.Join(benchDir, "run-malformed")
	_ = os.MkdirAll(badRunDir, 0o755)
	_ = os.WriteFile(filepath.Join(badRunDir, "summary.json"), []byte("{not json"), 0o644)

	listed, err := GetBenchRuns(benchDir, nil, 0)
	if err != nil || listed["total"] != 2 {
		t.Fatalf("unexpected listed: %+v, err=%v", listed, err)
	}

	runName := "run-2026-12-22"
	summary, err := GetBenchRuns(benchDir, &runName, 0)
	if err != nil || summary["has_summary"] != true {
		t.Fatalf("unexpected summary: %+v, err=%v", summary, err)
	}

	badName := "run-malformed"
	badSummary, err := GetBenchRuns(benchDir, &badName, 0)
	if err != nil || badSummary["has_summary"] != false {
		t.Fatalf("unexpected bad summary: %+v, err=%v", badSummary, err)
	}

	corruptDir := filepath.Join(benchDir, "run-2026-12-22", "trials", "broken-trial")
	_ = os.MkdirAll(corruptDir, 0o755)
	_ = os.WriteFile(filepath.Join(corruptDir, "trial.json"), []byte("<<<invalid"), 0o644)

	all, err := GetBenchTrials(benchDir, "run-2026-12-22", "", "", 0, 0)
	if err != nil || all["total_trials"] != 3 || all["skipped_malformed"] != 1 {
		t.Fatalf("unexpected trials: %+v, err=%v", all, err)
	}

	bash, err := GetBenchTrials(benchDir, "run-2026-12-22", "bash32", "", 0, 0)
	if err != nil || bash["filtered_count"] != 1 {
		t.Fatalf("unexpected bash trials: %+v, err=%v", bash, err)
	}
	bt := bash["trials"].([]BenchTrialRecord)[0]
	if *bt.Tokens.Total != 6100 || *bt.Tokens.Weighted != 1500 || *bt.Time.CommandsMs != 2000 || *bt.ShellErrors != 1 {
		t.Fatalf("unexpected fallback metrics: %+v", bt)
	}

	tl, err := GetBenchTimeline(benchDir, "run-2026-12-22", "zsh-tools-0", 0, 0, 20)
	if err != nil || tl["total_commands"] != 3 {
		t.Fatalf("unexpected timeline: %+v, err=%v", tl, err)
	}
	cmds := tl["commands"].([]BenchCommandEntry)
	if *cmds[0].N != 1 || *cmds[1].N != 2 || *cmds[2].N != 3 {
		t.Fatalf("commands not sorted: %+v", cmds)
	}
	if *cmds[0].WaitBeforeMs != 2000 || *cmds[1].WaitBeforeMs != 0 || *cmds[2].WaitBeforeMs != 3000 {
		t.Fatalf("unexpected waits: %d %d %d", *cmds[0].WaitBeforeMs, *cmds[1].WaitBeforeMs, *cmds[2].WaitBeforeMs)
	}
	if !cmds[0].ShellError || cmds[1].ShellError || !strings.Contains(cmds[2].Cmd, "... [truncated ") {
		t.Fatalf("unexpected shell error or truncation: %+v", cmds)
	}

	// Malformed trace line is counted, not fatal.
	tracePath := filepath.Join(benchDir, "run-2026-12-22", "trials", "bash32-tools-0", "trace.jsonl")
	f, _ := os.OpenFile(tracePath, os.O_APPEND|os.O_WRONLY, 0o644)
	_, _ = f.WriteString("{broken\n")
	_ = f.Close()

	tlBash, err := GetBenchTimeline(benchDir, "run-2026-12-22", "bash32-tools-0", 0, 1, 120)
	if err != nil || tlBash["malformed_lines"] != 1 || tlBash["truncated"] != true {
		t.Fatalf("unexpected bash timeline: %+v, err=%v", tlBash, err)
	}
}

func TestBenchRejectsTraversalAndEscapingSymlinks(t *testing.T) {
	benchDir := makeBenchFixture(t)
	outside := t.TempDir()
	_ = os.WriteFile(filepath.Join(outside, "summary.json"), []byte(`{"secret":true}`), 0o644)
	_ = os.Symlink(outside, filepath.Join(benchDir, "escape-link"))

	badNames := []string{"..", ".", "../outside", "a/b", `a\b`, "a\x00b", "/etc/passwd", "", "foo..bar", "run name"}
	for _, bad := range badNames {
		if _, err := AssertSafeBenchName(bad, "run"); err == nil {
			t.Fatalf("expected error for bad name %q", bad)
		}
		if _, err := GetBenchRuns(benchDir, &bad, 0); err == nil {
			t.Fatalf("expected GetBenchRuns error for %q", bad)
		}
	}

	esc := "escape-link"
	if _, err := GetBenchRuns(benchDir, &esc, 0); err == nil {
		t.Fatal("expected symlink escape error for run")
	}
	_ = os.Symlink(outside, filepath.Join(benchDir, "run-2026-12-22", "trials", "trial-escape"))
	if _, err := GetBenchTimeline(benchDir, "run-2026-12-22", "trial-escape", 0, 0, 120); err == nil {
		t.Fatal("expected symlink escape error for trial")
	}

	listed, err := GetBenchRuns(benchDir, nil, 0)
	if err != nil {
		t.Fatal(err)
	}
	for _, item := range listed["runs"].([]map[string]any) {
		if item["run"] == "escape-link" {
			t.Fatal("escaping symlink leaked into listing")
		}
	}
}
