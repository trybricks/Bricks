const COMMAND = '/browser'
const BROWSER_LABEL = /^\/browser(?=\s|$)/
const WITHOUT_TASK = "Use the `Browser` tool to operate Bricks' integrated browser. No specific URL or web task was given yet, so briefly state that you are ready and ask the user what URL or web action they want."
const WITH_TASK = 'Use the `Browser` tool directly to carry out this exact web task and reply concisely:\n\n'

/** Separate the user task from the engine prompt, including previously stored runs. */
export function browserMessageTask(text: string, label?: string): string | null {
  const isBrowserLabel = label !== undefined && BROWSER_LABEL.test(label)
  if (label !== undefined && !isBrowserLabel) return null
  if (text === WITHOUT_TASK) return ''
  if (text.startsWith(WITH_TASK)) return text.slice(WITH_TASK.length)
  return isBrowserLabel ? label.slice(COMMAND.length).trimStart() : null
}

/** The original user-facing command and task, without its engine directive. */
export function displayedUserText(item: { text: string; commandLabel?: string }): string {
  const task = browserMessageTask(item.text, item.commandLabel)
  if (task === null) return item.text
  return task ? `${COMMAND} ${task}` : COMMAND
}
