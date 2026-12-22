// The first choice of a conversation's mode also becomes the default of new conversations,
// but never replaces a default already chosen (an old conversation can reopen without a mode).
import { beforeEach, describe, expect, it, vi } from 'vitest';

const ipc = vi.hoisted(() => ({
	sessionCommand: vi.fn().mockResolvedValue(undefined),
	permissionsDefaultGet: vi.fn(),
	permissionsDefaultSet: vi.fn().mockResolvedValue(undefined),
	errorMessage: (e: unknown) => String(e)
}));
vi.mock('$lib/ipc/client', () => ipc);

import { unchosenPolicy, withMode } from '../../src/lib/features/permissions/policy';
import { app } from '../../src/lib/state/app';

const ask = withMode(unchosenPolicy(), 'ask');
const run = withMode(unchosenPolicy(), 'run');

beforeEach(() => vi.clearAllMocks());

describe('setPermissions', () => {
	it('makes the first choice the default when there is none, unreadable file included', async () => {
		for (const error of [null, 'cannot be read']) {
			ipc.permissionsDefaultGet.mockResolvedValue({ policy: null, error });
			expect(await app.setPermissions('s1', ask, true)).toBeNull();
			expect(ipc.permissionsDefaultSet).toHaveBeenLastCalledWith(ask);
		}
		expect(ipc.permissionsDefaultSet).toHaveBeenCalledTimes(2);
	});

	it('keeps a default already chosen', async () => {
		ipc.permissionsDefaultGet.mockResolvedValue({ policy: run, error: null });
		expect(await app.setPermissions('s1', ask, true)).toBeNull();
		expect(ipc.sessionCommand).toHaveBeenCalledWith('s1', { type: 'set_permission_policy', policy: ask }, null);
		expect(ipc.permissionsDefaultSet).not.toHaveBeenCalled();
	});

	it('leaves the default alone for a change of the conversation only', async () => {
		await app.setPermissions('s1', ask);
		expect(ipc.permissionsDefaultGet).not.toHaveBeenCalled();
		expect(ipc.permissionsDefaultSet).not.toHaveBeenCalled();
	});
});
