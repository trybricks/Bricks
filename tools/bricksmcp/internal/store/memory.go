package store

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"sort"
	"strings"
)

func resolveMemoryPath(bricksHome, scope, projectID, fileName string) (string, error) {
	if fileName == "" {
		fileName = "MEMORY.md"
	}
	if _, err := AssertSafeName(fileName, "file"); err != nil {
		return "", err
	}
	switch scope {
	case "global":
		return filepath.Join(bricksHome, "memory", "global", fileName), nil
	case "project":
		if projectID == "" {
			return "", fmt.Errorf(`project_id is required when scope is "project"`)
		}
		if _, err := AssertSafeName(projectID, "project_id"); err != nil {
			return "", err
		}
		return filepath.Join(bricksHome, "memory", "projects", projectID, fileName), nil
	default:
		return "", fmt.Errorf(`invalid scope: %s (expected "global" or "project")`, scope)
	}
}

// MemoryGlobalSummary describes global MEMORY.md metadata.
type MemoryGlobalSummary struct {
	Bytes     int    `json:"bytes"`
	Lines     int    `json:"lines"`
	UpdatedAt *int64 `json:"updated_at"`
	Path      string `json:"path"`
}

// MemoryProjectSummary describes one project memory store.
type MemoryProjectSummary struct {
	ProjectID   string   `json:"project_id"`
	Name        string   `json:"name"`
	ProjectPath *string  `json:"project_path"`
	HasMemoryMD bool     `json:"has_memory_md"`
	Bytes       int      `json:"bytes"`
	Lines       int      `json:"lines"`
	UpdatedAt   *int64   `json:"updated_at"`
	Files       []string `json:"files"`
}

// MemoryOverview summarizes global, active project, and retired memory stores.
type MemoryOverview struct {
	Global   MemoryGlobalSummary    `json:"global"`
	Projects []MemoryProjectSummary `json:"projects"`
	Retired  []MemoryProjectSummary `json:"retired"`
}

// GetMemoryOverview returns an overview of all Bricks memory files.
func GetMemoryOverview(bricksHome string) *MemoryOverview {
	globalPath := filepath.Join(bricksHome, "memory", "global", "MEMORY.md")
	global := MemoryGlobalSummary{Path: globalPath}
	if st, err := statFileWithContent(globalPath); err == nil && st != nil {
		u := st.UpdatedAt
		global.Bytes = st.Bytes
		global.Lines = st.Lines
		global.UpdatedAt = &u
	}

	byID, _ := projectMaps(bricksHome)
	projMemDir := filepath.Join(bricksHome, "memory", "projects")
	projects := make([]MemoryProjectSummary, 0)
	retired := make([]MemoryProjectSummary, 0)

	entries, err := os.ReadDir(projMemDir)
	if err == nil {
		idSet := make(map[string]struct{})
		for _, e := range entries {
			name := e.Name()
			if strings.HasSuffix(name, ".json") {
				idSet[strings.TrimSuffix(name, ".json")] = struct{}{}
			} else if e.IsDir() {
				idSet[name] = struct{}{}
			}
		}
		ids := make([]string, 0, len(idSet))
		for id := range idSet {
			ids = append(ids, id)
		}
		sort.Strings(ids)

		for _, id := range ids {
			metaJSON := readJSONMapSafe(filepath.Join(projMemDir, id+".json"))
			dirPath := filepath.Join(projMemDir, id)
			files := make([]string, 0)
			if dirInfo, err := os.Stat(dirPath); err == nil && dirInfo.IsDir() {
				if dirEntries, err := os.ReadDir(dirPath); err == nil {
					for _, de := range dirEntries {
						if !de.IsDir() && strings.HasSuffix(de.Name(), ".md") {
							files = append(files, de.Name())
						}
					}
					sort.Strings(files)
				}
			}

			mainPath := filepath.Join(dirPath, "MEMORY.md")
			mainStat, _ := statFileWithContent(mainPath)

			known, isKnown := byID[id]
			name := id
			var projPath *string
			if isKnown {
				if known.Name != "" {
					name = known.Name
				}
				if known.Path != "" {
					p := known.Path
					projPath = &p
				}
			} else if mn := asString(metaJSON["name"]); mn != "" {
				name = mn
			}

			rec := MemoryProjectSummary{
				ProjectID:   id,
				Name:        name,
				ProjectPath: projPath,
				HasMemoryMD: mainStat != nil,
				Files:       files,
			}
			if mainStat != nil {
				u := mainStat.UpdatedAt
				rec.Bytes = mainStat.Bytes
				rec.Lines = mainStat.Lines
				rec.UpdatedAt = &u
			}

			if isKnown {
				projects = append(projects, rec)
			} else if len(files) > 0 || mainStat != nil {
				retired = append(retired, rec)
			}
		}
	}

	return &MemoryOverview{
		Global:   global,
		Projects: projects,
		Retired:  retired,
	}
}

// MemoryDocumentResult represents a read or written memory document.
type MemoryDocumentResult struct {
	Mode      string  `json:"mode,omitempty"`
	Scope     string  `json:"scope"`
	ProjectID *string `json:"project_id"`
	File      string  `json:"file"`
	Path      string  `json:"path"`
	Exists    bool    `json:"exists"`
	Content   string  `json:"content"`
	Bytes     int     `json:"bytes"`
	Lines     int     `json:"lines"`
	UpdatedAt *int64  `json:"updated_at"`
}

// ReadMemory reads a global or project memory file.
func ReadMemory(bricksHome, scope, projectID, fileName string) (*MemoryDocumentResult, error) {
	if fileName == "" {
		fileName = "MEMORY.md"
	}
	filePath, err := resolveMemoryPath(bricksHome, scope, projectID, fileName)
	if err != nil {
		return nil, err
	}
	var pidPtr *string
	if projectID != "" {
		p := projectID
		pidPtr = &p
	}
	st, err := statFileWithContent(filePath)
	if err != nil {
		return nil, err
	}
	if st == nil {
		return &MemoryDocumentResult{
			Scope:     scope,
			ProjectID: pidPtr,
			File:      fileName,
			Path:      filePath,
			Exists:    false,
		}, nil
	}
	u := st.UpdatedAt
	return &MemoryDocumentResult{
		Scope:     scope,
		ProjectID: pidPtr,
		File:      fileName,
		Path:      st.Path,
		Exists:    true,
		Content:   st.Content,
		Bytes:     st.Bytes,
		Lines:     st.Lines,
		UpdatedAt: &u,
	}, nil
}

// WriteMemory writes or appends a memory file atomically under a file lock.
func WriteMemory(bricksHome, scope, projectID, fileName, content string, appendMode bool) (*MemoryDocumentResult, error) {
	if fileName == "" {
		fileName = "MEMORY.md"
	}
	filePath, err := resolveMemoryPath(bricksHome, scope, projectID, fileName)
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
		res, err := ReadMemory(bricksHome, scope, projectID, fileName)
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

// DeleteMemoryResult describes deletion of a memory document.
type DeleteMemoryResult struct {
	Mode      string  `json:"mode,omitempty"`
	Scope     string  `json:"scope"`
	ProjectID *string `json:"project_id"`
	File      string  `json:"file"`
	Path      string  `json:"path"`
	Deleted   bool    `json:"deleted"`
}

// DeleteMemory removes a memory document if present.
func DeleteMemory(bricksHome, scope, projectID, fileName string) (*DeleteMemoryResult, error) {
	if fileName == "" {
		fileName = "MEMORY.md"
	}
	filePath, err := resolveMemoryPath(bricksHome, scope, projectID, fileName)
	if err != nil {
		return nil, err
	}
	var pidPtr *string
	if projectID != "" {
		p := projectID
		pidPtr = &p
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
		Scope:     scope,
		ProjectID: pidPtr,
		File:      fileName,
		Path:      filePath,
		Deleted:   deleted,
	}, nil
}

// MemorySearchHitLine represents one matching line inside a memory file.
type MemorySearchHitLine struct {
	Line int    `json:"line"`
	Text string `json:"text"`
}

// MemorySearchMatch groups hits for a single memory file.
type MemorySearchMatch struct {
	Scope       string                `json:"scope"`
	ProjectID   *string               `json:"project_id"`
	ProjectName string                `json:"project_name"`
	File        string                `json:"file"`
	Path        string                `json:"path"`
	Hits        []MemorySearchHitLine `json:"hits"`
}

// MemorySearchResult summarizes search hits across all memory files.
type MemorySearchResult struct {
	Query   string              `json:"query"`
	Count   int                 `json:"count"`
	Matches []MemorySearchMatch `json:"matches"`
}

// SearchMemory searches case-insensitively across global and all project memory files.
func SearchMemory(bricksHome, query string) (*MemorySearchResult, error) {
	if strings.TrimSpace(query) == "" {
		return nil, fmt.Errorf("query must be non-empty")
	}
	needle := strings.ToLower(query)
	matches := make([]MemorySearchMatch, 0)

	scanFile := func(scope string, projectID *string, projectName, file, filePath string) {
		raw, err := os.ReadFile(filePath)
		if err != nil {
			return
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
				Scope:       scope,
				ProjectID:   projectID,
				ProjectName: projectName,
				File:        file,
				Path:        filePath,
				Hits:        hits,
			})
		}
	}

	scanFile("global", nil, "Global", "MEMORY.md", filepath.Join(bricksHome, "memory", "global", "MEMORY.md"))
	overview := GetMemoryOverview(bricksHome)
	allProjects := append([]MemoryProjectSummary{}, overview.Projects...)
	allProjects = append(allProjects, overview.Retired...)
	for _, p := range allProjects {
		pid := p.ProjectID
		for _, f := range p.Files {
			scanFile("project", &pid, p.Name, f, filepath.Join(bricksHome, "memory", "projects", pid, f))
		}
	}

	return &MemorySearchResult{
		Query:   query,
		Count:   len(matches),
		Matches: matches,
	}, nil
}
