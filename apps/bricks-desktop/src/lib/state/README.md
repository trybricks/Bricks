# Global state (owner: orchestrator)

- `app` (`app.ts`): `info`, `models` (catalog), `prefs` + `setPrefs(patch)`, `projects`,
  `sessions` (of the current project), `currentProject`, `current` (the shown `Conversation`),
  `rightView`, `lastError`. Actions: `openCreateProject()` / `createProject()`, `selectProject`,
  `removeProject`, `renameProject`, `newConversation()` (local project draft, no session, bumps
  `composerFocus`), `startConversation(model?, reasoning?)` (the single session creation, shared by
  concurrent callers), `draftFor` / `clearProjectDraft` / `draftModel` / `setDraftModel`, `openSession(id)`,
  `renameSession`, `deleteSession` (caller confirms first), `closeSession`, `search(query, all?)`,
  `command(sessionId, Command, display?)` → `null` or the refusal message (`display`: typed command label of a submit). `onChangeRecorded(listener)`.
- `Conversation` (`conversation.ts`), one per open session, fed even when not shown:
  `items` (timeline: `user`, `assistant` {text, thinking, streaming}, `tool`, `approval`, `edit`,
  `notice`, `run_end`), `runs` (RunInfo: startedAt/finishedAt from engine timestamps, outcome,
  finalText, `files` = summed edit operations per path, `commands` = shell evidence), `agents`
  (spawn info with requested/applied model & reasoning, state, lastOutcome, hasUnappliedChanges, tools, result),
  `approvals` (pending), `skillsTrust`, `running`/`runningRunId`, `model`/`reasoning`/
  `effectiveReasoning`, `context` + `contextStale`, `draft` (composer text and
  attachments, kept per conversation), `lastRejection`.
- Engine types: `$lib/ipc/engine`. IPC: `$lib/ipc/client`.
