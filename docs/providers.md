# Providers: configuration, protocols, capabilities

Which providers and models Bricks can use is decided by **one file**. Adding a
provider, or a model compatible with one of the three supported wire protocols,
is a configuration change, no code, no recompilation. Environment variables are
used for one thing only: resolving the secrets the file explicitly references.

An annotated, secret-free example lives in
[`providers.example.toml`](providers.example.toml); it is loaded by a unit test,
so it cannot drift from the schema.

```rust
use bricks::provider_from_config;

let provider = provider_from_config(None, "custom/flash")?;                 // ~/.bricks/providers.toml
let provider = provider_from_config(Some("./p.json".as_ref()), "custom/flash")?; // explicit path

let agent = Agent::builder()
    .provider(provider)
    .reasoning_profile("approfondi")   // optional: a profile *you* defined for that model
    .build()?;
```

---

## 1. The file

* **Location.** `~/.bricks/providers.toml`, or any explicit path. An explicit
  path **replaces** the default; the two are never merged. A missing file is an
  error, there is no fallback catalogue.
* **Format.** `.toml` or `.json` (same Serde structures, same defaults, same
  validation, one code path). Any other extension is rejected.
* **`schema_version = 1`** is required.
* **No cap.** Any number of providers, and of models per provider. Quotas, access
  rights and which models exist remain the server's business.
* **Selection is explicit:** `provider_id/model_id`. The string is split at the
  first `/` (model ids may contain `/`). The provider is **never** inferred from a
  model name. Provider ids are unique; model ids are unique within a provider.
* **Errors are located and secret-free:**
  `providers.toml: provider "custom", model "flash", field `limits.max_input_tokens`: must be greater than 0`.
  Type errors never echo the offending value; TOML syntax errors report line and
  column but never quote the line (it could hold a key).

### Editing from the desktop app

The Models page of the desktop settings (« Modèles » in French) edits this file in place.
The providers are listed on the left, with a green dot when a provider has a key and at
least one model, and an orange dot otherwise. The selected provider is shown on the right.
The app creates `providers.toml` when the first provider is saved, if it does not exist yet.

* **Adding.** "Add a provider" opens a picker: the OpenCode templates below, or "Create a
  custom provider", which opens the form. The form writes a `[[providers]]` table; the "+"
  of a provider writes a `[[providers.models]]` table with its `[limits]`. Identifiers
  use letters, digits, `.`, `_` and `-`, start with a letter or a digit, and are
  unique (in the file for a provider, in the provider for a model). A new provider
  takes its key from `api_key_env`. A new model needs `name`, `api_model`, both token
  limits and the three prices of §9.
* **OpenCode templates.** Two gateways, OpenCode Go and OpenCode Zen, each through Chat
  Completions, Responses or Anthropic Messages. The base URLs are:

  | Gateway | Chat Completions and Responses | Anthropic Messages |
  |---|---|---|
  | OpenCode Go | `https://opencode.ai/inference/go/openai/v1` | `https://opencode.ai/inference/go/anthropic/v1` |
  | OpenCode Zen | `https://opencode.ai/inference/openai/v1` | `https://opencode.ai/inference/anthropic/v1` |

  You paste a key (the page links to https://opencode.ai/auth to create one). Bricks
  writes the provider with its current models, read from models.dev: names, limits,
  accepted inputs, prices per million tokens and reasoning levels. Only the models the
  gateway lists at that moment are kept, each under the protocol it natively speaks,
  streamed. Deprecated models are left out. A second add of the same template gets the
  id `<template>-2`. The OpenCode logos are the official squares from
  https://opencode.ai/brand, unchanged, in `apps/bricks-desktop/src/assets/provider-icons`,
  with their sources in `sources.json`.
* **Editing.** Only the tables concerned change; comments, order and the other tables
  stay byte for byte. The whole file is validated before anything is written, and a
  refused change writes nothing. A provider or model written as an inline table
  cannot be edited from the app.
* **Conflicts.** If the file changed since the page was read, nothing is overwritten:
  the values are reloaded and must be checked before saving again.

## 2. Provider

| Field | Req. | Meaning |
|---|---|---|
| `id` | yes | Stable identifier. Non-empty, no whitespace, no `/`. |
| `name` | yes | Display name. |
| `endpoint` | yes | Base URL, possibly with a version (`/v1`), a gateway prefix and a query string. `http`/`https`; no embedded credentials. |
| `protocol` | yes | Default protocol of the provider's models: `chat_completions`, `responses`, `anthropic_messages`. |
| `auth` | yes | `bearer`, `api_key_header` or `none` (local servers). |
| `auth_header` | no | Header carrying the key with `api_key_header` (default `x-api-key`). |
| `api_key_env` / `api_key` | one of | Name of the environment variable holding the key (recommended), **or** an inline key. Mutually exclusive; neither is allowed with `auth = "none"`. |
| `path` | no | Replaces the protocol's relative path, for models using the provider's default protocol. |
| `headers` | no | Extra static request headers. Values are treated as secrets (never printed). A `User-Agent` here replaces the one Bricks sends (§4). |
| `compat` | no | Protocol quirks, see below. |
| `models` | no | The provider's models. |

An inline `api_key` stays usable for a purely local setup. It must never be
copied into a fixture or a commit; the shipped examples use `api_key_env` only.
Keys are held in a type whose `Debug` is redacted, marked *sensitive* on the
wire, and scrubbed from every error message Bricks produces (including an API
error body that echoes the key back).

**`compat`** (provider-level, overridden field by field by the model's):

| Field | Default | Meaning |
|---|---|---|
| `max_tokens_field` | `max_tokens` | `chat_completions`: name of the output-limit field (e.g. `max_completion_tokens`). |
| `reasoning_field` | none | `chat_completions`: also echo reasoning back under this field on assistant turns that made tool calls. Reasoning is always *read* from `reasoning_content` or `reasoning`. The native `deepseek` template sets this to `"reasoning_content"`. |
| `stream_usage` | `true` | `chat_completions`: send `stream_options.include_usage`. |
| `prompt_cache_markers` | `true` | `anthropic_messages`: place `cache_control` breakpoints on the stable prefix (tools, system prompt). |

## 3. Model

| Field | Req. | Meaning |
|---|---|---|
| `id`, `name` | yes | Local id (unique in the provider) and display name. |
| `api_model` | yes | Exact model identifier sent to the server. |
| `protocol`, `endpoint`, `path` | no | Overrides for this model. |
| `auth`, `auth_header`, `headers`, `compat` | no | Overrides for this model (see §4). |
| `input_modalities`, `output_modalities` | no | Subsets of `text`, `image`, `audio`, `video`, `document`. Default `["text"]`. |
| `document_mime_types` | with `document` | Accepted MIME types (`type/subtype`, `text/*`, `*/*`). |
| `streaming` | no | **Default `false`**: `streaming = false` sends a blocking request. |
| `limits` | yes | `max_input_tokens` (the input budget usable with the maximum output reserved; models imported from models.dev use the formula below) and `max_output_tokens`. |
| `pricing` | no | USD per million tokens, see §9. |
| `reasoning` | no | Profiles, see §6. |
| `parameters` | no | Request parameters sent with every request (JSON-compatible, nesting allowed). |
| `remove_parameters` | no | JSON Pointers removed from the adapter's request *before* `parameters` are merged (e.g. `/temperature` for a server that rejects it). |
| `token_counting` | no | Table enabling pre-flight counting with the server: `anthropic_messages` → `messages/count_tokens`, `responses` → `responses/input_tokens`; optional `path`. Refused for `chat_completions` (no documented route). See `docs/context.md` §3. |

**Limits are declarative.** They never change the server's. Bricks uses them to
cap `max_tokens` at `max_output_tokens`, and to budget the prompt at
`max_input_tokens`. For a window shared by input and output, declare the input
that remains with the maximum output reserved (128 000 shared, 32 000 output:
96 000 input); a smaller output frees nothing. `limits` accepts only
`max_input_tokens` and `max_output_tokens`; unknown fields such as the removed
`context_window_tokens` are rejected. Token counts
computed locally are **estimates** (a character-class heuristic calibrated on
the model's reported usage); only the usage a server reports, or a configured
counting endpoint, measures tokens. See `docs/context.md`.

**Limits from models.dev.** A model imported from the models.dev catalogue (the OpenCode
templates of §1) uses the catalogue's `limit.input` when present and greater than 0.
When `limit.input` is missing or 0 and `context_window > max_output_tokens`,
`max_input_tokens` is computed as `context_window - max_output_tokens` (saturating);
otherwise it falls back to `context_window`. The values are written as they are read,
and they can be edited afterwards.

## 4. Protocols, endpoints, authentication

A *protocol* defines the request, the response and the streaming format. It has
nothing to do with any structured JSON the model is asked to produce.

| Protocol | Relative path | Conventional auth | Required headers |
|---|---|---|---|
| `chat_completions` | `chat/completions` | `bearer` | none |
| `responses` | `responses` | `bearer` | none |
| `anthropic_messages` | `messages` | `api_key_header` (`x-api-key`) | `anthropic-version: 2023-06-01` |

**Assembly.** `endpoint` is a base; the request URL is base + relative path.
The base's prefix and query string are kept; a version segment at the end of the
base (`v1`) is not repeated if the path starts with it; a `path` override that is
an absolute `http(s)://` URL is used as is. A provider-level `path` applies only
to models speaking the provider's default protocol, so a protocol override never
inherits another protocol's path.

**Overriding the protocol on a model** selects that protocol's conventions: its
path, its authentication style (unless the model states `auth`; `none` stays
`none`) and its required headers. Explicit `headers` (provider, then model)
override the protocol's by name.

**Headers Bricks sends itself.** Every model request carries `User-Agent: Bricks/<version>`.
An explicit `User-Agent` in `headers` still wins. A request to `opencode.ai`, or to any
of its subdomains, also carries `x-opencode-session: <conversation id>`. The id is the same
for the whole conversation, including its sub-agents, its compaction summary and its title.
OpenCode Go requires this header; Zen uses it for routing and prompt caching. A library user
passes the id with the request option `SESSION_ID_OPTION` (`"session_id"`).

## 5. Request pipeline

Every request, whatever the protocol:

1. **Refuse what cannot be carried** (§7), before anything is sent.
2. Build the protocol request (the adapter).
3. Apply `remove_parameters`, then the model's `parameters`.
4. Apply the selected reasoning profile: its `remove`, then its `parameters`.
5. Send. A non-2xx status is returned as a typed error **from `complete()`**
   (429 → `RateLimit` with `Retry-After`, 5xx/529 retryable, 401/403/404 fatal) so
   the runner's retry loop sees it. Transport errors drop the URL.
6. Decode the response (streamed or not) into events; attach a cost estimate, or the
   gateway's billing when it reports one (§9).

**Retry-After, timeouts and mid-stream recovery.** The runner retries a retryable error up to five times
(six calls at most), waiting the local backoff (1, 2, 4, 8, 16 s, with
jitter) or the server's `Retry-After` when that is longer. A `Retry-After`
longer than `[agent] retry_after_max_wait_ms` (default `60000`; `0` means never
wait for one) is not waited for: no retry is sent, and the run fails at once
with a message naming that key. This budget belongs to the agent's runner. It
is not `[web.search] max_retry_wait_secs` (default `2`),
which bounds only the single rate-limit wait of a web-search provider.

Two configurable timeouts in `[agent]` (bounds `1,000..=1,800,000` ms; out-of-bounds values fall back to defaults with a diagnostic) guard stalled requests:

* `response_timeout_ms` (default `90000`): maximum wait for HTTP response headers (streaming) or the full response body (non-streaming).
* `stream_idle_timeout_ms` (default `240000`): maximum silence between stream events (`StreamPart::Ping` resets the timer).

When a streaming response fails mid-stream (`StreamErrorKind`: `Network`, `IdleTimeout`, `Server`, `RateLimited`, `Overloaded`) before any tool has run, the runner retries from the start up to 5 times (`stream_retry` / `agent_stream_retry`). If a failure cannot be retried or exhausts its budget, any partial text already received is kept with `interrupted: true` and `BricksError::StreamInterrupted` is reported.

### Request fields and canonical stream (`StreamPart`)

`CompletionRequest` carries top-level system instructions separately from conversation messages:

* `instructions: Option<String>`: system prompt sent via the protocol's top-level system/instructions slot (`system` blocks on `anthropic_messages`, `instructions` on `responses`, leading system message on `chat_completions`).
* `allow_system_in_messages: bool` (default `true`): allows Bricks' in-place `Role::System` context notes (`<plan>`, `<memory_update>`, `<background_job_update>`) inside `messages`. Mid-conversation system messages are never hoisted into `instructions`; if `allow_system_in_messages` is set to `false` and `messages` contains a system message, validation rejects the request.

Providers emit canonical `StreamPart` items (`bricks_types::StreamPart`) with explicit per-part `id`s:

* `StreamStart { id, model, usage }`: carries `usage` on stream open (for Anthropic `message_start` cache counters).
* `TextStart`, `TextDelta`, `TextEnd`
* `ReasoningStart { id, redacted_data }`, `ReasoningDelta`, `ReasoningSignatureDelta`, `ReasoningEnd`
* `ToolInputStart { id, tool_name, server_tool }`, `ToolInputDelta`, `ToolInputEnd`, `ToolCall`
* `ProtocolItem { id, protocol, item }`: opaque protocol payloads echoed verbatim (such as Responses reasoning items).
* `StepFinish { stop_reason, usage }`, `Finish`, `Error { kind, message }`, `Ping`

### Provider middleware (`LanguageModelMiddleware`)

`bricks_provider::middleware` provides a composable middleware pipeline around any `Provider` via `WrappedProvider<P>`:

* **`LanguageModelMiddleware` trait**: hook points for `transform_request`, `redact_error`, and `wrap_stream`.
* **`SecretRedactionMiddleware`**: replaces configured secrets (length >= 4 bytes) with `"***"` in error messages and `StreamPart::Error` payloads.
* **`WireTraceMiddleware`**: captures streamed `StreamPart` exchanges into a bounded `WireTraceCapture` buffer (`WireTraceBuffer`).
* **`PricingMiddleware`**: merges cumulative usage from `StreamPart::StreamStart` and `StreamPart::StepFinish`, attaching gateway `billing` (taking precedence) or configured pricing estimates on `StepFinish`.

Both `WrappedProvider<P>` and `Box<dyn Provider>` forward every `Provider` trait method, including `image_transport()`, `video_transport()`, `model_info()`, `request_identity()`, `async_tool_calls()`, `supports_native_web_search()`, and `count_request_tokens()`.

**What a request is sent as.** A configured provider reports its request's
identity (`Provider::request_identity`): the model name in the body (`api_model`)
and the reasoning profile applied with the request's options, resolved the same
way as the body. The agent's system prompt states both in its `<model>` block,
for each request. The profile is `None` when the requested id is unknown (that
request is refused, so nothing is sent). A custom provider that does not override
the method reports nothing, and its prompt states only the Bricks selection.

## 6. Reasoning profiles

A profile is an **id**, a **label** and **parameters**. Nothing more.

```toml
[providers.models.reasoning]
[[providers.models.reasoning.profiles]]
id = "approfondi"
label = "Approfondi"
parameters = { reasoning = { effort = "high" } }   # what is actually sent
remove = ["/temperature"]                          # JSON Pointers removed first
```

`reasoning` accepts only `profiles`; unknown fields such as the removed `default` are rejected.

* `low`, `medium`, `high`, `xhigh`, `max`, `ultra` are *suggestions*. There is no
  Rust enum and no list per model. Remove all profiles, remove some, rename them,
  add as many as you like. `profiles = []` exposes no choice.
* A profile id is **never** sent under its local name. `ultra` can be a local
  alias for an option the server accepts; it does not create a level on the
  server. A profile `off` must define the *real* mechanism that disables
  reasoning on that server, an absent parameter does not necessarily mean "off".
* **Merge order** on top of the adapter's request: model `remove_parameters` →
  model `parameters` → profile `remove` → profile `parameters`. Objects merge
  recursively; scalars and arrays replace.
* **Protected fields**, model, messages/input, system prompt/instructions,
  tools, tool choice, streaming control, cannot be set or removed (checked at
  load and again at request time). `parameters` customise the API's options; they
  never overwrite content the engine built.
* **Selection:** `Agent::builder().reasoning_profile(id)`, a per-request option
  `reasoning_profile`, or `provider().reasoning_profile(id)` at build time; else
  the first profile in `profiles`; else none (when `profiles` is empty). An unknown id is an error naming the available
  ones, a refused profile is never replaced silently.
* Structure is validated locally; **values are the server's call.** Bricks keeps
  no list of accepted levels.

## 7. Modalities and capabilities

Effective capability = **declared by the model ∩ transportable by the adapter**.
A request needing anything outside it fails with `Unsupported`, naming the model
and the block, before sending. No attachment is dropped or converted to text.
Declaring more than an adapter carries is allowed (it may describe the model),
but it does not make the capability operational.

**Capability matrix** (what the three adapters actually transport; locked by
`protocol_support` and its tests):

| Input | `chat_completions` | `responses` | `anthropic_messages` |
|---|---|---|---|
| text | yes | yes | yes |
| image | data, URL | data, URL, file id | data, URL, file id |
| audio | data (`wav`, `mp3`) | no | no |
| video | no | no | no |
| document | data, file id | data, URL, file id | data (`application/pdf`, `text/plain`), URL, file id |
| media inside a tool result | no | no | image, document |

| Output | all three |
|---|---|
| text | yes |
| image, audio, video, document (model-native) | **no** |

Tool calls are not a modality: they are carried by every adapter (ids, arguments
fragmented across stream chunks, results, stop reasons). A document produced *by
a tool* (a tool result) is distinct from a document produced natively by a model;
only the former is represented, and only where the table says so.

**Images returned by tools.** A tool returns an image with `ToolResult::with_images`
(`bricks_tools::ToolImage`). The agent carries it by `Provider::image_transport()`
(`bricks_provider::ImageTransport`), which is derived from the model's
`input_modalities` and the adapter's tool-result media:

* `ToolResult`, `image` declared and carried in a tool result (`anthropic_messages`):
  the image is a block of the tool result, after its text;
* `UserTurn`, `image` declared, but the result is text only (`chat_completions`,
  `responses`): the result stays text, and the round's images follow all its
  results in the same user turn, each after the label
  `[image from tool call <id>] <path>, <type>, <n> bytes`;
* `None`, `image` not declared: the result text ends with
  `[the image was not shown: the current model does not accept images]`.

A provider that does not override `image_transport()` is `None` (and `video_transport()` defaults similarly; both `Box<dyn Provider>` and `WrappedProvider<P>` forward these methods to the inner provider). The built-in
`Read` tool is the only built-in tool that returns images (it shows image files); MCP image results
stay text placeholders (`docs/mcp.md`).

Multimodal image, document, audio, and video blocks share the canonical `FilePart` payload (`bricks_types::FilePart`: `media_type`, `data: FileData`, `filename`), where `FileData` is a tagged exclusive enum (`Data(String)`, `Url(String)`, or `Reference(String)`). This makes ambiguous multi-source payloads structurally impossible.

**Desktop form.** The model form offers `text`, `image`, `audio`, `video` and
`document`. Choosing `document` asks for the accepted types, with two presets: PDF
(`application/pdf`) and any file (`*/*`). At least one type, written `type/subtype`,
is required. Unchecking `document` removes `document_mime_types`.

**Desktop attachments.** An image attached in Bricks Desktop is sent only to a
model whose catalog entry declares `image`: for a known model without it, the
send is refused before anything is sent. Attached files are copied at import. The desktop refuses
PDF files at import, whatever the model declares. See
`docs/content/docs/multimodal.mdx`, section "Attachments in Bricks Desktop".

**What additional adapters or endpoints would be needed** (not built here):

* video input, a native Gemini-style adapter, or a compatible endpoint with a
  video part type;
* audio output, Chat Completions `modalities`/`audio` parameters (an extension of
  the existing adapter); speech and music generation use specialised endpoints;
* image output, the Responses image-generation tool or a dedicated image API;
* video output, specialised, usually asynchronous, endpoints;
* media inside tool results on `chat_completions`/`responses`, requires the
  content-array forms of tool outputs;
* cloud-signed access (Bedrock, Vertex) and OAuth flows, not covered; those
  providers need a gateway speaking one of the three protocols.

## 8. Multi-turn tool use

Preserved across turns, per protocol: tool-call ids, arguments (even when split
across chunks and across multi-byte characters), results, stop reasons and usage;
Anthropic **thinking blocks with their signatures** and **redacted thinking**
data; Responses **reasoning items** (including `encrypted_content`), echoed back
verbatim and in order; Chat Completions reasoning text (re-sent only when
`compat.reasoning_field` asks for it). A signature-less thinking block cannot be
valid Anthropic history and is not sent.

## 9. Prices and usage

* Prices are exact decimals, **USD per 1,000,000 tokens**: `input` (uncached),
  `output`, `cache_read`, optional `cache_write`, optional
  `cache_write_variants` (e.g. `"1h"`), and named alternative tariffs under
  `pricing.variants.<name>` (peak/off-peak, volume, …). A variant is complete:
  it inherits nothing.
* An absent price means **unknown, never free**. A cost is estimated only for the
  categories whose counter and price are both known; the estimate carries
  `partial = true` and the list of unpriced categories otherwise. Media billed per
  second, per image or per other unit cannot be expressed with per-token prices
  and are reported as unpriced. With no known price at all there is **no
  estimate** (not `$0`).
* **The desktop form makes three prices mandatory**: `input`, `output` and
  `cache_read`, in USD per million tokens, written as exact decimals (`0` allowed),
  with `currency = "USD"` and `per_tokens = 1000000`. `cache_write`,
  `cache_write_variants` and `variants` are kept as written and are not edited there.
  The banner "Set the missing costs to 0" on the settings page writes `0` for
  every missing input, output or cache-read price of every model, in one edit. This
  requirement belongs to the form only: the engine still treats a missing price as
  unknown, never as free, and a hand-written file may omit any of the three.
* One tariff is selected per estimate (`provider().tariff("offpeak")`); its name
  is reported. The result is an estimate under that tariff, not an invoice.
* Counters are normalized per protocol so nothing is counted twice:
  `input_tokens` is always the **uncached** prompt (cached tokens are moved to
  `input_token_details.cache_read_tokens`), `output_tokens` always **includes** reasoning
  tokens (`output_token_details.reasoning_tokens` is an informational subset; on
  `anthropic_messages`, it is read from `usage.output_tokens_details.thinking_tokens` and
  defaults to `0` when absent), and Anthropic cache
  writes are kept per retention in `input_token_details.cache_write_by_variant` so each can be priced separately. See `docs/context.md` for `billable_non_cache_tokens()` vs `total_with_cache_tokens()`.
* **Gateway billing.** OpenCode reports what it charged with each response. When that
  report is present, `Usage.billing` carries it: `source`, `charged_usd`, `list_usd`,
  `allowance_usd` and `estimated`. `cost_usd` is then the amount charged, not an estimate
  from the configured prices; on OpenCode Go within its limits it is `0`. The tariff
  (`cost_estimate.tariff`) names the billing source: `free`, `balance`, `go`, `go-plus` or
  `byok`. Session totals add the billings and join different sources with `+`.
* **Usage page (desktop).** Every model response is appended to
  `<BRICKS_HOME>/desktop/usage.jsonl`: time, conversation, provider, model, tokens, cost
  and billing. Desktop run usage records (`RunUsageRecord`) also include `reasoning_tokens`
  (`u64`, serialized as `number` in TypeScript). A session's agent responses are recorded per turn; a sub-agent's usage is
  recorded once, when it finishes. Settings › Usage reads this file. It filters by provider
  and shows the total tokens, the busiest day, the cost, the current and longest streaks of
  active days, a one-year activity grid (daily, weekly or cumulative), tokens per day
  stacked by model, and a donut by model over the last 7 or 30 days (the top four models,
  the rest as "Other models"). For OpenCode Go with a key, it shows the 5-hour, weekly and
  monthly limits, read from `GET https://opencode.ai/inference/go/v1/usage`. OpenCode does
  not document that endpoint, so when it fails the gauges are hidden and nothing else changes.
* The engine never downloads a price list or a catalogue. The desktop app reads models.dev
  once for each OpenCode provider it adds (§1).

## 10. What is verified, and what is not

Covered by tests, with **scripted servers and no paid call**: TOML/JSON
equivalence, duplicates and invalid fields, secret resolution and absence of
leaks, endpoint assembly, protocol/endpoint/auth inheritance and overrides, the
three request formats, multi-turn tool exchange on each protocol (fragmented and
Unicode-split streams, thinking signatures, reasoning items), non-streaming
responses, HTTP and in-stream errors, connection loss, arbitrary/renamed/removed/
empty reasoning profiles, merge and protected fields, refused modalities,
limits, and costs with cache and unknown prices.

Not verified: behaviour against the real vendor APIs (their quirks beyond the
documented formats, rate limits, model-specific option rejections). The adapters
follow the documented request/stream shapes; run your own configuration against
your own account before relying on it.
