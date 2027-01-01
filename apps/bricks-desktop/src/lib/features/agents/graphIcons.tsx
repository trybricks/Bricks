// Shared icon renderers for the sub-agents relay graph and Appearance settings.
import {
  CheckCircle2Icon,
  CircleAlertIcon,
  CirclePauseIcon,
  WorkflowIcon,
  XCircleIcon,
} from 'lucide-react'
import { BrainIcon } from '$lib/components/icons'
import { Dotm3x3_20 } from '$lib/components/ui/dotm-3x3-20'
import { t } from '$lib/i18n/i18n'
import type { GraphAgentIcon, GraphMainIcon } from '$lib/ipc/client'
import type { AgentInfo } from '$lib/state/conversation'

export function agentDisplayName(agent: AgentInfo): string {
  return (
    agent.spawn.agent_id?.trim() ||
    agent.spawn.profile?.trim() ||
    agent.spawn.task?.trim() ||
    t('common.agent2')
  )
}

export function BricksMark({ className }: { className?: string }) {
  return (
    <svg
      viewBox="0 0 26 20"
      fill="currentColor"
      className={className}
      aria-hidden="true"
    >
      <rect x="0.5" y="0.5" width="11.5" height="5" rx="1.2" />
      <rect x="14" y="0.5" width="11.5" height="5" rx="1.2" />
      <rect x="0.5" y="7.5" width="5.2" height="5" rx="1.2" />
      <rect x="7.7" y="7.5" width="10.6" height="5" rx="1.2" />
      <rect x="20.3" y="7.5" width="5.2" height="5" rx="1.2" />
      <rect x="0.5" y="14.5" width="11.5" height="5" rx="1.2" />
      <rect x="14" y="14.5" width="11.5" height="5" rx="1.2" />
    </svg>
  )
}

export function renderGraphMainIcon(kind: GraphMainIcon, size = 24) {
  switch (kind) {
    case 'bricks':
      return <BricksMark className={size <= 18 ? 'h-3.5 w-[18px] shrink-0' : 'h-5 w-[26px] shrink-0'} />
    case 'workflow':
      return <WorkflowIcon className="shrink-0" style={{ width: size - 1, height: size - 1 }} aria-hidden="true" />
    case 'brain':
    default:
      return <BrainIcon size={size} className="shrink-0" aria-hidden="true" />
  }
}

export function graphAgentColor(agent: Pick<AgentInfo, 'state' | 'lastOutcome'>): string {
  if (agent.state === 'running') return 'var(--info)'
  if (agent.state === 'killed') return 'var(--muted-foreground)'
  if (agent.lastOutcome === 'failed') return 'var(--destructive)'
  if (agent.lastOutcome === 'incomplete' || agent.lastOutcome === 'interrupted') {
    return 'var(--warning)'
  }
  return 'var(--success)'
}

export function renderGraphAgentIcon(
  mode: GraphAgentIcon,
  agent: Pick<AgentInfo, 'state' | 'lastOutcome'>,
  name: string,
) {
  if (mode === 'initial') {
    const ch = Array.from(name.trim())[0]?.toUpperCase() || '?'
    return <span className="text-sm font-semibold leading-none">{ch}</span>
  }
  if (agent.state === 'running') {
    return <Dotm3x3_20 dotSize={3} cellPadding={1} ariaLabel="" />
  }
  if (agent.state === 'killed') {
    return <XCircleIcon className="size-[17px]" aria-hidden="true" />
  }
  if (agent.lastOutcome === 'failed') {
    return <CircleAlertIcon className="size-[17px]" aria-hidden="true" />
  }
  if (agent.lastOutcome === 'incomplete' || agent.lastOutcome === 'interrupted') {
    return <CirclePauseIcon className="size-[17px]" aria-hidden="true" />
  }
  return <CheckCircle2Icon className="size-[17px]" aria-hidden="true" />
}
