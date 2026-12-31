package store

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"sort"
	"strings"
)

func resolveMemoryPath(bricksHome, fileName string) (string, error) {
	if fileName == "" {
		fileName = "MEMORY.md"
	}
	if _, err := AssertSafeName(fileName, "file"); err != nil {
		return "", err
	}
	return filepath.Join(bricksHome, "memory", "global", fileName), nil
}

// MemoryGlobalSummary describes global MEMORY.md metadata.
type MemoryGlobalSummary struct {
	Bytes     int    `json:"bytes"`
	Lines     int    `json:"lines"`
	UpdatedAt *int64 `json:"updated_at"`
	Path      string `json:"path"`
}

// MemoryOverview summarizes the global Bricks memory store.
type MemoryOverview struct {
	Global MemoryGlobalSummary `json:"global"`
}

// GetMemoryOverview returns an overview of global Bricks memory.
func GetMemoryOverview(bricksHome string) *MemoryOverview {
	globalPath := filepath.Join(bricksHome, "memory", "global", "MEMORY.md")
	global := MemoryGlobalSummary{Path: globalPath}
	if st, err := statFileWithContent(globalPath); err == nil && st != nil {
		u := st.UpdatedAt
		global.Bytes = st.Bytes
		global.Lines = st.Lines
		global.UpdatedAt = &u
	}

	return &MemoryOverview{
		Global: global,
	}
}

// MemoryDocumentResult represents a read or written global memory document.
type MemoryDocumentResult struct {
	Mode      string `json:"mode,omitempty"`
	File      string `json:"file"`
	Path      string `json:"path"`
	Exists    bool   `json:"exists"`
	Content   string `json:"content"`
	Bytes     int    `json:"bytes"`
	Lines     int    `json:"lines"`
	UpdatedAt *int64 `json:"updated_at"`
}

// ReadMemory reads a global memory file.
func ReadMemory(bricksHome, fileName string) (*MemoryDocumentResult, error) {
	if fileName == "" {
		fileName = "MEMORY.md"
	}
	filePath, err := resolveMemoryPath(bricksHome, fileName)
	if err != nil {
		return nil, err
	}
	st, err := statFileWithContent(filePath)
	if err != nil {
		return nil, err
	}
	if st == nil {
		return &MemoryDocumentResult{
			File:   fileName,
			Path:   filePath,
			Exists: false,
		}, nil
	}
	u := st.UpdatedAt
	return &MemoryDocumentResult{
		File:      fileName,
		Path:      st.Path,
		Exists:    true,
		Content:   st.Content,
		Bytes:     st.Bytes,
		Lines:     st.Lines,
		UpdatedAt: &u,
	}, nil
}

// WriteMemory writes or appends a global memory file atomically under a file lock.
func WriteMemory(bricksHome, fileName, content string, appendMode bool) (*MemoryDocumentResult, error) {
	if fileName == "" {
		fileName = "MEMORY.md"
	}
	filePath, err := resolveMemoryPath(bricksHome, fileName)
	if err != nil {
		return nil, err
	}
	var out *MemoryDocumentResult
	err = withFileLock(filePath, func() error {
		next := content
		if appendMode {
			if existing, err := os.ReadFile(filePath); err == nil {
				ex := string(existing)
				sep := ""
				if len(ex) > 0 && !strings.HasSuffix(ex, "\n") {
					sep = "\n"
				}
				next = ex + sep + content
			}
		}
		if err := writeFileAtomic(filePath, []byte(next), 0, false); err != nil {
			return err
		}
		res, err := ReadMemory(bricksHome, fileName)
		if err != nil {
			return err
		}
		out = res
		return nil
	})
	if err != nil {
		return nil, err
	}
	return out, nil
}

// DeleteMemoryResult describes deletion of a global memory document.
type DeleteMemoryResult struct {
	Mode    string `json:"mode,omitempty"`
	File    string `json:"file"`
	Path    string `json:"path"`
	Deleted bool   `json:"deleted"`
}

// DeleteMemory removes a global memory document if present.
func DeleteMemory(bricksHome, fileName string) (*DeleteMemoryResult, error) {
	if fileName == "" {
		fileName = "MEMORY.md"
	}
	filePath, err := resolveMemoryPath(bricksHome, fileName)
	if err != nil {
		return nil, err
	}
	deleted := false
	err = withFileLock(filePath, func() error {
		if err := os.Remove(filePath); err != nil {
			if errors.Is(err, os.ErrNotExist) {
				return nil
			}
			return err
		}
		deleted = true
		return nil
	})
	if err != nil {
		return nil, err
	}
	return &DeleteMemoryResult{
		File:    fileName,
		Path:    filePath,
		Deleted: deleted,
	}, nil
}

// MemorySearchHitLine represents one matching line inside a memory file.
type MemorySearchHitLine struct {
	Line int    `json:"line"`
	Text string `json:"text"`
}

// MemorySearchMatch groups hits for a single global memory file.
type MemorySearchMatch struct {
	File string                `json:"file"`
	Path string                `json:"path"`
	Hits []MemorySearchHitLine `json:"hits"`
}

// MemorySearchResult summarizes search hits across global memory files.
type MemorySearchResult struct {
	Query   string              `json:"query"`
	Count   int                 `json:"count"`
	Matches []MemorySearchMatch `json:"matches"`
}

// SearchMemory searches case-insensitively across global memory files.
func SearchMemory(bricksHome, query string) (*MemorySearchResult, error) {
	if strings.TrimSpace(query) == "" {
		return nil, fmt.Errorf("query must be non-empty")
	}
	needle := strings.ToLower(query)
	matches := make([]MemorySearchMatch, 0)

	globalDir := filepath.Join(bricksHome, "memory", "global")
	entries, err := os.ReadDir(globalDir)
	if err == nil {
		files := make([]string, 0, len(entries))
		for _, e := range entries {
			if !e.IsDir() && strings.HasSuffix(e.Name(), ".md") {
				files = append(files, e.Name())
			}
		}
		sort.Strings(files)

		for _, file := range files {
			filePath := filepath.Join(globalDir, file)
			raw, err := os.ReadFile(filePath)
			if err != nil {
				continue
			}
			lines := strings.Split(string(raw), "\n")
			hits := make([]MemorySearchHitLine, 0)
			for i, line := range lines {
				if strings.Contains(strings.ToLower(line), needle) {
					hits = append(hits, MemorySearchHitLine{
						Line: i + 1,
						Text: line,
					})
				}
			}
			if len(hits) > 0 {
				matches = append(matches, MemorySearchMatch{
					File: file,
					Path: filePath,
					Hits: hits,
				})
			}
		}
	}

	return &MemorySearchResult{
		Query:   query,
		Count:   len(matches),
		Matches: matches,
	}, nil
}
