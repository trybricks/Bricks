# Web search and reading

`WebSearch` and `WebFetch` run on the `bricks-web` crate. The steps are:
search, download a few pages with strict limits, turn them into Markdown, cut
them into passages, rank the passages with BM25, and return passages you can
cite. When Tavily answers, `WebSearch` stops after the search and shows the
excerpts Tavily chose.

Everything is set in the `[web]` section of `bricks.toml`. Every key is
shown in [bricks.example.json](bricks.example.json).

What to know:

* **Choosing passages or excerpts loses information.** Use `WebFetch` to read
  a page in order. The full extracted text of every page read is kept.
* **BM25 matches words.** It rewards shared words that are rare. It does not
  understand paraphrases. A zero score means "no shared word", not "no
  information". Scores only order passages within one search.
* **Splitting follows Markdown structure** (headings, paragraphs, code blocks,
  tables).
* **DuckDuckGo's HTML page is not an API.** The markup can change and it can
  refuse automated requests. Bricks reports a challenge page or an unknown
  layout as an error. It never answers or works around a challenge.
* **No speed is promised.** Speed depends on the network and the provider.

## Search providers

| provider | key header | default endpoint |
|---|---|---|
| `duckduckgo` (default, no key) | none | `https://html.duckduckgo.com/html/` |
| `ddg_lite` (no key) | none | `https://lite.duckduckgo.com/lite/` |
| `searxng` (no key) | none | `http://127.0.0.1:8080/search` |
| `brave` | `X-Subscription-Token` | `https://api.search.brave.com/res/v1/web/search` |
| `tavily` | `Authorization: Bearer` | `https://api.tavily.com/search` |
| `exa` | `x-api-key` | `https://api.exa.ai/search` |

```toml
[web.search]
provider = "duckduckgo"      # duckduckgo | ddg_lite | searxng | brave | tavily | exa
fallback = ["ddg_lite"]      # tried in order after `provider`
max_attempts = 3             # provider requests per search, retries included
timeout_secs = 7             # one provider request
budget_secs = 12             # the whole search, fallbacks included
max_retry_wait_secs = 2      # longest rate-limit wait honoured once
cache_ttl_secs = 45          # in-memory search result cache TTL (0 disables)
challenge_cooldown_secs = 60 # skip a challenged provider when fallbacks exist (0 disables)

[web.search.brave]
api_key_env = "BRAVE_SEARCH_API_KEY"
```

* Durations in `[web.search]` and `[web.fetch]` are in seconds, and decimals
  are allowed (`0.5`). An unknown name, such as one ending in `_ms`, is
  refused: the whole `[web]` section then uses its defaults, and a diagnostic
  says so.
* The key is read only from the environment variable named in `api_key_env`.
  A provider is never chosen just because a variable is set. A name that looks
  like a key itself is refused.
* `provider` is tried first, then each `fallback` in order, within
  `max_attempts` and `budget_secs`.
* Endpoints must be HTTPS (plain HTTP only to a loopback address) and must not
  contain credentials. Wrong values are reported when the file loads.
* A timeout, quota, rate limit, unavailable service, refused key, challenge
  or unknown layout moves on to the next provider. A rate limit is retried
  once if its wait fits in `max_retry_wait_secs`. A refused key is never
  retried. An empty result list is an answer, not a failure.
* Every attempt is shown in the result (provider, outcome, time). A fallback is
  named, for example `answered by duckduckgo (fallback; preferred: brave)`.
  A key never appears in results, logs or errors.
* Each hit has a source id (`S1`, `S2`...), title, URL, snippet, provider and
  rank. Duplicate URLs are merged, ignoring case, fragment and `utm_*`
  parameters.

## Downloads

```toml
[web.fetch]
max_pages = 5             # pages read after a search
concurrency = 5           # downloads at once
per_host = 2              # downloads at once to one host
page_timeout_secs = 4     # connection, redirects and body of one page
max_page_bytes = 4000000  # decoded bytes kept per page
max_total_bytes = 16000000 # decoded bytes for all pages of one call
max_pdf_bytes = 16000000  # maximum bytes downloaded for a PDF (never truncated)
max_redirects = 5
budget_secs = 12          # all downloads of one call
allow_private = []        # explicit exceptions such as ["127.0.0.1:8080"]
```

* Bodies are read as a stream and cut at the limit. A cut page is marked
  *partial* everywhere.
* Results come back in source order. Each URL has its own error if it
  failed. A cancelled turn stops running downloads.
* Only `http` and `https` are allowed. Private, loopback, link-local,
  multicast and reserved addresses are refused. This is checked on every
  redirect and on every DNS answer, so a name that resolves to `127.0.0.1` is
  refused at connection time.
* `allow_private` is the only way to allow local servers.
* Search keys stay with the search client. Pages are downloaded by another
  client that never carries them.

## Extraction

* HTML, Markdown, plain text and JSON are read. The charset comes from
  `Content-Type`, then a BOM, then `<meta charset>`, else UTF-8. Bytes that are
  not UTF-8 are decoded as windows-1252 and a note says so.
* HTML is read two ways: Readability (`dom_smoothie`, good on articles) and a
  careful pass over `main`, `[role=main]`, `article`, `#docContent`,
  `#mw-content-text`, `#content`, `.markdown-body`, `.content`,
  `[role=document]`, or `body` that removes navigation, footers, forms, and
  plain sidebars while keeping callout asides (`[role=note]`, `.admonition`,
  `.callout`). `<style>` and non-JSON-LD `<script>` blocks are stripped before
  DOM parsing; inline `<svg>` elements are kept for Readability so chart
  labels are not lost, while conservative extraction still removes `svg`.
  The careful result is kept when Readability fails, is very short, or has
  fewer code blocks or tables.
* The output is Markdown with headings, tables, fenced code and links
  resolved against the final URL.
* Downloaded PDFs are read through `bricks-docs` (up to `max_pdf_bytes`, never
  truncated; first 50 pages and 200,000 characters by default). Scanned PDFs
  and corrupt PDFs are reported clearly. Other binary content is not
  extracted: its type and size are reported. A page that needs JavaScript is
  reported as such. When a fetch or PDF extraction fails, text given by a
  search provider can be used instead (see [Tools](#tools)).
* An extraction shorter than `min_reliable_chars` is flagged as possibly
  incomplete. Pages above `max_elements` are not parsed.

```toml
[web.extract]
max_elements = 60000
concurrency = 2
min_reliable_chars = 400
```

## Passages and ranking

```toml
[web.passages]
min_chars = 500
max_chars = 1500
max_passages = 5
budget_chars = 6000   # characters of passages in one result
per_source = 2        # first pass: at most this many per page
excerpt_budget_chars = 8000 # characters of Tavily excerpts in one result
```

`excerpt_budget_chars` applies when Tavily answers. The other settings and the
rules below apply to pages that Bricks reads itself.

* Each passage keeps its heading path, its exact range in the extracted page
  and its exact text.
* Large blocks are split at sentence ends (prose) or line ends (code and
  tables). Each piece says which part it is. A table piece carries the table
  header.
* One BM25 index is built per search, over the passages of its pages only.
* The tokenizer is the same for French and English: lowercase, accents
  removed, a short stop-word list. Identifiers are kept whole and also split
  (`max_retries`, `HttpClient`).
* Passages are chosen within `budget_chars` and `max_passages`, with at most
  `per_source` per page at first, so several sources contribute.
* Near-duplicates are dropped, but never two passages that differ by a number,
  version, date or negation.
* If no word matches, the state is `None`. If matches cover less than a third
  of the query, it is `Weak`. Nothing is made up in either case.

## Tools

### `WebSearch`

Input: `query`, `num_results` (default 8, max 20), `read_pages` (default is
`max_pages`; 0 means short results only), `time_range` (`day`, `week`, `month`,
`year`), `include_domains`, `exclude_domains`.

What happens next depends on the provider that answered.

**DuckDuckGo, DuckDuckGo Lite, SearXNG, Brave and Exa.** Bricks downloads the
first pages, extracts them and ranks their passages. When early pages fail (for
example `403`, JavaScript shell, or binary MIME), `WebSearch` keeps filling up
from later search results within `[web.fetch] budget_secs` until `read_pages`
readable pages are reached. When Exa answered and a site refuses a page, times
out, needs JavaScript or serves a binary file, Bricks uses the page text Exa returned (up
to 8,000 characters).

The result contains, in order:

1. The provider line, with every attempt.
2. The results (`[S1] title, url`) and their snippets.
3. Each page read (`[S1 · D1]`), or why it was not read.
4. The passages, each with its source, document, heading path and character
   range.
5. What was left out: other passages, the budget, duplicates.

**Tavily.** Bricks shows Tavily's own excerpts under each result. It downloads
no page and runs no BM25 ranking, so there is no list of pages read, no
passages and no `D` ids. Tavily chooses by meaning, across languages, where
BM25 only matches words.

* An excerpt can reach about 2,400 characters per result with
  `mode = "advanced"` in `[web.search.tavily]`. The default mode is `basic`.
* All excerpts share `excerpt_budget_chars`. The first results keep their whole
  excerpt, and later ones get at least a short part. The output names the
  results that were shortened.
* A chunk already shown for an earlier result is dropped.
* `read_pages: 0` gives short results without the excerpts. Other values make
  no difference.
* To read a whole page, call `WebFetch` with its URL.

No second model call is made.

### `WebFetch`

Input: `url` or `doc` (`D1`...), `max_chars` (characters, default 20 000, max
40 000), `offset` (characters), `question`, `pattern`, `toc` (boolean),
`full` (boolean), `format` (`markdown`, `raw` or `json_summary`), `refresh`.

* **No `question`, `pattern` or `toc`.** You get the Markdown in order, one window at a time. The
  output says which characters are shown, the next offset and how many remain.
  Truncated windows starting at `offset = 0` also list leading headings with
  their offsets.
* **With `question`.** You get the passages most related to the question (bounded
  by `max_chars` when provided), and how many were left out. When matches are
  weak or absent, the output returns the table of contents with offsets and at
  most one passage.
* **With `pattern`.** Case-insensitive regex or substring matches across lines,
  with surrounding context lines and character offsets. When nothing matches in
  the stored extraction of an HTML page, it searches the full conservative
  `<body>` extraction and marks those offsets with `full=true`.
* **With `toc: true`.** Markdown headings with their character offsets.
* **With `full: true`.** Reads or searches the full conservative `<body>`
  extraction of a stored HTML page instead of the Readability extraction.
* **`raw`.** The decoded text as served, paged the same way.
* **`json_summary`.** A summary of a JSON document.
* A page is downloaded once per session. Later windows, `doc`, and a restored
  session read the stored copy. `refresh: true` downloads it again.
* **When the page cannot be read.** `WebFetch` always tries the real page
  first. If the site refuses (`401`, `403`, `429`, `5xx`), times out, needs
  JavaScript, or serves an unreadable PDF or other binary file, `WebFetch` uses
  the full text Tavily gave for that URL in an earlier search. The output says
  so and warns that layout and code may be damaged. Other errors, such as `404`
  and `410`, are reported as they are.
* Tavily's full text is kept in memory for the last 40 pages of the running
  session, and is lost on restart. It is never the first choice because it
  often loses code indentation. Once `WebFetch` has used it for a page, that
  copy is stored, but the site is tried again at the next read. It never
  replaces a page already read from the site.
* Output compression does not change the text of the web tools.

## Storage and safety

* Each document (`D1`, `D2`...) is kept with the session's saved originals
  under `web/` (`D1.raw`, `D1.md`, `index.json`). It survives a restore and is
  deleted with the session.
* When `[web.store] max_session_bytes` (default 64 MiB) is exceeded, the
  oldest documents are removed. `[web.store] search_ttl_secs` (default 900; 0
  disables expiry) controls how long `WebSearch` reuses stored pages, while
  direct `WebFetch` reads remain cached until `refresh: true`.
* Page text is untrusted content. It is shown as data. Nothing in it changes
  permissions, configuration, tools or prompts.

## Measuring

`cargo run --release -p bricks-web --example measure_web` runs on a local
synthetic corpus (`crates/bricks-web/tests/fixtures`). It prints sizes,
estimated tokens, and timings for extraction and ranking. Run it to get
current numbers.

## Dependencies

| crate | why |
|---|---|
| `dom_smoothie` 0.18.2 | Readability extraction |
| `dom_query` 0.28 | DOM, selectors, Markdown writer |
| `bm25` 2.3.2 | BM25 scoring (own tokenizer) |
| `encoding_rs` 0.8.42 | charsets |
| `hickory-resolver` 0.26.3 | DNS for every HTTP client, so the policy checks see the answers the client uses |
