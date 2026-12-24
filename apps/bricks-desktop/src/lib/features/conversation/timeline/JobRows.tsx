// The background jobs whose result the model just got: one quiet line each, with
// the output folded under it.
import { useState } from 'react'
import * as CodeBlock from '$lib/components/ui/code-block'
import * as Trace from '$lib/components/ui/trace'
import { t, useLanguage } from '$lib/i18n/i18n'
import type { JobsItem } from '$lib/state/conversation'
import type { FinishedJob } from '$lib/state/jobUpdates'

function JobRow({ job }: { job: FinishedJob }) {
  const [open, setOpen] = useState(false)
  const line = (
    <Trace.Line>
      <Trace.Title title={job.label}>
        {t(job.failed ? 'conversation.jobFailed' : 'conversation.jobFinished', { label: job.label })}
      </Trace.Title>
    </Trace.Line>
  )
  if (!job.output) return <div className="flex min-w-0">{line}</div>
  return (
    <Trace.Collapsible open={open} onOpenChange={setOpen}>
      <Trace.CollapsibleTrigger>{line}</Trace.CollapsibleTrigger>
      <Trace.CollapsibleContent>
        <CodeBlock.Root size="sm">
          <CodeBlock.Content wrap className="max-h-64" code={job.output} />
        </CodeBlock.Root>
      </Trace.CollapsibleContent>
    </Trace.Collapsible>
  )
}

export function JobRows({ item }: { item: JobsItem }) {
  useLanguage()
  return (
    <div className="flex min-w-0 flex-col gap-2">
      {item.jobs.map((job) => (
        <JobRow key={job.id} job={job} />
      ))}
    </div>
  )
}

export default JobRows
