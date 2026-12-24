// One sub-agent in the thread, on a single quiet line: `Started <name>`.
// Clicking opens its branch panel. No icon row, no statistics.
import { t, useLanguage } from '$lib/i18n/i18n'
import * as Trace from '$lib/components/ui/trace'
import { useConversation, type AgentItem, type Conversation } from '$lib/state/conversation'
import { ui } from '$lib/state/ui'

export interface AgentLineProps {
  item: AgentItem
  conversation: Conversation
}

export function AgentLine({ item, conversation }: AgentLineProps) {
  useLanguage()
  const liveConversation =
    conversation && typeof conversation.subscribe === 'function' ? conversation : null
  const subscribedAgent =
    useConversation(liveConversation, (c) => c.agents.get(item.agentId) ?? null) ?? null
  const agent = liveConversation
    ? subscribedAgent
    : (conversation?.agents?.get(item.agentId) ?? null)

  if (!agent) return null

  const name = agent.spawn.agent_id?.trim() || agent.id
  const label = t('conversation.startedAgent', { name })

  return (
    <button
      type="button"
      className="flex w-fit max-w-full min-w-0 cursor-pointer items-center rounded-md text-left outline-none focus-visible:ring-3 focus-visible:ring-ring/50"
      aria-label={label}
      onClick={() => ui.openAgent(agent.id)}
    >
      <Trace.Line>
        <Trace.Title title={name}>{label}</Trace.Title>
      </Trace.Line>
    </button>
  )
}

export default AgentLine
