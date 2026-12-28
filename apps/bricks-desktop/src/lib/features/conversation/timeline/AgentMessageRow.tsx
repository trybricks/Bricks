// A sub-agent report or Messagent message delivered to the model: one quiet
// line (`Message from <sender>`), with the text folded under it.
import { useState } from 'react'
import * as CodeBlock from '$lib/components/ui/code-block'
import * as Trace from '$lib/components/ui/trace'
import { t, useLanguage } from '$lib/i18n/i18n'
import type { AgentMessageItem } from '$lib/state/conversation'

export function AgentMessageRow({ item }: { item: AgentMessageItem }) {
  useLanguage()
  const [open, setOpen] = useState(false)
  const line = (
    <Trace.Line>
      <Trace.Title title={item.sender}>
        {t('conversation.messageFrom', { sender: item.sender })}
      </Trace.Title>
    </Trace.Line>
  )
  if (!item.text.trim()) return <div className="flex min-w-0">{line}</div>
  return (
    <Trace.Collapsible open={open} onOpenChange={setOpen}>
      <Trace.CollapsibleTrigger>{line}</Trace.CollapsibleTrigger>
      <Trace.CollapsibleContent>
        <CodeBlock.Root size="sm" className="rounded-xl border-border bg-card">
          <CodeBlock.Content wrap className="max-h-64 bg-card px-3 py-2.5 text-foreground" code={item.text} />
        </CodeBlock.Root>
      </Trace.CollapsibleContent>
    </Trace.Collapsible>
  )
}

export default AgentMessageRow
