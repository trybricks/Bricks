package bridge

import "testing"

func TestIsRunningSnapshot(t *testing.T) {
	cases := []struct {
		name string
		snap any
		want bool
	}{
		{"nil", nil, false},
		{"idle object", map[string]any{"activity": map[string]any{"state": "idle"}, "maintenance_running": false}, false},
		{"running object", map[string]any{"activity": map[string]any{"state": "running", "run_id": "r1"}}, true},
		{"busy object", map[string]any{"activity": map[string]any{"state": "busy", "what": "compacting"}}, true},
		{"maintenance flag", map[string]any{"activity": map[string]any{"state": "idle"}, "maintenance_running": true}, true},
		{"legacy string running", map[string]any{"activity": "running"}, true},
		{"legacy string busy", map[string]any{"activity": "busy"}, true},
		{"active_run_id", map[string]any{"active_run_id": "r2"}, true},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			if got := IsRunningSnapshot(tc.snap); got != tc.want {
				t.Fatalf("IsRunningSnapshot(%v) = %v, want %v", tc.snap, got, tc.want)
			}
		})
	}
}
