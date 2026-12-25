// A permission request: an AgentGate card with Yes and No while it waits,
// a shimmering line while the decision travels, then one trace line when it was refused.
import { useState } from 'react'
import { ShieldXIcon } from 'lucide-react'
import { t, useLanguage } from '$lib/i18n/i18n'
import { AgentGate } from '$lib/components/react-bits/AgentGate'
import * as Trace from '$lib/components/ui/trace'
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '$lib/components/ui/collapsible'
import DiffStat from '$lib/layout/DiffStat'
import { app } from '$lib/state/app'
import { useConversation, type Conversation } from '$lib/state/conversation'
import type { ApprovalRequest, Command, DecidedBy, Decision } from '$lib/ipc/engine'
import { CHANGE_KIND_LABEL, formatToolName, isRecord, summarizeInput } from '../format'
import MonoBlock from './MonoBlock'
import { refusalTrace } from './toolLine'
import { toolIcon } from './toolIcons'

export interface ApprovalCardProps {
  approval: ApprovalRequest
  refusedBy?: DecidedBy
  conversation: Conversation
}

export function ApprovalCard({ approval, refusedBy, conversation }: ApprovalCardProps) {
  useLanguage()
  const liveConversation =
    conversation && typeof conversation.subscribe === 'function' ? conversation : null
  const subscribedProfile = useConversation(liveConversation, (c) =>
    approval.agent_id ? (c.agents.get(approval.agent_id)?.spawn.profile ?? null) : null,
  )
  const fallbackProfile =
    !liveConversation && approval.agent_id
      ? (conversation?.agents?.get(approval.agent_id)?.spawn.profile ?? null)
      : null
  const profile = liveConversation ? subscribedProfile : fallbackProfile

  /** Decision being sent; kept until the engine confirms with approval_resolved. */
  const [sending, setSending] = useState<Decision | null>(null)
  const [refusal, setRefusal] = useState<string | null>(null)

  const agentName = approval.agent_id
    ? (profile ?? t('conversation.unknownAgent', { value: approval.agent_id.slice(0, 8) }))
    : null
  const displayTool = formatToolName(approval.tool)
  const inputSummary = summarizeInput(approval.tool, approval.input)
  const ToolIcon = toolIcon(approval.tool)

  async function decide(decision: Decision) {
    if (sending !== null || refusedBy) return
    setSending(decision)
    setRefusal(null)
    const message: string | null = await app.command(conversation.sessionId, {
      type: 'approve',
      approval_id: approval.approval_id,
      decision,
    } satisfies Command)
    if (message) {
      setRefusal(message)
      setSending(null)
    }
  }

  if (refusedBy) {
    return (
      <Trace.Root>
        <Trace.Line status="error">
          <Trace.Icon>
            <ShieldXIcon />
          </Trace.Icon>
          <Trace.Title className="break-words">{refusalTrace(approval.tool, refusedBy)}</Trace.Title>
        </Trace.Line>
      </Trace.Root>
    )
  }

  if (sending !== null && refusal === null) {
    return (
      <Trace.Root>
        <Trace.Line status="running" role="status">
          <Trace.Icon>
            <ToolIcon />
          </Trace.Icon>
          <Trace.Title>{t('conversation.decisionSent')}</Trace.Title>
        </Trace.Line>
      </Trace.Root>
    )
  }

  const isCommand =
    /^(bash|sh|shell|exec|command|terminal|run_command|powershell)$/i.test(displayTool) ||
    /^(bash|sh|shell|exec|command|terminal|run_command|powershell)$/i.test(approval.tool)
  const detailIndex = approval.description.indexOf('\n')
  const permissionDetails =
    isCommand && detailIndex >= 0 ? approval.description.slice(detailIndex + 1).trim() : ''
  const inputCommand =
    isCommand && isRecord(approval.input) && typeof approval.input.command === 'string'
      ? approval.input.command
      : ''
  const commandDetails = permissionDetails || inputCommand
  const title = agentName ? `${displayTool} · ${t('conversation.agent', { agentName })}` : displayTool
  const description = isCommand
    ? t('conversation.approvalCommandWaiting')
    : inputSummary || approval.description

  return (
    /* A pending request is a prompt, not activity: it sits outside Trace. */
    <div className="flex min-w-0 flex-col gap-2" aria-label={t('conversation.approvalRequested2')}>
      <AgentGate
        title={title}
        description={description}
        icon={
          <span className="flex size-11 items-center justify-center rounded-xl border border-border bg-background text-foreground shadow-xs">
            <ToolIcon className="size-5" aria-hidden="true" />
          </span>
        }
        showScope={false}
        reversible={false}
        disabled={sending !== null}
        style={{ width: '100%' }}
        className="w-full"
        labels={{
          allow: t('permissions.yes'),
          deny: t('permissions.no'),
        }}
        onDecision={(decision) => {
          if (decision === 'allow' || decision === 'deny') {
            void decide(decision)
          }
        }}
      />

      {commandDetails && (
        <MonoBlock
          text={commandDetails}
          label={`${displayTool} · ${t('conversation.approvalRequested2')}`}
        />
      )}

      {approval.preview && (
        <div className="flex min-w-0 flex-col gap-2 px-1">
          {approval.preview.refusal && (
            <p className="text-xs break-words text-destructive">{approval.preview.refusal}</p>
          )}
          {approval.preview.files.length > 0 && (
            <ul
              className="flex flex-col gap-2 border-t border-border pt-2"
              aria-label={t('conversation.filesInvolved')}
            >
              {approval.preview.files.map((file) => (
                <li key={file.absolute} className="flex flex-col gap-1.5">
                  <Collapsible>
                    <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs">
                      <span className="text-muted-foreground">{CHANGE_KIND_LABEL[file.kind]}</span>
                      <span className="min-w-0 break-all">{file.path}</span>
                      <DiffStat
                        additions={file.added}
                        deletions={file.removed}
                        label={t('common.lines')}
                      />
                      {file.diff && (
                        <CollapsibleTrigger
                          aria-label={t('conversation.viewTheDiffOf', { path: file.path })}
                          className="rounded-sm px-1 text-brand underline-offset-4 hover:underline focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
                        >
                          {t('conversation.viewTheDiff')}
                        </CollapsibleTrigger>
                      )}
                    </div>
                    {file.diff && (
                      <CollapsibleContent className="mt-1.5">
                        <MonoBlock
                          text={file.diff}
                          label={t('conversation.diffOf', { path: file.path })}
                          diff
                          maxLines={Number.POSITIVE_INFINITY}
                        />
                      </CollapsibleContent>
                    )}
                  </Collapsible>
                </li>
              ))}
            </ul>
          )}
        </div>
      )}

      {refusal && (
        <p role="alert" className="px-1 text-xs break-words text-destructive">
          {refusal}
        </p>
      )}
    </div>
  )
}

export default ApprovalCard
