// ReaderStore.reload: re-reads from disk with full range, keeps content while reloading,
// and survives double-clicks, truncated files, and transient errors.
import { describe, expect, it } from 'vitest';
import { ReaderStore } from '../../src/lib/state/reader';
import { diskRead, manualRead, PROJECT, settle, type Disk } from './reader-fixtures';

describe('ReaderStore reload', () => {
	it('re-reads the file from disk while keeping the tab active and preserving its mode', async () => {
		const disk: Disk = { [`${PROJECT}/a.md`]: ['# First'] };
		const { read, requests } = diskRead(disk);
		const store = new ReaderStore(read);

		const tab = store.open({ projectId: PROJECT, path: 'a.md' });
		await settle();

		expect(store.setMode(tab.id, 'preview')).toBe(true);
		expect(tab.window?.lines).toEqual(['# First']);

		disk[`${PROJECT}/a.md`] = ['# Updated'];
		store.reload(tab.id);
		expect(tab.window?.loading).toBe(true);
		// Content stays visible while reloading (no flash or scroll reset).
		expect(tab.window?.lines).toEqual(['# First']);
		await settle();

		expect(requests).toHaveLength(2);
		expect(requests[1]?.line).toBeNull();
		expect(requests[1]?.endLine).toBeNull();
		expect(tab.mode).toBe('preview');
		expect(tab.window?.lines).toEqual(['# Updated']);
	});

	it('sends null line bounds on truncated files and survives rapid double reload', async () => {
		const { read, pending } = manualRead();
		const store = new ReaderStore(read);

		const tab = store.open({ projectId: PROJECT, path: 'big.txt' });
		pending[0]?.resolve({
			path: 'big.txt',
			absolute: `${PROJECT}/big.txt`,
			start: 1,
			lines: ['line 1', 'line 2'],
			totalLines: 500,
			truncated: true,
			language: null,
		});
		await settle();

		store.reload(tab.id);
		store.reload(tab.id);
		expect(pending).toHaveLength(3);
		expect(pending[1]?.request.line).toBeNull();
		expect(pending[1]?.request.endLine).toBeNull();
		expect(pending[2]?.request.line).toBeNull();
		expect(pending[2]?.request.endLine).toBeNull();
		// Lines stay intact during double reload.
		expect(tab.window?.lines).toEqual(['line 1', 'line 2']);

		pending[2]?.reject(new Error('disk error'));
		await settle();
		expect(tab.window?.truncated).toBe(false);
		expect(tab.window?.error).toBe('disk error');

		store.reload(tab.id);
		expect(pending[3]?.request.line).toBeNull();
		expect(pending[3]?.request.endLine).toBeNull();
	});
});
