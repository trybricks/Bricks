package store

import (
	"bufio"
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"regexp"
	"sort"
	"strings"
	"unicode/utf8"
)

var (
	secretKeyRe  = regexp.MustCompile(`(?i)(api_?key|secret|token|password|authorization|credential)`)
	safeIDRe     = regexp.MustCompile(`^[a-zA-Z0-9._-]+$`)
	frontmatRe   = regexp.MustCompile(`(?s)^---\r?\n(.*?)\r?\n---`)
	fmDescLineRe = regexp.MustCompile(`(?m)^description:\s*(.+)$`)
)

// GetBricksHome returns the resolved Bricks home directory.
func GetBricksHome(override string) string {
	if override != "" {
		return resolveAbs(override)
	}
	if env := os.Getenv("BRICKS_HOME"); env != "" {
		return resolveAbs(env)
	}
	home, err := os.UserHomeDir()
	if err != nil {
		return resolveAbs(".bricks")
	}
	return resolveAbs(filepath.Join(home, ".bricks"))
}

func resolveAbs(p string) string {
	abs, err := filepath.Abs(p)
	if err != nil {
		return filepath.Clean(p)
	}
	return abs
}

// AssertSafeSessionID ensures a session ID cannot traverse directories.
func AssertSafeSessionID(sessionID string) (string, error) {
	if sessionID == "" || sessionID == "." || sessionID == ".." || strings.Contains(sessionID, "..") || !safeIDRe.MatchString(sessionID) {
		return "", fmt.Errorf("invalid session_id: %s", sessionID)
	}
	return sessionID, nil
}

// AssertSafeName ensures a filename or project ID stays within its directory.
func AssertSafeName(name, label string) (string, error) {
	if label == "" {
		label = "name"
	}
	if name == "" || name == "." || name == ".." ||
		strings.Contains(name, "/") || strings.Contains(name, "\\") ||
		strings.Contains(name, "..") || strings.ContainsRune(name, 0) {
		return "", fmt.Errorf("invalid %s: %s", label, name)
	}
	return name, nil
}

func readJSONAny(filePath string) (any, error) {
	raw, err := os.ReadFile(filePath)
	if err != nil {
		return nil, err
	}
	dec := json.NewDecoder(bytes.NewReader(raw))
	dec.UseNumber()
	var v any
	if err := dec.Decode(&v); err != nil {
		return nil, err
	}
	return v, nil
}

func readJSONMap(filePath string) (map[string]any, error) {
	v, err := readJSONAny(filePath)
	if err != nil {
		return nil, err
	}
	m, ok := v.(map[string]any)
	if !ok {
		return nil, fmt.Errorf("%s: expected JSON object", filePath)
	}
	return m, nil
}

func readJSONMapSafe(filePath string) map[string]any {
	m, err := readJSONMap(filePath)
	if err != nil {
		return nil
	}
	return m
}

// readJSONLines reads arbitrarily long lines (avoiding bufio.Scanner's 64 KiB cap)
// and skips malformed/partial lines. Returns an empty slice when the file does
// not exist.
func readJSONLines(filePath string) ([]map[string]any, int, error) {
	f, err := os.Open(filePath)
	if err != nil {
		if errors.Is(err, os.ErrNotExist) {
			return []map[string]any{}, 0, nil
		}
		return nil, 0, err
	}
	defer f.Close()

	reader := bufio.NewReaderSize(f, 64*1024)
	out := make([]map[string]any, 0)
	malformed := 0

	for {
		line, readErr := reader.ReadBytes('\n')
		trimmed := bytes.TrimSpace(line)
		if len(trimmed) > 0 {
			dec := json.NewDecoder(bytes.NewReader(trimmed))
			dec.UseNumber()
			var obj map[string]any
			if err := dec.Decode(&obj); err != nil || obj == nil {
				malformed++
			} else {
				out = append(out, obj)
			}
		}
		if readErr != nil {
			if errors.Is(readErr, io.EOF) {
				break
			}
			return out, malformed, readErr
		}
	}
	return out, malformed, nil
}

func writeFileAtomic(filePath string, content []byte, mode os.FileMode, hasMode bool) error {
	dir := filepath.Dir(filePath)
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return err
	}
	tmp, err := os.CreateTemp(dir, "."+filepath.Base(filePath)+".tmp-*")
	if err != nil {
		return err
	}
	tmpPath := tmp.Name()
	cleanup := true
	defer func() {
		if cleanup {
			_ = os.Remove(tmpPath)
		}
	}()

	if _, err := tmp.Write(content); err != nil {
		_ = tmp.Close()
		return err
	}
	if err := tmp.Close(); err != nil {
		return err
	}
	if hasMode {
		_ = os.Chmod(tmpPath, mode)
	}
	if err := os.Rename(tmpPath, filePath); err != nil {
		return err
	}
	cleanup = false
	return nil
}

func marshalPrettyJSON(v any) ([]byte, error) {
	var buf bytes.Buffer
	enc := json.NewEncoder(&buf)
	enc.SetEscapeHTML(false)
	enc.SetIndent("", "  ")
	if err := enc.Encode(v); err != nil {
		return nil, err
	}
	return buf.Bytes(), nil
}

// RedactSecrets recursively masks sensitive string fields while preserving
// token count metrics (e.g. input_tokens, output_tokens).
func RedactSecrets(value any) any {
	switch v := value.(type) {
	case []any:
		out := make([]any, len(v))
		for i, item := range v {
			out[i] = RedactSecrets(item)
		}
		return out
	case map[string]any:
		out := make(map[string]any, len(v))
		for k, item := range v {
			if s, ok := item.(string); ok && len(s) > 0 && secretKeyRe.MatchString(k) && !strings.Contains(strings.ToLower(k), "tokens") {
				out[k] = "<redacted>"
			} else {
				out[k] = RedactSecrets(item)
			}
		}
		return out
	default:
		return value
	}
}

func truncateRunes(text string, maxChars int) string {
	if maxChars <= 0 {
		return text
	}
	n := utf8.RuneCountInString(text)
	if n <= maxChars {
		return text
	}
	runes := []rune(text)
	return fmt.Sprintf("%s\n... [truncated %d chars]", string(runes[:maxChars]), n-maxChars)
}

func truncateInline(text string, maxChars int) string {
	if maxChars < 1 {
		maxChars = 1
	}
	n := utf8.RuneCountInString(text)
	if n <= maxChars {
		return text
	}
	runes := []rune(text)
	return fmt.Sprintf("%s... [truncated %d chars]", string(runes[:maxChars]), n-maxChars)
}

func asString(v any) string {
	if s, ok := v.(string); ok {
		return s
	}
	return ""
}

func asStringPtr(v any) *string {
	if s, ok := v.(string); ok {
		return &s
	}
	return nil
}

func asBool(v any) bool {
	b, _ := v.(bool)
	return b
}

func asFloat64(v any) (float64, bool) {
	switch n := v.(type) {
	case json.Number:
		f, err := n.Float64()
		if err != nil {
			return 0, false
		}
		return f, true
	case float64:
		return n, true
	case float32:
		return float64(n), true
	case int:
		return float64(n), true
	case int64:
		return float64(n), true
	case uint64:
		return float64(n), true
	default:
		return 0, false
	}
}

func asInt64(v any) (int64, bool) {
	switch n := v.(type) {
	case json.Number:
		if i, err := n.Int64(); err == nil {
			return i, true
		}
		if f, err := n.Float64(); err == nil {
			return int64(f), true
		}
		return 0, false
	case int:
		return int64(n), true
	case int64:
		return n, true
	case float64:
		return int64(n), true
	default:
		return 0, false
	}
}

func asSlice(v any) []any {
	if s, ok := v.([]any); ok {
		return s
	}
	return nil
}

func asMap(v any) map[string]any {
	if m, ok := v.(map[string]any); ok {
		return m
	}
	return nil
}

func roundFloat(v float64, decimals int) float64 {
	factor := 1.0
	for range decimals {
		factor *= 10
	}
	if v >= 0 {
		return float64(int64(v*factor+0.5)) / factor
	}
	return float64(int64(v*factor-0.5)) / factor
}

// FileStat holds basic metadata and contents for a memory file.
type FileStat struct {
	Path      string `json:"path"`
	Bytes     int    `json:"bytes"`
	Lines     int    `json:"lines"`
	UpdatedAt int64  `json:"updated_at"`
	Content   string `json:"content,omitempty"`
}

func statFileWithContent(filePath string) (*FileStat, error) {
	info, err := os.Stat(filePath)
	if err != nil {
		if errors.Is(err, os.ErrNotExist) {
			return nil, nil
		}
		return nil, err
	}
	raw, err := os.ReadFile(filePath)
	if err != nil {
		return nil, err
	}
	content := string(raw)
	lines := 0
	if len(content) > 0 {
		lines = strings.Count(content, "\n") + 1
	}
	return &FileStat{
		Path:      filePath,
		Bytes:     len(raw),
		Lines:     lines,
		UpdatedAt: info.ModTime().UnixMilli(),
		Content:   content,
	}, nil
}

// ─── Config, Preferences, Providers & Models ────────────────────────────────

// ReadConfig reads <bricksHome>/config.json preserving numeric precision.
func ReadConfig(bricksHome string) (map[string]any, error) {
	cfgPath := filepath.Join(bricksHome, "config.json")
	cfg, err := readJSONMap(cfgPath)
	if err != nil {
		return nil, fmt.Errorf("bricks config not found or unreadable at %s: %w", cfgPath, err)
	}
	return cfg, nil
}

// GetPreferences returns redacted desktop preferences from config.json.
func GetPreferences(bricksHome string) (map[string]any, error) {
	cfg, err := ReadConfig(bricksHome)
	if err != nil {
		return nil, err
	}
	prefs := asMap(cfg["preferences"])
	if prefs == nil {
		return map[string]any{}, nil
	}
	redacted, _ := RedactSecrets(prefs).(map[string]any)
	return redacted, nil
}

// ProviderSummary is a redacted view of a configured provider.
type ProviderSummary struct {
	ID                string  `json:"id"`
	Name              string  `json:"name"`
	Protocol          *string `json:"protocol"`
	Endpoint          *string `json:"endpoint"`
	Auth              *string `json:"auth"`
	HasCredentials    bool    `json:"has_credentials"`
	ModelCount        int     `json:"model_count"`
	EnabledModelCount int     `json:"enabled_model_count"`
}

// ModelSummary is a redacted view of a configured model.
type ModelSummary struct {
	Ref               string   `json:"ref"`
	ProviderID        string   `json:"provider_id"`
	ProviderName      string   `json:"provider_name"`
	Protocol          *string  `json:"protocol"`
	ID                string   `json:"id"`
	APIModel          string   `json:"api_model"`
	Name              string   `json:"name"`
	Enabled           bool     `json:"enabled"`
	Streaming         *bool    `json:"streaming"`
	InputModalities   []any    `json:"input_modalities"`
	Limits            any      `json:"limits"`
	Pricing           any      `json:"pricing"`
	ReasoningProfiles []string `json:"reasoning_profiles"`
	HasCredentials    bool     `json:"has_credentials"`
}

// ModelsListResult groups provider and model summaries.
type ModelsListResult struct {
	Providers []ProviderSummary `json:"providers"`
	Models    []ModelSummary    `json:"models"`
}

// ListModelsOptions filters listed providers and models.
type ListModelsOptions struct {
	Provider    string
	EnabledOnly bool
	Query       string
}

// ListModels reads providers and models from config.json without exposing secrets.
func ListModels(bricksHome string, opts ListModelsOptions) (*ModelsListResult, error) {
	cfg, err := ReadConfig(bricksHome)
	if err != nil {
		return nil, err
	}
	providers := asSlice(cfg["providers"])
	q := strings.ToLower(opts.Query)

	res := &ModelsListResult{
		Providers: make([]ProviderSummary, 0),
		Models:    make([]ModelSummary, 0),
	}

	for _, rawP := range providers {
		p := asMap(rawP)
		if p == nil {
			continue
		}
		pid := asString(p["id"])
		pname := asString(p["name"])
		if pname == "" {
			pname = pid
		}
		if opts.Provider != "" && pid != opts.Provider && pname != opts.Provider {
			continue
		}
		pModels := asSlice(p["models"])
		apiKey := strings.TrimSpace(asString(p["api_key"]))
		apiKeyEnv := strings.TrimSpace(asString(p["api_key_env"]))
		auth := asStringPtr(p["auth"])
		hasCreds := apiKey != "" || apiKeyEnv != "" || (auth != nil && *auth == "none")

		enabledCount := 0
		for _, rawM := range pModels {
			m := asMap(rawM)
			if m == nil {
				continue
			}
			enabled := true
			if b, ok := m["enabled"].(bool); ok {
				enabled = b
			}
			if enabled {
				enabledCount++
			}
		}

		res.Providers = append(res.Providers, ProviderSummary{
			ID:                pid,
			Name:              pname,
			Protocol:          asStringPtr(p["protocol"]),
			Endpoint:          asStringPtr(p["endpoint"]),
			Auth:              auth,
			HasCredentials:    hasCreds,
			ModelCount:        len(pModels),
			EnabledModelCount: enabledCount,
		})

		for _, rawM := range pModels {
			m := asMap(rawM)
			if m == nil {
				continue
			}
			enabled := true
			if b, ok := m["enabled"].(bool); ok {
				enabled = b
			}
			if opts.EnabledOnly && !enabled {
				continue
			}
			mid := asString(m["id"])
			mname := asString(m["name"])
			if mname == "" {
				mname = mid
			}
			apiModel := asString(m["api_model"])
			if apiModel == "" {
				apiModel = mid
			}
			ref := pid + "/" + mid
			if q != "" {
				hay := strings.ToLower(ref + " " + mname + " " + apiModel + " " + pname)
				if !strings.Contains(hay, q) {
					continue
				}
			}

			profiles := make([]string, 0)
			if r := asMap(m["reasoning"]); r != nil {
				for _, rawProf := range asSlice(r["profiles"]) {
					if pm := asMap(rawProf); pm != nil {
						if id := asString(pm["id"]); id != "" {
							profiles = append(profiles, id)
						}
					}
				}
			}

			modalities := asSlice(m["input_modalities"])
			if modalities == nil {
				modalities = []any{}
			}
			var streaming *bool
			if b, ok := m["streaming"].(bool); ok {
				streaming = &b
			}

			res.Models = append(res.Models, ModelSummary{
				Ref:               ref,
				ProviderID:        pid,
				ProviderName:      pname,
				Protocol:          asStringPtr(p["protocol"]),
				ID:                mid,
				APIModel:          apiModel,
				Name:              mname,
				Enabled:           enabled,
				Streaming:         streaming,
				InputModalities:   modalities,
				Limits:            m["limits"],
				Pricing:           m["pricing"],
				ReasoningProfiles: profiles,
				HasCredentials:    hasCreds,
			})
		}
	}

	return res, nil
}

// SetModelEnabledResult reports a model toggle outcome.
type SetModelEnabledResult struct {
	Ref             string `json:"ref"`
	Name            string `json:"name"`
	PreviousEnabled bool   `json:"previous_enabled"`
	Enabled         bool   `json:"enabled"`
	ConfigPath      string `json:"config_path"`
}

// SetModelEnabled safely toggles a model's enabled flag in config.json using
// a cross-process file lock and atomic replacement while preserving secrets
// and file permissions.
func SetModelEnabled(bricksHome, modelRef string, enabled bool) (*SetModelEnabledResult, error) {
	cfgPath := filepath.Join(bricksHome, "config.json")
	var out *SetModelEnabledResult

	err := withFileLock(cfgPath, func() error {
		info, err := os.Stat(cfgPath)
		if err != nil {
			return fmt.Errorf("bricks config not found at %s: %w", cfgPath, err)
		}
		cfg, err := readJSONMap(cfgPath)
		if err != nil {
			return err
		}
		providers := asSlice(cfg["providers"])

		var targetProvider, targetModel map[string]any
		if slash := strings.IndexByte(modelRef, '/'); slash > 0 {
			pid := modelRef[:slash]
			mid := modelRef[slash+1:]
			for _, rawP := range providers {
				p := asMap(rawP)
				if p == nil || asString(p["id"]) != pid {
					continue
				}
				targetProvider = p
				for _, rawM := range asSlice(p["models"]) {
					m := asMap(rawM)
					if m != nil && asString(m["id"]) == mid {
						targetModel = m
						break
					}
				}
				break
			}
		} else {
			for _, rawP := range providers {
				p := asMap(rawP)
				if p == nil {
					continue
				}
				for _, rawM := range asSlice(p["models"]) {
					m := asMap(rawM)
					if m != nil && asString(m["id"]) == modelRef {
						targetProvider = p
						targetModel = m
						break
					}
				}
				if targetModel != nil {
					break
				}
			}
		}

		if targetProvider == nil || targetModel == nil {
			return fmt.Errorf("model not found in config.json: %s", modelRef)
		}

		prev := true
		if b, ok := targetModel["enabled"].(bool); ok {
			prev = b
		}
		targetModel["enabled"] = enabled

		encoded, err := marshalPrettyJSON(cfg)
		if err != nil {
			return err
		}
		if err := writeFileAtomic(cfgPath, encoded, info.Mode().Perm(), true); err != nil {
			return err
		}

		pid := asString(targetProvider["id"])
		mid := asString(targetModel["id"])
		mname := asString(targetModel["name"])
		if mname == "" {
			mname = mid
		}
		out = &SetModelEnabledResult{
			Ref:             pid + "/" + mid,
			Name:            mname,
			PreviousEnabled: prev,
			Enabled:         enabled,
			ConfigPath:      cfgPath,
		}
		return nil
	})
	if err != nil {
		return nil, err
	}
	return out, nil
}

// ─── Projects ───────────────────────────────────────────────────────────────

// ProjectSummary represents a configured Bricks desktop project.
type ProjectSummary struct {
	ID           string `json:"id"`
	Name         string `json:"name"`
	Path         string `json:"path"`
	AddedAt      *int64 `json:"added_at"`
	LastOpenedAt *int64 `json:"last_opened_at"`
	Exists       bool   `json:"exists"`
	Chats        bool   `json:"chats"`
}

// ListProjects reads <bricksHome>/desktop/projects.json.
func ListProjects(bricksHome string) []ProjectSummary {
	filePath := filepath.Join(bricksHome, "desktop", "projects.json")
	data := readJSONMapSafe(filePath)
	rawProjects := asSlice(data["projects"])
	out := make([]ProjectSummary, 0, len(rawProjects))
	for _, raw := range rawProjects {
		p := asMap(raw)
		if p == nil {
			continue
		}
		pPath := asString(p["path"])
		exists := false
		if pPath != "" {
			if _, err := os.Stat(pPath); err == nil {
				exists = true
			}
		}
		var addedAt, lastOpenedAt *int64
		if v, ok := asInt64(p["added_at"]); ok {
			addedAt = &v
		}
		if v, ok := asInt64(p["last_opened_at"]); ok {
			lastOpenedAt = &v
		}
		out = append(out, ProjectSummary{
			ID:           asString(p["id"]),
			Name:         asString(p["name"]),
			Path:         pPath,
			AddedAt:      addedAt,
			LastOpenedAt: lastOpenedAt,
			Exists:       exists,
			Chats:        asBool(p["chats"]),
		})
	}
	return out
}

func projectMaps(bricksHome string) (byID map[string]ProjectSummary, byPath map[string]ProjectSummary) {
	projects := ListProjects(bricksHome)
	byID = make(map[string]ProjectSummary, len(projects))
	byPath = make(map[string]ProjectSummary, len(projects))
	for _, p := range projects {
		if p.ID != "" {
			byID[p.ID] = p
		}
		if p.Path != "" {
			byPath[resolveAbs(p.Path)] = p
		}
	}
	return byID, byPath
}

// ─── Skills ─────────────────────────────────────────────────────────────────

// SkillSummary describes an installed skill under <bricksHome>/skills/.
type SkillSummary struct {
	Name        string `json:"name"`
	Description string `json:"description"`
	Path        string `json:"path"`
}

// ListSkills scans <bricksHome>/skills/*/SKILL.md.
func ListSkills(bricksHome string) []SkillSummary {
	skillsDir := filepath.Join(bricksHome, "skills")
	entries, err := os.ReadDir(skillsDir)
	if err != nil {
		return []SkillSummary{}
	}
	skills := make([]SkillSummary, 0)
	for _, entry := range entries {
		name := entry.Name()
		if strings.HasPrefix(name, ".") {
			continue
		}
		skillMD := filepath.Join(skillsDir, name, "SKILL.md")
		raw, err := os.ReadFile(skillMD)
		if err != nil {
			continue
		}
		desc := ""
		if fm := frontmatRe.FindStringSubmatch(string(raw)); len(fm) > 1 {
			if m := fmDescLineRe.FindStringSubmatch(fm[1]); len(m) > 1 {
				desc = strings.TrimSpace(m[1])
				desc = strings.Trim(desc, `"'`)
			}
		}
		skills = append(skills, SkillSummary{
			Name:        name,
			Description: desc,
			Path:        skillMD,
		})
	}
	sort.Slice(skills, func(i, j int) bool {
		return skills[i].Name < skills[j].Name
	})
	return skills
}
