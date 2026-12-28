// Engine protocol types, mirroring `bricks_agent::control::protocol`
// (schema 13, see docs/cli.md). These are the JSON shapes the engine
// serializes; the desktop bridge forwards them unchanged.
// Owner: orchestrator. Keep in sync with protocol.rs.

export const SCHEMA_VERSION = 13

export type PlanStatus = 'pending' | 'in_progress' | 'completed' | 'skipped' | 'failed'

export interface PlanStep {
  content: string
  status: PlanStatus
}

/** The session's plan (TodoWrite), `bricks_tools::todo_write::PlanState`.
 *  `revision` orders states: 0 before any update, an empty plan keeps its
 *  revision. */
export interface PlanState {
  version: number
  revision: number
  todos: PlanStep[]
  /** Unix milliseconds of the last update (0: never updated). */
  updated_at: number
}

export type RunOutcome = 'succeeded' | 'incomplete' | 'failed' | 'cancelled'
export type FailureKind = 'approval_required' | 'error'
/** An answer covers the one call it was given for. */
export type Decision = 'allow' | 'deny'
export type DecidedBy = 'user' | 'non_interactive' | 'cancelled'
/** What a rule says: runs, refused, or a person says Yes or No. */
export type RuleEffect = 'can' | 'cannot' | 'request'
export type PermissionMode = 'ask' | 'run' | 'choose'
export type ToolGroup = 'read' | 'write' | 'execute' | 'web'
export type CompressionLevel = 'off' | 'minimal' | 'aggressive'

/** The rules of the Choose mode: an effect per group, and per tool (names in lowercase). */
export interface ChooseRules extends Record<ToolGroup, RuleEffect> {
  tools: Record<string, RuleEffect>
}

/** A session's permission policy. Unchosen, it behaves as Ask. */
export interface SessionPolicy {
  mode: PermissionMode
  rules: ChooseRules
  chosen: boolean
}
export type ChangeKind = 'create' | 'modify' | 'delete'
export type Provenance = 'measured' | 'counted' | 'mixed' | 'estimated'
export type InstanceState = 'running' | 'idle' | 'killed'
export type LastOutcome = 'completed' | 'incomplete' | 'failed' | 'interrupted'

/** A stored end of an earlier version (any kind this version does not know) is read as interrupted. */
export type Termination =
  | { kind: 'completed' }
  | { kind: 'output_truncated'; continuations: number }
  | { kind: 'no_progress'; repeats: number }
  | { kind: string; [k: string]: unknown }

export interface CostEstimate {
  amount_usd: number
  tariff: string
  /** Some responses had no price: `amount_usd` is a lower bound. */
  partial: boolean
  unpriced: string[]
}

export interface InputTokenDetails {
  no_cache_tokens: number
  cache_read_tokens: number
  cache_write_tokens: number
  cache_write_by_variant?: Record<string, number>
}

export interface OutputTokenDetails {
  text_tokens: number
  reasoning_tokens: number
}

export interface Billing {
  source: string
  charged_usd: number
  list_usd?: number | null
  allowance_usd?: number | null
  estimated?: boolean
}

export interface Usage {
  input_tokens: number
  output_tokens: number
  input_token_details: InputTokenDetails
  output_token_details: OutputTokenDetails
  /** Absent or null: no price configured (unknown, not zero). */
  cost_usd?: number | null
  cost_estimate?: CostEstimate | null
  provider_usage?: unknown
  billing?: Billing | null
}

export interface ContextUsed {
  tokens: number
  upper_bound: number
  measured_tokens: number
  estimated_tokens: number
  provenance: Provenance
  method: string
}

export interface ContextWindow {
  model: string
  /** The input budget (usable with the maximum output reserved). */
  max_input_tokens: number
  max_output_tokens: number | null
}

export interface SessionTotals {
  input_tokens: number
  cache_read_tokens: number
  cache_write_tokens: number
  output_tokens: number
  reasoning_tokens: number
  requests: number
  requests_without_usage: number
  compaction_requests: number
}

export interface ContextStatus {
  /** Active occupation: use this for the context ring. */
  context_used: ContextUsed
  context_window: ContextWindow
  input_limit: number
  reserved_output: number
  margin: number
  /** Cumulative consumption: NOT the occupation. */
  total_tokens: number
  totals: SessionTotals
  notes: string[]
  /** The text of the last request sent on this context, by source. Absent from older engines. */
  breakdown?: ContextBreakdown
}

/** Characters (Unicode scalar values) of a request's text, by source. Not tokens. */
export interface ContextChars {
  instructions: number
  conversation: number
  tool_results: number
  tool_definitions: number
  other: number
}

export interface ContextBreakdown {
  /** The turn of its run that sent the request. */
  turn: number
  chars: ContextChars
}

export interface FileChange {
  path: string
  absolute: string
  kind: ChangeKind
  before_sha256: string | null
  diff: string
  added: number
  removed: number
}

export interface ChangePreview {
  files: FileChange[]
  refusal: string | null
}

/** The question timer a person set, carried by each message (absent: none). */
export type AskTimer = { mode: 'off' } | { mode: 'smart' } | { mode: 'custom'; seconds: number }

export interface QuestionOption {
  label: string
  description?: string
}

/** One question inside a `QuestionRequest`. */
export interface QuestionItem {
  question: string
  options: QuestionOption[]
  recommended?: number
}

/** One or more questions of `Ask`, waiting for the person together. */
export interface QuestionRequest {
  question_id: string
  tool_call_id: string
  questions: QuestionItem[]
  timeout_seconds?: number
  /** When the engine closes it (milliseconds since the epoch). */
  deadline_at?: number
}

export type SkipReason = 'timeout' | 'cancelled' | 'non_interactive'

export type SingleAnswer =
  | { kind: 'choice'; choice: number }
  | { kind: 'other'; text: string }

export type QuestionOutcome =
  | { state: 'answered'; answers: SingleAnswer[] }
  | { state: 'skipped'; reason: SkipReason }

export interface QuestionAnswer {
  answers: SingleAnswer[]
}

export interface ApprovalRequest {
  approval_id: string
  tool_call_id: string
  tool: string
  /** Whether the call has no side effect. */
  is_read_only: boolean
  description: string
  input: unknown
  preview: ChangePreview | null
  agent_id?: string
  /** The revision of the session's policy that asked. */
  policy_revision?: number
}

export interface AttachmentInfo {
  kind: string
  path: string
  bytes: number
  /** The copy kept by the desktop in the conversation, when it was imported. */
  attachment_id?: string
  sha256?: string
  note?: string
}

export interface WrittenFile {
  /** The path as the change names it. */
  path: string
  kind: ChangeKind
  /** Line counts of the patch; zero for a binary file. */
  added: number
  removed: number
  binary?: boolean
  /** The file written, absolute (absent for an older event). */
  absolute?: string
  /** Unified diff of the entry approved and written; absent for a binary file. */
  patch?: string
  /** The patch is cut at 512 KiB. */
  patch_truncated?: boolean
}

export interface Choice {
  requested: string
  applied: string
  reason?: string
}

export interface SpawnInfo {
  agent_id: string
  parent_id?: string
  root_run_id: string
  tool_call_id?: string
  profile: string
  profile_source: string
  profile_revision: string
  model: Choice
  reasoning: Choice
  workspace: string
  isolation: string
  task: string
  created_at: string
  batch_index?: number
  background: boolean
  branch?: string
  skills?: { name: string; state: string; source?: string; [k: string]: unknown }[]
}

/** A sub-agent as the agent runtime keeps it (durable across runs). */
export interface InstanceRecord {
  info: SpawnInfo
  state: InstanceState
  last_outcome?: LastOutcome | null
  reason?: string
  has_unapplied_changes?: boolean
  messages?: { sender: string; text: string }[]
  result?: AgentResult
  background?: boolean
  updated_at_ms: number
  /** The current execution (1 at launch, one more for each resume). */
  execution?: number
}

export interface CommandRun {
  tool: string
  command: string
  is_error: boolean
  duration_ms: number
}

export interface AgentResult {
  agent_id: string
  profile: string
  status: string
  termination?: Termination
  error?: string
  summary: string
  summary_truncated: boolean
  files_changed: string[]
  commands: CommandRun[]
  warnings: string[]
  turns: number
  tool_calls: number
  usage: Usage
  duration_ms: number
  model: string
  [k: string]: unknown
  /** The execution this result ends (absent: 1). */
  execution?: number
}

export interface ChangedFile {
  path: string
  status: string
  from?: string
  added: number | null
  removed: number | null
  binary: boolean
}

/** Living workspace diff of a sub-agent (or its saved patch after kill). */
export interface WorkspaceDiff {
  agent_id: string
  base_ref: string
  files: ChangedFile[]
  patch: string
  patch_bytes: number
  from_saved_patch: boolean
  truncated: boolean
}

/** One streamed step inside `Event` `{ type: 'agent_delta' }`. */
export type AgentDeltaStep =
  | { kind: 'text'; text: string }
  | { kind: 'thinking'; text: string }
  | { kind: 'focus'; focus: string }
  | {
      kind: 'tool_started'
      tool_call_id: string
      name: string
      input: unknown
    }
  | {
      kind: 'tool_finished'
      tool_call_id: string
      name: string
      is_error: boolean
      duration_ms: number
      executed?: boolean
      status?: string
      output?: string
      output_truncated?: boolean
    }
  | { kind: 'message'; sender: string; text: string }
  | {
      kind: 'stream_retry'
      attempt: number
      max: number
      reason: string
      delay_ms: number
    }

export interface SkillListing {
  name: string
  source: string
  state: string
  description?: string
  path?: string
  revision?: string
  details?: string[]
}

export interface SkillsListing {
  generation: number
  project_decision: string
  entries: SkillListing[]
  total: number
  page: number
  diagnostics?: string[]
  catalog_omitted: number
}

export interface ProfileListing {
  name: string
  description: string
  /** `project` | `user` | `built_in` (engine `ProfileScope`). */
  scope: string
  source: string
  valid: boolean
  error?: string
  shadows?: string[]
}

export type AgentProfilesEvent = Extract<Event, { type: 'agent_profiles' }>

export interface SkillSourceInfo {
  source: string
  path: string
  skills: number
}

export interface SearchHit {
  path: string
  line: number
  column: number
  text: string
}

export type Event =
  | {
      type: 'session_opened'
      working_dir: string
      model: string
      reasoning?: string
      effective_reasoning?: string
      resumed: boolean
      message_count: number
      warnings: string[]
    }
  | {
      type: 'run_started'
      prompt: string
      attachments: AttachmentInfo[]
      model: string
      reasoning?: string
      /** No message started it: finished background jobs resumed the model. */
      woken?: boolean
    }
  | { type: 'text_delta'; text: string }
  | { type: 'thinking_delta'; text: string }
  | { type: 'stream_retry'; attempt: number; max: number; reason: string; delay_ms: number }
  | { type: 'tool_input_start'; tool_call_id: string; name: string }
  | { type: 'tool_input_delta'; tool_call_id: string; name: string; delta: string; bytes: number }
  | { type: 'tool_started'; tool_call_id: string; name: string; input: unknown }
  | { type: 'tool_progress'; tool_call_id?: string; name: string; message: string }
  | {
      type: 'tool_finished'
      tool_call_id: string
      name: string
      is_error: boolean
      duration_ms: number
      output: string
      output_truncated?: boolean
      /** `false`: the call never ran (refused, denied, blocked). Absent: it ran. */
      executed?: boolean
      /** `success`, `failure`, `timed_out`, `cancelled` or `running`. */
      status?: string
    }
  | { type: 'approval_requested'; approval: ApprovalRequest }
  | {
      type: 'approval_resolved'
      approval_id: string
      tool_call_id: string
      decision: Decision
      by: DecidedBy
    }
  | { type: 'question_asked'; question: QuestionRequest }
  | { type: 'question_resolved'; question_id: string; tool_call_id: string; outcome: QuestionOutcome }
  | { type: 'permission_policy_changed'; policy: SessionPolicy; revision: number }
  | {
      type: 'edit_applied'
      tool_call_id: string
      tool: string
      files: WrittenFile[]
      agent_id?: string
    }
  | { type: 'memory_recalled'; items: number; tokens: number; omitted: number; budget: number }
  | { type: 'context'; status: ContextStatus }
  | { type: 'usage'; turn: Usage; total: Usage }
  | { type: 'compaction'; reason: string; outcome: string; compacted: boolean }
  | {
      type: 'model_changed'
      model: string
      reasoning?: string
      effective_reasoning?: string
      /** `next_turn` during a run, `next_run` otherwise. */
      applies: string
    }
  | {
      type: 'reasoning_changed'
      model: string
      requested?: string
      previous?: string
      previous_label?: string
      effective?: string
      effective_label?: string
      applies: string
    }
  | { type: 'context_cleared'; messages_removed: number }
  /** A `revise` cut the active context before the user message at `user_index`; its new run follows. */
  | {
      type: 'history_revised'
      user_index: number
      messages_removed: number
      files_restored?: string[]
      files_kept?: string[]
    }
  | { type: 'session_saved' }
  | { type: 'title_changed'; title: string }
  | { type: 'plan_updated'; plan: PlanState }
  | { type: 'focus_updated'; focus: string }
  | { type: 'message_queued'; id: string; text: string }
  | { type: 'message_dequeued'; id: string }
  | { type: 'message_injected'; id: string; text: string }
  /** The results of finished background jobs (or their check-ins), as the model reads them. */
  | { type: 'background_job_update'; text: string }
  /** A sub-agent report or Messagent message delivered to the model (or waiting after Stop). */
  | { type: 'agent_message'; sender: string; recipients: string[]; text: string; report: boolean }
  /** A job failed after a cancelled or failed run: the model gets it with the next message. */
  | { type: 'background_job_failed'; job_id: string; label: string; output: string }
  | { type: 'notice'; message: string }
  | {
      type: 'run_finished'
      outcome: RunOutcome
      failure?: FailureKind
      error?: string
      termination?: Termination
      text: string
      turns: number
      approvals_unsatisfied?: ApprovalRequest[]
    }
  | { type: 'memory_maintenance_started' }
  | {
      type: 'memory_maintenance_finished'
      outcome: 'completed' | 'cancelled' | 'failed'
      report?: unknown
      error?: string
    }
  | {
      type: 'search_results'
      query: string
      status: string
      hits: SearchHit[]
      omitted: number
      notes?: string[]
      elapsed_ms: number
    }
  | {
      type: 'agent_spawned'
      name: string
      profile: string
      model: string
      effort?: string | null
      workspace: string
      task: string
    }
  | {
      type: 'agent_state'
      name: string
      state: InstanceState
      last_outcome?: LastOutcome | null
      reason?: string | null
      has_unapplied_changes: boolean
    }
  | { type: 'agent_delta'; name: string; delta: AgentDeltaStep }
  | {
      type: 'run_usage'
      root_run_id: string
      own: Usage
      descendants: Usage
      total: Usage
      pending_agents: number
      final_total: boolean
    }
  | {
      type: 'job_started'
      job_id: string
      agent_id: string
      root_run_id: string
      /** What the command does, in a few words. */
      label: string
      command: string
      cwd: string
      pid: number
    }
  | { type: 'job_output'; job_id: string; stdout_bytes: number; stderr_bytes: number }
  | {
      type: 'job_finished'
      job_id: string
      state: string
      code?: number
      signal?: number
      duration_ms: number
      logs?: string[]
      logs_error?: string
    }
  | { type: 'agent_control_result'; action: string; ok: boolean; text: string }
  | {
      type: 'agent_profiles'
      profiles: ProfileListing[]
      total: number
      page: number
      diagnostics?: { source: string; message: string }[]
    }
  | {
      type: 'skill_activated'
      agent_id?: string
      name: string
      source: string
      revision: string
      origin: string
    }
  | { type: 'skill_activation_failed'; agent_id?: string; name: string; reason: string }
  | { type: 'skills'; listing: SkillsListing }
  | { type: 'skills_trust_requested'; project: string; sources: SkillSourceInfo[] }
  | { type: 'skills_trust_resolved'; project: string; allowed: boolean; by: string }
  | { type: 'command_rejected'; command: string; reason: string }

/** One delivered event: identifiers are flattened next to the event. */
export type Envelope = Event & {
  schema: number
  session_id: string
  run_id?: string
  seq: number
  /** Milliseconds since the Unix epoch. */
  at: number
}

export type PromptBlock =
  | { kind: 'text'; text: string }
  | { kind: 'file'; path: string }
  | { kind: 'folder'; path: string }
  | { kind: 'image'; path: string }

export interface Prompt {
  blocks: PromptBlock[]
  skills?: string[]
  /** The question timer of this message, kept for its whole run. */
  ask_timer?: AskTimer
}

export type Command =
  | { type: 'submit'; prompt: Prompt }
  | { type: 'inject'; text: string }
  | { type: 'dequeue'; id: string }
  /**
   * Replaces the user message at `user_index` (among the user-role messages of the
   * active history; `original` is its text as shown) and runs again from it.
   */
  | {
      type: 'revise'
      user_index: number
      original: string
      prompt: Prompt
      restore_files_from?: string | null
    }
  | { type: 'cancel' }
  | { type: 'set_model'; model?: string; reasoning?: string }
  | { type: 'set_reasoning'; profile: string | null }
  | { type: 'compact' }
  | { type: 'clear_context' }
  | { type: 'resume'; session_id: string }
  | { type: 'search'; text: string; regex?: boolean }
  | { type: 'list_agent_profiles'; query?: string; page?: number }
  | { type: 'reload_agent_profiles' }
  | {
      type: 'agent_control'
      action: string
      job_id?: string
    }
  | { type: 'send_to_agent'; name: string; text: string }
  | { type: 'stop_agent'; name: string }
  | { type: 'kill_agent'; name: string }
  | { type: 'diff_agent'; name: string }
  | { type: 'apply_agent'; name: string; verify_cmd?: string | null; dry_run?: boolean }
  | { type: 'discard_agent'; name: string }
  | { type: 'list_skills'; query?: string; page?: number }
  | { type: 'reload_skills' }
  | { type: 'trust_project_skills'; allow: boolean }
  | { type: 'set_permission_policy'; policy: SessionPolicy }
  | { type: 'approve'; approval_id: string; decision: Decision; reason?: string }
  | { type: 'answer_question'; question_id: string; answer: QuestionAnswer }

export type Activity =
  | { state: 'idle' }
  | { state: 'running'; run_id: string }
  | { state: 'busy'; what: string }

export interface Snapshot {
  session_id: string
  title: string
  working_dir: string
  model: string
  reasoning: string | null
  effective_reasoning: string | null
  activity: Activity
  maintenance_running: boolean
  interactive: boolean
  context: ContextStatus
  usage: Usage
  pending_approvals: ApprovalRequest[]
  /** Questions of `Ask` waiting for the person. */
  pending_questions?: QuestionRequest[]
  memory_space: string | null
  permission_policy: SessionPolicy
  permission_revision: number
  /** The session's plan (schema 7; absent from older engines). */
  plan?: PlanState
}

export interface ProfileChoice {
  id: string
  label: string
}

export interface ModelChoice {
  /** `provider_id/model_id`. */
  selection: string
  name: string
  provider: string
  profiles: ProfileChoice[]
  default_profile: string | null
  max_input_tokens: number
  /** Input modalities (`text`, `image`, ...). */
  input: string[]
  priced: boolean
}
