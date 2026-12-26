package bridge

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"regexp"
	"sort"
	"strconv"
	"strings"
	"time"
)

const defaultTimeout = 15 * time.Second

var bricksAppRe = regexp.MustCompile(`(?i)bricks`)

// Session describes a live CTauri MCP bridge instance discovered in ~/.ctauri/mcp/.
type Session struct {
	File               string `json:"file"`
	PID                int    `json:"pid"`
	AppName            string `json:"app_name"`
	WindowLabel        string `json:"window_label"`
	Addr               string `json:"addr"`
	HasToken           bool   `json:"has_token"`
	StartedAtEpochSecs *int64 `json:"started_at_epoch_secs"`
	token              string
}

// PublicInfo returns a redacted copy of Session (without the bearer token).
func (s *Session) PublicInfo() *Session {
	if s == nil {
		return nil
	}
	cp := *s
	cp.token = ""
	return &cp
}

func ctauriMCPDir() string {
	if env := os.Getenv("CTAURI_MCP_DIR"); env != "" {
		return env
	}
	home, err := os.UserHomeDir()
	if err != nil {
		return filepath.Join(".ctauri", "mcp")
	}
	return filepath.Join(home, ".ctauri", "mcp")
}

// ListSessions discovers live CTauri MCP bridge sessions whose PID is alive.
func ListSessions() []Session {
	dir := ctauriMCPDir()
	entries, err := os.ReadDir(dir)
	if err != nil {
		return []Session{}
	}
	sessions := make([]Session, 0)
	for _, entry := range entries {
		if entry.IsDir() || !strings.HasSuffix(entry.Name(), ".json") {
			continue
		}
		fullPath := filepath.Join(dir, entry.Name())
		raw, err := os.ReadFile(fullPath)
		if err != nil {
			continue
		}
		var data struct {
			PID                int    `json:"pid"`
			AppName            string `json:"app_name"`
			WindowLabel        string `json:"window_label"`
			Addr               string `json:"addr"`
			Token              string `json:"token"`
			StartedAtEpochSecs *int64 `json:"started_at_epoch_secs"`
		}
		if err := json.Unmarshal(raw, &data); err != nil {
			continue
		}
		if data.Addr == "" || data.PID <= 0 || !isPIDAlive(data.PID) {
			continue
		}
		appName := data.AppName
		if appName == "" {
			appName = "unknown"
		}
		label := data.WindowLabel
		if label == "" {
			label = "main"
		}
		sessions = append(sessions, Session{
			File:               fullPath,
			PID:                data.PID,
			AppName:            appName,
			WindowLabel:        label,
			Addr:               data.Addr,
			HasToken:           data.Token != "",
			StartedAtEpochSecs: data.StartedAtEpochSecs,
			token:              data.Token,
		})
	}
	sort.Slice(sessions, func(i, j int) bool {
		var si, sj int64
		if sessions[i].StartedAtEpochSecs != nil {
			si = *sessions[i].StartedAtEpochSecs
		}
		if sessions[j].StartedAtEpochSecs != nil {
			sj = *sessions[j].StartedAtEpochSecs
		}
		return si > sj
	})
	return sessions
}

// PickBricksBridge selects the best matching live Bricks bridge session.
func PickBricksBridge(selector string) *Session {
	sessions := ListSessions()
	if len(sessions) == 0 {
		return nil
	}
	if selector != "" {
		for i := range sessions {
			s := &sessions[i]
			if fmt.Sprintf("%d:%s", s.PID, s.WindowLabel) == selector ||
				strconv.Itoa(s.PID) == selector ||
				s.WindowLabel == selector {
				return s
			}
		}
	}
	for i := range sessions {
		if bricksAppRe.MatchString(sessions[i].AppName) {
			return &sessions[i]
		}
	}
	return &sessions[0]
}

// Options configures a bridge RPC invocation.
type Options struct {
	SessionSelector string
	Timeout         time.Duration
}

type rpcResult struct {
	Content []struct {
		Type string `json:"type"`
		Text string `json:"text"`
	} `json:"content"`
	IsError bool `json:"isError"`
}

// CallTool invokes a JSON-RPC 2.0 tools/call request on the live CTauri MCP bridge.
func CallTool(ctx context.Context, toolName string, args map[string]any, opts Options) (*rpcResult, error) {
	session := PickBricksBridge(opts.SessionSelector)
	if session == nil {
		return nil, fmt.Errorf("no live CTauri MCP bridge session found in ~/.ctauri/mcp/. Start Bricks dev build with CTAURI_MCP_BRIDGE=1 to enable live commands")
	}

	timeout := opts.Timeout
	if timeout <= 0 {
		timeout = defaultTimeout
	}
	reqCtx, cancel := context.WithTimeout(ctx, timeout)
	defer cancel()

	if args == nil {
		args = map[string]any{}
	}
	bodyBytes, err := json.Marshal(map[string]any{
		"jsonrpc": "2.0",
		"id":      time.Now().UnixMilli(),
		"method":  "tools/call",
		"params": map[string]any{
			"name":      toolName,
			"arguments": args,
		},
	})
	if err != nil {
		return nil, err
	}

	endpoint := fmt.Sprintf("http://%s/mcp", session.Addr)
	req, err := http.NewRequestWithContext(reqCtx, http.MethodPost, endpoint, bytes.NewReader(bodyBytes))
	if err != nil {
		return nil, err
	}
	req.Header.Set("Content-Type", "application/json")
	if session.token != "" {
		req.Header.Set("Authorization", "Bearer "+session.token)
	}

	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()

	respBody, err := io.ReadAll(resp.Body)
	if err != nil {
		return nil, err
	}
	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		text := strings.TrimSpace(string(respBody))
		if text == "" {
			text = resp.Status
		}
		return nil, fmt.Errorf("bridge HTTP %d: %s", resp.StatusCode, text)
	}

	var payload struct {
		Result *rpcResult `json:"result"`
		Error  *struct {
			Code    int    `json:"code"`
			Message string `json:"message"`
		} `json:"error"`
	}
	if err := json.Unmarshal(respBody, &payload); err != nil {
		return nil, fmt.Errorf("bridge invalid JSON response: %w", err)
	}
	if payload.Error != nil {
		return nil, fmt.Errorf("bridge RPC error %d: %s", payload.Error.Code, payload.Error.Message)
	}
	if payload.Result == nil {
		return nil, fmt.Errorf("bridge returned empty result")
	}
	if payload.Result.IsError {
		var parts []string
		for _, c := range payload.Result.Content {
			if c.Text != "" {
				parts = append(parts, c.Text)
			}
		}
		msg := strings.Join(parts, "\n")
		if msg == "" {
			msg = "bridge tool failed"
		}
		return nil, fmt.Errorf("%s", msg)
	}
	return payload.Result, nil
}

// EvalJS executes a JavaScript expression in the live CEF window.
func EvalJS(ctx context.Context, expression string, opts Options) (any, error) {
	result, err := CallTool(ctx, "cef_eval_js", map[string]any{
		"expression":      expression,
		"await_promise":   true,
		"return_by_value": true,
	}, opts)
	if err != nil {
		return nil, err
	}
	var text string
	for _, c := range result.Content {
		if c.Type == "text" {
			text = c.Text
			break
		}
	}
	if text == "" {
		return result, nil
	}
	dec := json.NewDecoder(strings.NewReader(text))
	dec.UseNumber()
	var parsed any
	if err := dec.Decode(&parsed); err != nil {
		return text, nil
	}
	if m, ok := parsed.(map[string]any); ok {
		if inner, hasResult := m["result"]; hasResult {
			if im, ok := inner.(map[string]any); ok {
				if val, hasVal := im["value"]; hasVal {
					return val, nil
				}
			}
			return inner, nil
		}
		if val, hasVal := m["value"]; hasVal {
			return val, nil
		}
	}
	return parsed, nil
}

// InvokeBricks calls a Bricks desktop Tauri IPC command through the live CEF bridge.
func InvokeBricks(ctx context.Context, command string, args map[string]any, opts Options) (any, error) {
	if args == nil {
		args = map[string]any{}
	}
	cmdJSON, err := json.Marshal(command)
	if err != nil {
		return nil, err
	}
	argsJSON, err := json.Marshal(args)
	if err != nil {
		return nil, err
	}
	expr := fmt.Sprintf(`(async () => {
    const inv = window.__TAURI_INTERNALS__ && window.__TAURI_INTERNALS__.invoke;
    if (typeof inv !== 'function') {
      throw new Error('window.__TAURI_INTERNALS__.invoke is unavailable in this window');
    }
    try {
      return await inv(%s, %s);
    } catch (err) {
      if (err && typeof err === 'object' && !(err instanceof Error)) {
        const msg = err.message || JSON.stringify(err);
        throw new Error(err.code ? err.code + ': ' + msg : msg);
      }
      throw err;
    }
  })()`, string(cmdJSON), string(argsJSON))
	return EvalJS(ctx, expr, opts)
}

// Health describes live bridge discovery and connectivity status.
type Health struct {
	Connected    bool      `json:"connected"`
	ActiveBridge *Session  `json:"active_bridge"`
	Sessions     []Session `json:"sessions"`
	AppInfo      any       `json:"app_info,omitempty"`
	Error        string    `json:"error,omitempty"`
	Hint         string    `json:"hint,omitempty"`
}

// CheckHealth probes the active live bridge using app_info.
func CheckHealth(ctx context.Context, selector string) Health {
	rawSessions := ListSessions()
	public := make([]Session, 0, len(rawSessions))
	for i := range rawSessions {
		public = append(public, *rawSessions[i].PublicInfo())
	}
	chosen := PickBricksBridge(selector)
	if chosen == nil {
		return Health{
			Connected:    false,
			ActiveBridge: nil,
			Sessions:     public,
			Hint:         "Run Bricks desktop (debug build) with CTAURI_MCP_BRIDGE=1 to enable live interaction (sending prompts, opening sessions, real-time snapshots). Offline reads/writes over ~/.bricks/ still work.",
		}
	}
	appInfo, err := InvokeBricks(ctx, "app_info", map[string]any{}, Options{
		SessionSelector: selector,
		Timeout:         3 * time.Second,
	})
	if err != nil {
		return Health{
			Connected:    false,
			ActiveBridge: chosen.PublicInfo(),
			Sessions:     public,
			Error:        err.Error(),
		}
	}
	return Health{
		Connected:    true,
		ActiveBridge: chosen.PublicInfo(),
		Sessions:     public,
		AppInfo:      appInfo,
	}
}

// IsRunningSnapshot reports whether a Bricks engine Snapshot indicates active
// work. Handles Activity::Running, Activity::Busy, and maintenance_running.
func IsRunningSnapshot(snap any) bool {
	m, ok := snap.(map[string]any)
	if !ok || m == nil {
		return false
	}
	if maint, ok := m["maintenance_running"].(bool); ok && maint {
		return true
	}
	switch act := m["activity"].(type) {
	case string:
		switch act {
		case "running", "working", "maintenance", "busy":
			return true
		}
	case map[string]any:
		for _, k := range []string{"state", "type", "status"} {
			if s, ok := act[k].(string); ok {
				switch s {
				case "running", "working", "streaming", "busy":
					return true
				}
			}
		}
	}
	if running, ok := m["running"].(bool); ok && running {
		return true
	}
	if ar, ok := m["active_run_id"].(string); ok && ar != "" {
		return true
	}
	return false
}
