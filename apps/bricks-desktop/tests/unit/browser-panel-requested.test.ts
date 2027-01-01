// BrowserStore: openRequests advances strictly when monotonic panel_request_seq increases.
import { describe, expect, it } from 'vitest';
import { BrowserStore, EMPTY_BROWSER_STATE } from '../../src/lib/state/browser';

describe('BrowserStore panel_request_seq', () => {
	it('increments openRequests only when panel_request_seq advances', () => {
		const store = new BrowserStore();
		expect(store.openRequests).toBe(0);

		// First link opened (even while user is on settings/home route).
		store.applyState({ ...EMPTY_BROWSER_STATE, panel_request_seq: 1, state_seq: 1 });
		expect(store.openRequests).toBe(1);

		// Unrelated snapshot (e.g. closing a tab or hiding BrowserViewport) must not re-open.
		store.applyState({ ...EMPTY_BROWSER_STATE, panel_request_seq: 1, state_seq: 2 });
		expect(store.openRequests).toBe(1);

		// Second link opened before the browser panel ever became visible still advances!
		store.applyState({ ...EMPTY_BROWSER_STATE, panel_request_seq: 2, state_seq: 3 });
		expect(store.openRequests).toBe(2);

		// Out-of-order stale snapshot is ignored completely.
		store.applyState({ ...EMPTY_BROWSER_STATE, panel_request_seq: 1, state_seq: 1 });
		expect(store.openRequests).toBe(2);
		expect(store.state.state_seq).toBe(3);
	});
});
