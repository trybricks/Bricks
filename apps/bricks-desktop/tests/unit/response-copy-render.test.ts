import { describe, expect, it } from 'vitest';
import { renderHtml } from './react-test-utils';
import TimelineEntry from '../../src/lib/features/conversation/timeline/TimelineEntry';
import { Conversation } from '../../src/lib/state/conversation';
import { EnvelopeFeed, PROJECT_ID, openedSession } from './fixtures';

function countInTimeline(conversation: Conversation, pattern: RegExp): number {
  return conversation.items.reduce((count, item) => {
    const html = renderHtml(TimelineEntry, { item, conversation });
    return count + (html.match(pattern)?.length ?? 0);
  }, 0);
}

const copyButtons = (conversation: Conversation) => countInTimeline(conversation, /aria-label="Copier"/g);
const forkButtons = (conversation: Conversation) => countInTimeline(conversation, /aria-label="Forker"/g);
const feedbackButtons = (conversation: Conversation) =>
  countInTimeline(conversation, /Bonne réponse|Mauvaise réponse/g);
const timestamps = (conversation: Conversation) => countInTimeline(conversation, /<time\b/g);

describe('one copy and fork action per response in the timeline (no thumbs up/down)', () => {
  it('stays absent between tool rounds, appears at run end with fork and time, and keeps earlier responses', () => {
    const conversation = new Conversation(openedSession(), PROJECT_ID);
    const feed = new EnvelopeFeed({ runId: 'run-copy' });
    conversation.apply(feed.next({ type: 'run_started', prompt: 'Teste', attachments: [], model: 'm' }));
    conversation.apply(feed.next({ type: 'text_delta', text: 'Je vérifie.' }));
    expect(copyButtons(conversation)).toBe(0);
    for (let i = 0; i < 3; i++) {
      conversation.apply(feed.next({ type: 'tool_started', tool_call_id: `tool-${i}`, name: 'Bash', input: {} }));
      conversation.apply(feed.next({ type: 'tool_finished', tool_call_id: `tool-${i}`, name: 'Bash', is_error: false, duration_ms: 1, output: 'ok', executed: true, status: 'success' }));
      expect(copyButtons(conversation)).toBe(0);
      conversation.apply(feed.next({ type: 'text_delta', text: i === 2 ? 'Résultat final.' : 'Je continue.' }));
    }
    expect(copyButtons(conversation)).toBe(0);
    conversation.apply(feed.next({ type: 'run_finished', outcome: 'succeeded', text: 'Résultat final.', turns: 4 }));
    expect(copyButtons(conversation)).toBe(1);
    expect(forkButtons(conversation)).toBe(1);
    expect(timestamps(conversation)).toBe(2);
    expect(feedbackButtons(conversation)).toBe(0);
    conversation.apply(feed.next({ type: 'run_started', prompt: 'Encore', attachments: [], model: 'm' }, { runId: 'next-run' }));
    expect(copyButtons(conversation)).toBe(1);
  });

  it('says under the last answer only, and once the model rests, that a job still runs', () => {
    const runningLines = (c: Conversation) => countInTimeline(c, /1 tâche en cours/g);
    const conversation = new Conversation(openedSession(), PROJECT_ID);
    const feed = new EnvelopeFeed({ runId: 'run-1' });
    const answer = (runId: string, text: string) => {
      conversation.apply(feed.next({ type: 'run_started', prompt: 'Va', attachments: [], model: 'm' }, { runId }));
      conversation.apply(feed.next({ type: 'text_delta', text }, { runId }));
      expect(runningLines(conversation)).toBe(0);
      conversation.apply(feed.next({ type: 'run_finished', outcome: 'succeeded', text, turns: 1 }, { runId }));
    };
    answer('run-1', 'Bonjour.');
    expect(runningLines(conversation)).toBe(0);
    conversation.apply(feed.next({ type: 'job_started', job_id: 'job_a', agent_id: 'main_1', root_run_id: 'run-1', label: 'Dev server', command: 'x', cwd: '/', pid: 1 }));
    expect(runningLines(conversation)).toBe(1);
    answer('run-2', 'Encore.');
    expect(runningLines(conversation)).toBe(1);
    conversation.apply(feed.next({ type: 'job_finished', job_id: 'job_a', state: 'stopped', duration_ms: 1 }));
    expect(runningLines(conversation)).toBe(0);
  });

  it('offers one copy per exchange when reopening history without run ids', () => {
    const conversation = new Conversation(openedSession({ history: [
      { role: 'user', attachments: [], blocks: [{ type: 'text', text: 'Teste' }] },
      { role: 'assistant', attachments: [], blocks: [
        { type: 'text', text: 'Je vérifie.' },
        { type: 'tool_use', id: 't1', name: 'Bash', input: {} }
      ] },
      { role: 'assistant', attachments: [], blocks: [{ type: 'text', text: 'Résultat final.' }] },
      { role: 'user', attachments: [], blocks: [{ type: 'text', text: 'Merci' }] },
      { role: 'assistant', attachments: [], blocks: [{ type: 'text', text: 'Avec plaisir.' }] }
    ] }), PROJECT_ID);
    expect(copyButtons(conversation)).toBe(2);
  });
});
