import { describe, expect, it } from 'vitest';
import { findTextLineMatches } from '../../src/lib/features/reader/ReaderPanel';

describe('findTextLineMatches', () => {
	it('finds all case-insensitive non-overlapping matches per line', () => {
		const matches = findTextLineMatches(['Foo bar foo', 'nothing', 'FOOFOO'], 'foo');
		expect(matches).toEqual([
			{ lineIndex: 0, column: 0, length: 3 },
			{ lineIndex: 0, column: 8, length: 3 },
			{ lineIndex: 2, column: 0, length: 3 },
			{ lineIndex: 2, column: 3, length: 3 },
		]);
	});

	it('returns empty array for empty query', () => {
		expect(findTextLineMatches(['hello'], '')).toEqual([]);
	});
});
