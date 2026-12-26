package store

import (
	"bufio"
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"math"
	"os"
	"path/filepath"
	"regexp"
	"sort"
	"strings"
)

const (
	benchMaxRuns         = 100
	benchDefaultRuns     = 50
	benchMaxTrials       = 200
	benchDefaultTrials   = 100
	benchMaxTimeline     = 200
	benchDefaultTimeline = 100
	benchDefaultCmdChars = 120
	benchMaxCmdChars     = 500
	benchMaxErrorChars   = 300
	benchMaxFailures     = 100
	benchMaxWarnings     = 10
	benchMaxFileBytes    = 10 * 1024 * 1024
	benchMaxSummaryBytes = 2 * 1024 * 1024

	benchPriceInput     = 0.15
	benchPriceCacheRead = 0.003
	benchPriceOutput    = 0.6
)

const benchLostTools = `ls|cat|rg|git|jq|sed|awk|find|sort|wc|grep|head|tail|mkdir|cut|tr|uniq`

var benchShellErrorRe = regexp.MustCompile(
	`(?m)^(?:/\S*/)?(?:zsh|bash)(?::|\[)[^\n]*(?:` +
		`no matches found|bad substitution|read-only variable|bad pattern|unknown file attribute|no coprocess|` +
		`parse error|syntax error|unexpected EOF|event not found|bad math expression|invalid option|invalid subscript|` +
		`not a valid identifier|unmatched ["'` + "`" + `]|= not found|command not found: =|` +
		`command not found: (?:mapfile|readarray|shopt|compgen|` + benchLostTools + `)$|` +
		`(?:mapfile|readarray|setopt|print|autoload|zmv|` + benchLostTools + `): (?:command not found|No such file or directory)$)`,
)

// GetBenchDir returns the resolved shell benchmark runs directory.
func GetBenchDir(override string) string {
	if override != "" {
		return resolveAbs(override)
	}
	if env := os.Getenv("BRICKS_BENCH_DIR"); env != "" {
		return resolveAbs(env)
	}
	home, err := os.UserHomeDir()
	if err != nil {
		return resolveAbs(filepath.Join("dev", "benchmarks", "shell", "runs"))
	}
	return resolveAbs(filepath.Join(home, "dev", "benchmarks", "shell", "runs"))
}

// AssertSafeBenchName strictly validates benchmark run/trial/file segment names.
func AssertSafeBenchName(name, label string) (string, error) {
	if label == "" {
		label = "name"
	}
	if name == "" {
		return "", fmt.Errorf("invalid %s: must be a non-empty string", label)
	}
	if name == "." || name == ".." || strings.Contains(name, "..") {
		return "", fmt.Errorf("invalid %s: %s", label, name)
	}
	if strings.Contains(name, "/") || strings.Contains(name, "\\") ||
		strings.ContainsRune(name, 0) || filepath.IsAbs(name) ||
		!safeIDRe.MatchString(name) {
		return "", fmt.Errorf("invalid %s: %s", label, name)
	}
	return name, nil
}

func isWithinDir(baseReal, targetReal string) bool {
	rel, err := filepath.Rel(baseReal, targetReal)
	if err != nil || rel == "" || rel == "." {
		return false
	}
	return !strings.HasPrefix(rel, ".."+string(filepath.Separator)) && rel != ".." && !filepath.IsAbs(rel)
}

func isDirectChild(baseReal, targetReal string) bool {
	rel, err := filepath.Rel(baseReal, targetReal)
	if err != nil || rel == "" || rel == "." {
		return false
	}
	return !strings.HasPrefix(rel, "..") && !filepath.IsAbs(rel) && !strings.ContainsRune(rel, filepath.Separator)
}

func resolveBenchDirReal(benchDir string) string {
	resolved := resolveAbs(benchDir)
	info, err := os.Stat(resolved)
	if err != nil || !info.IsDir() {
		return ""
	}
	realPath, err := filepath.EvalSymlinks(resolved)
	if err != nil {
		return ""
	}
	return realPath
}

type benchChild struct {
	exists bool
	path   string
	stat   os.FileInfo
}

func resolveBenchChildDir(baseReal, name, label string) (benchChild, error) {
	if _, err := AssertSafeBenchName(name, label); err != nil {
		return benchChild{}, err
	}
	candidate := filepath.Join(baseReal, name)
	if !isDirectChild(baseReal, candidate) {
		return benchChild{}, fmt.Errorf("path escapes benchmark directory for %s: %s", label, name)
	}
	if _, err := os.Lstat(candidate); err != nil {
		return benchChild{exists: false, path: candidate}, nil
	}
	realCandidate, err := filepath.EvalSymlinks(candidate)
	if err != nil {
		return benchChild{}, fmt.Errorf("unable to verify real path for %s: %s", label, name)
	}
	if !isDirectChild(baseReal, realCandidate) {
		return benchChild{}, fmt.Errorf("real path escapes benchmark directory for %s: %s", label, name)
	}
	st, err := os.Stat(realCandidate)
	if err != nil || !st.IsDir() {
		return benchChild{exists: false, path: realCandidate}, nil
	}
	return benchChild{exists: true, path: realCandidate, stat: st}, nil
}

type benchFileResult struct {
	ok      bool
	missing bool
	errMsg  string
	path    string
}

func resolveBenchFileSafe(dirReal, fileName string, maxBytes int64) benchFileResult {
	if _, err := AssertSafeBenchName(fileName, "file"); err != nil {
		return benchFileResult{errMsg: err.Error()}
	}
	candidate := filepath.Join(dirReal, fileName)
	if !isDirectChild(dirReal, candidate) {
		return benchFileResult{errMsg: fmt.Sprintf("path escapes directory for %s", fileName)}
	}
	if _, err := os.Lstat(candidate); err != nil {
		return benchFileResult{missing: true, errMsg: fmt.Sprintf("%s not found", fileName)}
	}
	realFile, err := filepath.EvalSymlinks(candidate)
	if err != nil {
		return benchFileResult{errMsg: fmt.Sprintf("unable to resolve %s", fileName)}
	}
	if !isWithinDir(dirReal, realFile) {
		return benchFileResult{errMsg: fmt.Sprintf("real path escapes directory for %s", fileName)}
	}
	st, err := os.Stat(realFile)
	if err != nil {
		return benchFileResult{missing: true, errMsg: fmt.Sprintf("%s not accessible", fileName)}
	}
	if !st.Mode().IsRegular() {
		return benchFileResult{errMsg: fmt.Sprintf("%s is not a regular file", fileName)}
	}
	if st.Size() > maxBytes {
		return benchFileResult{errMsg: fmt.Sprintf("%s exceeds max size (%d bytes)", fileName, st.Size())}
	}
	return benchFileResult{ok: true, path: realFile}
}

type benchJSONResult struct {
	ok      bool
	missing bool
	errMsg  string
	data    map[string]any
}

func readBenchJSON(dirReal, fileName string, maxBytes int64) benchJSONResult {
	f := resolveBenchFileSafe(dirReal, fileName, maxBytes)
	if !f.ok {
		return benchJSONResult{missing: f.missing, errMsg: f.errMsg}
	}
	data, err := readJSONMap(f.path)
	if err != nil {
		return benchJSONResult{errMsg: fmt.Sprintf("%s is malformed JSON", fileName)}
	}
	return benchJSONResult{ok: true, data: data}
}

type benchTraceResult struct {
	ok        bool
	missing   bool
	errMsg    string
	entries   []map[string]any
	malformed int
}

func readBenchTrace(dirReal string) benchTraceResult {
	f := resolveBenchFileSafe(dirReal, "trace.jsonl", benchMaxFileBytes)
	if !f.ok {
		return benchTraceResult{missing: f.missing, errMsg: f.errMsg, entries: []map[string]any{}}
	}
	file, err := os.Open(f.path)
	if err != nil {
		return benchTraceResult{errMsg: "trace.jsonl is unreadable", entries: []map[string]any{}}
	}
	defer file.Close()

	reader := bufio.NewReaderSize(file, 64*1024)
	entries := make([]map[string]any, 0)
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
				entries = append(entries, obj)
			}
		}
		if readErr != nil {
			if errors.Is(readErr, io.EOF) {
				break
			}
			return benchTraceResult{errMsg: "trace.jsonl is unreadable", entries: entries, malformed: malformed}
		}
	}
	return benchTraceResult{ok: true, entries: entries, malformed: malformed}
}

func finiteFloatPtr(v any) *float64 {
	f, ok := asFloat64(v)
	if !ok || math.IsNaN(f) || math.IsInf(f, 0) {
		return nil
	}
	return &f
}

func finiteIntPtr(v any) *int64 {
	f, ok := asFloat64(v)
	if !ok || math.IsNaN(f) || math.IsInf(f, 0) {
		return nil
	}
	i := int64(f)
	return &i
}

func clampInt(val, fallback, minVal, maxVal int) int {
	if val == 0 {
		return fallback
	}
	if val < minVal {
		return minVal
	}
	if val > maxVal {
		return maxVal
	}
	return val
}

func matchShellError(output string) (bool, *string) {
	if output == "" {
		return false, nil
	}
	m := benchShellErrorRe.FindString(output)
	if m == "" {
		return false, nil
	}
	detail := truncateInline(strings.TrimSpace(m), benchMaxErrorChars)
	return true, &detail
}

func boundSummaryObject(summary map[string]any) map[string]any {
	out := make(map[string]any, len(summary)+2)
	for k, v := range summary {
		out[k] = v
	}
	if failures := asSlice(summary["failures"]); failures != nil {
		truncated := len(failures) > benchMaxFailures
		limit := len(failures)
		if truncated {
			limit = benchMaxFailures
		}
		bounded := make([]any, 0, limit)
		for _, item := range failures[:limit] {
			fm := asMap(item)
			if fm == nil {
				bounded = append(bounded, item)
				continue
			}
			failureVal := fm["failure"]
			if s, ok := failureVal.(string); ok {
				failureVal = truncateInline(s, benchMaxErrorChars)
			}
			bounded = append(bounded, map[string]any{
				"id":      fm["id"],
				"shell":   fm["shell"],
				"task":    fm["task"],
				"pair":    fm["pair"],
				"failure": failureVal,
			})
		}
		out["failures"] = bounded
		if truncated {
			out["failures_truncated"] = true
			out["failures_total"] = len(failures)
		}
	}
	return out
}

func sortTraceEntries(entries []map[string]any) []map[string]any {
	sorted := make([]map[string]any, len(entries))
	copy(sorted, entries)
	sort.SliceStable(sorted, func(i, j int) bool {
		var si, sj, ni, nj float64
		if f, ok := asFloat64(sorted[i]["start_ms"]); ok {
			si = f
		}
		if f, ok := asFloat64(sorted[j]["start_ms"]); ok {
			sj = f
		}
		if si != sj {
			return si < sj
		}
		if f, ok := asFloat64(sorted[i]["n"]); ok {
			ni = f
		}
		if f, ok := asFloat64(sorted[j]["n"]); ok {
			nj = f
		}
		return ni < nj
	})
	return sorted
}

// BenchTokens represents trial token metrics.
type BenchTokens struct {
	Input     *int64 `json:"input"`
	CacheRead *int64 `json:"cache_read"`
	Output    *int64 `json:"output"`
	Reasoning *int64 `json:"reasoning"`
	Total     *int64 `json:"total"`
	Weighted  *int64 `json:"weighted"`
}

// BenchTime represents trial timing metrics.
type BenchTime struct {
	TotalMs    *int64 `json:"total_ms"`
	CommandsMs *int64 `json:"commands_ms"`
	WaitingMs  *int64 `json:"waiting_ms"`
}

func computeTokensFromTrial(trial map[string]any) *BenchTokens {
	agent := asMap(trial["agent"])
	run := asMap(agent["run"])
	usage := asMap(run["usage"])
	if usage == nil {
		return nil
	}
	var input, cacheRead, output, reasoning int64
	if p := finiteIntPtr(usage["input_tokens"]); p != nil {
		input = *p
	}
	if d := asMap(usage["input_token_details"]); d != nil {
		if p := finiteIntPtr(d["cache_read_tokens"]); p != nil {
			cacheRead = *p
		}
	}
	if p := finiteIntPtr(usage["output_tokens"]); p != nil {
		output = *p
	}
	if d := asMap(usage["output_token_details"]); d != nil {
		if p := finiteIntPtr(d["reasoning_tokens"]); p != nil {
			reasoning = *p
		}
	}
	total := input + cacheRead + output
	weighted := int64(math.Round((float64(input)*benchPriceInput + float64(cacheRead)*benchPriceCacheRead + float64(output)*benchPriceOutput) / benchPriceInput))
	return &BenchTokens{
		Input:     &input,
		CacheRead: &cacheRead,
		Output:    &output,
		Reasoning: &reasoning,
		Total:     &total,
		Weighted:  &weighted,
	}
}

func computeTraceStats(trial map[string]any, traceEntries []map[string]any) (commands, failedCommands, shellErrors int64, t *BenchTime) {
	sorted := sortTraceEntries(traceEntries)
	start := finiteIntPtr(trial["started_ms"])
	end := finiteIntPtr(trial["ended_ms"])

	var cursor int64
	if start != nil {
		cursor = *start
	} else if len(sorted) > 0 {
		if p := finiteIntPtr(sorted[0]["start_ms"]); p != nil {
			cursor = *p
		}
	}

	var busy int64
	for _, c := range sorted {
		cStart := finiteIntPtr(c["start_ms"])
		cEnd := finiteIntPtr(c["end_ms"])
		if cStart != nil && cEnd != nil {
			effectiveStart := cursor
			if *cStart > effectiveStart {
				effectiveStart = *cStart
			}
			if *cEnd > effectiveStart {
				busy += *cEnd - effectiveStart
			}
			if *cEnd > cursor {
				cursor = *cEnd
			}
		}
		if rc := c["rc"]; rc != nil {
			if f, ok := asFloat64(rc); !ok || f != 0 {
				failedCommands++
			}
		}
		if matched, _ := matchShellError(asString(c["output"])); matched {
			shellErrors++
		}
	}

	var totalMs, waitingMs *int64
	if start != nil && end != nil {
		d := *end - *start
		totalMs = &d
		w := d - busy
		waitingMs = &w
	}
	return int64(len(sorted)), failedCommands, shellErrors, &BenchTime{
		TotalMs:    totalMs,
		CommandsMs: &busy,
		WaitingMs:  waitingMs,
	}
}

func countTrialsDir(runReal string) int {
	trialsDir := filepath.Join(runReal, "trials")
	realTrials, err := filepath.EvalSymlinks(trialsDir)
	if err != nil || !isDirectChild(runReal, realTrials) {
		return 0
	}
	st, err := os.Stat(realTrials)
	if err != nil || !st.IsDir() {
		return 0
	}
	entries, err := os.ReadDir(realTrials)
	if err != nil {
		return 0
	}
	count := 0
	for _, e := range entries {
		if strings.HasPrefix(e.Name(), ".") {
			continue
		}
		if info, err := os.Stat(filepath.Join(realTrials, e.Name())); err == nil && info.IsDir() {
			count++
		}
	}
	return count
}

// GetBenchRuns lists shell benchmark runs or fetches one run's summary.json.
func GetBenchRuns(benchDir string, run *string, limit int) (map[string]any, error) {
	resolvedBase := resolveAbs(benchDir)
	if run != nil {
		if _, err := AssertSafeBenchName(*run, "run"); err != nil {
			return nil, err
		}
	}

	baseReal := resolveBenchDirReal(resolvedBase)
	if baseReal == "" {
		out := map[string]any{
			"bench_dir": resolvedBase,
			"exists":    false,
			"message":   fmt.Sprintf("No benchmark runs yet (directory does not exist: %s).", resolvedBase),
		}
		if run != nil {
			out["run"] = *run
			out["has_summary"] = false
			out["summary"] = nil
		} else {
			out["total"] = 0
			out["returned"] = 0
			out["truncated"] = false
			out["runs"] = []map[string]any{}
		}
		return out, nil
	}

	if run != nil {
		runDir, err := resolveBenchChildDir(baseReal, *run, "run")
		if err != nil {
			return nil, err
		}
		if !runDir.exists {
			return map[string]any{
				"bench_dir":   resolvedBase,
				"run":         *run,
				"exists":      false,
				"has_summary": false,
				"summary":     nil,
				"message":     fmt.Sprintf("Benchmark run not found: %s", *run),
			}, nil
		}
		summaryRes := readBenchJSON(runDir.path, "summary.json", benchMaxSummaryBytes)
		if !summaryRes.ok {
			msg := fmt.Sprintf(`Could not read summary.json for run "%s": %s`, *run, summaryRes.errMsg)
			if summaryRes.missing {
				msg = fmt.Sprintf(`No summary.json found for run "%s".`, *run)
			}
			return map[string]any{
				"bench_dir":   resolvedBase,
				"run":         *run,
				"exists":      true,
				"has_summary": false,
				"summary":     nil,
				"error":       summaryRes.errMsg,
				"message":     msg,
			}, nil
		}
		return map[string]any{
			"bench_dir":   resolvedBase,
			"run":         *run,
			"exists":      true,
			"has_summary": true,
			"summary":     boundSummaryObject(summaryRes.data),
		}, nil
	}

	safeLimit := clampInt(limit, benchDefaultRuns, 1, benchMaxRuns)
	entries, err := os.ReadDir(baseReal)
	if err != nil {
		return map[string]any{
			"bench_dir": resolvedBase,
			"exists":    true,
			"total":     0,
			"returned":  0,
			"truncated": false,
			"runs":      []map[string]any{},
			"message":   fmt.Sprintf("Could not read benchmark runs directory: %s.", resolvedBase),
		}, nil
	}

	type runItem struct {
		name    string
		updated int64
		data    map[string]any
	}
	items := make([]runItem, 0)
	for _, e := range entries {
		name := e.Name()
		if strings.HasPrefix(name, ".") {
			continue
		}
		child, err := resolveBenchChildDir(baseReal, name, "run")
		if err != nil || !child.exists {
			continue
		}
		summaryRes := readBenchJSON(child.path, "summary.json", benchMaxSummaryBytes)
		var shells []string
		var failuresCount *int
		if summaryRes.ok {
			if sh := asMap(summaryRes.data["shells"]); sh != nil {
				shells = make([]string, 0, len(sh))
				for k := range sh {
					shells = append(shells, k)
				}
				sort.Strings(shells)
			}
			if fl := asSlice(summaryRes.data["failures"]); fl != nil {
				fc := len(fl)
				failuresCount = &fc
			}
		}
		updated := child.stat.ModTime().UnixMilli()
		data := map[string]any{
			"run":            name,
			"has_summary":    summaryRes.ok,
			"trial_count":    countTrialsDir(child.path),
			"shells":         shells,
			"failures_count": failuresCount,
			"updated_at":     updated,
		}
		if !summaryRes.ok && !summaryRes.missing {
			data["summary_error"] = summaryRes.errMsg
		}
		items = append(items, runItem{name: name, updated: updated, data: data})
	}

	sort.Slice(items, func(i, j int) bool {
		if items[i].updated != items[j].updated {
			return items[i].updated > items[j].updated
		}
		return items[i].name > items[j].name
	})

	total := len(items)
	if total == 0 {
		return map[string]any{
			"bench_dir": resolvedBase,
			"exists":    true,
			"total":     0,
			"returned":  0,
			"truncated": false,
			"runs":      []map[string]any{},
			"message":   fmt.Sprintf("No benchmark runs yet in %s.", resolvedBase),
		}, nil
	}
	if safeLimit > total {
		safeLimit = total
	}
	runs := make([]map[string]any, 0, safeLimit)
	for _, item := range items[:safeLimit] {
		runs = append(runs, item.data)
	}
	return map[string]any{
		"bench_dir": resolvedBase,
		"exists":    true,
		"total":     total,
		"returned":  len(runs),
		"truncated": total > len(runs),
		"runs":      runs,
	}, nil
}

// BenchTrialRecord summarizes one benchmark trial.
type BenchTrialRecord struct {
	ID             string       `json:"id"`
	Shell          *string      `json:"shell"`
	Task           *string      `json:"task"`
	Pair           *int64       `json:"pair"`
	Score          *float64     `json:"score"`
	Exactness      *float64     `json:"exactness"`
	Turns          *int64       `json:"turns"`
	Tokens         *BenchTokens `json:"tokens"`
	Time           *BenchTime   `json:"time"`
	Commands       *int64       `json:"commands"`
	FailedCommands *int64       `json:"failed_commands"`
	ShellErrors    *int64       `json:"shell_errors"`
	Failure        *string      `json:"failure"`
}

// GetBenchTrials lists trials for a benchmark run with optional shell/task filters.
func GetBenchTrials(benchDir, run, shell, task string, offset, limit int) (map[string]any, error) {
	resolvedBase := resolveAbs(benchDir)
	if _, err := AssertSafeBenchName(run, "run"); err != nil {
		return nil, err
	}
	var shellFilter, taskFilter *string
	if shell != "" {
		s := shell
		shellFilter = &s
	}
	if task != "" {
		t := task
		taskFilter = &t
	}
	if offset < 0 {
		offset = 0
	}
	safeLimit := clampInt(limit, benchDefaultTrials, 1, benchMaxTrials)

	emptyResp := func(exists bool, msg string) map[string]any {
		return map[string]any{
			"bench_dir":         resolvedBase,
			"run":               run,
			"exists":            exists,
			"filters":           map[string]any{"shell": shellFilter, "task": taskFilter},
			"total_trials":      0,
			"filtered_count":    0,
			"offset":            offset,
			"returned":          0,
			"truncated":         false,
			"skipped_malformed": 0,
			"trials":            []BenchTrialRecord{},
			"message":           msg,
		}
	}

	baseReal := resolveBenchDirReal(resolvedBase)
	if baseReal == "" {
		return emptyResp(false, fmt.Sprintf("No benchmark runs yet (directory does not exist: %s).", resolvedBase)), nil
	}
	runDir, err := resolveBenchChildDir(baseReal, run, "run")
	if err != nil {
		return nil, err
	}
	if !runDir.exists {
		return emptyResp(false, fmt.Sprintf("Benchmark run not found: %s", run)), nil
	}
	trialsRoot, err := resolveBenchChildDir(runDir.path, "trials", "trials")
	if err != nil {
		return nil, err
	}
	if !trialsRoot.exists {
		return emptyResp(true, fmt.Sprintf(`No trials directory found for run "%s".`, run)), nil
	}

	entries, err := os.ReadDir(trialsRoot.path)
	if err != nil {
		return emptyResp(true, fmt.Sprintf(`Could not read trials directory for run "%s".`, run)), nil
	}
	names := make([]string, 0, len(entries))
	for _, e := range entries {
		names = append(names, e.Name())
	}
	sort.Strings(names)

	allTrials := make([]BenchTrialRecord, 0, len(names))
	skippedMalformed := 0
	warnings := make([]string, 0)

	for _, name := range names {
		if strings.HasPrefix(name, ".") {
			continue
		}
		tDir, err := resolveBenchChildDir(trialsRoot.path, name, "trial")
		if err != nil {
			skippedMalformed++
			if len(warnings) < benchMaxWarnings {
				warnings = append(warnings, fmt.Sprintf("Skipped invalid trial directory: %s", name))
			}
			continue
		}
		if !tDir.exists {
			continue
		}
		metricsRes := readBenchJSON(tDir.path, "metrics.json", benchMaxFileBytes)
		trialRes := readBenchJSON(tDir.path, "trial.json", benchMaxFileBytes)
		if !metricsRes.ok && !trialRes.ok {
			skippedMalformed++
			if len(warnings) < benchMaxWarnings {
				errText := trialRes.errMsg
				if errText == "" {
					errText = metricsRes.errMsg
				}
				warnings = append(warnings, fmt.Sprintf("%s: %s", name, errText))
			}
			continue
		}

		m := metricsRes.data
		t := trialRes.data

		id := name
		if s := asString(m["id"]); s != "" {
			id = s
		} else if s := asString(t["id"]); s != "" {
			id = s
		}
		tShell := asStringPtr(m["shell"])
		if tShell == nil {
			tShell = asStringPtr(t["shell"])
		}
		tTask := asStringPtr(m["task"])
		if tTask == nil {
			tTask = asStringPtr(t["task"])
		}
		pair := finiteIntPtr(m["pair"])
		if pair == nil {
			pair = finiteIntPtr(t["pair"])
		}

		var failure *string
		if raw := t["failure"]; raw != nil {
			if s, ok := raw.(string); ok {
				tr := truncateInline(s, benchMaxErrorChars)
				failure = &tr
			} else {
				tr := truncateInline(fmt.Sprint(raw), benchMaxErrorChars)
				failure = &tr
			}
		}

		var tokens *BenchTokens
		if mt := asMap(m["tokens"]); mt != nil {
			tokens = &BenchTokens{
				Input:     finiteIntPtr(mt["input"]),
				CacheRead: finiteIntPtr(mt["cache_read"]),
				Output:    finiteIntPtr(mt["output"]),
				Reasoning: finiteIntPtr(mt["reasoning"]),
				Total:     finiteIntPtr(mt["total"]),
				Weighted:  finiteIntPtr(mt["weighted"]),
			}
		} else if t != nil {
			tokens = computeTokensFromTrial(t)
		}

		var btime *BenchTime
		commands := finiteIntPtr(m["commands"])
		failedCommands := finiteIntPtr(m["failed_commands"])
		shellErrors := finiteIntPtr(m["shell_errors"])

		if mt := asMap(m["time"]); mt != nil {
			btime = &BenchTime{
				TotalMs:    finiteIntPtr(mt["total_ms"]),
				CommandsMs: finiteIntPtr(mt["commands_ms"]),
				WaitingMs:  finiteIntPtr(mt["waiting_ms"]),
			}
		} else if t != nil && failure == nil {
			traceRes := readBenchTrace(tDir.path)
			if traceRes.malformed > 0 && len(warnings) < benchMaxWarnings {
				warnings = append(warnings, fmt.Sprintf("%s: ignored %d malformed line(s) in trace.jsonl", name, traceRes.malformed))
			}
			cmds, failed, shErrs, ct := computeTraceStats(t, traceRes.entries)
			commands = &cmds
			failedCommands = &failed
			shellErrors = &shErrs
			btime = ct
		} else if t != nil {
			var totalMs *int64
			s := finiteIntPtr(t["started_ms"])
			e := finiteIntPtr(t["ended_ms"])
			if s != nil && e != nil {
				d := *e - *s
				totalMs = &d
			}
			btime = &BenchTime{TotalMs: totalMs}
		}

		exactness := finiteFloatPtr(m["exactness"])
		if exactness == nil {
			if chk := asMap(t["check"]); chk != nil {
				exactness = finiteFloatPtr(chk["exactness"])
			}
		}
		turns := finiteIntPtr(m["turns"])
		if turns == nil {
			if agent := asMap(t["agent"]); agent != nil {
				if trun := asMap(agent["run"]); trun != nil {
					turns = finiteIntPtr(trun["turns"])
				}
			}
		}

		allTrials = append(allTrials, BenchTrialRecord{
			ID:             id,
			Shell:          tShell,
			Task:           tTask,
			Pair:           pair,
			Score:          finiteFloatPtr(m["mark"]),
			Exactness:      exactness,
			Turns:          turns,
			Tokens:         tokens,
			Time:           btime,
			Commands:       commands,
			FailedCommands: failedCommands,
			ShellErrors:    shellErrors,
			Failure:        failure,
		})
	}

	filtered := make([]BenchTrialRecord, 0, len(allTrials))
	for _, tr := range allTrials {
		if shellFilter != nil && (tr.Shell == nil || *tr.Shell != *shellFilter) {
			continue
		}
		if taskFilter != nil && (tr.Task == nil || *tr.Task != *taskFilter) {
			continue
		}
		filtered = append(filtered, tr)
	}

	if offset > len(filtered) {
		offset = len(filtered)
	}
	end := offset + safeLimit
	if end > len(filtered) {
		end = len(filtered)
	}
	sliced := filtered[offset:end]

	result := map[string]any{
		"bench_dir":         resolvedBase,
		"run":               run,
		"exists":            true,
		"filters":           map[string]any{"shell": shellFilter, "task": taskFilter},
		"total_trials":      len(allTrials),
		"filtered_count":    len(filtered),
		"offset":            offset,
		"returned":          len(sliced),
		"truncated":         end < len(filtered),
		"skipped_malformed": skippedMalformed,
		"trials":            sliced,
	}
	if len(warnings) > 0 {
		result["warnings"] = warnings
	}
	return result, nil
}

// BenchCommandEntry describes one command in a trial timeline.
type BenchCommandEntry struct {
	N                *int64  `json:"n"`
	StartMs          *int64  `json:"start_ms"`
	AtMs             *int64  `json:"at_ms"`
	WaitBeforeMs     *int64  `json:"wait_before_ms"`
	LatencyMs        *int64  `json:"latency_ms"`
	RC               any     `json:"rc"`
	OutputBytes      *int64  `json:"output_bytes"`
	ShellError       bool    `json:"shell_error"`
	ShellErrorDetail *string `json:"shell_error_detail"`
	Cmd              string  `json:"cmd"`
}

// GetBenchTimeline returns the ordered command timeline for one trial.
func GetBenchTimeline(benchDir, run, trial string, offset, limit, maxCmdChars int) (map[string]any, error) {
	resolvedBase := resolveAbs(benchDir)
	if _, err := AssertSafeBenchName(run, "run"); err != nil {
		return nil, err
	}
	if _, err := AssertSafeBenchName(trial, "trial"); err != nil {
		return nil, err
	}
	if offset < 0 {
		offset = 0
	}
	safeLimit := clampInt(limit, benchDefaultTimeline, 1, benchMaxTimeline)
	safeCmdChars := clampInt(maxCmdChars, benchDefaultCmdChars, 1, benchMaxCmdChars)

	emptyResp := func(msg string) map[string]any {
		return map[string]any{
			"bench_dir":       resolvedBase,
			"run":             run,
			"trial":           trial,
			"exists":          false,
			"has_trace":       false,
			"total_commands":  0,
			"offset":          offset,
			"returned":        0,
			"truncated":       false,
			"malformed_lines": 0,
			"commands":        []BenchCommandEntry{},
			"message":         msg,
		}
	}

	baseReal := resolveBenchDirReal(resolvedBase)
	if baseReal == "" {
		return emptyResp(fmt.Sprintf("No benchmark runs yet (directory does not exist: %s).", resolvedBase)), nil
	}
	runDir, err := resolveBenchChildDir(baseReal, run, "run")
	if err != nil {
		return nil, err
	}
	if !runDir.exists {
		return emptyResp(fmt.Sprintf("Benchmark run not found: %s", run)), nil
	}
	trialsRoot, err := resolveBenchChildDir(runDir.path, "trials", "trials")
	if err != nil {
		return nil, err
	}
	if !trialsRoot.exists {
		return emptyResp(fmt.Sprintf(`No trials directory found for run "%s".`, run)), nil
	}
	trialDir, err := resolveBenchChildDir(trialsRoot.path, trial, "trial")
	if err != nil {
		return nil, err
	}
	if !trialDir.exists {
		return emptyResp(fmt.Sprintf(`Trial "%s" not found in run "%s".`, trial, run)), nil
	}

	trialRes := readBenchJSON(trialDir.path, "trial.json", benchMaxFileBytes)
	metricsRes := readBenchJSON(trialDir.path, "metrics.json", benchMaxFileBytes)
	traceRes := readBenchTrace(trialDir.path)

	trialData := trialRes.data
	metricsData := metricsRes.data
	startedMs := finiteIntPtr(trialData["started_ms"])
	endedMs := finiteIntPtr(trialData["ended_ms"])

	shell := asStringPtr(metricsData["shell"])
	if shell == nil {
		shell = asStringPtr(trialData["shell"])
	}
	task := asStringPtr(metricsData["task"])
	if task == nil {
		task = asStringPtr(trialData["task"])
	}

	metricsCalls := asSlice(metricsData["calls"])
	if !traceRes.ok && metricsCalls == nil {
		msg := fmt.Sprintf(`Could not read trace.jsonl for trial "%s": %s`, trial, traceRes.errMsg)
		if traceRes.missing {
			msg = fmt.Sprintf(`No trace.jsonl found for trial "%s" in run "%s".`, trial, run)
		}
		return map[string]any{
			"bench_dir":       resolvedBase,
			"run":             run,
			"trial":           trial,
			"exists":          true,
			"has_trace":       false,
			"shell":           shell,
			"task":            task,
			"started_ms":      startedMs,
			"ended_ms":        endedMs,
			"total_commands":  0,
			"offset":          offset,
			"returned":        0,
			"truncated":       false,
			"malformed_lines": 0,
			"commands":        []BenchCommandEntry{},
			"error":           traceRes.errMsg,
			"message":         msg,
		}, nil
	}

	commands := make([]BenchCommandEntry, 0)
	if traceRes.ok && len(traceRes.entries) > 0 {
		sorted := sortTraceEntries(traceRes.entries)
		var origin int64
		if startedMs != nil {
			origin = *startedMs
		} else if p := finiteIntPtr(sorted[0]["start_ms"]); p != nil {
			origin = *p
		}
		cursor := origin
		for _, c := range sorted {
			cStart := finiteIntPtr(c["start_ms"])
			cEnd := finiteIntPtr(c["end_ms"])
			var waitBefore, latency, atMs *int64
			if cStart != nil {
				a := *cStart - origin
				atMs = &a
				w := *cStart - cursor
				if w < 0 {
					w = 0
				}
				waitBefore = &w
			}
			if cStart != nil && cEnd != nil {
				l := *cEnd - *cStart
				latency = &l
				if *cEnd > cursor {
					cursor = *cEnd
				}
			}
			shErr, shDetail := matchShellError(asString(c["output"]))
			commands = append(commands, BenchCommandEntry{
				N:                finiteIntPtr(c["n"]),
				StartMs:          cStart,
				AtMs:             atMs,
				WaitBeforeMs:     waitBefore,
				LatencyMs:        latency,
				RC:               c["rc"],
				OutputBytes:      finiteIntPtr(c["output_bytes"]),
				ShellError:       shErr,
				ShellErrorDetail: shDetail,
				Cmd:              truncateInline(asString(c["cmd"]), safeCmdChars),
			})
		}
	} else if metricsCalls != nil {
		for _, raw := range metricsCalls {
			c := asMap(raw)
			if c == nil {
				continue
			}
			atMs := finiteIntPtr(c["at_ms"])
			var cStart *int64
			if startedMs != nil && atMs != nil {
				s := *startedMs + *atMs
				cStart = &s
			}
			commands = append(commands, BenchCommandEntry{
				N:            finiteIntPtr(c["n"]),
				StartMs:      cStart,
				AtMs:         atMs,
				WaitBeforeMs: finiteIntPtr(c["wait_before_ms"]),
				LatencyMs:    finiteIntPtr(c["latency_ms"]),
				RC:           c["rc"],
				OutputBytes:  finiteIntPtr(c["output_bytes"]),
				ShellError:   asBool(c["shell_error"]),
				Cmd:          truncateInline(asString(c["cmd"]), safeCmdChars),
			})
		}
	}

	total := len(commands)
	if offset > total {
		offset = total
	}
	end := offset + safeLimit
	if end > total {
		end = total
	}
	sliced := commands[offset:end]

	result := map[string]any{
		"bench_dir":       resolvedBase,
		"run":             run,
		"trial":           trial,
		"exists":          true,
		"has_trace":       traceRes.ok,
		"shell":           shell,
		"task":            task,
		"started_ms":      startedMs,
		"ended_ms":        endedMs,
		"total_commands":  total,
		"offset":          offset,
		"returned":        len(sliced),
		"truncated":       end < total,
		"malformed_lines": traceRes.malformed,
		"commands":        sliced,
	}
	if !trialRes.ok && !trialRes.missing {
		result["trial_error"] = trialRes.errMsg
	}
	if !traceRes.ok && !traceRes.missing {
		result["trace_error"] = traceRes.errMsg
	}
	return result, nil
}
