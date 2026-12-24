import { memo } from 'react'
import { t, useLanguage } from '$lib/i18n/i18n'
import { useConversation, type Conversation, type TimelineItem } from '$lib/state/conversation'
import UserMessage from './UserMessage'
import AssistantMessage from './AssistantMessage'
import ToolRow from './ToolRow'
import ApprovalCard from './ApprovalCard'
import QuestionCard from './QuestionCard'
import EditRow from './EditRow'
import NoticeLine from './NoticeLine'
import JobRows from './JobRows'
import AgentMessageRow from './AgentMessageRow'
import RunEndCard from './RunEndCard'
import ResponseActions from './ResponseActions'
import AgentLine from './AgentLine'

export interface TimelineEntryProps {
  item: TimelineItem
  conversation: Conversation
  answer?: boolean
}

function TimelineEntryComponent({ item, conversation, answer = false }: TimelineEntryProps) {
  useLanguage()
  const liveConversation =
    conversation && typeof conversation.subscribe === 'function' ? conversation : null

  /** The response this item ends, when it is complete and has text: its actions follow the item. */
  const subscribedCopyText = useConversation(liveConversation, (c) => {
    const r = c.responseByAnchor(item.id)
    return r && r.complete && r.copyText.trim() ? r.copyText : null
  })
  const subscribedFinishedAt = useConversation(liveConversation, (c) => {
    const r = c.responseByAnchor(item.id)
    return r && r.complete && r.copyText.trim() ? r.finishedAt : null
  })
  /** The tasks (background jobs + sub-agents) still running after the last answer; none while the model works. */
  const runningJobs =
    useConversation(liveConversation, (c) =>
      !c.running && c.responses.at(-1)?.anchorItemId === item.id ? c.runningTasks : 0,
    ) ?? 0
  const fallbackGroup = !liveConversation ? conversation?.responseByAnchor?.(item.id) : undefined
  const copyText = liveConversation
    ? (subscribedCopyText ?? null)
    : fallbackGroup && fallbackGroup.complete && fallbackGroup.copyText.trim()
      ? fallbackGroup.copyText
      : null
  const finishedAt = liveConversation
    ? (subscribedFinishedAt ?? null)
    : fallbackGroup && fallbackGroup.complete && fallbackGroup.copyText.trim()
      ? fallbackGroup.finishedAt
      : null

  const subscribedShowEdit = useConversation(liveConversation, (c) =>
    item.kind === 'edit'
      ? (item.agentId ?? null) !== c.ownAgentId ||
        !c.items.some(
          (entry) =>
            entry.kind === 'tool' &&
            entry.toolCallId === item.toolCallId &&
            entry.runId === item.runId,
        )
      : false,
  )
  const showEdit =
    item.kind === 'edit'
      ? liveConversation
        ? (subscribedShowEdit ?? false)
        : (item.agentId ?? null) !== conversation.ownAgentId ||
          !conversation.items.some(
            (entry) =>
              entry.kind === 'tool' &&
              entry.toolCallId === item.toolCallId &&
              entry.runId === item.runId,
          )
      : false

  const subscribedHideAgentTool = useConversation(liveConversation, (c) =>
    item.kind === 'tool' && item.name === 'Agent' && !c.ownAgentId
      ? c.items.some((entry) => entry.kind === 'agent' && entry.toolCallId === item.toolCallId)
      : false,
  )
  const hideAgentTool =
    item.kind === 'tool' && item.name === 'Agent'
      ? liveConversation
        ? (subscribedHideAgentTool ?? false)
        : !conversation.ownAgentId &&
          conversation.items.some(
            (entry) => entry.kind === 'agent' && entry.toolCallId === item.toolCallId,
          )
      : false

  return (
    <>
      {item.kind === 'user' ? (
        <UserMessage item={item} conversation={conversation} />
      ) : item.kind === 'assistant' ? (
        <AssistantMessage item={item} conversation={conversation} part={answer ? 'answer' : 'all'} />
      ) : item.kind === 'tool' ? (
        hideAgentTool ? null : <ToolRow item={item} conversation={conversation} />
      ) : item.kind === 'question' ? (
        !item.outcome ? <QuestionCard question={item.question} conversation={conversation} /> : null
      ) : item.kind === 'approval' ? (
        <ApprovalCard
          approval={item.approval}
          refusedBy={item.refusedBy}
          conversation={conversation}
        />
      ) : item.kind === 'edit' ? (
        showEdit ? <EditRow item={item} conversation={conversation} /> : null
      ) : item.kind === 'notice' ? (
        <NoticeLine item={item} />
      ) : item.kind === 'jobs' ? (
        <JobRows item={item} />
      ) : item.kind === 'agent_message' ? (
        <AgentMessageRow item={item} />
      ) : item.kind === 'run_end' ? (
        <RunEndCard item={item} conversation={conversation} />
      ) : item.kind === 'agent' ? (
        <AgentLine item={item} conversation={conversation} />
      ) : null}

      {runningJobs > 0 && (
        <p className="text-sm text-muted-foreground">
          {t('conversation.jobsRunning', { count: runningJobs })}
        </p>
      )}

      {copyText && (
        <ResponseActions
          text={copyText}
          // A sub-agent's page has no conversation of its own to fork.
          sessionId={conversation.readOnly ? '' : conversation.sessionId}
          finishedAt={finishedAt}
        />
      )}
    </>
  )
}

export const TimelineEntry = memo(TimelineEntryComponent)

export default TimelineEntry
