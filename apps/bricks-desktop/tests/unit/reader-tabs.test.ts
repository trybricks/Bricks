// The reader's tabs: one tab per file of one workspace, opened once, told
// apart by their full path, kept per session, closed by the user, and never
// fed by a late answer.
import { describe, expect, it } from 'vitest';
import { ReaderStore } from '../../src/lib/state/reader';
import { PROJECT, SESSION, WORKTREE, diskRead, manualRead, numbered, settle } from './reader-fixtures';

const target = { sessionId: SESSION, projectId: 'p1' };

describe('opening and activating', () => {
	it('opening the same file again activates its one tab, and counts the request', async () => {
		const { read, requests } = diskRead({ [`${PROJECT}/src/a.rs`]: ['fn a() {}'] });
		const reader = new ReaderStore(read);
		const first = reader.open({ ...target, path: 'src/a.rs' });
		await settle();
		const again = reader.open({ ...target, path: 'src/a.rs' });
		await settle();
		expect(reader.tabs(SESSION)).toHaveLength(1);
		expect(again).toBe(first);
		expect(reader.active(SESSION)).toBe(first);
		expect(reader.openRequests).toBe(2);
		// Without a line, the second open only activates the tab: no second read.
		expect(requests).toHaveLength(1);
	});

	it('a line on an open file reads the window around it again', async () => {
		const { read, requests } = diskRead({ [`${PROJECT}/big.txt`]: numbered(1000) });
		const reader = new ReaderStore(read);
		reader.open({ ...target, path: 'big.txt' });
		await settle();
		reader.open({ ...target, path: 'big.txt', line: 500 });
		await settle();
		expect(reader.tabs(SESSION)).toHaveLength(1);
		expect(requests.at(-1)).toMatchObject({ path: 'big.txt', line: 500, endLine: null });
	});

	it('a relative path first, then the absolute path of the same file: one tab', async () => {
		const { read } = diskRead({ [`${PROJECT}/src/a.rs`]: ['fn a() {}'] });
		const reader = new ReaderStore(read);
		const first = reader.open({ ...target, path: 'src/a.rs' });
		await settle();
		reader.open({ ...target, path: `${PROJECT}/src/a.rs`, absolute: `${PROJECT}/src/a.rs` });
		await settle();
		expect(reader.tabs(SESSION)).toHaveLength(1);
		expect(reader.active(SESSION)).toBe(first);
		expect(first.fullPath).toBe(`${PROJECT}/src/a.rs`);
	});

	it('an absolute path first, then the relative path of the same file: the new tab is merged into the first', async () => {
		const { read } = diskRead({ [`${PROJECT}/src/a.rs`]: ['fn a() {}'] });
		const reader = new ReaderStore(read);
		const first = reader.open({ ...target, path: `${PROJECT}/src/a.rs`, absolute: `${PROJECT}/src/a.rs` });
		await settle();
		reader.open({ ...target, path: 'src/a.rs' });
		await settle();
		expect(reader.tabs(SESSION)).toHaveLength(1);
		expect(reader.active(SESSION)).toBe(first);
	});

	it('the title is the name the conversation gives, never a canonical name', async () => {
		const { read } = diskRead({ [`${PROJECT}/alias.md`]: ['# titre'] });
		const reader = new ReaderStore(read);
		const tab = reader.open({ ...target, path: 'alias.md' });
		await settle();
		expect(tab.title).toBe('alias.md');
		expect(tab.path).toBe('alias.md');
	});

	it('normalises the path asked: a leading ./ is the same file', async () => {
		const { read, requests } = diskRead({ [`${PROJECT}/src/a.rs`]: ['x'] });
		const reader = new ReaderStore(read);
		reader.open({ ...target, path: 'src/a.rs' });
		await settle();
		reader.open({ ...target, path: './src/a.rs' });
		await settle();
		expect(reader.tabs(SESSION)).toHaveLength(1);
		expect(requests).toHaveLength(1);
	});
});

describe('identity of a tab', () => {
	it('two files with the same name are two tabs, told apart by their full path', async () => {
		const { read } = diskRead({
			[`${PROJECT}/src/mod.rs`]: ['// src'],
			[`${PROJECT}/lib/mod.rs`]: ['// lib'],
		});
		const reader = new ReaderStore(read);
		const src = reader.open({ ...target, path: 'src/mod.rs' });
		const lib = reader.open({ ...target, path: 'lib/mod.rs' });
		await settle();
		expect(reader.tabs(SESSION)).toHaveLength(2);
		expect(src.title).toBe('mod.rs');
		expect(lib.title).toBe('mod.rs');
		expect(src.fullPath).toBe(`${PROJECT}/src/mod.rs`);
		expect(lib.fullPath).toBe(`${PROJECT}/lib/mod.rs`);
		expect(src.window?.lines).toEqual(['// src']);
		expect(lib.window?.lines).toEqual(['// lib']);
	});

	it('the same path in the project and in an isolated agent workspace: two tabs, each read in its own workspace', async () => {
		const { read, requests } = diskRead({
			[`${PROJECT}/src/a.rs`]: ['projet'],
			[`${WORKTREE}/src/a.rs`]: ['worktree'],
		});
		const reader = new ReaderStore(read);
		const main = reader.open({ ...target, path: 'src/a.rs' });
		const agent = reader.open({ ...target, path: 'src/a.rs', agentId: 'a1' });
		await settle();
		expect(reader.tabs(SESSION)).toHaveLength(2);
		expect(main.window?.lines).toEqual(['projet']);
		expect(agent.window?.lines).toEqual(['worktree']);
		expect(requests.map((r) => r.agentId)).toEqual([null, 'a1']);
	});

	it('an unknown file gives a readable error on its tab, which can then be closed', async () => {
		const { read } = diskRead({});
		const reader = new ReaderStore(read);
		const tab = reader.open({ ...target, path: 'src/supprime.rs' });
		await settle();
		expect(reader.tabs(SESSION)).toHaveLength(1);
		expect(tab.window).toMatchObject({ loading: false, lines: [] });
		expect(tab.window?.error).toContain("n'existe plus");
		reader.close(tab.id);
		expect(reader.tabs(SESSION)).toHaveLength(0);
	});
});

describe('closing', () => {
	it('closing the last tab leaves no tab and no active tab', async () => {
		const { read } = diskRead({ [`${PROJECT}/a.rs`]: ['a'] });
		const reader = new ReaderStore(read);
		const tab = reader.open({ ...target, path: 'a.rs' });
		await settle();
		reader.close(tab.id);
		expect(reader.tabs(SESSION)).toEqual([]);
		expect(reader.active(SESSION)).toBeNull();
	});

	it('closing the shown tab shows the next one, or the previous one at the end of the list', async () => {
		const { read } = diskRead({ [`${PROJECT}/a.rs`]: ['a'], [`${PROJECT}/b.rs`]: ['b'], [`${PROJECT}/c.rs`]: ['c'] });
		const reader = new ReaderStore(read);
		const a = reader.open({ ...target, path: 'a.rs' });
		const b = reader.open({ ...target, path: 'b.rs' });
		const c = reader.open({ ...target, path: 'c.rs' });
		await settle();
		reader.activate(b.id);
		reader.close(b.id);
		expect(reader.active(SESSION)).toBe(c);
		reader.close(c.id);
		expect(reader.active(SESSION)).toBe(a);
	});

	it('closing a tab that is not shown keeps the shown one', async () => {
		const { read } = diskRead({ [`${PROJECT}/a.rs`]: ['a'], [`${PROJECT}/b.rs`]: ['b'] });
		const reader = new ReaderStore(read);
		const a = reader.open({ ...target, path: 'a.rs' });
		const b = reader.open({ ...target, path: 'b.rs' });
		await settle();
		reader.close(a.id);
		expect(reader.active(SESSION)).toBe(b);
	});
});

describe('state per session', () => {
	it('each session keeps its own tabs and its own shown tab', async () => {
		const { read } = diskRead({ [`${PROJECT}/a.rs`]: ['a'] });
		const reader = new ReaderStore(read);
		const inOne = reader.open({ sessionId: 's1', projectId: 'p1', path: 'a.rs' });
		const inTwo = reader.open({ sessionId: 's2', projectId: 'p1', path: 'a.rs' });
		await settle();
		expect(inOne.id).not.toBe(inTwo.id);
		expect(reader.tabs('s1')).toHaveLength(1);
		expect(reader.tabs('s2')[0]).toBe(inTwo);
		reader.close(inOne.id);
		expect(reader.tabs('s1')).toEqual([]);
		expect(reader.tabs('s2')).toHaveLength(1);
		expect(reader.active('s2')).toBe(inTwo);
		expect(reader.tabs('unknown')).toEqual([]);
		expect(reader.active('unknown')).toBeNull();
	});

	it('forgetting a session drops its tabs without touching the others', async () => {
		const { read } = diskRead({ [`${PROJECT}/a.rs`]: ['a'] });
		const reader = new ReaderStore(read);
		reader.open({ sessionId: 's1', projectId: 'p1', path: 'a.rs' });
		const kept = reader.open({ sessionId: 's2', projectId: 'p1', path: 'a.rs' });
		await settle();
		reader.forget('s1');
		expect(reader.tabs('s1')).toEqual([]);
		expect(reader.active('s1')).toBeNull();
		expect(reader.active('s2')).toBe(kept);
	});
});

describe('windows', () => {
	it('a long file opens whole, from its first line, and is not truncated', async () => {
		const { read } = diskRead({ [`${PROJECT}/big.txt`]: numbered(1000) });
		const reader = new ReaderStore(read);
		const tab = reader.open({ ...target, path: 'big.txt' });
		await settle();
		expect(tab.window).toMatchObject({ start: 1, totalLines: 1000, truncated: false, loading: false });
		expect(tab.window?.lines).toHaveLength(1000);
		expect(tab.window?.lines.at(-1)).toBe('ligne 1000');
	});

	it('opening a line of an open file asks Rust again, and shows the window Rust answers', async () => {
		const { read, requests } = diskRead({ [`${PROJECT}/big.txt`]: numbered(1000) });
		const reader = new ReaderStore(read);
		const tab = reader.open({ ...target, path: 'big.txt' });
		await settle();
		reader.open({ ...target, path: 'big.txt', line: 401 });
		await settle();
		expect(requests.at(-1)).toMatchObject({ path: 'big.txt', line: 401 });
		// Rust reads the file from its first line whatever the line asked: the store shows that answer.
		expect(tab.window).toMatchObject({ start: 1, totalLines: 1000, loading: false, error: null });
		expect(tab.window?.lines).toHaveLength(1000);
	});

	it('the window while it loads keeps the file totals, and says it is loading', async () => {
		const pending = manualRead();
		const reader = new ReaderStore(pending.read);
		const tab = reader.open({ ...target, path: 'big.txt' });
		expect(tab.window).toMatchObject({ loading: true, lines: [] });
		expect(pending.pending).toHaveLength(1);
	});

	it('an answer to an older request is ignored: the newest window stays', async () => {
		const pending = manualRead();
		const reader = new ReaderStore(pending.read);
		const tab = reader.open({ ...target, path: 'a.rs' });
		reader.open({ ...target, path: 'a.rs', line: 2 });
		const [older, newer] = pending.pending;
		newer.resolve({ path: 'a.rs', start: 2, lines: ['second'], totalLines: 2, truncated: false, language: null, absolute: `${PROJECT}/a.rs` });
		await settle();
		older.resolve({ path: 'a.rs', start: 1, lines: ['first'], totalLines: 2, truncated: false, language: null, absolute: `${PROJECT}/a.rs` });
		await settle();
		expect(tab.window).toMatchObject({ start: 2, lines: ['second'], loading: false });
	});

	it('an older failure does not replace a newer window', async () => {
		const pending = manualRead();
		const reader = new ReaderStore(pending.read);
		const tab = reader.open({ ...target, path: 'a.rs' });
		reader.open({ ...target, path: 'a.rs', line: 2 });
		const [older, newer] = pending.pending;
		newer.resolve({ path: 'a.rs', start: 2, lines: ['second'], totalLines: 2, truncated: false, language: null, absolute: `${PROJECT}/a.rs` });
		await settle();
		older.reject(new Error('trop tard'));
		await settle();
		expect(tab.window).toMatchObject({ lines: ['second'], error: null });
	});

	it('an answer that comes after the tab is closed is ignored', async () => {
		const pending = manualRead();
		const reader = new ReaderStore(pending.read);
		const tab = reader.open({ ...target, path: 'a.rs' });
		reader.close(tab.id);
		pending.pending[0].resolve({ path: 'a.rs', start: 1, lines: ['tardif'], totalLines: 1, truncated: false, language: null, absolute: `${PROJECT}/a.rs` });
		await settle();
		expect(tab.window).toMatchObject({ loading: true, lines: [] });
		expect(reader.tabs(SESSION)).toEqual([]);
	});

	it('the scroll position of a tab is kept', async () => {
		const { read } = diskRead({ [`${PROJECT}/a.rs`]: ['a'] });
		const reader = new ReaderStore(read);
		const tab = reader.open({ ...target, path: 'a.rs' });
		reader.rememberScroll(tab.id, 120);
		expect(tab.scrollTop).toBe(120);
		reader.rememberScroll('absent', 5);
		expect(tab.scrollTop).toBe(120);
	});

	it('a document rendered as markdown enables preview mode once loaded', async () => {
		const pending = manualRead();
		const reader = new ReaderStore(pending.read);
		const tab = reader.open({ ...target, path: '/Users/test/Desktop/Outils-Bricks.docx', absolute: '/Users/test/Desktop/Outils-Bricks.docx' });
		expect(tab.isMarkdown).toBe(false);
		expect(tab.modes).toEqual(['source']);
		pending.pending[0].resolve({
			path: '/Users/test/Desktop/Outils-Bricks.docx',
			start: 1,
			lines: ['# Title', '', 'Body'],
			totalLines: 3,
			truncated: false,
			language: 'markdown',
			absolute: '/Users/test/Desktop/Outils-Bricks.docx',
		});
		await settle();
		expect(tab.isMarkdown).toBe(true);
		expect(tab.modes).toEqual(['source', 'preview']);
	});
});

describe('project, global, adoption, and line highlighting', () => {
	it('opens a file with projectId only (no sessionId) and keeps it separate from session scopes', async () => {
		const { read, requests } = diskRead({ [`${PROJECT}/src/a.rs`]: ['fn a() {}'] });
		const reader = new ReaderStore(read);
		const tab = reader.open({ sessionId: null, projectId: 'p1', path: 'src/a.rs' });
		await settle();
		expect(tab.sessionId).toBeNull();
		expect(tab.projectId).toBe('p1');
		expect(reader.tabsFor({ projectId: 'p1' })).toEqual([tab]);
		expect(reader.activeFor({ projectId: 'p1' })).toBe(tab);
		expect(reader.tabsFor({ sessionId: SESSION, projectId: 'p1' })).toEqual([]);
		expect(requests[0]).toMatchObject({ projectId: 'p1', sessionId: null, path: 'src/a.rs' });
	});

	it('adoptProjectTabs migrates project tabs into a started session and merges duplicates', async () => {
		const { read } = diskRead({
			[`${PROJECT}/src/a.rs`]: ['a'],
			[`${PROJECT}/src/b.rs`]: ['b'],
		});
		const reader = new ReaderStore(read);
		const preA = reader.open({ sessionId: null, projectId: 'p1', path: 'src/a.rs' });
		const preB = reader.open({ sessionId: null, projectId: 'p1', path: 'src/b.rs' });
		await settle();
		reader.activate(preA.id);

		reader.adoptProjectTabs('p1', 's1');
		expect(reader.tabsFor({ projectId: 'p1' })).toEqual([]);
		expect(reader.activeFor({ projectId: 'p1' })).toBeNull();
		expect(reader.tabs('s1')).toEqual([preA, preB]);
		expect(reader.active('s1')).toBe(preA);
		expect(preA.sessionId).toBe('s1');
		expect(preB.sessionId).toBe('s1');

		// Merging into a session that already has src/a.rs drops the duplicate project tab.
		const preA2 = reader.open({ sessionId: null, projectId: 'p1', path: 'src/a.rs' });
		await settle();
		expect(reader.tabsFor({ projectId: 'p1' })).toEqual([preA2]);
		reader.adoptProjectTabs('p1', 's1');
		expect(reader.tabsFor({ projectId: 'p1' })).toEqual([]);
		expect(reader.tabs('s1')).toEqual([preA, preB]);
		expect(reader.active('s1')).toBe(preA);
	});

	it('tracks highlightRange and focusSeq on line/endLine opens and forces source mode', async () => {
		const { read } = diskRead({ [`${PROJECT}/doc.md`]: numbered(50) });
		const reader = new ReaderStore(read);
		const tab = reader.open({ ...target, path: 'doc.md' });
		await settle();
		expect(tab.highlightRange).toBeNull();
		expect(tab.focusSeq).toBe(0);

		reader.setMode(tab.id, 'preview');
		expect(tab.mode).toBe('preview');

		reader.open({ ...target, path: 'doc.md', line: 12 });
		await settle();
		expect(tab.highlightRange).toEqual({ start: 12, end: 12 });
		expect(tab.focusSeq).toBe(1);
		expect(tab.mode).toBe('source');

		reader.open({ ...target, path: 'doc.md', line: 20, endLine: 25 });
		await settle();
		expect(tab.highlightRange).toEqual({ start: 20, end: 25 });
		expect(tab.focusSeq).toBe(2);

		reader.open({ ...target, path: 'doc.md' });
		expect(tab.highlightRange).toBeNull();
		expect(tab.focusSeq).toBe(2);
	});

	it('opens an absolute path without projectId or sessionId in the global scope', async () => {
		const { read, requests } = diskRead({ [`${PROJECT}/src/a.rs`]: ['global'] });
		const reader = new ReaderStore(read);
		const tab = reader.open({ path: `${PROJECT}/src/a.rs` });
		await settle();
		expect(tab.sessionId).toBeNull();
		expect(tab.projectId).toBeNull();
		expect(reader.tabsFor({})).toEqual([tab]);
		expect(reader.activeFor({ sessionId: null, projectId: null })).toBe(tab);
		expect(requests[0]).toMatchObject({ projectId: null, sessionId: null, path: `${PROJECT}/src/a.rs` });
	});

	it('openIfReadable skips opening a tab or bumping openRequests when the file cannot be read', async () => {
		const { read, requests } = diskRead({ [`${PROJECT}/src/a.rs`]: ['ok'] });
		const reader = new ReaderStore(read);

		const failed = await reader.openIfReadable({ ...target, path: 'powershell.rs' });
		expect(failed.ok).toBe(false);
		expect(reader.openRequests).toBe(0);
		expect(reader.tabs('s1')).toEqual([]);
		expect(reader.active('s1')).toBeNull();
		expect(requests).toHaveLength(1);
	});

	it('openIfReadable opens a readable file in one read and reuses the existing tab', async () => {
		const { read, requests } = diskRead({ [`${PROJECT}/src/a.rs`]: ['one', 'two', 'three'] });
		const reader = new ReaderStore(read);

		const first = await reader.openIfReadable({ ...target, path: 'src/a.rs', line: 2, endLine: 3 });
		expect(first.ok).toBe(true);
		if (!first.ok) return;
		expect(reader.openRequests).toBe(1);
		expect(reader.tabs('s1')).toEqual([first.tab]);
		expect(reader.active('s1')).toBe(first.tab);
		expect(first.tab.window?.loading).toBe(false);
		expect(first.tab.window?.lines).toEqual(['one', 'two', 'three']);
		expect(first.tab.highlightRange).toEqual({ start: 2, end: 3 });
		expect(first.tab.focusSeq).toBe(1);
		expect(requests).toHaveLength(1);

		const again = await reader.openIfReadable({
			...target,
			path: `${PROJECT}/src/a.rs`,
			absolute: `${PROJECT}/src/a.rs`,
		});
		expect(again.ok).toBe(true);
		if (!again.ok) return;
		expect(again.tab).toBe(first.tab);
		expect(reader.openRequests).toBe(2);
		expect(reader.tabs('s1')).toHaveLength(1);
		expect(first.tab.highlightRange).toBeNull();
		expect(requests).toHaveLength(2);
	});
});
