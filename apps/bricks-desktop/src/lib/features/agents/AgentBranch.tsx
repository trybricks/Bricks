// A sub-agent's branch, in the centre or side panel: its work read like the
// main conversation (same timeline), live while it runs, with a direct composer
// (`send_to_agent`) and, while it works, the stop square of the main composer
// (`stop_agent`).
import { useEffect, useRef, useState, type FormEvent, type KeyboardEvent } from 'react'
import { ArrowUpIcon, SquareIcon } from 'lucide-react'
import { Button } from '$lib/components/ui/button'
import { Textarea } from '$lib/components/ui/textarea'
import { t, useLanguage } from '$lib/i18n/i18n'
import { controlSlot, useEngineRequest, type ControlAnswer } from '$lib/features/catalog/request'
import ConversationTimeline from '$lib/features/conversation/ConversationTimeline'
import { useConversation, type AgentInfo, type Conversation } from '$lib/state/conversation'
import {
  agentBranch,
  applyAgentSteps,
  commonLogPrefix,
  createBranchCursor,
  syncAgentLogChange,
  type BranchCursor,
} from './branch'

/** The buttons of the main composer. */
const COMPOSER_BUTTON =
  'mb-1 size-7 rounded-lg border-border bg-background p-0 text-foreground shadow-none hover:bg-element-hover disabled:border-transparent disabled:text-muted-foreground'

export interface AgentBranchProps {
  conversation: Conversation
  agent: AgentInfo
}

export function AgentBranch({ conversation, agent }: AgentBranchProps) {
  useLanguage()
  const liveAgent = useConversation(conversation, (c) => c.agents.get(agent.id)) ?? agent
  const [, setBranchRev] = useState(0)

  // Built once (the view is keyed by the agent), then fed the steps as they
  // arrive: the timeline keeps its items, its scroll and what was unfolded.
  const branchRef = useRef<({ agentId: string; branch: Conversation } & BranchCursor) | null>(null)
  if (!branchRef.current || branchRef.current.agentId !== liveAgent.id) {
    branchRef.current = {
      agentId: liveAgent.id,
      branch: agentBranch(conversation, liveAgent),
      ...createBranchCursor(liveAgent),
    }
  }
  const branch = branchRef.current.branch

  useEffect(() => {
    const state = branchRef.current
    if (!state || state.agentId !== liveAgent.id) return
    const common = commonLogPrefix(state.steps, liveAgent.log)
    if (common === state.applied) {
      if (liveAgent.log.length <= state.applied) return
      applyAgentSteps(state.branch, liveAgent, state.applied)
    } else if (!syncAgentLogChange(state.branch, liveAgent, state, common)) {
      branchRef.current = {
        agentId: liveAgent.id,
        branch: agentBranch(conversation, liveAgent),
        ...createBranchCursor(liveAgent),
      }
      setBranchRev((v) => v + 1)
      return
    }
    Object.assign(state, createBranchCursor(liveAgent))
  }, [conversation, liveAgent, liveAgent.log])

  const killed = liveAgent.state === 'killed'
  const running = liveAgent.state === 'running'
  const failed = liveAgent.state === 'idle' && liveAgent.lastOutcome === 'failed'

  const [text, setText] = useState('')
  const message = useEngineRequest()
  const stop = useEngineRequest()
  const messageAnswer = message.answered<ControlAnswer>()
  const stopAnswer = stop.answered<ControlAnswer>()
  const error =
    message.refusal ??
    stop.refusal ??
    [messageAnswer, stopAnswer].find((answer) => answer && !answer.ok)?.text ??
    (failed ? liveAgent.reason : null)

  // The text stays until the engine has taken the message.
  useEffect(() => {
    if (messageAnswer?.ok) setText('')
  }, [messageAnswer])

  function submit() {
    const trimmed = text.trim()
    if (!trimmed || killed || message.pending) return
    void message.send(
      { type: 'send_to_agent', name: liveAgent.id, text: trimmed },
      controlSlot,
      'send_to_agent',
    )
  }

  function handleFormSubmit(event: FormEvent) {
    event.preventDefault()
    submit()
  }

  function handleKeyDown(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (event.key === 'Enter' && !event.shiftKey && !event.nativeEvent.isComposing) {
      event.preventDefault()
      submit()
    }
  }

  const placeholder = killed
    ? t('agents.killedComposerPlaceholder')
    : t('agents.messagePlaceholder', { name: liveAgent.id })

  return (
    <>
      <div className="flex min-h-0 flex-1 flex-col">
        <ConversationTimeline conversation={branch} />
      </div>
      <section aria-label={t('common.messageInput')} className="shrink-0 px-4 pt-1 pb-3">
        <div className="mx-auto flex max-w-[var(--conversation-max-width)] flex-col gap-2">
          {error && (
            <p role="alert" className="px-1 text-xs text-destructive">
              {error}
            </p>
          )}
          <form
            onSubmit={handleFormSubmit}
            className="flex items-end gap-1 rounded-2xl border bg-card p-2 shadow-float"
          >
            <Textarea
              value={text}
              onChange={(e) => setText(e.target.value)}
              onKeyDown={handleKeyDown}
              disabled={killed}
              readOnly={message.pending}
              rows={1}
              placeholder={placeholder}
              aria-label={placeholder}
              className="min-h-9 resize-none border-0 bg-transparent px-2 py-1.5 text-ui shadow-none focus-visible:ring-0"
            />
            <Button
              type="submit"
              variant="outline"
              size="icon-compact"
              className={COMPOSER_BUTTON}
              disabled={killed || message.pending || !text.trim()}
              aria-label={t('common.send')}
              title={t('common.send')}
            >
              <ArrowUpIcon className="size-3.5" strokeWidth={2.5} aria-hidden="true" />
            </Button>
            {running && (
              <Button
                type="button"
                variant="outline"
                size="icon-compact"
                className={COMPOSER_BUTTON}
                disabled={stop.pending}
                aria-label={t('common.stop')}
                title={t('common.stop')}
                onClick={() =>
                  void stop.send({ type: 'stop_agent', name: liveAgent.id }, controlSlot, 'stop_agent')
                }
              >
                <SquareIcon className="size-2.5 fill-current" aria-hidden="true" />
              </Button>
            )}
          </form>
        </div>
      </section>
    </>
  )
}

export default AgentBranch
