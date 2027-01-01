// Hosts the inspector view opened by a `/` command (ui.inspector).
// Owner: orchestrator. Each view lives in its owner's feature folder.
import type { ComponentType } from 'react'
import { ScrollArea } from '$lib/components/ui/scroll-area'
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '$lib/components/ui/dialog'
import { t, useLanguage } from '$lib/i18n/i18n'
import { ui, useUi, type InspectorState, type InspectorView } from '$lib/state/ui'
import HelpView from './HelpView'
import SearchView from '$lib/features/inspect/SearchView'
import MemoryView from '$lib/features/inspect/MemoryView'
import ContextView from '$lib/features/inspect/ContextView'
import CostView from '$lib/features/inspect/CostView'
import ClearView from '$lib/features/inspect/ClearView'
import AgentProfilesView from '$lib/features/catalog/AgentProfilesView'
import SkillsView from '$lib/features/catalog/SkillsView'
import JobsView from '$lib/features/catalog/JobsView'
import AgentDiffView from '$lib/features/catalog/AgentDiffView'
import SessionView from '$lib/features/session-info/SessionView'
import SessionsView from '$lib/features/session-info/SessionsView'
import ToolsView from '$lib/features/session-info/ToolsView'
import McpView from '$lib/features/session-info/McpView'
import ConfigView from '$lib/features/session-info/ConfigView'

type ViewProps = { args: InspectorState['args'] }

const VIEWS: Record<InspectorView, { title: string; component: ComponentType<ViewProps> }> = {
  help: { get title() { return t('commands.commands') }, component: HelpView },
  search: { get title() { return t('common.codeSearch') }, component: SearchView },
  memory: { get title() { return t('common.memory') }, component: MemoryView },
  context: { get title() { return t('common.context') }, component: ContextView },
  cost: { get title() { return t('common.usage') }, component: CostView },
  clear: { get title() { return t('common.clearContext') }, component: ClearView },
  agents: { get title() { return t('common.agentProfiles') }, component: AgentProfilesView },
  skills: { get title() { return t('common.skills') }, component: SkillsView },
  jobs: { get title() { return t('common.backgroundJobs') }, component: JobsView },
  agent_diff: { get title() { return t('catalog.subAgentDiff') }, component: AgentDiffView },
  session: { get title() { return t('common.session') }, component: SessionView },
  sessions: { get title() { return t('commands.resumeASession') }, component: SessionsView },
  tools: { get title() { return t('common.tools') }, component: ToolsView },
  mcp: { get title() { return t('common.mcpServers') }, component: McpView },
  config: { get title() { return t('common.configuration') }, component: ConfigView },
}

const NARROW_INSPECTORS = new Set<InspectorView>(['sessions', 'context', 'clear', 'session', 'mcp'])
const MEDIUM_INSPECTORS = new Set<InspectorView>(['tools', 'jobs', 'skills', 'agents', 'memory', 'cost'])
const FLUSH_INSPECTORS = new Set<InspectorView>([
  'sessions',
  'tools',
  'mcp',
  'jobs',
  'skills',
  'agents',
  'memory',
  'cost',
])
const SELF_HEADER_INSPECTORS = new Set<InspectorView>(['memory'])

export function InspectorHost() {
  useLanguage()
  const inspector = useUi((s) => s.inspector)
  const entry = inspector ? VIEWS[inspector.view] : null
  const ViewComponent = entry?.component
  const sizeClass = inspector
    ? NARROW_INSPECTORS.has(inspector.view)
      ? 'sm:max-w-xl'
      : MEDIUM_INSPECTORS.has(inspector.view)
        ? 'sm:max-w-2xl'
        : 'sm:max-w-3xl'
    : 'sm:max-w-3xl'
  const flush = inspector ? FLUSH_INSPECTORS.has(inspector.view) : false
  const selfHeader = inspector ? SELF_HEADER_INSPECTORS.has(inspector.view) : false

  return (
    <Dialog
      open={inspector !== null}
      onOpenChange={(open) => {
        if (!open) ui.close()
      }}
    >
      <DialogContent className={`flex max-h-[85vh] flex-col gap-0 overflow-hidden p-0 ${sizeClass}`}>
        {entry && inspector && ViewComponent && (
          <>
            {selfHeader ? (
              <>
                <DialogTitle className="sr-only">{entry.title}</DialogTitle>
                <DialogDescription className="sr-only">{entry.title}</DialogDescription>
              </>
            ) : (
              <DialogHeader className="border-b border-border-subtle px-5 py-3 pr-12">
                <DialogTitle>{entry.title}</DialogTitle>
                <DialogDescription className="sr-only">{entry.title}</DialogDescription>
              </DialogHeader>
            )}
            {flush ? (
              <ViewComponent args={inspector.args} />
            ) : (
              /* The dialog has only a max height: the viewport carries its own, minus header. */
              <ScrollArea className="min-h-0 flex-1" viewportClass="max-h-[calc(85vh-3.5rem)]">
                <div className="px-5 py-4">
                  <ViewComponent args={inspector.args} />
                </div>
              </ScrollArea>
            )}
          </>
        )}
      </DialogContent>
    </Dialog>
  )
}

export default InspectorHost
