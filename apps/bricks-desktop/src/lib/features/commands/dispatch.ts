// Runs one `/` line: the engine parses it (`slash_parse`), then each action
// is handled here. A `/` line is never sent to the model as a prompt. The
// desktop side effects go through a `SlashHost`, so the mapping is unit-tested
// with a fake host.

import { t } from '$lib/i18n/i18n'
import type { SlashAction } from '$lib/ipc/bindings/SlashAction'
import type { SlashPresent } from '$lib/ipc/bindings/SlashPresent'
import type { Command, PromptBlock } from '$lib/ipc/engine'
import type { InspectorState, InspectorView } from '$lib/state/ui'

export type AttachKind = 'file' | 'folder' | 'image'

/** What the composer must do once a `/` line has been handled. */
export type SlashWatch =
  | { kind: 'none' }
  /** `/compact`: progress and result are shown near the composer. */
  | { kind: 'compact' }
  /** A submit: the draft stays until the run starts, or until the engine refuses it. */
  | { kind: 'submit' }
  /** `/skill`: like a submit, and the skill's activation is also watched. */
  | { kind: 'skill'; name: string }

export type SlashOutcome =
  /** Handled: the typed line is cleared (attachments stay). */
  | { kind: 'done' }
  /** Not done: the line stays in the draft and `message` is shown near the composer. */
  | { kind: 'refused'; message: string }
  /** Accepted by the engine, whose answer arrives later as events. */
  | {
      kind: 'sent'
      sessionId: string
      sentAt: number
      runsBefore: number
      watch: SlashWatch
    }

/** What the dispatcher needs from the desktop. Errors are returned as French messages. */
export interface SlashHost {
  /** The engine parser; rejects with an `Error` whose message is French. */
  parse(line: string): Promise<SlashAction>
  /** Session of the open conversation, or `null`. */
  currentSession(): string | null
  /** A session for a submit only: the open conversation, or a new one (single creation). */
  ensureSession(): Promise<{ sessionId: string } | { error: string }>
  /** Engine counters taken right before a command is sent. */
  mark(sessionId: string): { sentAt: number; runsBefore: number }
  /**
   * Sends an engine command: `null` when accepted, else the refusal. `display`
   * is the typed command of a `/skill` submit (`/skill debug`), else `null`.
   */
  send(sessionId: string, command: Command, display?: string | null): Promise<string | null>
  /** Model choice when no conversation is open (kept for the first send). */
  setModel(selection: string, reasoning: string | null): Promise<string | null>
  /** Effort choice when no conversation is open. */
  setEffort(profile: string | null): Promise<string | null>
  openPicker(picker: 'model' | 'effort' | 'mcp'): void
  open(view: InspectorView, args?: InspectorState['args']): void
  /** Opens a sub-agent's inspector (its line in the thread is the same agent). */
  openAgent?(agentId: string): void
  /** Attachments of the draft as prompt blocks, or the reason they cannot be sent. */
  attachmentBlocks(): { blocks: PromptBlock[] } | { error: string }
  /** Skills selected inline in the composer draft. */
  draftSkills?: () => string[]
  resume(sessionId: string): Promise<string | null>
  showChanges(): void
  /** Opens the settings on `section` (`/mcp`: the MCP servers). */
  openSettings(section: string): void
  /** Opens a side-question fork in the side panel (`/btw`). */
  openSideQuestion(question: string): void
  attach(kind: AttachKind, path: string): Promise<string | null>
  quit(): Promise<string | null>
}

const DONE: SlashOutcome = { kind: 'done' }
const NO_WATCH: SlashWatch = { kind: 'none' }

function refused(message: string): SlashOutcome {
  return { kind: 'refused', message }
}

function fromError(error: string | null): SlashOutcome {
  return error === null ? DONE : refused(error)
}

/** The `/skill <name>` part of a typed line, as typed: the label of its message. */
function skillLabel(line: string): string | null {
  const match = /^(\S+)\s+(\S+)/.exec(line)
  return match ? `${match[1]} ${match[2]}` : null
}

/** Parses and runs one `/` line. */
export async function runSlashLine(line: string, host: SlashHost): Promise<SlashOutcome> {
  let action: SlashAction
  try {
    action = await host.parse(line)
  } catch (e) {
    return refused(e instanceof Error ? e.message : t('commands.invalidCommand'))
  }
  return action.kind === 'present'
    ? runPresent(action.present, host)
    : runEngine(action.command, host, line.trim())
}

async function runPresent(p: SlashPresent, host: SlashHost): Promise<SlashOutcome> {
  switch (p.view) {
    case 'model_picker':
      host.openPicker('model')
      return DONE
    case 'effort_picker':
      host.openPicker('effort')
      return DONE
    case 'memory':
      host.open('memory', { scope: 'project' })
      return DONE
    case 'memory_global':
      host.open('memory', { scope: 'global' })
      return DONE
    case 'context':
      host.open('context')
      return DONE
    case 'context_details':
      host.open('context', { details: true })
      return DONE
    case 'cost':
      host.open('cost')
      return DONE
    case 'cost_details':
      host.open('cost', { details: true })
      return DONE
    case 'session':
      host.open('session')
      return DONE
    case 'session_picker':
      host.open('sessions')
      return DONE
    case 'resume':
      return fromError(await host.resume(p.session_id))
    case 'diff':
      host.showChanges()
      return DONE
    case 'tools':
      host.open('tools')
      return DONE
    case 'mcp':
      host.openPicker('mcp')
      return DONE
    case 'usage_settings':
      host.openSettings('usage')
      return DONE
    case 'config':
      host.open('config')
      return DONE
    case 'help':
      host.open('help')
      return DONE
    case 'quit':
      return fromError(await host.quit())
    case 'attach': {
      const kind = p.kind === 'file' || p.kind === 'folder' || p.kind === 'image' ? p.kind : null
      if (kind === null) return refused(t('commands.unknownAttachmentType', { kind: p.kind }))
      return fromError(await host.attach(kind, p.path))
    }
    case 'btw':
      host.openSideQuestion(p.question)
      return DONE
    default: {
      const unknown: never = p
      return refused(t('commands.unknownCommand', { unknown: JSON.stringify(unknown) }))
    }
  }
}

/** Sends a command to a known session and reports what the composer must watch. */
async function sendTo(
  host: SlashHost,
  sessionId: string,
  command: Command,
  watch: SlashWatch,
  display: string | null = null,
): Promise<SlashOutcome> {
  const { sentAt, runsBefore } = host.mark(sessionId)
  const error = await host.send(sessionId, command, display)
  if (error !== null) return refused(error)
  return { kind: 'sent', sessionId, sentAt, runsBefore, watch }
}

/**
 * Opens a view, then sends the command that fills it (the answer comes as
 * events). Needs the open conversation: without one, nothing is created.
 */
async function openAndSend(
  host: SlashHost,
  view: InspectorView,
  args: InspectorState['args'],
  command: Command,
): Promise<SlashOutcome> {
  const sid = host.currentSession()
  if (sid === null) return refused(t('common.noOpenConversation'))
  host.open(view, args)
  return sendTo(host, sid, command, NO_WATCH)
}

async function runEngine(command: Command, host: SlashHost, line: string): Promise<SlashOutcome> {
  switch (command.type) {
    case 'set_model': {
      if (!command.model) {
        host.openPicker('model')
        return DONE
      }
      const sid = host.currentSession()
      if (sid === null) {
        return fromError(await host.setModel(command.model, command.reasoning ?? null))
      }
      return sendTo(host, sid, command, NO_WATCH)
    }
    case 'set_reasoning': {
      const sid = host.currentSession()
      if (sid === null) return fromError(await host.setEffort(command.profile))
      return sendTo(host, sid, command, NO_WATCH)
    }
    case 'submit': {
      // Attachments are checked first: a blocked draft must not create a session.
      const parts = host.attachmentBlocks()
      if ('error' in parts) return refused(parts.error)
      const session = await host.ensureSession()
      if ('error' in session) return refused(session.error)
      const extraSkills = host.draftSkills?.() ?? []
      const mergedSkills =
        extraSkills.length > 0
          ? [...new Set([...(command.prompt.skills ?? []), ...extraSkills])]
          : command.prompt.skills
      const skill = mergedSkills?.[0]
      const isBrowser = /^\/browser(?:\s|$)/.test(line)
      const prompt =
        mergedSkills && mergedSkills.length > 0
          ? { ...command.prompt, blocks: [...command.prompt.blocks, ...parts.blocks], skills: mergedSkills }
          : { ...command.prompt, blocks: [...command.prompt.blocks, ...parts.blocks] }
      return sendTo(
        host,
        session.sessionId,
        { type: 'submit', prompt },
        isBrowser ? { kind: 'submit' } : skill ? { kind: 'skill', name: skill } : { kind: 'submit' },
        isBrowser ? line : skill ? skillLabel(line) : null,
      )
    }
    case 'cancel': {
      const sid = host.currentSession()
      if (sid === null) return refused(t('commands.noGenerationRunning'))
      return sendTo(host, sid, command, NO_WATCH)
    }
    case 'compact': {
      const sid = host.currentSession()
      if (sid === null) return refused(t('commands.openAConversationToCompactIts'))
      return sendTo(host, sid, command, { kind: 'compact' })
    }
    case 'clear_context': {
      if (host.currentSession() === null) {
        return refused(t('commands.openAConversationToClearIts'))
      }
      // The view explains the scope and asks for the confirmation; nothing is sent here.
      host.open('clear')
      return DONE
    }
    case 'search':
      return openAndSend(
        host,
        'search',
        { query: command.text, regex: command.regex ?? false },
        command,
      )
    case 'list_agent_profiles':
      return openAndSend(host, 'agents', { query: command.query ?? '' }, command)
    case 'reload_agent_profiles':
      return openAndSend(host, 'agents', {}, command)
    case 'list_skills':
      return openAndSend(host, 'skills', { query: command.query ?? '' }, command)
    case 'reload_skills':
    case 'trust_project_skills':
      return openAndSend(host, 'skills', {}, command)
    case 'agent_control':
      return agentControl(command, host)
    case 'send_to_agent':
    case 'stop_agent':
    case 'kill_agent':
    case 'discard_agent': {
      const sid = host.currentSession()
      if (sid === null) return refused(t('commands.openAConversationToUseThis'))
      return sendTo(host, sid, command, NO_WATCH)
    }
    case 'diff_agent': {
      const sid = host.currentSession()
      if (sid === null) return refused(t('commands.openAConversationToSeeIts'))
      host.open('agent_diff', { agentName: command.name, action: 'diff' })
      return DONE
    }
    case 'apply_agent': {
      const sid = host.currentSession()
      if (sid === null) return refused(t('commands.openAConversationToSeeIts'))
      host.open('agent_diff', { agentName: command.name, action: 'apply' })
      return DONE
    }
    case 'resume':
      return fromError(await host.resume(command.session_id))
    case 'set_permission_policy': {
      const sid = host.currentSession()
      if (sid === null) return refused(t('commands.openAConversationToChooseIts'))
      return sendTo(host, sid, command, NO_WATCH)
    }
    case 'approve':
      return refused(t('commands.approvalRequestsAreHandledInThe'))
    case 'revise':
      return refused(t('commands.aMessageIsEditedFromThe'))
    case 'answer_question':
      return refused(t('commands.aQuestionIsAnsweredFromIts'))
    case 'inject':
    case 'dequeue':
      return refused(t('commands.invalidCommand'))
    default: {
      const unknown: never = command
      return refused(t('commands.unknownCommand', { unknown: JSON.stringify(unknown) }))
    }
  }
}

async function agentControl(
  command: Extract<Command, { type: 'agent_control' }>,
  host: SlashHost,
): Promise<SlashOutcome> {
  const { action } = command
  const sid = host.currentSession()
  if (sid === null) return refused(t('commands.openAConversationToUseThis'))
  if (action === 'jobs' || action === 'stop_job') {
    host.open('jobs', { action, jobId: command.job_id })
  }
  return sendTo(host, sid, command, NO_WATCH)
}
