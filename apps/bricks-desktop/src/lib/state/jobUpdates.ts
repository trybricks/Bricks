// The finished background jobs named by a `<background_job_update>`, the text the
// model reads. One reader for the live event and for the stored history. Pure:
// unit-tested (tests/unit/job-updates.test.ts).

export interface FinishedJob {
  id: string
  label: string
  failed: boolean
  /** What the model read of it, without the status line above it. */
  output: string
}

const OPENING = '<background_job_update>\n'
const CLOSING = '\n</background_job_update>'

/** `- job_0123456789ab [failed (exit 2)] (10420 ms) `label` (logs: …)`, or a check-in. */
const ENTRY =
  /^- (job_[0-9a-f]{12}) (?:still running .*|\[(completed|failed)(?: \([^)]*\))?\] \(\d+ ms\) `(.*)`(?: \(logs: .*\))?)$/gm

/** An output without the title of a lone stream. */
export function plainOutput(output: string): string {
  const titles = output.match(/^--- \w+ ---$/gm)
  return (titles?.length === 1 ? output.replace(/^--- std(?:out|err) ---\n/, '') : output).trim()
}

export function finishedJobs(text: string): FinishedJob[] {
  if (!text.startsWith(OPENING)) return []
  const body = text.slice(OPENING.length, text.endsWith(CLOSING) ? -CLOSING.length : undefined)
  const entries = [...body.matchAll(ENTRY)]
  return entries.flatMap((entry, i) => {
    const [line, id, state, label] = entry
    if (!state) return []
    const report = body.slice(entry.index + line.length, entries[i + 1]?.index).trim()
    return {
      id,
      label,
      failed: state === 'failed',
      // Its first line is the status, which the row says.
      output: plainOutput(report.replace(/^[^\n]*\n?/, '')),
    }
  })
}
