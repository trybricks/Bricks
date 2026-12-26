package store

import (
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"time"
)

func readSessionMeta(bricksHome, sessionID string) map[string]any {
	metaPath := filepath.Join(bricksHome, "sessions", sessionID+".files", "session.json")
	return readJSONMapSafe(metaPath)
}

func resolveSessionPath(bricksHome, sessionID string) (string, error) {
	id, err := AssertSafeSessionID(sessionID)
	if err != nil {
		return "", err
	}
	return filepath.Join(bricksHome, "sessions", id+".jsonl"), nil
}

func resolveRunRecordsPath(bricksHome, sessionID string) (string, error) {
	id, err := AssertSafeSessionID(sessionID)
	if err != nil {
		return "", err
	}
	return filepath.Join(bricksHome, "desktop", "run-records", id+".jsonl"), nil
}

// loadDedupedRunRecords mirrors Bricks' RunRecordStore::list semantics:
// every line in run-records/<session_id>.jsonl is a version of a run_id; the
// last line for a given run_id wins and order of first appearance is preserved.
func loadDedupedRunRecords(bricksHome, sessionID string) ([]map[string]any, error) {
	runsPath, err := resolveRunRecordsPath(bricksHome, sessionID)
	if err != nil {
		return nil, err
	}
	raw, _, err := readJSONLines(runsPath)
	if err != nil {
		return nil, err
	}
	runs := make([]map[string]any, 0, len(raw))
	pos := make(map[string]int, len(raw))
	for _, rec := range raw {
		rid := asString(rec["run_id"])
		if rid == "" {
			runs = append(runs, rec)
			continue
		}
		if idx, exists := pos[rid]; exists {
			runs[idx] = rec
		} else {
			pos[rid] = len(runs)
			runs = append(runs, rec)
		}
	}
	return runs, nil
}

func toolResultToText(content any) string {
	switch c := content.(type) {
	case string:
		return c
	case []any:
		parts := make([]string, 0, len(c))
		for _, item := range c {
			switch blk := item.(type) {
			case string:
				parts = append(parts, blk)
			case map[string]any:
				switch asString(blk["type"]) {
				case "text":
					parts = append(parts, asString(blk["text"]))
				case "image":
					mt := "unknown"
					if src := asMap(blk["source"]); src != nil {
						if s := asString(src["media_type"]); s != "" {
							mt = s
						}
					}
					parts = append(parts, fmt.Sprintf("[image: %s]", mt))
				default:
					b, _ := json.Marshal(blk)
					parts = append(parts, string(b))
				}
			default:
				parts = append(parts, fmt.Sprint(blk))
			}
		}
		return strings.Join(parts, "\n")
	case nil:
		return ""
	default:
		b, _ := json.Marshal(c)
		return string(b)
	}
}

func extractMessageText(message map[string]any) string {
	switch c := message["content"].(type) {
	case string:
		return c
	case []any:
		var parts []string
		for _, item := range c {
			if blk := asMap(item); blk != nil && asString(blk["type"]) == "text" {
				if t, ok := blk["text"].(string); ok {
					parts = append(parts, t)
				}
			}
		}
		return strings.Join(parts, "\n")
	default:
		return ""
	}
}

// loadSessionEntries parses a Bricks session JSONL file, respecting the
// `bricks_checkpoint` header written by bricks-memory (`active` messages first,
// then `raw` messages). Legacy files without a checkpoint object header return
// all message lines for both views.
func loadSessionEntries(jsonlPath, history string) (entries []map[string]any, hasCheckpoint bool, activeCount int, rawCount int, err error) {
	all, _, err := readJSONLines(jsonlPath)
	if err != nil {
		return nil, false, 0, 0, err
	}
	if len(all) > 0 {
		if cp := asMap(all[0]["bricks_checkpoint"]); cp != nil {
			a, hasA := asInt64(cp["active"])
			r, hasR := asInt64(cp["raw"])
			if hasA && hasR && a >= 0 && r >= 0 {
				body := all[1:]
				aIdx := int(a)
				if aIdx > len(body) {
					aIdx = len(body)
				}
				rEnd := aIdx + int(r)
				if rEnd > len(body) {
					rEnd = len(body)
				}
				active := body[:aIdx]
				raw := body[aIdx:rEnd]
				if history == "raw" {
					return raw, true, len(active), len(raw), nil
				}
				return active, true, len(active), len(raw), nil
			}
		}
	}
	msgs := make([]map[string]any, 0, len(all))
	for _, entry := range all {
		if asString(entry["role"]) != "" {
			msgs = append(msgs, entry)
		}
	}
	return msgs, false, len(msgs), len(msgs), nil
}

func countSessionQuick(jsonlPath string) (messages, toolCalls, toolErrors int) {
	lines, _, _, _, err := loadSessionEntries(jsonlPath, "active")
	if err != nil {
		return 0, 0, 0
	}
	for _, entry := range lines {
		if asString(entry["role"]) == "" {
			continue
		}
		messages++
		for _, item := range asSlice(entry["content"]) {
			blk := asMap(item)
			if blk == nil {
				continue
			}
			switch asString(blk["type"]) {
			case "tool_use":
				toolCalls++
			case "tool_result":
				if asBool(blk["is_error"]) {
					toolErrors++
				}
			}
		}
	}
	return messages, toolCalls, toolErrors
}

// resolveSessionProject prefers SessionMeta.project_id over working_dir path
// matching, falling back to working_dir for older sessions without project_id.
func resolveSessionProject(meta map[string]any, byID, byPath map[string]ProjectSummary) (projectID *string, projectName *string) {
	if pid := asString(meta["project_id"]); pid != "" {
		id := pid
		projectID = &id
		if proj, ok := byID[pid]; ok {
			name := proj.Name
			projectName = &name
		}
		return projectID, projectName
	}
	if wd := asString(meta["working_dir"]); wd != "" {
		if proj, ok := byPath[resolveAbs(wd)]; ok {
			id := proj.ID
			name := proj.Name
			return &id, &name
		}
	}
	return nil, nil
}

// SessionSummary summarizes a stored Bricks session.
type SessionSummary struct {
	ID             string  `json:"id"`
	Title          string  `json:"title"`
	ProjectID      *string `json:"project_id"`
	ProjectName    *string `json:"project_name"`
	WorkingDir     *string `json:"working_dir"`
	Model          *string `json:"model"`
	Reasoning      *string `json:"reasoning"`
	SideQuestion   bool    `json:"side_question"`
	CreatedAt      int64   `json:"created_at"`
	UpdatedAt      int64   `json:"updated_at"`
	FileBytes      int64   `json:"file_bytes"`
	MessageCount   *int    `json:"message_count,omitempty"`
	ToolCallCount  *int    `json:"tool_call_count,omitempty"`
	ToolErrorCount *int    `json:"tool_error_count,omitempty"`
}

// ListSessionsOptions filters session listings.
type ListSessionsOptions struct {
	ProjectID     string
	WorkingDir    string
	Model         string
	Query         string
	Limit         int
	IncludeCounts bool
}

// ListSessions returns sessions sorted by updated_at descending.
func ListSessions(bricksHome string, opts ListSessionsOptions) []SessionSummary {
	sessionsDir := filepath.Join(bricksHome, "sessions")
	entries, err := os.ReadDir(sessionsDir)
	if err != nil {
		return []SessionSummary{}
	}

	limit := opts.Limit
	if limit <= 0 {
		limit = 50
	}

	byID, byPath := projectMaps(bricksHome)
	filterProjectPath := ""
	if opts.ProjectID != "" {
		if p, ok := byID[opts.ProjectID]; ok && p.Path != "" {
			filterProjectPath = resolveAbs(p.Path)
		}
	}
	q := strings.ToLower(opts.Query)
	modelFilter := strings.ToLower(opts.Model)
	wdFilter := ""
	if opts.WorkingDir != "" {
		wdFilter = resolveAbs(opts.WorkingDir)
	}

	items := make([]SessionSummary, 0)
	for _, entry := range entries {
		name := entry.Name()
		if !strings.HasSuffix(name, ".jsonl") {
			continue
		}
		id := strings.TrimSuffix(name, ".jsonl")
		jsonlPath := filepath.Join(sessionsDir, name)
		st, err := os.Stat(jsonlPath)
		if err != nil {
			continue
		}
		meta := readSessionMeta(bricksHome, id)
		wd := asString(meta["working_dir"])
		projID, projName := resolveSessionProject(meta, byID, byPath)

		if opts.ProjectID != "" {
			matches := (projID != nil && *projID == opts.ProjectID) ||
				(filterProjectPath != "" && wd != "" && resolveAbs(wd) == filterProjectPath)
			if !matches {
				continue
			}
		}
		if wdFilter != "" && (wd == "" || !strings.Contains(resolveAbs(wd), wdFilter)) {
			continue
		}
		model := asString(meta["model"])
		if modelFilter != "" && (model == "" || !strings.Contains(strings.ToLower(model), modelFilter)) {
			continue
		}
		title := asString(meta["title"])
		if q != "" {
			hay := strings.ToLower(id + " " + title + " " + wd + " " + model)
			if !strings.Contains(hay, q) {
				continue
			}
		}
		if title == "" {
			title = id
		}

		createdAt := st.ModTime().UnixMilli()
		if v, ok := asInt64(meta["created_at"]); ok {
			createdAt = v
		}
		updatedAt := st.ModTime().UnixMilli()
		if v, ok := asInt64(meta["updated_at"]); ok {
			updatedAt = v
		}

		item := SessionSummary{
			ID:           id,
			Title:        title,
			ProjectID:    projID,
			ProjectName:  projName,
			WorkingDir:   asStringPtr(meta["working_dir"]),
			Model:        asStringPtr(meta["model"]),
			Reasoning:    asStringPtr(meta["reasoning"]),
			SideQuestion: asBool(meta["side_question"]),
			CreatedAt:    createdAt,
			UpdatedAt:    updatedAt,
			FileBytes:    st.Size(),
		}
		if opts.IncludeCounts {
			msgs, calls, errs := countSessionQuick(jsonlPath)
			item.MessageCount = &msgs
			item.ToolCallCount = &calls
			item.ToolErrorCount = &errs
		}
		items = append(items, item)
	}

	sort.Slice(items, func(i, j int) bool {
		if items[i].UpdatedAt != items[j].UpdatedAt {
			return items[i].UpdatedAt > items[j].UpdatedAt
		}
		return items[i].ID < items[j].ID
	})
	if len(items) > limit {
		items = items[:limit]
	}
	return items
}

// UsageTotals aggregates run-level token/cost metrics.
type UsageTotals struct {
	InputTokens          int64   `json:"input_tokens"`
	OutputTokens         int64   `json:"output_tokens"`
	CacheReadInputTokens int64   `json:"cache_read_input_tokens"`
	CostUSD              float64 `json:"cost_usd"`
}

// SessionInfo contains detailed metadata and stats for one session.
type SessionInfo struct {
	ID                    string         `json:"id"`
	Title                 string         `json:"title"`
	ProjectID             *string        `json:"project_id"`
	ProjectName           *string        `json:"project_name"`
	WorkingDir            *string        `json:"working_dir"`
	Model                 *string        `json:"model"`
	Reasoning             *string        `json:"reasoning"`
	MemorySpace           *string        `json:"memory_space"`
	SideQuestion          bool           `json:"side_question"`
	CreatedAt             *int64         `json:"created_at"`
	UpdatedAt             int64          `json:"updated_at"`
	FileBytes             int64          `json:"file_bytes"`
	SessionFiles          []string       `json:"session_files"`
	MessageCount          int            `json:"message_count"`
	RawMessageCount       *int           `json:"raw_message_count,omitempty"`
	RunCount              int            `json:"run_count"`
	ToolCallCount         int            `json:"tool_call_count"`
	ToolErrorCount        int            `json:"tool_error_count"`
	ToolCountsByName      map[string]int `json:"tool_counts_by_name"`
	FilesModifiedCount    int            `json:"files_modified_count"`
	FilesModified         []string       `json:"files_modified"`
	UsageTotals           UsageTotals    `json:"usage_totals"`
	LastUserMessage       *string        `json:"last_user_message"`
	LastAssistantMessage  *string        `json:"last_assistant_message"`
	LiveSnapshot          any            `json:"live_snapshot,omitempty"`
}

// GetSessionInfo inspects a session transcript and deduplicated run records.
func GetSessionInfo(bricksHome, sessionID string) (*SessionInfo, error) {
	jsonlPath, err := resolveSessionPath(bricksHome, sessionID)
	if err != nil {
		return nil, err
	}
	st, err := os.Stat(jsonlPath)
	if err != nil {
		if errors.Is(err, os.ErrNotExist) {
			return nil, fmt.Errorf("session not found: %s", sessionID)
		}
		return nil, err
	}
	meta := readSessionMeta(bricksHome, sessionID)
	byID, byPath := projectMaps(bricksHome)
	projID, projName := resolveSessionProject(meta, byID, byPath)

	entries, hasCP, _, rawCount, err := loadSessionEntries(jsonlPath, "active")
	if err != nil {
		return nil, err
	}
	var rawMsgCount *int
	if hasCP {
		rc := rawCount
		rawMsgCount = &rc
	}

	toolCounts := make(map[string]int)
	msgCount := 0
	totalCalls := 0
	totalErrs := 0
	var lastUser, lastAssistant *string

	for _, m := range entries {
		role := asString(m["role"])
		if role == "" {
			continue
		}
		msgCount++
		switch role {
		case "user":
			if txt := extractMessageText(m); txt != "" {
				s := truncateRunes(txt, 400)
				lastUser = &s
			}
		case "assistant":
			if txt := extractMessageText(m); txt != "" {
				s := truncateRunes(txt, 400)
				lastAssistant = &s
			}
		}
		for _, item := range asSlice(m["content"]) {
			blk := asMap(item)
			if blk == nil {
				continue
			}
			switch asString(blk["type"]) {
			case "tool_use":
				totalCalls++
				name := asString(blk["name"])
				if name == "" {
					name = "unknown"
				}
				toolCounts[name]++
			case "tool_result":
				if asBool(blk["is_error"]) {
					totalErrs++
				}
			}
		}
	}

	runs, err := loadDedupedRunRecords(bricksHome, sessionID)
	if err != nil {
		return nil, err
	}
	var totals UsageTotals
	filesSet := make(map[string]struct{})
	filesList := make([]string, 0)
	for _, r := range runs {
		if u := asMap(r["usage"]); u != nil {
			if v, ok := asInt64(u["input_tokens"]); ok {
				totals.InputTokens += v
			}
			if v, ok := asInt64(u["output_tokens"]); ok {
				totals.OutputTokens += v
			}
			if v, ok := asInt64(u["cache_read_input_tokens"]); ok {
				totals.CacheReadInputTokens += v
			}
			if v, ok := asFloat64(u["cost_usd"]); ok {
				totals.CostUSD += v
			}
		}
		for _, rawF := range asSlice(r["files"]) {
			if fm := asMap(rawF); fm != nil {
				if p := asString(fm["path"]); p != "" {
					if _, seen := filesSet[p]; !seen {
						filesSet[p] = struct{}{}
						filesList = append(filesList, p)
					}
				}
			}
		}
	}
	totals.CostUSD = roundFloat(totals.CostUSD, 6)
	if len(filesList) > 50 {
		filesList = filesList[:50]
	}

	extraFiles := make([]string, 0)
	filesDir := filepath.Join(bricksHome, "sessions", sessionID+".files")
	if dirEntries, err := os.ReadDir(filesDir); err == nil {
		for _, e := range dirEntries {
			extraFiles = append(extraFiles, e.Name())
		}
	}

	title := asString(meta["title"])
	if title == "" {
		title = sessionID
	}
	var createdAt *int64
	if v, ok := asInt64(meta["created_at"]); ok {
		createdAt = &v
	}
	updatedAt := st.ModTime().UnixMilli()
	if v, ok := asInt64(meta["updated_at"]); ok {
		updatedAt = v
	}

	return &SessionInfo{
		ID:                   sessionID,
		Title:                title,
		ProjectID:            projID,
		ProjectName:          projName,
		WorkingDir:           asStringPtr(meta["working_dir"]),
		Model:                asStringPtr(meta["model"]),
		Reasoning:            asStringPtr(meta["reasoning"]),
		MemorySpace:          asStringPtr(meta["memory_space"]),
		SideQuestion:         asBool(meta["side_question"]),
		CreatedAt:            createdAt,
		UpdatedAt:            updatedAt,
		FileBytes:            st.Size(),
		SessionFiles:         extraFiles,
		MessageCount:         msgCount,
		RawMessageCount:      rawMsgCount,
		RunCount:             len(runs),
		ToolCallCount:        totalCalls,
		ToolErrorCount:       totalErrs,
		ToolCountsByName:     toolCounts,
		FilesModifiedCount:   len(filesSet),
		FilesModified:        filesList,
		UsageTotals:          totals,
		LastUserMessage:      lastUser,
		LastAssistantMessage: lastAssistant,
	}, nil
}

// SessionModelSwitchResult describes an offline session.json update.
type SessionModelSwitchResult struct {
	SessionID string             `json:"session_id"`
	Previous  map[string]*string `json:"previous"`
	Current   map[string]*string `json:"current"`
	MetaPath  string             `json:"meta_path"`
}

// SetSessionModelOffline updates model/reasoning in session.json safely with
// a file lock and atomic write.
func SetSessionModelOffline(bricksHome, sessionID string, model *string, setModel bool, reasoning *string, setReasoning bool) (*SessionModelSwitchResult, error) {
	id, err := AssertSafeSessionID(sessionID)
	if err != nil {
		return nil, err
	}
	metaPath := filepath.Join(bricksHome, "sessions", id+".files", "session.json")
	var out *SessionModelSwitchResult

	err = withFileLock(metaPath, func() error {
		info, err := os.Stat(metaPath)
		if err != nil {
			return fmt.Errorf("session metadata not found: %s", metaPath)
		}
		meta, err := readJSONMap(metaPath)
		if err != nil {
			return err
		}
		prev := map[string]*string{
			"model":     asStringPtr(meta["model"]),
			"reasoning": asStringPtr(meta["reasoning"]),
		}
		if setModel {
			if model == nil {
				meta["model"] = nil
			} else {
				meta["model"] = *model
			}
		}
		if setReasoning {
			if reasoning == nil {
				meta["reasoning"] = nil
			} else {
				meta["reasoning"] = *reasoning
			}
		}
		meta["updated_at"] = time.Now().UnixMilli()

		encoded, err := marshalPrettyJSON(meta)
		if err != nil {
			return err
		}
		if err := writeFileAtomic(metaPath, encoded, info.Mode().Perm(), true); err != nil {
			return err
		}
		out = &SessionModelSwitchResult{
			SessionID: id,
			Previous:  prev,
			Current: map[string]*string{
				"model":     asStringPtr(meta["model"]),
				"reasoning": asStringPtr(meta["reasoning"]),
			},
			MetaPath: metaPath,
		}
		return nil
	})
	if err != nil {
		return nil, err
	}
	return out, nil
}

// SessionMessageView is a normalized message returned by GetSessionMessages.
type SessionMessageView struct {
	Index  int              `json:"index"`
	Role   string           `json:"role"`
	ID     *string          `json:"id"`
	Model  *string          `json:"model"`
	Blocks []map[string]any `json:"blocks"`
}

// SessionMessagesResult paginates a session transcript.
type SessionMessagesResult struct {
	SessionID string               `json:"session_id"`
	Total     int                  `json:"total"`
	Start     int                  `json:"start"`
	End       int                  `json:"end"`
	Returned  int                  `json:"returned"`
	Messages  []SessionMessageView `json:"messages"`
}

// SessionMessagesOptions controls pagination and content filtering.
type SessionMessagesOptions struct {
	History         string
	Offset          int
	Limit           int
	FromEnd         bool
	IncludeThinking bool
	IncludeToolIO   bool
	MaxTextChars    int
}

// GetSessionMessages reads paginated messages from a session JSONL transcript.
func GetSessionMessages(bricksHome, sessionID string, opts SessionMessagesOptions) (*SessionMessagesResult, error) {
	jsonlPath, err := resolveSessionPath(bricksHome, sessionID)
	if err != nil {
		return nil, err
	}
	if _, err := os.Stat(jsonlPath); err != nil {
		if errors.Is(err, os.ErrNotExist) {
			return nil, fmt.Errorf("session not found: %s", sessionID)
		}
		return nil, err
	}
	history := opts.History
	if history != "raw" {
		history = "active"
	}
	entries, _, _, _, err := loadSessionEntries(jsonlPath, history)
	if err != nil {
		return nil, err
	}

	all := make([]map[string]any, 0, len(entries))
	for _, e := range entries {
		if asString(e["role"]) != "" {
			all = append(all, e)
		}
	}

	total := len(all)
	limit := opts.Limit
	if limit <= 0 {
		limit = 30
	}
	if limit > 200 {
		limit = 200
	}
	offset := opts.Offset
	if offset < 0 {
		offset = 0
	}
	maxText := opts.MaxTextChars
	if maxText <= 0 {
		maxText = 4000
	}

	start := offset
	if opts.FromEnd {
		start = total - limit - offset
	}
	if start < 0 {
		start = 0
	}
	if start > total {
		start = total
	}
	end := start + limit
	if end > total {
		end = total
	}

	messages := make([]SessionMessageView, 0, end-start)
	for i := start; i < end; i++ {
		m := all[i]
		blocks := make([]map[string]any, 0)
		switch raw := m["content"].(type) {
		case string:
			blocks = append(blocks, map[string]any{
				"type": "text",
				"text": truncateRunes(raw, maxText),
			})
		case []any:
			for _, item := range raw {
				blk := asMap(item)
				if blk == nil {
					continue
				}
				switch asString(blk["type"]) {
				case "text":
					blocks = append(blocks, map[string]any{
						"type": "text",
						"text": truncateRunes(asString(blk["text"]), maxText),
					})
				case "thinking":
					if opts.IncludeThinking {
						blocks = append(blocks, map[string]any{
							"type": "thinking",
							"text": truncateRunes(asString(blk["thinking"]), maxText),
						})
					}
				case "tool_use":
					entry := map[string]any{
						"type": "tool_use",
						"id":   blk["id"],
						"name": blk["name"],
					}
					if opts.IncludeToolIO {
						entry["input"] = blk["input"]
					}
					blocks = append(blocks, entry)
				case "tool_result":
					text := toolResultToText(blk["content"])
					var contentVal any = fmt.Sprintf("[%d chars]", len(text))
					if opts.IncludeToolIO {
						contentVal = truncateRunes(text, maxText)
					}
					blocks = append(blocks, map[string]any{
						"type":        "tool_result",
						"tool_use_id": blk["tool_use_id"],
						"is_error":    asBool(blk["is_error"]),
						"content":     contentVal,
					})
				case "image":
					var mt any
					if src := asMap(blk["source"]); src != nil {
						mt = src["media_type"]
					}
					blocks = append(blocks, map[string]any{
						"type":       "image",
						"media_type": mt,
					})
				}
			}
		}

		var model *string
		if md := asMap(m["metadata"]); md != nil {
			model = asStringPtr(md["model"])
		}
		messages = append(messages, SessionMessageView{
			Index:  i,
			Role:   asString(m["role"]),
			ID:     asStringPtr(m["id"]),
			Model:  model,
			Blocks: blocks,
		})
	}

	return &SessionMessagesResult{
		SessionID: sessionID,
		Total:     total,
		Start:     start,
		End:       end,
		Returned:  len(messages),
		Messages:  messages,
	}, nil
}

// SearchMatchSnippet represents one snippet match inside a session.
type SearchMatchSnippet struct {
	Role    string `json:"role"`
	Snippet string `json:"snippet"`
}

// SessionSearchHit represents one matching session.
type SessionSearchHit struct {
	SessionID   string               `json:"session_id"`
	Title       string               `json:"title"`
	ProjectID   *string              `json:"project_id"`
	ProjectName *string              `json:"project_name"`
	Model       *string              `json:"model"`
	UpdatedAt   int64                `json:"updated_at"`
	TitleMatch  bool                 `json:"title_match"`
	Matches     []SearchMatchSnippet `json:"matches"`
}

// SearchSessionsResult holds full-text search hits across sessions.
type SearchSessionsResult struct {
	Query string             `json:"query"`
	Count int                `json:"count"`
	Hits  []SessionSearchHit `json:"hits"`
}

// SearchSessions performs case-insensitive substring search across titles and messages.
func SearchSessions(bricksHome, query, projectID string, limit int) (*SearchSessionsResult, error) {
	if strings.TrimSpace(query) == "" {
		return nil, fmt.Errorf("query must be non-empty")
	}
	if limit <= 0 {
		limit = 30
	}
	needle := strings.ToLower(query)
	sessions := ListSessions(bricksHome, ListSessionsOptions{
		ProjectID:     projectID,
		Limit:         500,
		IncludeCounts: false,
	})

	hits := make([]SessionSearchHit, 0)
	for _, s := range sessions {
		if len(hits) >= limit {
			break
		}
		titleHit := strings.Contains(strings.ToLower(s.Title), needle)
		snippets := make([]SearchMatchSnippet, 0)
		jsonlPath, err := resolveSessionPath(bricksHome, s.ID)
		if err != nil {
			continue
		}
		entries, _, _, _, err := loadSessionEntries(jsonlPath, "active")
		if err != nil {
			continue
		}
		for _, entry := range entries {
			role := asString(entry["role"])
			if role == "" {
				continue
			}
			text := extractMessageText(entry)
			lower := strings.ToLower(text)
			pos := strings.Index(lower, needle)
			if pos >= 0 {
				start := pos - 60
				if start < 0 {
					start = 0
				}
				end := pos + len(needle) + 60
				if end > len(text) {
					end = len(text)
				}
				snippets = append(snippets, SearchMatchSnippet{
					Role:    role,
					Snippet: text[start:end],
				})
				if len(snippets) >= 3 {
					break
				}
			}
		}
		if titleHit || len(snippets) > 0 {
			hits = append(hits, SessionSearchHit{
				SessionID:   s.ID,
				Title:       s.Title,
				ProjectID:   s.ProjectID,
				ProjectName: s.ProjectName,
				Model:       s.Model,
				UpdatedAt:   s.UpdatedAt,
				TitleMatch:  titleHit,
				Matches:     snippets,
			})
		}
	}

	return &SearchSessionsResult{
		Query: query,
		Count: len(hits),
		Hits:  hits,
	}, nil
}

// ─── Tool Calls, Runs, Usage ────────────────────────────────────────────────

// ToolCallRecord pairs a tool_use block with its tool_result and run metadata.
type ToolCallRecord struct {
	ID         *string `json:"id"`
	Name       *string `json:"name"`
	Input      any     `json:"input"`
	RunID      *string `json:"run_id"`
	AgentID    *string `json:"agent_id"`
	Status     *string `json:"status"`
	DurationMs *int64  `json:"duration_ms"`
	IsError    bool    `json:"is_error"`
	HasResult  bool    `json:"has_result"`
	Output     *string `json:"output"`
}

// ToolCallsResult paginates paired tool calls.
type ToolCallsResult struct {
	SessionID      string           `json:"session_id"`
	TotalToolCalls int              `json:"total_tool_calls"`
	FilteredCount  int              `json:"filtered_count"`
	Offset         int              `json:"offset"`
	Returned       int              `json:"returned"`
	ToolCalls      []ToolCallRecord `json:"tool_calls"`
}

// GetToolCallsOptions filters paired tool calls.
type GetToolCallsOptions struct {
	ToolName       string
	ErrorsOnly     bool
	RunID          string
	Offset         int
	Limit          int
	MaxOutputChars int
}

// GetToolCalls pairs tool_use and tool_result entries and enriches them with
// deduplicated run-record timings/statuses.
func GetToolCalls(bricksHome, sessionID string, opts GetToolCallsOptions) (*ToolCallsResult, error) {
	jsonlPath, err := resolveSessionPath(bricksHome, sessionID)
	if err != nil {
		return nil, err
	}
	if _, err := os.Stat(jsonlPath); err != nil {
		if errors.Is(err, os.ErrNotExist) {
			return nil, fmt.Errorf("session not found: %s", sessionID)
		}
		return nil, err
	}

	type cmdExtra struct {
		runID      string
		durationMs *int64
		status     *string
		agentID    *string
	}
	extraByCallID := make(map[string]cmdExtra)
	runs, err := loadDedupedRunRecords(bricksHome, sessionID)
	if err != nil {
		return nil, err
	}
	for _, r := range runs {
		rid := asString(r["run_id"])
		for _, rawCmd := range asSlice(r["commands"]) {
			cmd := asMap(rawCmd)
			if cmd == nil {
				continue
			}
			callID := asString(cmd["tool_call_id"])
			if callID == "" {
				continue
			}
			var dur *int64
			if v, ok := asInt64(cmd["duration_ms"]); ok {
				dur = &v
			}
			extraByCallID[callID] = cmdExtra{
				runID:      rid,
				durationMs: dur,
				status:     asStringPtr(cmd["status"]),
				agentID:    asStringPtr(cmd["agent_id"]),
			}
		}
	}

	entries, _, _, _, err := loadSessionEntries(jsonlPath, "active")
	if err != nil {
		return nil, err
	}
	maxOut := opts.MaxOutputChars
	if maxOut <= 0 {
		maxOut = 2000
	}

	calls := make([]ToolCallRecord, 0)
	byID := make(map[string]int)
	for _, m := range entries {
		for _, item := range asSlice(m["content"]) {
			blk := asMap(item)
			if blk == nil {
				continue
			}
			switch asString(blk["type"]) {
			case "tool_use":
				callID := asString(blk["id"])
				extra := extraByCallID[callID]
				var runIDPtr *string
				if extra.runID != "" {
					rid := extra.runID
					runIDPtr = &rid
				}
				rec := ToolCallRecord{
					ID:         asStringPtr(blk["id"]),
					Name:       asStringPtr(blk["name"]),
					Input:      blk["input"],
					RunID:      runIDPtr,
					AgentID:    extra.agentID,
					Status:     extra.status,
					DurationMs: extra.durationMs,
				}
				if callID != "" {
					byID[callID] = len(calls)
				}
				calls = append(calls, rec)
			case "tool_result":
				tuid := asString(blk["tool_use_id"])
				if idx, ok := byID[tuid]; ok {
					calls[idx].HasResult = true
					calls[idx].IsError = asBool(blk["is_error"])
					text := truncateRunes(toolResultToText(blk["content"]), maxOut)
					calls[idx].Output = &text
				}
			}
		}
	}

	nameFilter := strings.ToLower(opts.ToolName)
	filtered := make([]ToolCallRecord, 0, len(calls))
	for _, c := range calls {
		if nameFilter != "" {
			cname := ""
			if c.Name != nil {
				cname = strings.ToLower(*c.Name)
			}
			if !strings.Contains(cname, nameFilter) {
				continue
			}
		}
		if opts.ErrorsOnly && !c.IsError {
			continue
		}
		if opts.RunID != "" && (c.RunID == nil || *c.RunID != opts.RunID) {
			continue
		}
		filtered = append(filtered, c)
	}

	offset := opts.Offset
	if offset < 0 {
		offset = 0
	}
	if offset > len(filtered) {
		offset = len(filtered)
	}
	limit := opts.Limit
	if limit <= 0 {
		limit = 50
	}
	if limit > 200 {
		limit = 200
	}
	end := offset + limit
	if end > len(filtered) {
		end = len(filtered)
	}
	slice := filtered[offset:end]

	return &ToolCallsResult{
		SessionID:      sessionID,
		TotalToolCalls: len(calls),
		FilteredCount:  len(filtered),
		Offset:         offset,
		Returned:       len(slice),
		ToolCalls:      slice,
	}, nil
}

// RunFileSummary summarizes a file change in a run record.
type RunFileSummary struct {
	Path    any `json:"path"`
	Kind    any `json:"kind"`
	Added   any `json:"added"`
	Removed any `json:"removed"`
}

// RunCommandSummary summarizes a shell command in a run record.
type RunCommandSummary struct {
	ToolCallID any    `json:"tool_call_id"`
	Name       any    `json:"name"`
	Command    any    `json:"command"`
	Status     any    `json:"status"`
	IsError    bool   `json:"is_error"`
	DurationMs *int64 `json:"duration_ms"`
}

// RunSummary represents the latest deduplicated version of a run record.
type RunSummary struct {
	RunID            any                 `json:"run_id"`
	UserIndex        any                 `json:"user_index"`
	StartedAt        *int64              `json:"started_at"`
	FinishedAt       *int64              `json:"finished_at"`
	DurationMs       *int64              `json:"duration_ms"`
	Outcome          any                 `json:"outcome"`
	FilesCount       int                 `json:"files_count"`
	Files            []RunFileSummary    `json:"files"`
	CommandsCount    int                 `json:"commands_count"`
	Commands         []RunCommandSummary `json:"commands"`
	Usage            any                 `json:"usage"`
	AssistantPreview string              `json:"assistant_preview"`
}

// RunsResult returns deduplicated run records for a session.
type RunsResult struct {
	SessionID string       `json:"session_id"`
	Total     int          `json:"total"`
	Returned  int          `json:"returned"`
	Runs      []RunSummary `json:"runs"`
}

// GetRuns reads and deduplicates run records for a session.
func GetRuns(bricksHome, sessionID string, limit int) (*RunsResult, error) {
	all, err := loadDedupedRunRecords(bricksHome, sessionID)
	if err != nil {
		return nil, err
	}
	if limit <= 0 {
		limit = 50
	}
	start := len(all) - limit
	if start < 0 {
		start = 0
	}
	slice := all[start:]
	runs := make([]RunSummary, 0, len(slice))
	for _, r := range slice {
		var startedPtr, finishedPtr, durPtr *int64
		s, hasS := asInt64(r["started_at"])
		if hasS {
			startedPtr = &s
		}
		f, hasF := asInt64(r["finished_at"])
		if hasF {
			finishedPtr = &f
		}
		if hasS && hasF {
			d := f - s
			if d < 0 {
				d = 0
			}
			durPtr = &d
		}

		rawFiles := asSlice(r["files"])
		fileLimit := len(rawFiles)
		if fileLimit > 20 {
			fileLimit = 20
		}
		files := make([]RunFileSummary, 0, fileLimit)
		for _, rf := range rawFiles[:fileLimit] {
			fm := asMap(rf)
			if fm == nil {
				continue
			}
			files = append(files, RunFileSummary{
				Path:    fm["path"],
				Kind:    fm["kind"],
				Added:   fm["added"],
				Removed: fm["removed"],
			})
		}

		rawCmds := asSlice(r["commands"])
		cmdLimit := len(rawCmds)
		if cmdLimit > 20 {
			cmdLimit = 20
		}
		cmds := make([]RunCommandSummary, 0, cmdLimit)
		for _, rc := range rawCmds[:cmdLimit] {
			cm := asMap(rc)
			if cm == nil {
				continue
			}
			var cdur *int64
			if v, ok := asInt64(cm["duration_ms"]); ok {
				cdur = &v
			}
			cmds = append(cmds, RunCommandSummary{
				ToolCallID: cm["tool_call_id"],
				Name:       cm["name"],
				Command:    cm["command"],
				Status:     cm["status"],
				IsError:    asBool(cm["is_error"]),
				DurationMs: cdur,
			})
		}

		runs = append(runs, RunSummary{
			RunID:            r["run_id"],
			UserIndex:        r["user_index"],
			StartedAt:        startedPtr,
			FinishedAt:       finishedPtr,
			DurationMs:       durPtr,
			Outcome:          r["outcome"],
			FilesCount:       len(rawFiles),
			Files:            files,
			CommandsCount:    len(rawCmds),
			Commands:         cmds,
			Usage:            r["usage"],
			AssistantPreview: truncateRunes(asString(r["assistant_text"]), 400),
		})
	}

	return &RunsResult{
		SessionID: sessionID,
		Total:     len(all),
		Returned:  len(runs),
		Runs:      runs,
	}, nil
}

// UsageModelBreakdown aggregates usage for one provider/model key.
type UsageModelBreakdown struct {
	Model           string  `json:"model"`
	Requests        int     `json:"requests"`
	InputTokens     int64   `json:"input_tokens"`
	OutputTokens    int64   `json:"output_tokens"`
	CacheReadTokens int64   `json:"cache_read_tokens"`
	ReasoningTokens int64   `json:"reasoning_tokens"`
	CostUSD         float64 `json:"cost_usd"`
	ListUSD         float64 `json:"list_usd"`
}

// UsageLedgerTotals summarizes ledger-level usage totals.
type UsageLedgerTotals struct {
	InputTokens     int64   `json:"input_tokens"`
	OutputTokens    int64   `json:"output_tokens"`
	CacheReadTokens int64   `json:"cache_read_tokens"`
	ReasoningTokens int64   `json:"reasoning_tokens"`
	CostUSD         float64 `json:"cost_usd"`
	ListUSD         float64 `json:"list_usd"`
}

// UsageStatsResult returns aggregated token and cost metrics from usage.jsonl.
type UsageStatsResult struct {
	Requests int                   `json:"requests"`
	Totals   UsageLedgerTotals     `json:"totals"`
	ByModel  []UsageModelBreakdown `json:"by_model"`
}

// GetUsageStatsOptions filters usage ledger aggregation.
type GetUsageStatsOptions struct {
	SessionID string
	Model     string
	SinceDays float64
}

// GetUsageStats aggregates <bricksHome>/desktop/usage.jsonl.
func GetUsageStats(bricksHome string, opts GetUsageStatsOptions) (*UsageStatsResult, error) {
	usagePath := filepath.Join(bricksHome, "desktop", "usage.jsonl")
	rows, _, err := readJSONLines(usagePath)
	if err != nil {
		return nil, err
	}
	var cutoffMs int64
	hasCutoff := opts.SinceDays > 0
	if hasCutoff {
		cutoffMs = time.Now().UnixMilli() - int64(opts.SinceDays*86_400_000)
	}
	modelFilter := strings.ToLower(opts.Model)

	byModel := make(map[string]*UsageModelBreakdown)
	var totals UsageLedgerTotals
	matched := 0

	for _, r := range rows {
		if opts.SessionID != "" && asString(r["session_id"]) != opts.SessionID {
			continue
		}
		provider := asString(r["provider"])
		if provider == "" {
			provider = "unknown"
		}
		model := asString(r["model"])
		if model == "" {
			model = "unknown"
		}
		key := provider + "/" + model
		if modelFilter != "" && !strings.Contains(strings.ToLower(key), modelFilter) {
			continue
		}
		if hasCutoff {
			if at, ok := asInt64(r["at"]); ok && at < cutoffMs {
				continue
			}
		}
		matched++

		input, _ := asInt64(r["input_tokens"])
		output, _ := asInt64(r["output_tokens"])
		var cacheRead, reasoning int64
		if d := asMap(r["input_token_details"]); d != nil {
			cacheRead, _ = asInt64(d["cache_read_tokens"])
		}
		if d := asMap(r["output_token_details"]); d != nil {
			reasoning, _ = asInt64(d["reasoning_tokens"])
		}
		cost, _ := asFloat64(r["cost_usd"])
		var listUSD float64
		if b := asMap(r["billing"]); b != nil {
			listUSD, _ = asFloat64(b["list_usd"])
		}

		totals.InputTokens += input
		totals.OutputTokens += output
		totals.CacheReadTokens += cacheRead
		totals.ReasoningTokens += reasoning
		totals.CostUSD += cost
		totals.ListUSD += listUSD

		entry, ok := byModel[key]
		if !ok {
			entry = &UsageModelBreakdown{Model: key}
			byModel[key] = entry
		}
		entry.Requests++
		entry.InputTokens += input
		entry.OutputTokens += output
		entry.CacheReadTokens += cacheRead
		entry.ReasoningTokens += reasoning
		entry.CostUSD += cost
		entry.ListUSD += listUSD
	}

	breakdown := make([]UsageModelBreakdown, 0, len(byModel))
	for _, b := range byModel {
		b.CostUSD = roundFloat(b.CostUSD, 6)
		b.ListUSD = roundFloat(b.ListUSD, 6)
		breakdown = append(breakdown, *b)
	}
	sort.Slice(breakdown, func(i, j int) bool {
		if breakdown[i].Requests != breakdown[j].Requests {
			return breakdown[i].Requests > breakdown[j].Requests
		}
		return breakdown[i].Model < breakdown[j].Model
	})

	totals.CostUSD = roundFloat(totals.CostUSD, 6)
	totals.ListUSD = roundFloat(totals.ListUSD, 6)

	return &UsageStatsResult{
		Requests: matched,
		Totals:   totals,
		ByModel:  breakdown,
	}, nil
}
