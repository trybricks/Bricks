// Server render of the tool approval card (ApprovalCard.tsx): a pending request shows its
// two decisions (an answer covers one call); a refused one is a single trace line with no
// decision left to take.
//.2, Haiku 4 (validation). Node environment, rendered to a string.
import { describe, expect, it } from 'vitest';
import { renderHtml } from './react-test-utils';
import ApprovalCard from '../../src/lib/features/conversation/timeline/ApprovalCard';
import type { Conversation } from '../../src/lib/state/conversation';
import type { ApprovalRequest } from '../../src/lib/ipc/engine';

const plain = (s: string) => s.replace(/[\u00a0\u202f]/g, ' ');

/** Plain text of a rendered fragment (tags and comments removed). */
function text(html: string): string {
	return plain(html.replace(/<!--[^]*?-->/g, '').replace(/<(?:[^>"']|"[^"]*"|'[^']*')*>/g, ' ').replace(/\s+/g, ' ').trim());
}

/** The card reads the conversation only for sub-agents; none here. */
const conversation = { agents: new Map() } as unknown as Conversation;

const approval = {
	approval_id: 'ap-1',
	tool_call_id: 'tc-1',
	tool: 'Write',
	is_read_only: false,
	description: 'Écrire notes.txt',
	input: { file_path: '/work/demo/notes.txt', content: 'bonjour' },
	preview: null,
	agent_id: null
} as unknown as ApprovalRequest;

describe('ApprovalCard: pending request', () => {
	it('offers Yes and No, in one labelled region, and no session grant', () => {
		const body = renderHtml(ApprovalCard, { approval, conversation });
		const shown = text(body);
		expect(shown).toContain('Yes');
		expect(shown).toContain('No');
		expect(shown).not.toContain('Always');
		expect(shown).not.toContain('pour la session');
		expect(body).toContain('aria-label="Autorisation demandée"');
	});

	it('shows the tool and its concise summary without the obsolete level label', () => {
		const shown = text(renderHtml(ApprovalCard, { approval, conversation }));
		expect(shown).toContain('Write');
		expect(shown).not.toContain('Niveau :');
		expect(shown).not.toContain('Entrée complète');
		expect(shown).not.toContain('Refusé ·');
	});

	it('shows permission details for shell approvals including bricks-python source and packages', () => {
		const shellApproval = {
			approval_id: 'ap-shell-1',
			tool_call_id: 'tc-shell-1',
			tool: 'Bash',
			is_read_only: false,
			description: [
				"Execute tool 'Bash'",
				'Command:',
				'bricks-python --with openpyxl -',
				'Packages: openpyxl',
				'Note: May download Bricks Python on first use.',
				'Source (stdin):',
				"import openpyxl\nprint('ok')",
			].join('\n'),
			input: {
				description: 'Parse workbook',
				command: 'bricks-python --with openpyxl -',
				input: "import openpyxl\nprint('ok')",
			},
			preview: null,
			agent_id: null,
		} as unknown as ApprovalRequest;

		const shown = text(renderHtml(ApprovalCard, { approval: shellApproval, conversation }));
		expect(shown).toContain('bricks-python --with openpyxl -');
		expect(shown).toContain('Packages: openpyxl');
		expect(shown).toContain('May download Bricks Python on first use.');
		expect(shown).toContain('import openpyxl');
	});
});

describe('ApprovalCard: refused request', () => {
	it('keeps no decision button and no card region once refused', () => {
		const body = renderHtml(ApprovalCard, {
			approval,
			refusedBy: 'user',
			conversation
		});
		expect(body).not.toContain('<button');
		expect(body).not.toContain('aria-label="Autorisation demandée"');
		expect(text(body)).toBe('Refusé · Write · par vous');
	});

	it('names the cause of a refusal nobody could be asked for', () => {
		const body = renderHtml(ApprovalCard, {
			approval,
			refusedBy: 'non_interactive',
			conversation
		});
		expect(text(body)).toBe('Refusé · Write · mode non interactif');
	});
});
