import { Fragment, useEffect, useMemo, useRef, useState, type CSSProperties, type MouseEvent, type ReactNode } from 'react'
import { CheckIcon, CornerDownLeftIcon, GlobeIcon, SparklesIcon, TerminalIcon, Undo2Icon } from 'lucide-react'
import '$lib/components/react-bits/MentionDeck.css'
import { CopyIcon, useIconHover, type CopyIconHandle } from '$lib/components/icons'
import { localeTag, t, useLanguage } from '$lib/i18n/i18n'
import { useClock } from '$lib/features/navigation/clock'
import { shortRelativeDate } from '$lib/features/navigation/format'
import FileIcon from '$lib/features/file-icons/FileIcon'
import { Checkbox } from '$lib/components/ui/checkbox'
import { Dialog, DialogContent, DialogTitle } from '$lib/components/ui/dialog'
import * as Attachment from '$lib/components/ui/attachment'
import * as Bubble from '$lib/components/ui/bubble'
import * as Message from '$lib/components/ui/message'
import { TooltipProvider } from '$lib/components/ui/tooltip'
import MessageAction from './MessageAction'
import { app } from '$lib/state/app'
import { browserMessageTask, displayedUserText } from '$lib/features/browser/command-message'
import { openExternalLink } from '$lib/features/browser/openLink'
import { useConversation, type Conversation, type UserItem } from '$lib/state/conversation'
import type { AttachmentInfo } from '$lib/ipc/engine'
import { attachmentPreview, sessionUndoCount } from '$lib/ipc/client'
import { attachmentKind, basename, formatBytes } from '../format'
import { isOpenableUrl, messageParts } from '../links'
import { messageFormat, type MessageInline } from '../markdown/message-format'

export interface UserMessageProps {
  item: UserItem
  conversation?: Conversation | null
}

/** A copy kept by the desktop: `<id>-<name>` in the conversation's folder. */
const COPY = /^([0-9a-f]{32})-(.+)$/

function copyId(a: AttachmentInfo): string | null {
  return a.attachment_id ?? COPY.exec(basename(a.path))?.[1] ?? null
}

function shownName(a: AttachmentInfo): string {
  const name = basename(a.path)
  return COPY.exec(name)?.[2] ?? name
}

export function UserMessage({ item, conversation = null }: UserMessageProps) {
  useLanguage()
  const now = useClock()
  const liveConversation =
    conversation && typeof conversation.subscribe === 'function' ? conversation : null
  const subscribedRunning = useConversation(liveConversation, (c) => c.running)
  const subscribedReadOnly = useConversation(liveConversation, (c) => c.readOnly)

  const running = liveConversation ? (subscribedRunning ?? false) : (conversation?.running ?? false)
  const readOnly = liveConversation
    ? (subscribedReadOnly ?? false)
    : (conversation?.readOnly ?? false)

  // Previews of the images, read from the conversation's copies.
  const [previews, setPreviews] = useState<Record<string, string>>({})
  const copyHover = useIconHover<CopyIconHandle>()
  const requestedRef = useRef(new Set<string>())
  const sessionId = conversation?.sessionId

  useEffect(() => {
    if (!sessionId) return
    let cancelled = false
    for (const a of item.attachments) {
      const id = a.kind === 'image' ? copyId(a) : null
      const cacheKey = id ? `${sessionId}:${id}` : null
      if (!id || !cacheKey || requestedRef.current.has(cacheKey)) continue
      requestedRef.current.add(cacheKey)
      attachmentPreview('session', sessionId, id)
        .then((p) => {
          const url = p.data_url
          if (!cancelled && url) {
            setPreviews((prev) => (prev[id] ? prev : { ...prev, [id]: url }))
          }
        })
        .catch(() => {
          requestedRef.current.delete(cacheKey)
        })
    }
    return () => {
      cancelled = true
    }
  }, [sessionId, item.attachments])

  const skillsListing = useConversation(liveConversation, (c) => c.skillsListing)
  const browserTask = browserMessageTask(item.text, item.commandLabel)
  const skillLead = useMemo(() => {
    if (browserTask !== null || item.commandLabel) return null
    const entries = skillsListing?.listing.entries ?? conversation?.skillsListing?.listing.entries ?? []
    if (entries.length === 0) return null
    const trimmed = item.text.trimStart()
    const match = trimmed.match(/^([a-z0-9][a-z0-9._-]*)(?=\s|$)/i)
    if (!match) return null
    const candidate = match[1]
    const exists = entries.some((entry) => entry.name === candidate)
    if (!exists) return null
    const rest = trimmed.slice(candidate.length).trimStart()
    return { name: candidate, rest }
  }, [browserTask, item.commandLabel, item.text, skillsListing, conversation])
  const bodyText = browserTask ?? (skillLead ? skillLead.rest : item.text)
  const lines = useMemo(() => messageFormat(bodyText), [bodyText])
  /** Error of the last link that could not be opened; cleared by the next successful open. */
  const [linkError, setLinkError] = useState<string | null>(null)

  // « Copier »: the message's own text.
  const [copied, setCopied] = useState(false)
  const [copyError, setCopyError] = useState<string | null>(null)
  const copyTimerRef = useRef<ReturnType<typeof setTimeout> | undefined>(undefined)
  useEffect(() => () => clearTimeout(copyTimerRef.current), [])

  async function copy() {
    try {
      await navigator.clipboard.writeText(displayedUserText(item))
      setCopyError(null)
      setCopied(true)
      clearTimeout(copyTimerRef.current)
      copyTimerRef.current = setTimeout(() => setCopied(false), 2000)
    } catch (e) {
      setCopied(false)
      setCopyError(e instanceof Error ? e.message : String(e))
    }
  }

  // « Undo / edit »: opens the Confirm Undo dialog, then drops the raw message into the composer.
  const [undoOpen, setUndoOpen] = useState(false)
  const [undoError, setUndoError] = useState<string | null>(null)
  const [rewinding, setRewinding] = useState(false)
  const [undoCount, setUndoCount] = useState(0)
  const [revertFiles, setRevertFiles] = useState(true)
  const editButtonRef = useRef<HTMLButtonElement | null>(null)

  useEffect(() => {
    if (!undoOpen) return
    setRevertFiles(true)
    const runId = item.runId
    if (!sessionId || !runId) {
      setUndoCount(0)
      return
    }
    let cancelled = false
    setUndoCount(0)
    sessionUndoCount(sessionId, runId)
      .then((count) => {
        if (!cancelled) setUndoCount(count > 0 ? count : 0)
      })
      .catch(() => {
        if (!cancelled) setUndoCount(0)
      })
    return () => {
      cancelled = true
    }
  }, [undoOpen, sessionId, item.runId])

  function startEdit() {
    setUndoError(null)
    setUndoOpen(true)
  }

  async function confirmUndoToComposer() {
    if (!conversation || running || rewinding) return
    const rawText = displayedUserText(item)
    const shouldRestore = Boolean(item.runId && undoCount > 0 && revertFiles)
    setRewinding(true)
    const ok = await conversation.rewindToDraft(item, rawText, shouldRestore)
    setRewinding(false)
    if (!ok) {
      setUndoError(t('app.thisMessageCantBeEditedReopen'))
      return
    }
    setUndoOpen(false)
    window.dispatchEvent(new CustomEvent('bricks:focus-composer'))
  }

  function openLink(event: MouseEvent<HTMLAnchorElement>, href: string) {
    // Never let the webview navigate: follow the user's configured link target.
    event.preventDefault()
    if (!isOpenableUrl(href)) return
    openExternalLink(href).then(
      () => setLinkError(null),
      (error: unknown) => setLinkError(error instanceof Error ? error.message : String(error)),
    )
  }

  function renderLink(href: string, label: ReactNode) {
    return (
      <a
        href={href}
        rel="noopener noreferrer nofollow"
        title={href}
        className="rounded-sm text-brand underline underline-offset-2 hover:opacity-80 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
        onClick={(event) => openLink(event, href)}
        onAuxClick={(event) => event.preventDefault()}
      >
        {label}
      </a>
    )
  }

  function renderInline(parts: readonly MessageInline[], insideLink = false): ReactNode {
    return parts.map((part, index) => {
      if (part.kind === 'literal' || part.kind === 'escaped' || (part.kind === 'text' && insideLink)) return part.text
      if (part.kind === 'text') {
        return (
          <Fragment key={index}>
            {messageParts(part.text).map((chunk, chunkIndex) => chunk.kind === 'link'
              ? <Fragment key={chunkIndex}>{renderLink(chunk.href, chunk.text)}</Fragment>
              : chunk.text)}
          </Fragment>
        )
      }
      if (part.kind === 'link') {
        return <Fragment key={index}>{renderLink(part.href, renderInline(part.children, true))}</Fragment>
      }
      if (!('children' in part)) return part.text
      const Style = part.kind
      return <Style key={index}>{renderInline(part.children, insideLink)}</Style>
    })
  }

  function renderBody() {
    const body: ReactNode[] = []
    for (let index = 0; index < lines.length; index += 1) {
      const { kind, prefix, parts } = lines[index]
      if (kind === 'text') {
        if (index > 0 && lines[index - 1].kind === 'text') body.push('\n')
        body.push(<Fragment key={index}>{renderInline(parts)}</Fragment>)
      } else if (kind === 'ul' || kind === 'ol') {
        const items = [<li key={index}>{renderInline(parts)}</li>]
        const first = index
        while (lines[index + 1]?.kind === kind) {
          index += 1
          items.push(<li key={index}>{renderInline(lines[index].parts)}</li>)
        }
        body.push(kind === 'ul'
          ? <ul key={first} className="list-disc ps-5">{items}</ul>
          : <ol key={first} className="list-decimal ps-5" start={Number.parseInt(prefix, 10)}>{items}</ol>)
      } else {
        const Heading = kind
        const size = kind === 'h1' ? 'text-lg' : kind === 'h2' ? 'text-base' : 'text-sm'
        body.push(<Heading key={index} className={`${size} font-semibold`}>{renderInline(parts)}</Heading>)
      }
    }
    return body
  }

  return (
    <div className="flex flex-col items-end gap-1.5">
      {bodyText || browserTask !== null || skillLead !== null ? (
        <>
          <Message.Root align="end">
            <Message.Content className="gap-1">
              <Bubble.Root align="end" variant="muted" className="max-w-[85%]">
                <Bubble.Content dir="auto" className="text-start whitespace-pre-wrap">
                  {browserTask !== null ? (
                    <>
                      <span
                        className="me-1.5 inline-flex h-[22px] max-w-full items-center gap-1.5 rounded-md bg-background/80 px-1.5 align-middle text-xs font-medium text-foreground shadow-2xs ring-1 ring-border/70"
                        dir="ltr"
                      >
                        <span
                          className="mention-deck__badge"
                          aria-hidden="true"
                          style={{ width: 15, height: 15, borderRadius: 4, '--md-tint': '#92e0c8' } as CSSProperties}
                        >
                          <GlobeIcon className="size-2.5" aria-hidden="true" />
                        </span>
                        browser
                      </span>
                      {browserTask && ' '}
                    </>
                  ) : skillLead ? (
                    <>
                      <span
                        className="me-1.5 inline-flex h-[22px] max-w-full items-center gap-1.5 rounded-md bg-background/80 px-1.5 align-middle text-xs font-medium text-foreground shadow-2xs ring-1 ring-border/70"
                        dir="ltr"
                      >
                        <span
                          className="mention-deck__badge"
                          aria-hidden="true"
                          style={{ width: 15, height: 15, borderRadius: 4, '--md-tint': '#bea4ff' } as CSSProperties}
                        >
                          <SparklesIcon className="size-2.5" aria-hidden="true" />
                        </span>
                        {skillLead.name}
                      </span>
                      {skillLead.rest && ' '}
                    </>
                  ) : item.commandLabel && (
                    <span
                      className="me-1.5 inline-flex h-[22px] max-w-full items-center gap-1.5 rounded-md bg-background/80 px-1.5 align-middle font-mono text-xs font-medium text-foreground shadow-2xs ring-1 ring-border/70"
                      dir="ltr"
                    >
                      <span
                        className="mention-deck__badge"
                        aria-hidden="true"
                        style={{ width: 15, height: 15, borderRadius: 4, '--md-tint': '#91bfff' } as CSSProperties}
                      >
                        <TerminalIcon className="size-2.5" aria-hidden="true" />
                      </span>
                      {item.commandLabel}
                    </span>
                  )}
                  {renderBody()}
                </Bubble.Content>
              </Bubble.Root>
              {/* Present at rest (no shift when they show), visible on hover, focus or touch. */}
              <TooltipProvider delayDuration={400}>
                <Message.Footer className="gap-0.5 px-0 opacity-0 transition-opacity group-hover/message:opacity-100 group-focus-within/message:opacity-100 [@media(hover:none)]:opacity-100">
                  {typeof item.at === 'number' && Number.isFinite(item.at) && (
                    <time
                      dateTime={new Date(item.at).toISOString()}
                      title={new Date(item.at).toLocaleString(localeTag())}
                      className="mr-1 text-caption tabular-nums text-muted-foreground"
                    >
                      {shortRelativeDate(item.at, now)}
                    </time>
                  )}
                  {/* A message sent by a typed command (`/skill …`) or mid-run steering cannot be revised live. */}
                  {conversation && !readOnly && browserTask === null && !item.commandLabel && !item.steered && (
                    <MessageAction
                      ref={editButtonRef}
                      label={t('conversation.editTheMessage')}
                      disabled={running}
                      onclick={startEdit}
                    >
                      <Undo2Icon aria-hidden="true" />
                    </MessageAction>
                  )}
                  <MessageAction
                    label={t('conversation.copyTheMessage')}
                    onclick={() => void copy()}
                    onMouseEnter={copyHover.onMouseEnter}
                    onMouseLeave={copyHover.onMouseLeave}
                  >
                    {copied ? (
                      <CheckIcon aria-hidden="true" />
                    ) : (
                      <CopyIcon ref={copyHover.ref} aria-hidden="true" />
                    )}
                  </MessageAction>
                </Message.Footer>
              </TooltipProvider>
            </Message.Content>
          </Message.Root>
          {copyError && (
            <p className="max-w-[85%] text-xs break-words text-destructive" role="alert">
              {t('conversation.couldNotCopy', { copyError })}
            </p>
          )}
          {linkError && (
            <p className="max-w-[85%] text-xs break-words text-destructive" role="alert">
              {t('conversation.theLinkCouldNotBeOpened', { linkError })}
            </p>
          )}
        </>
      ) : null}

      {item.attachments.length > 0 && (
        <ul
          className="flex max-w-[85%] flex-wrap items-end justify-end gap-2"
          aria-label={t('common.attachments')}
        >
          {item.attachments.map((attachment, i) => {
            const name = shownName(attachment)
            const id = copyId(attachment)
            const preview = id ? previews[id] : undefined
            const details = [
              formatBytes(attachment.bytes) || attachmentKind(attachment.kind, name),
              attachment.note,
            ]
              .filter(Boolean)
              .join(' · ')

            return (
              <li key={`${i}:${attachment.path}`} className="min-w-0">
                <Attachment.Root
                  size="sm"
                  orientation={preview ? 'vertical' : 'horizontal'}
                  className={preview ? undefined : 'max-w-64 min-w-0'}
                  title={name}
                >
                  {preview ? (
                    <Attachment.Media variant="image">
                      <img src={preview} alt="" />
                    </Attachment.Media>
                  ) : (
                    <Attachment.Media>
                      <FileIcon
                        path={name}
                        kind={attachment.kind === 'folder' ? 'folder' : 'file'}
                      />
                    </Attachment.Media>
                  )}
                  <Attachment.Content>
                    <Attachment.Title>{name}</Attachment.Title>
                    {details && <Attachment.Description>{details}</Attachment.Description>}
                  </Attachment.Content>
                </Attachment.Root>
              </li>
            )
          })}
        </ul>
      )}
      <Dialog open={undoOpen} onOpenChange={setUndoOpen}>
        <DialogContent
          className="w-[calc(100vw-2rem)] max-w-[400px] gap-0 rounded-[22px] border border-border/70 bg-card p-5 shadow-float sm:max-w-[400px] sm:rounded-[22px]"
          onKeyDown={(event) => {
            const target = event.target as HTMLElement | null
            if (target?.closest('button, input, [role="checkbox"]')) return
            if (event.key === 'Enter' && !event.shiftKey && !event.nativeEvent.isComposing) {
              event.preventDefault()
              void confirmUndoToComposer()
            }
          }}
        >
          <DialogTitle className="pr-6 text-[15px] font-semibold tracking-tight text-foreground">
            {t('conversation.confirmUndoTitle')}
          </DialogTitle>
          {undoCount > 0 && (
            <label className="mt-4 flex cursor-pointer items-center gap-2.5 text-[13.5px] leading-snug text-foreground select-none">
              <Checkbox
                checked={revertFiles}
                onCheckedChange={(checked) => setRevertFiles(checked === true)}
              />
              <span>{t('conversation.confirmUndoRevertFiles')}</span>
            </label>
          )}
          {undoError && (
            <p role="alert" className="mt-2.5 text-xs break-words text-destructive">
              {undoError}
            </p>
          )}
          <div className="mt-5 flex items-center justify-end gap-2">
            <button
              type="button"
              className="inline-flex h-8 cursor-pointer items-center justify-center rounded-full px-3 text-[13px] font-medium text-muted-foreground transition-colors hover:bg-muted hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
              onClick={() => setUndoOpen(false)}
            >
              {t('common.cancel')}
            </button>
            <button
              type="button"
              disabled={rewinding}
              className="inline-flex h-8 cursor-pointer items-center justify-center gap-1.5 rounded-full bg-foreground px-4 text-[13px] font-medium text-background transition-all hover:opacity-90 active:scale-[0.97] disabled:opacity-60 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
              onClick={() => void confirmUndoToComposer()}
            >
              {t('conversation.confirmUndoConfirm')}
              <CornerDownLeftIcon className="size-3.5" aria-hidden="true" />
            </button>
          </div>
        </DialogContent>
      </Dialog>
    </div>
  )
}

export default UserMessage
