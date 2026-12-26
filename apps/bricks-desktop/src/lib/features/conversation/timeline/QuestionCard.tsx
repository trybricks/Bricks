// A question batch of `Ask`: styled to match the AgentGate approval card.
// Shows one question at a time with compact prev/next arrows (`← 1/N →`),
// auto-advances when picking a preset option on multi-question prompts, and
// sends all answers together on the final step (`Envoyer`, ⌘↩).
// With a timer, the time left comes from the engine's deadline.
import { useEffect, useId, useRef, useState, type CSSProperties, type KeyboardEvent } from 'react'
import { ChevronLeftIcon, ChevronRightIcon, MessageCircleQuestionIcon } from 'lucide-react'
import { t, useLanguage } from '$lib/i18n/i18n'
import * as Trace from '$lib/components/ui/trace'
import { Input } from '$lib/components/ui/input'
import type { QuestionAnswer, QuestionRequest, SingleAnswer } from '$lib/ipc/engine'
import type { Conversation } from '$lib/state/conversation'
import { app } from '$lib/state/app'
import { useClock } from '$lib/features/navigation/clock'
import { cn } from '$lib/utils'
import '$lib/components/react-bits/AgentGate.css'

const AUTO_ADVANCE_DELAY_MS = 180

export interface QuestionCardProps {
  question: QuestionRequest
  conversation: Conversation
}

export function QuestionCard({ question, conversation }: QuestionCardProps) {
  useLanguage()
  const uid = useId()
  const items = question.questions
  const isMulti = items.length > 1
  const lastIndex = Math.max(0, items.length - 1)

  const [stepState, setStepState] = useState<{ questionId: string; index: number }>({
    questionId: question.question_id,
    index: 0,
  })
  const rawStep = stepState.questionId === question.question_id ? stepState.index : 0
  const currentIndex = Math.min(rawStep, lastIndex)
  const isLast = currentIndex === lastIndex

  /** Per-question picked choice index (defaulting to each item's `recommended`). */
  const [picked, setPicked] = useState<{
    questionId: string
    indices: Record<number, number>
  }>({ questionId: question.question_id, indices: {} })

  const [otherDrafts, setOtherDrafts] = useState<{
    questionId: string
    texts: Record<number, string>
  }>({ questionId: question.question_id, texts: {} })

  const [sending, setSending] = useState(false)
  const [refusal, setRefusal] = useState<string | null>(null)
  const advanceTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)

  const clearAdvanceTimer = () => {
    if (advanceTimerRef.current !== null) {
      clearTimeout(advanceTimerRef.current)
      advanceTimerRef.current = null
    }
  }

  useEffect(() => clearAdvanceTimer, [])

  const goTo = (index: number) => {
    clearAdvanceTimer()
    const clamped = Math.max(0, Math.min(lastIndex, index))
    setStepState({ questionId: question.question_id, index: clamped })
  }

  const scheduleAdvance = (fromIndex: number) => {
    clearAdvanceTimer()
    if (fromIndex >= lastIndex) return
    advanceTimerRef.current = setTimeout(() => {
      advanceTimerRef.current = null
      setStepState({ questionId: question.question_id, index: fromIndex + 1 })
    }, AUTO_ADVANCE_DELAY_MS)
  }

  const selectedFor = (qIndex: number): number | null => {
    if (picked.questionId === question.question_id && qIndex in picked.indices) {
      return picked.indices[qIndex]
    }
    return items[qIndex]?.recommended ?? null
  }

  const otherFor = (qIndex: number): string => {
    if (otherDrafts.questionId === question.question_id && qIndex in otherDrafts.texts) {
      return otherDrafts.texts[qIndex]
    }
    return ''
  }

  const isQuestionValid = (qIndex: number): boolean => {
    const item = items[qIndex]
    if (!item) return false
    const sel = selectedFor(qIndex)
    if (sel === null) return false
    return sel !== item.options.length || otherFor(qIndex).trim() !== ''
  }

  const pick = (qIndex: number, choiceIndex: number) => {
    const item = items[qIndex]
    setPicked((prev) => ({
      questionId: question.question_id,
      indices: {
        ...(prev.questionId === question.question_id ? prev.indices : {}),
        [qIndex]: choiceIndex,
      },
    }))
    if (item && choiceIndex !== item.options.length) {
      scheduleAdvance(qIndex)
    } else {
      clearAdvanceTimer()
    }
  }

  const setOtherText = (qIndex: number, text: string) => {
    setOtherDrafts((prev) => ({
      questionId: question.question_id,
      texts: {
        ...(prev.questionId === question.question_id ? prev.texts : {}),
        [qIndex]: text,
      },
    }))
  }

  const now = useClock(1000)
  /** Whole seconds left, `null` without a timer. */
  const left =
    question.deadline_at === undefined
      ? null
      : Math.max(0, Math.ceil((question.deadline_at - now) / 1000))
  const leftText =
    left === null ? '' : `${Math.floor(left / 60)}:${String(left % 60).padStart(2, '0')}`

  const canAdvance = isQuestionValid(currentIndex)
  const canSend =
    !sending && items.length > 0 && items.every((_, qIndex) => isQuestionValid(qIndex))

  async function answer(a: QuestionAnswer) {
    if (sending) return
    clearAdvanceTimer()
    setSending(true)
    const err = await app.answerQuestion(conversation, question.question_id, a)
    setRefusal(err)
    // Accepted: the line stays until the engine closes the question.
    if (err) setSending(false)
  }

  function send() {
    if (!canSend) return
    const answers: SingleAnswer[] = items.map((item, qIndex) => {
      const sel = selectedFor(qIndex)
      if (sel === item.options.length) {
        return { kind: 'other', text: otherFor(qIndex).trim() }
      }
      return { kind: 'choice', choice: sel ?? 0 }
    })
    void answer({ answers })
  }

  function onKeyDown(event: KeyboardEvent<HTMLElement>) {
    if (event.key === 'Enter' && (event.metaKey || event.ctrlKey) && !event.nativeEvent.isComposing) {
      event.preventDefault()
      if (canSend) send()
      else if (!isLast && canAdvance) goTo(currentIndex + 1)
    }
  }

  function onOtherKeyDown(event: KeyboardEvent<HTMLInputElement>) {
    if (
      event.key === 'Enter' &&
      !event.metaKey &&
      !event.ctrlKey &&
      !event.nativeEvent.isComposing &&
      !isLast &&
      canAdvance
    ) {
      event.preventDefault()
      goTo(currentIndex + 1)
    }
  }

  if (sending) {
    return (
      <Trace.Root>
        <Trace.Line status="running" role="status">
          <Trace.Icon>
            <MessageCircleQuestionIcon />
          </Trace.Icon>
          <Trace.Title>{t('conversation.answerSent')}</Trace.Title>
        </Trace.Line>
      </Trace.Root>
    )
  }

  const currentItem = items[currentIndex]
  if (!currentItem) return null

  const otherIndex = currentItem.options.length
  const selected = selectedFor(currentIndex)
  const other = otherFor(currentIndex)
  const options = [...currentItem.options, { label: t('common.other'), description: undefined }]

  return (
    <section
      aria-labelledby={`${uid}-q`}
      className="agent-gate w-full"
      style={
        {
          '--ag-bg': 'var(--card)',
          '--ag-ink': 'var(--foreground)',
          '--ag-radius': '22px',
          maxWidth: '460px',
        } as CSSProperties
      }
      onKeyDown={onKeyDown}
    >
      <div className="agent-gate__header">
        <span
          className="flex size-11 shrink-0 items-center justify-center rounded-xl border border-border bg-background text-foreground shadow-xs"
          aria-hidden="true"
        >
          <MessageCircleQuestionIcon className="size-5" aria-hidden="true" />
        </span>
        <div className="agent-gate__copy">
          <div className="flex items-start justify-between gap-2">
            <h2 id={`${uid}-q`} className="agent-gate__title">
              {currentItem.question}
            </h2>
            {left !== null && (
              <span
                className={cn(
                  'shrink-0 font-mono text-xs tabular-nums',
                  left < 10 ? 'text-destructive' : left < 30 ? 'text-warning' : 'text-muted-foreground',
                )}
                aria-label={t('conversation.timeLeft', { leftText })}
              >
                {leftText}
              </span>
            )}
          </div>
          <div className="mt-0.5 flex items-center justify-between gap-2">
            <p className="agent-gate__description m-0">{t('conversation.needsYourInput')}</p>
            {isMulti && (
              <div className="inline-flex shrink-0 items-center gap-0.5 text-[11px] font-mono tabular-nums text-muted-foreground">
                <button
                  type="button"
                  aria-label={t('common.previous')}
                  disabled={currentIndex === 0}
                  onClick={() => goTo(currentIndex - 1)}
                  className="flex size-4 items-center justify-center rounded text-foreground hover:bg-muted disabled:cursor-not-allowed disabled:opacity-35"
                >
                  <ChevronLeftIcon className="size-3" aria-hidden="true" />
                </button>
                <span className="px-0.5 text-foreground">
                  {currentIndex + 1}/{items.length}
                </span>
                <button
                  type="button"
                  aria-label={t('common.next')}
                  disabled={isLast}
                  onClick={() => goTo(currentIndex + 1)}
                  className="flex size-4 items-center justify-center rounded text-foreground hover:bg-muted disabled:cursor-not-allowed disabled:opacity-35"
                >
                  <ChevronRightIcon className="size-3" aria-hidden="true" />
                </button>
              </div>
            )}
          </div>
        </div>
      </div>

      <fieldset
        key={currentIndex}
        className="m-0 flex flex-col gap-1 border-0 p-1"
        style={{
          borderRadius: 'var(--ag-inner)',
          background: 'var(--muted, light-dark(#e9e9eb, #0e0e10))',
        }}
      >
        <legend className="sr-only">{currentItem.question}</legend>
        {options.map((option, index) => {
          const isSelected = selected === index
          return (
            <label
              key={index}
              className={cn(
                'flex cursor-pointer items-start gap-2.5 px-3 py-2 text-sm transition-colors',
                isSelected
                  ? 'bg-background text-foreground shadow-xs'
                  : 'text-muted-foreground hover:text-foreground',
              )}
              style={{ borderRadius: 'max(3px, calc(var(--ag-inner) - 4px))' }}
            >
              <input
                type="radio"
                name={`${uid}-choice-${currentIndex}`}
                value={index}
                className="mt-0.5 size-3.5 shrink-0 accent-foreground"
                checked={isSelected}
                onChange={() => pick(currentIndex, index)}
                onClick={() => {
                  // Clicking an already-preselected recommended option also advances.
                  if (isSelected && index !== otherIndex && isMulti) {
                    scheduleAdvance(currentIndex)
                  }
                }}
              />
              <span className="flex min-w-0 flex-col gap-0.5">
                <span className="text-[13px] leading-5 font-medium break-words">
                  {option.label}
                  {index === currentItem.recommended && (
                    <span className="ml-1.5 text-xs font-normal text-muted-foreground">
                      {t('conversation.recommended')}
                    </span>
                  )}
                </span>
                {option.description && (
                  <span className="text-xs leading-4 break-words text-muted-foreground">
                    {option.description}
                  </span>
                )}
              </span>
            </label>
          )
        })}
        {selected === otherIndex && (
          <div className="px-2 pt-0.5 pb-1.5">
            <Input
              value={other}
              onChange={(e) => setOtherText(currentIndex, e.target.value)}
              onKeyDown={onOtherKeyDown}
              aria-label={t('conversation.yourAnswer')}
              placeholder={t('conversation.yourAnswer')}
              className="h-8 rounded-lg bg-background text-[13px]"
            />
          </div>
        )}
      </fieldset>

      {refusal && (
        <p className="px-2 pt-2 text-xs break-words text-destructive" role="alert">
          {refusal}
        </p>
      )}

      <div className="pt-1.5">
        {isLast ? (
          <button
            type="button"
            disabled={!canSend}
            className="agent-gate__tap agent-gate__allow w-full"
            onClick={send}
          >
            {t('common.send')}
          </button>
        ) : (
          <button
            type="button"
            disabled={!canAdvance}
            className="agent-gate__tap agent-gate__allow w-full"
            onClick={() => goTo(currentIndex + 1)}
          >
            {t('common.next')}
            <ChevronRightIcon className="size-4" aria-hidden="true" />
          </button>
        )}
      </div>
    </section>
  )
}

export default QuestionCard
