// Sub-agent reports and Messagent messages delivered as `<agent_message>` system
// notes. One reader for the live event and for the stored history. Pure:
// unit-tested (tests/unit/agent-messages.test.ts).

export interface AgentMessageNote {
  sender: string
  recipients: string[]
  text: string
  report: boolean
}

const OPENING = /^<agent_message from="([^"]*)" to="([^"]*)" report="(true|false)">\n/
const CLOSING = '\n</agent_message>'

export function parseAgentMessage(raw: string): AgentMessageNote | null {
  const match = OPENING.exec(raw)
  if (!match || !raw.endsWith(CLOSING)) return null
  const [, sender, toRaw, reportRaw] = match
  const recipients = toRaw ? toRaw.split(', ').filter(Boolean) : []
  const text = raw.slice(match[0].length, -CLOSING.length)
  return {
    sender,
    recipients,
    text,
    report: reportRaw === 'true',
  }
}
