import { useState } from 'react'
import { t, useLanguage } from '$lib/i18n/i18n'
import { AgentGate } from '$lib/components/react-bits/AgentGate'
import type { ApprovalRequest, Command, Decision } from '$lib/ipc/engine'
import { app, useApp } from '$lib/state/app'

export interface PendingApprovalsProps {
  /** Approvals waiting for a decision in the conversation. */
  approvals: ApprovalRequest[]
  /** Optional session ID override; falls back to the currently open conversation. */
  sessionId?: string
}

export function PendingApprovals({ approvals, sessionId }: PendingApprovalsProps) {
  useLanguage()
  const activeSessionId = useApp((s) => s.current?.sessionId ?? null)
  const targetSessionId = sessionId ?? activeSessionId
  const [sendingId, setSendingId] = useState<string | null>(null)
  const [refusal, setRefusal] = useState<string | null>(null)

  if (approvals.length === 0) return null

  async function decide(approvalId: string, decision: Decision) {
    if (!targetSessionId || sendingId !== null) return
    setSendingId(approvalId)
    setRefusal(null)
    const err = await app.command(targetSessionId, {
      type: 'approve',
      approval_id: approvalId,
      decision,
    } satisfies Command)
    if (err) setRefusal(err)
    setSendingId(null)
  }

  return (
    <section
      aria-labelledby="pending-approvals-title"
      className="rounded-lg border border-warning bg-warning-soft p-3 text-sm text-foreground"
    >
      <h2 id="pending-approvals-title" className="flex items-center gap-2 text-sm font-medium">
        {t('context.pendingApprovals')}
        <span className="font-mono text-xs tabular-nums">{approvals.length}</span>
      </h2>
      <ul className="mt-2 flex flex-col gap-2">
        {approvals.map((approval) => (
          <li key={approval.approval_id} className="min-w-0">
            <AgentGate
              title={approval.tool}
              description={
                approval.agent_id
                  ? `${approval.description} · ${t('context.requestedByASubAgent')}`
                  : approval.description
              }
              decision={null}
              defaultScope="once"
              showScope={false}
              reversible={false}
              disabled={sendingId !== null || !targetSessionId}
              style={{ width: '100%' }}
              className="w-full"
              labels={{
                allow: t('permissions.yes'),
                deny: t('permissions.no'),
                once: t('agentGate.once'),
                session: t('common.session'),
              }}
              onDecision={
                targetSessionId
                  ? (decision) => {
                      if (decision === 'allow' || decision === 'deny') {
                        void decide(approval.approval_id, decision)
                      }
                    }
                  : undefined
              }
            />
          </li>
        ))}
      </ul>
      {refusal && (
        <p role="alert" className="mt-2 text-xs break-words text-destructive">
          {refusal}
        </p>
      )}
    </section>
  )
}

export default PendingApprovals
