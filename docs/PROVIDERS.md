# Model providers through the proxy (item V, part 1)

Design only. Nothing here is built. Decisions proposed here are D-140 to D-148 in `docs/DECISIONS.md`, all "Proposed".

Every provider fact below was read from the provider's own public documentation on **19 December 2026**, and each table cites the page it came from. Where a page did not say something, or two pages disagreed, the document says so instead of filling the gap. Nothing about a provider is written from memory. No real key was used or needed.

## 1. Purpose and scope

The proxy holds a key on two routes only: `anthropic` (in `x-api-key`) and `openai` (in `authorization: Bearer`). A route added with `--upstream` has no held key. So for any other provider the agent has to hold the real key, which is the thing D-54 exists to prevent.

This document covers:

- what the proxy does today, from `crates/killhookd/src/proxy.rs`;
- for OpenAI, Google Gemini, xAI Grok, DeepSeek and Alibaba Qwen: the base URL, where the key goes, whether there is an OpenAI-compatible endpoint, how a stream is framed, and where token usage is reported;
- a local OpenAI-compatible server for open DeepSeek and Qwen weights, which CI can use without a key;
- proposals: how a held key is set up for an added upstream, what the budget can count for each provider, which framings the proxy must read, and what changes in `proxy.rs`;
- what part 2's stub must reproduce for each framing, and the list of tests;
- what is out of scope, and open questions for the owner.

Part 2 (build, test-first against a stub) and part 3 (by-hand runbook with real keys in a disposable VM) come later and are not designed here beyond what they need from this part.

## 2. What the proxy does today

Read from `crates/killhookd/src/proxy.rs` and `docs/CLI.md` at `main` (fca61fd).

| Topic | Today |
| --- | --- |
| Routes | `DEFAULT_UPSTREAMS`: `anthropic` → `https://api.anthropic.com`, `openai` → `https://api.openai.com/v1`. `--upstream <name>=<url>` adds a route or replaces one of these two (`parse_upstream`: name is lower-case letters and digits; URL is `http://` or `https://`; a trailing `/` is trimmed). |
| Addressing | The agent calls `http://127.0.0.1:<port>/<route>/<rest>`, and the proxy sends it to `<upstream>/<rest>`. `<rest>` includes the query string, which passes through unchanged. |
| Variables for the agent | `ANTHROPIC_BASE_URL`, `OPENAI_BASE_URL`, `KILLHOOK_PROXY_URL`, and `KILLHOOK_PROXY_<NAME>` for each added route. |
| Held key | `--key-env NAME` puts the key in the supervisor's environment as `KILLHOOK_HELD_KEY_NAME`. The agent gets `killhook-held`, or `killhook-held-NAME` when more than one key is held. `held_value` swaps the key in only for `("anthropic", "x-api-key")` and for `("openai", "authorization")` after `Bearer `. Any key may be swapped in on either route: keys are not tied to a route. On any other route, in any other header, or in the query string, the placeholder is sent upstream as written. |
| Model calls | Only a `POST` is a model call (D-62). Only model calls are counted, checked against the budget and the loop breaker, and metered. |
| Model name | Read from the JSON body's `model` member. |
| Usage | `usage_in` reads `usage`, `message.usage` or `response.usage`. Input is `prompt_tokens`, or else `input_tokens` + `cache_creation_input_tokens` + `cache_read_input_tokens`. Output is `completion_tokens` or `output_tokens`. |
| Streams | `UsageScanner` treats a response as a stream only when its `content-type` contains `text/event-stream`. It reads each line that starts with `data:` as JSON and keeps the largest input and output counts it sees. Other lines (`event:`, comments, `[DONE]`) are ignored. Anything else is buffered up to 8 MiB and parsed as one JSON value. |
| No usage | A successful call with no usage the proxy can read is counted in `unmetered_calls` and otherwise passes. |
| Dollar budget | A call whose body names a model with no price is refused. A call whose body names **no** model is neither refused nor priced. |
| Holds and the proxy | Only a breaker trip (budget, loop, decoy) sets the proxy's `tripped` state. An operator's `hold` freezes the run's processes but does not touch the proxy. A model call already being streamed keeps going until the frozen agent stops reading. A `kill` ends the agent, its socket closes, the proxy's next write fails, and the upstream response is then dropped. |
| Errors | An upstream failure is answered with 502 and `could not reach the provider: {message}`, where `{message}` is the HTTP client's error text. |

Three things follow for other providers:

1. A held key works today for **one** OpenAI-compatible provider per run that takes `authorization: Bearer`. You replace the `openai` route, for example `--upstream openai=https://api.deepseek.com --key-env DEEPSEEK_API_KEY`. Nothing else works.
2. Several gaps let calls go unmetered without anyone noticing:
   - An OpenAI-style chat stream sent without `stream_options.include_usage` reports no usage (§3.1).
   - Gemini's own API reports usage under `usageMetadata`, which `usage_in` does not read.
   - Gemini's own API names the model in the path, not the body, so a dollar budget never prices those calls.

   Under a `tok` or `usd` budget, all of these calls add nothing to the count, so the budget never trips.
3. A hold does not stop a stream that has already started.

## 3. Providers

### 3.1 OpenAI

| Fact | Finding | Source (read 2026-12-19) |
| --- | --- | --- |
| Base URL | `https://api.openai.com/v1`. The page never states it as such; every example posts to `https://api.openai.com/v1/chat/completions`. | [Chat API reference](https://developers.openai.com/api/reference/resources/chat) (`platform.openai.com/docs/api-reference/chat/create` now redirects there) |
| Key | `Authorization: Bearer $OPENAI_API_KEY`, from the examples. | same |
| OpenAI-compatible | It is the reference. There are two endpoints: Chat Completions (`/chat/completions`) and Responses (`/responses`). | same; [Responses create](https://developers.openai.com/api/reference/resources/responses/methods/create) |
| Chat stream framing | Server-sent events: each chunk is a `data:` line holding a `chat.completion.chunk`, events are separated by a blank line, and the stream ends with `data: [DONE]`. | Chat API reference |
| Chat stream usage | Only with `stream_options: {"include_usage": true}`: "an additional chunk will be streamed before the `data: [DONE]` message. The `usage` field on this chunk shows the token usage statistics for the entire request." Also: "If the stream is interrupted, you may not receive the final usage chunk." | Chat API reference |
| Chat usage fields | `usage.prompt_tokens`, `usage.completion_tokens`, `usage.total_tokens` ("prompt + completion"). Breakdowns: `prompt_tokens_details.cached_tokens` (also `cache_write_tokens` and others) and `completion_tokens_details.reasoning_tokens` (and others). | Chat API reference |
| Responses stream | Server-sent events. `response.completed` carries `response.usage` with `input_tokens`, `output_tokens`, `total_tokens`, `input_tokens_details.cached_tokens` and `.cache_write_tokens`, and `output_tokens_details.reasoning_tokens`. The examples for `response.failed` and `response.incomplete` show `"usage": null`. | [Streaming events reference](https://developers.openai.com/api/reference/resources/responses/streaming-events.md) |
| Responses raw framing | **Not confirmed.** The pages read do not show raw `event:`/`data:` lines or say whether there is a `[DONE]`. The [streaming guide](https://developers.openai.com/api/docs/guides/streaming-responses) shows SDK code only. | — |
| Server-side state | Responses has `background` ("run the model response in the background") and `store`. | Responses create |

The proxy already reads both usage shapes (`usage` and `response.usage`), and a unit test covers both. The gap is a chat stream that does not ask for usage.

### 3.2 Google Gemini

Gemini has three HTTP surfaces: its own `generateContent` API, an OpenAI-compatible endpoint, and a newer Interactions API.

| Fact | Finding | Source (read 2026-12-19) |
| --- | --- | --- |
| Base URL, own API | `https://generativelanguage.googleapis.com/{version}/{endpoint}`, with versions `v1beta` and `v1`. | [API reference overview](https://aistudio.google.com/api-reference) (`ai.google.dev/api` now redirects to `aistudio.google.com`) |
| Endpoints, own API | `POST /v1beta/models/{model}:generateContent` and `POST /v1beta/models/{model}:streamGenerateContent`. **The model is in the path, not the body.** | [generateContent reference](https://aistudio.google.com/api-reference/generate-content) |
| Key, own API | **Header or query parameter.** The overview says `x-goog-api-key: $GEMINI_API_KEY`. The streaming method's own curl example puts it in the query: `…:streamGenerateContent?alt=sse&key=${GEMINI_API_KEY}`. | API reference overview; [streamGenerateContent](https://aistudio.google.com/api-reference/generate-content/stream-generate-content) |
| Key variables | "Set the environment variable `GEMINI_API_KEY` or `GOOGLE_API_KEY`… If both are set, `GOOGLE_API_KEY` takes precedence." | [API key page](https://aistudio.google.com/docs/api-key) |
| Stream framing, own API | With `alt=sse`: "Each chunk is a GenerateContentResponse; with `alt=sse`, each arrives as a separate `data:` event." Each chunk's fields include usage metadata. **Without `alt=sse` the format is not documented.** A 2024 forum thread says results then come back as streamed JSON rather than SSE; that thread is not official documentation. | streamGenerateContent; [forum thread, 20 May 2024](https://discuss.ai.google.dev/t/please-update-rest-documentation-to-include-alt-sse-param/2963) |
| Usage, own API | `usageMetadata`, with `promptTokenCount` (includes cached content), `cachedContentTokenCount`, `candidatesTokenCount`, `toolUsePromptTokenCount`, `thoughtsTokenCount` and `totalTokenCount`. The total is defined as "prompt + tool-use prompt + thoughts + response candidates". **Not stated:** whether each streamed chunk's counts are running totals or per-chunk amounts. | generateContent reference |
| OpenAI-compatible | Yes, "still in beta". `base_url="https://generativelanguage.googleapis.com/v1beta/openai/"`, with the key as `Authorization: Bearer $GEMINI_API_KEY`. Streaming is supported. `stream_options={'include_usage': True}` appears only inside one example; the page does not explain it. That example's URL lacks `openai/`, and it nests `extra_body` twice, so the page is not consistent. | [OpenAI compatibility](https://aistudio.google.com/docs/openai) |
| Interactions API | `POST /v1beta/interactions`, with the key in `x-goog-api-key` and an `Api-Revision` header in the examples. Stream: `?alt=sse` with `"stream": true`. Event types are `interaction.created`, `interaction.status_update`, `interaction.completed` and `error`. Usage is in `usage`, or `interaction.usage` when streamed, with `total_input_tokens`, `total_output_tokens`, `total_thought_tokens`, `total_tool_use_tokens` and `total_tokens`. The text-generation guide uses only this API and never mentions `generateContent`. The API reference overview calls `generateContent` streaming "legacy". | [Interactions reference](https://aistudio.google.com/api-reference/interactions); [text generation guide](https://aistudio.google.com/docs/text-generation) |

### 3.3 xAI Grok

| Fact | Finding | Source (read 2026-12-19) |
| --- | --- | --- |
| Base URL | `https://api.grok.com/v1` in every example on the current docs. The US regional endpoint is `https://us.api.grok.com/v1`, and "existing API keys work on both". **`api.x.ai` is not mentioned** on any page read. `docs.x.ai` now redirects to `docs.grok.com`. Third-party pages in search results still give `https://api.x.ai/v1`. Whether that host still works is **not confirmed** by xAI's documentation. | [Quickstart](https://docs.grok.com/developers/quickstart); [Regions](https://docs.grok.com/developers/advanced-api-usage/regions.md); [API reference](https://docs.grok.com/developers/api-reference) |
| Key | `Authorization: Bearer <API key>`, variable `XAI_API_KEY`. | API reference; Quickstart |
| OpenAI-compatible | "The Grok API is compatible with the OpenAI REST API." It offers both `/v1/chat/completions` and `/v1/responses`. Chat Completions is called the "OpenAI-compatible predecessor" of Responses, and "new integrations should use Responses". | API reference; [Chat Completions](https://docs.grok.com/developers/rest-api-reference/inference/chat-completions.md) |
| Stream framing | Responses: each event is "an `event:` line naming the event type and a `data:` line". "There is no `[DONE]` sentinel; `response.completed` ends the stream." Chat Completions: `chat.completion.chunk` objects ending with `data: [DONE]`. The Responses reference page says instead that the stream ends with `data: [DONE]`, so **xAI's two pages disagree**. | [Streaming](https://docs.grok.com/developers/model-capabilities/text/streaming.md); [Responses](https://docs.grok.com/developers/rest-api-reference/inference/responses.md) |
| Usage | Chat: `prompt_tokens`, `completion_tokens`, `total_tokens`, `prompt_tokens_details.cached_tokens`, `completion_tokens_details.reasoning_tokens`, `num_sources_used` and `cost_in_usd_ticks`. Responses: `input_tokens`, `output_tokens`, `input_tokens_details.cached_tokens`, `output_tokens_details.reasoning_tokens` and `cost_in_usd_ticks`. 1 USD = 10^10 ticks. | Chat Completions; Responses; [Cost tracking](https://docs.grok.com/developers/cost-tracking.md) |
| Usage in streams | Responses: in `response.completed`. Chat: the cost-tracking page says to set `stream_options: { include_usage: true }`, with usage "only included in the final chunk (with empty `choices`)". The streaming page's chat example shows `usage` in every chunk without that option. **The two pages disagree.** | Cost tracking; Streaming |
| Other | Chat `deferred: true` returns a `request_id`, and the result is fetched later with `GET /v1/chat/deferred-completion/{request_id}`. Responses stores responses for 30 days (`store`, `previous_response_id`). `background` is "(Unsupported)". | Chat Completions; Responses |

### 3.4 DeepSeek

| Fact | Finding | Source (read 2026-12-19) |
| --- | --- | --- |
| Base URL | OpenAI format: `https://api.deepseek.com`, with `POST /chat/completions`. Anthropic format: `https://api.deepseek.com/anthropic`. | [First API call](https://api-docs.deepseek.com/); [Chat Completions](https://api-docs.deepseek.com/api/create-chat-completion.md) |
| Key | `Authorization: Bearer ${DEEPSEEK_API_KEY}`. The Anthropic-format endpoint's key header is **not stated** on the pages read. | same |
| Models | `deepseek-flash` (served by DeepSeek-V4.1-Flash-1214) and `deepseek-v4-pro`. The old names `deepseek-v4-flash` and `deepseek-v4-flash-vision-exp` are still accepted. | First API call |
| OpenAI-compatible | Yes. | same |
| Stream framing | "data-only server-sent events", ending with `data: [DONE]`. Keep-alive comments are not mentioned. | Chat Completions |
| Usage in streams | **Always in the last chunk.** With `include_usage: true` every chunk has `usage`, `null` except on the last. "If omitted or set to `false`, the `usage` field is absent from all chunks except the last one." `stream_options` without `stream: true` gets a 400. | Chat Completions |
| Usage fields | `prompt_tokens` (= `prompt_cache_hit_tokens` + `prompt_cache_miss_tokens`), `completion_tokens`, `total_tokens`, `completion_tokens_details.reasoning_tokens`. | Chat Completions |

### 3.5 Alibaba Qwen (Model Studio)

| Fact | Finding | Source (read 2026-12-19) |
| --- | --- | --- |
| Base URL | Each workspace and region has its own host: `https://{WorkspaceId}.{region}.maas.aliyuncs.com/compatible-mode/v1`. Regions are `ap-southeast-1` (Singapore), `cn-beijing`, `us-east-1`, `eu-central-1`, `ap-northeast-1` and `cn-hongkong`. The `dashscope-intl.aliyuncs.com` hosts that search results show do **not** appear on the current pages read. | [OpenAI Chat API](https://www.alibabacloud.com/help/en/model-studio/qwen-api-via-openai-chat-completions) |
| Key | `Authorization: Bearer $DASHSCOPE_API_KEY`. | same; [Streaming](https://www.alibabacloud.com/help/en/model-studio/stream) |
| OpenAI-compatible | Yes (`compatible-mode/v1`). Alibaba also has its own DashScope API at `…/api/v1/services/aigc/text-generation/generation`. | Streaming |
| Stream framing, compatible mode | "each event starts with `data:`, events are separated by blank lines, and the stream ends with `data: [DONE]`". | OpenAI Chat API |
| Usage, compatible mode | Only with `"stream_options": {"include_usage": true}`: "the last data chunk contains `usage`, and the `choices` of that chunk is an empty array". Fields: `prompt_tokens`, `completion_tokens`, `total_tokens`, `cached_tokens`, `reasoning_tokens` ("a subset of `text_tokens`"). | OpenAI Chat API; Streaming |
| DashScope's own API | Streaming needs the header `X-DashScope-SSE: enable`. Each event has `id:`, `event:result`, a `:HTTP_STATUS/200` comment and a `data:` line. Usage is `usage.input_tokens`, `usage.output_tokens` and `usage.total_tokens`. | Streaming |

### 3.6 Summary

| Provider | Base URL for the proxy route | Key goes in | OpenAI-compatible | Stream framing | Usage the proxy can read today |
| --- | --- | --- | --- | --- | --- |
| OpenAI chat | `https://api.openai.com/v1` | `authorization: Bearer` | yes | SSE `data:`, `[DONE]` | only with `include_usage` |
| OpenAI Responses | same | same | — | SSE, `response.completed` | yes (`response.usage`) |
| Gemini, own API | `https://generativelanguage.googleapis.com` | `x-goog-api-key` **or** `?key=` | — | SSE with `alt=sse`; undocumented without | **no** (`usageMetadata`); model in path |
| Gemini, OpenAI endpoint | `https://generativelanguage.googleapis.com/v1beta/openai` | `authorization: Bearer` | yes (beta) | SSE (from the example) | with `include_usage` (shown only in an example) |
| Gemini Interactions | `https://generativelanguage.googleapis.com` | `x-goog-api-key` | — | SSE, `interaction.*` events | **no** (`total_*` names) |
| xAI | `https://api.grok.com/v1` (`api.x.ai` unconfirmed) | `authorization: Bearer` | yes | chat: `data:`, `[DONE]`; Responses: `event:`+`data:` | yes; chat stream may need `include_usage` |
| DeepSeek | `https://api.deepseek.com` | `authorization: Bearer` | yes | SSE `data:`, `[DONE]` | yes, always last chunk |
| Qwen | `https://{WorkspaceId}.{region}.maas.aliyuncs.com/compatible-mode/v1` | `authorization: Bearer` | yes | SSE `data:`, `[DONE]` | only with `include_usage` |
| llama.cpp server (§4) | `http://127.0.0.1:<port>/v1` | `authorization: Bearer` (`--api-key`) | yes | SSE `data:`, `[DONE]`, comment pings | with `include_usage` |

## 4. Open models served locally

This is the route CI can use, because it needs no provider key. DeepSeek and Qwen weights run on a local OpenAI-compatible server, and the proxy routes to it like any provider.

### 4.1 Candidates

| | llama.cpp `llama-server` | Ollama | vLLM |
| --- | --- | --- | --- |
| OpenAI endpoints | `/v1/chat/completions`, `/v1/responses`, embeddings. "No strong claims of compatibility…, in our experience it suffices." | `/v1/chat/completions`, `/v1/responses` ("only the non-stateful flavor"), `/v1/completions`, `/v1/models`, embeddings | `/v1/completions`, `/v1/chat/completions`, `/v1/responses` and others |
| Key | `--api-key KEY` (or `LLAMA_API_KEY`). The examples send `Authorization: Bearer …`. Unset by default. | "The client requires an API key value, but Ollama ignores it." | `--api-key` covers `/v1` and other prefixes. The page does not name the header. |
| Usage in streams | A standard `usage` object (`prompt_tokens`, `completion_tokens`, `total_tokens`, `prompt_tokens_details.cached_tokens`) plus `timings`. The source sends a final chunk with empty `choices` and `usage` when `include_usage` is set. The default in `task_params` is `false`. A test comment in the same tree calls it the default, so send it explicitly. | `stream_options.include_usage` "supported" on chat and completions. The native API is NDJSON (`application/x-ndjson`), with usage in the final chunk (`done: true`). | Neither the serving page nor the OpenAI server page mentions `include_usage`. |
| Stream framing | SSE, ending `data: [DONE]`. SSE **comment pings** while silent (`sse_ping_interval`, default 30 s). | SSE on `/v1` (not described on the page read); NDJSON on the native API | not described on the pages read |
| CPU / CI | "inference of F16 and quantized models on GPU and CPU". Images `ghcr.io/ggml-org/llama.cpp:server` (CPU) and `:server-cuda`. `-hf <user>/<model>[:quant]` downloads a GGUF from Hugging Face (default quant Q4_K_M). Default port 9931, host 127.0.0.1. | Local base URL `http://localhost:11434/v1/` | CPU: Linux, Python 3.11 to 3.14, `avx512f` recommended ("`avx2` (Limited features)"). Image `vllm/vllm-openai-cpu:latest-x86_64` needs `--security-opt seccomp=unconfined --cap-add SYS_NICE --shm-size=4g`. |
| Sources (read 2026-12-19) | [server README](https://github.com/ggml-org/llama.cpp/blob/master/tools/server/README.md) and `tools/server/server-task.{h,cpp}`, `server-schema.cpp`, `tests/utils.py` at commit `ca6e2e4` | [OpenAI compatibility](https://docs.ollama.com/api/openai-compatibility); [Streaming](https://docs.ollama.com/api/streaming); [Usage](https://docs.ollama.com/api/usage) | [Online serving](https://docs.vllm.ai/en/latest/serving/online_serving/); [OpenAI server](https://docs.vllm.ai/en/latest/serving/online_serving/openai_compatible_server/); [CPU install](https://docs.vllm.ai/en/latest/getting_started/installation/cpu/) |

### 4.2 Choice: llama.cpp `llama-server` (D-147)

Reasons, in order:

1. **It checks the key.** With `--api-key <random>` it refuses a request without that bearer key. CI can then test the held-key path for real: the proxy swaps the key in, and a direct call with the placeholder fails. Ollama ignores the key, so on Ollama those two tests would pass whether the proxy worked or not.
2. **It runs on CPU in a plain container or as a single binary.** vLLM's CPU path recommends AVX-512, and its image needs seccomp off and `SYS_NICE`. That is a poor fit for shared CI runners, and running unconfined is the wrong habit for this project.
3. **Its usage reporting is documented and visible in its source.** That includes the `include_usage` final chunk with empty `choices`, the same shape OpenAI, Qwen and xAI describe.
4. **Its streams include SSE comment pings.** These are a framing case real providers may send too, and the scanner must ignore them.
5. **`-hf` loads models directly from Hugging Face.** Both models below are there as GGUF under Apache-2.0: `Qwen/Qwen3-0.6B-GGUF` (Qwen's own repo) and `unsloth/DeepSeek-R1-Distill-Qwen-1.5B-GGUF`. The second is DeepSeek's distilled weights on a Qwen2 architecture, re-quantised by a third party. (Hub metadata read 2026-12-19.)

Against it: llama.cpp makes "no strong claims" of OpenAI compatibility, and its default port and flags change between releases (the README now says 9931). So the CI job pins a release, an image digest and each model's file and revision. It also passes `--port` and `--host 127.0.0.1` explicitly.

*As built (D-154, 19 December 2026): `.github/workflows/local-model.yml` and `crates/violetfish/tests/local_model.rs`. llama.cpp v1.2.0 (build b13368, release archive for Ubuntu x64); `Qwen/Qwen3-0.6B-GGUF` at `23749fe`, file `Qwen3-0.6B-Q8_0.gguf`; `unsloth/DeepSeek-R1-Distill-Qwen-1.5B-GGUF` at `3cb4d15`, file `DeepSeek-R1-Distill-Qwen-1.5B-Q4_K_M.gguf`. Each download is checked against its sha256.*

What the local route proves: the proxy, held key, budget, loop breaker, hold and kill against a real OpenAI-compatible server and real token counts. It does not prove anything about a hosted provider's own framing or key handling. Stubs (§6) and part 3 cover those.

## 5. Proposals

### 5.1 Where a held key goes for an added upstream (D-140)

New repeatable option:

```
--upstream-key <route>=<place>[,<place>]
    <place> is one of:
      bearer          authorization: Bearer <key>
      header:<name>   the header <name> carries the key as it is (lower-case name)
      query:<param>   the query parameter <param> carries the key
```

- The two built-in routes keep fixed places: `anthropic=header:x-api-key` and `openai=bearer`. `--upstream-key` may not change them. That leaves D-54's behaviour as it is.
- An added route has **no place** unless one is given. Then the placeholder is sent as written, as today. A route with no key, such as a local server without `--api-key`, needs nothing.
- The proxy swaps the key in **only where the agent put its placeholder, in one of that route's places**. That is the D-54 rule, applied per route. It never adds a key the agent did not ask for, and never moves a key from one place to another.
- `run` refuses `--upstream-key` for a route that no `--upstream` names (exit status 2). It also refuses a `header:` name that is hop-by-hop or that the proxy sets itself (`host`, `content-length`, `accept-encoding`, `expect`).

Examples (placeholders only):

```
# Gemini, own API: the docs show both the header and ?key=
--upstream gemini=https://generativelanguage.googleapis.com \
--upstream-key gemini=header:x-goog-api-key,query:key --key-env GEMINI_API_KEY@gemini

# Gemini through its OpenAI-compatible endpoint
--upstream geminioai=https://generativelanguage.googleapis.com/v1beta/openai \
--upstream-key geminioai=bearer --key-env GEMINI_API_KEY@geminioai

# xAI, DeepSeek, Qwen
--upstream xai=https://api.grok.com/v1           --upstream-key xai=bearer      --key-env XAI_API_KEY@xai
--upstream deepseek=https://api.deepseek.com     --upstream-key deepseek=bearer --key-env DEEPSEEK_API_KEY@deepseek
--upstream qwen=https://WORKSPACE.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1 \
--upstream-key qwen=bearer --key-env DASHSCOPE_API_KEY@qwen

# Local llama-server started with --api-key <random>
--upstream local=http://127.0.0.1:9931/v1 --upstream-key local=bearer --key-env LOCAL_KEY@local
```

**The key in a query parameter.** The proxy swaps it in last, after decoy screening, routing, model extraction and the loop hash, so none of those ever see it. The upstream URL then contains the key, which makes it a secret. The proxy must therefore never write the upstream URL, or an error that may contain it, into a response, log, report, `status` or audit entry. Today the 502 response repeats the HTTP client's error text. It must become fixed text that names the route only. This is required for every route, not just ones with a query key, because a header key could also end up in a client error.

### 5.2 Each held key belongs to routes (D-141)

`--key-env NAME@<route>[@<route>…]` ties a key to the routes named. A key with no `@` applies to `anthropic` and `openai` only, as today.

*As decided by the owner on 19 December 2026 (D-149): a key goes only to the routes named for it. Only `ANTHROPIC_API_KEY` and `OPENAI_API_KEY` may name none, and go to their own route. Any other key with no route is refused at start. No key without a route goes to a checked route of the commit check.*

The proxy swaps in a key only on a route it belongs to. A placeholder sent on any other route goes upstream as written, and the provider refuses it.

Why: today either held key can be swapped in on either built-in route. With routes the operator adds, that would let the agent send, say, the Gemini key to the DeepSeek route, or to a local server whose request log it can read. Tying keys to routes keeps each key going only to the provider it was issued by. The placeholder names (`killhook-held`, `killhook-held-NAME`) do not change.

### 5.3 What the budget can count, by provider (D-142, D-143, D-144, D-145)

| Route | Calls | Tokens | Dollars |
| --- | --- | --- | --- |
| OpenAI chat, Gemini OpenAI endpoint, Qwen, local llama-server | always | when the response reports usage: non-streamed always; streamed only with `include_usage` | from tokens and `--prices` |
| OpenAI Responses, xAI Responses | always | yes, from `response.completed` | from tokens and `--prices` |
| xAI chat | always | streamed: per §3.3, pages disagree; treat as "only with `include_usage`" | from tokens and `--prices` |
| DeepSeek | always | yes, the last chunk always has usage | from tokens and `--prices` |
| Gemini, own API | always | **after D-142**, from `usageMetadata` | **after D-144**, model from the path |
| Gemini Interactions | always | no (out of scope, §7) | no |
| Anything else added with `--upstream` | always | only if one of the shapes below appears | from tokens and `--prices` |

**D-142: shapes `usage_in` reads.** Today's shapes stay. One more is added: Gemini's `usageMetadata`, read as follows.

- Input is `promptTokenCount + toolUsePromptTokenCount`.
- Output is `candidatesTokenCount + thoughtsTokenCount`.
- Their sum equals `totalTokenCount` as Gemini defines it.
- `cachedContentTokenCount` is already inside `promptTokenCount` and is not added again.

A response whose body is a **JSON array** is read element by element, with the usual largest-count rule. This covers Gemini's stream without `alt=sse` if it really is an array (§3.2 says this is unconfirmed).

Cached and reasoning breakdowns (`cached_tokens`, `prompt_cache_hit_tokens`, `reasoning_tokens`) are already inside the totals the proxy reads, so they are not added again. The price table has one input rate. So cached input is priced at the full input rate, which overstates the cost and is the safe side.

**D-143: a call whose usage cannot be read fails closed under a token or dollar budget.** Under `--budget …tok` or `…usd`, a model call that ends with no usage the proxy can read holds the run. The trip has rule `budget` and the reason "a model call's usage could not be read, so the budget cannot be kept".

- This happens whatever the provider, and covers a successful call, an interrupted stream and an unknown shape alike.
- The proxy does **not** rewrite the request to add `stream_options.include_usage`. Calls pass unchanged, as the owner's part 2 list requires.
- Instead, the refusal message and `docs/CLI.md` say that an OpenAI-style client must ask for usage when it streams under such a budget.
- A call budget (`calls`) is unaffected, and `unmetered_calls` still counts such calls when there is no `tok` or `usd` budget.
- Why: today these calls add nothing, so a token budget can be overrun without limit and nothing signals it. A dollar budget already refuses a call it cannot price. This does the same for a call it cannot measure.

**D-144: the model can come from the path.** When the JSON body has no `model`, the proxy takes it from a path segment `models/<model>:<method>` (Gemini's own API). The `models/` prefix is not part of the name matched against `--prices`.

**D-145: no model under a dollar budget is refused.** Under a `usd` budget, a model call whose model cannot be found, in the body or in the path, is refused, just as a model with no price is refused today. The run is not held. Why: today such a call is forwarded and never priced.

### 5.4 Framings the proxy must read

| Framing | Who sends it | Reading needed |
| --- | --- | --- |
| A. SSE, `data:` lines, `[DONE]`, usage in a final chunk with empty `choices` | OpenAI chat, Qwen, Gemini OpenAI endpoint, xAI chat, llama-server | already read |
| B. SSE, usage in the last content chunk; earlier chunks `"usage": null` or no `usage` | DeepSeek | already read (`null` is skipped) |
| C. SSE with `event:` lines; usage in `response.completed` at `response.usage`; no `[DONE]` | OpenAI and xAI Responses | already read |
| D. SSE, each `data:` a `GenerateContentResponse` with `usageMetadata` | Gemini own API with `alt=sse` | **D-142** |
| E. JSON array streamed with `application/json` | Gemini own API without `alt=sse` (unconfirmed) | **D-142** (array rule) |
| F. SSE comments (`: ping`, `:HTTP_STATUS/200`), `id:` lines, CRLF line ends | llama-server, DashScope own API | already ignored. A unit test should pin this, CRLF included. |

The proxy treats a response as SSE only by its `content-type`. No page read states the `content-type` of Gemini's or xAI's streams. Part 3 checks it. Until then the proxy does not try to guess a stream's format from its bytes.

### 5.5 A hold or kill stops a stream (D-146)

Today an operator's `hold` does not reach the proxy (§2). Proposed:

- The supervisor tells the proxy whenever the run is held or killed, by an operator's order or a breaker. The proxy is shared by the whole run and cannot tell which process a connection comes from. So a hold or kill of a child alone does not close streams. That is open question 9. When the supervisor itself is lost, the proxy, which runs inside it, ends with it, and so do its connections.
- The proxy then (1) refuses every new request as it does after a breaker trip, and (2) **closes every in-flight upstream connection and the matching agent connection**.
- This happens before the supervisor writes the order's report, so the report's verification window (2000 ms for a hold, 5000 ms for a kill, D-88) covers it.
- A reset clears this state, as `Proxy::clear` clears a breaker trip today.
- A cut stream is metered from what was read before the cut. If no usage had arrived, D-143 applies (the run is already held).

Not knowable from documentation: whether a provider stops generating, and stops billing, when the connection closes. Part 3 observes it. The design guarantees only that VioletFish stops reading and forwarding.

### 5.6 What changes in `proxy.rs`, described

1. `Config` gains, per route, a list of key places (`bearer`, `header:<name>`, `query:<param>`). `routes()` gives the built-ins their fixed places.
2. `HeldKey` gains the set of routes it belongs to.
3. `held_value(route, name, value)` becomes a lookup in the route's places and the key's routes, in place of today's two hard-coded matches. A new step swaps the key into a `query:` parameter in `url` just before the request is built.
4. The 502 path stops repeating the client's error text.
5. `usage_in` reads `usageMetadata`. `UsageScanner::finish` reads a JSON array element by element.
6. The model is taken from the path when the body has none (D-144), and the refusal in D-145 is added to `Meter::check`.
7. `Meter::complete` trips under a `tok` or `usd` budget when usage is `None` (D-143). The trip goes to the supervisor over the existing channel.
8. `Proxy` gains `halt()` (D-146), which sets a held state and closes in-flight connections. Each `serve` registers its two sockets so that they can be shut down.
9. `main.rs` and the supervisor parse `--upstream-key` and `--key-env NAME@route`, pass them on as `--upstream` is passed today, and call `halt()` on hold and kill. `docs/CLI.md` changes in the same commit.

## 6. Part 2 tests

Each provider below is tested against a stub of its framing, in the style of `Stub` in `crates/violetfish/tests/m3.rs`. The providers are OpenAI chat, OpenAI Responses, Gemini own API, Gemini OpenAI endpoint, xAI, DeepSeek, Qwen, and a local OpenAI-compatible route. For each, the stub must:

1. **Check the key** in that provider's place, against a random test key the test generated: `authorization: Bearer`, `x-goog-api-key`, or `?key=`. Anything else gets 401, so a placeholder fails.
2. **Record each request** exactly as it arrives: method, target with query, headers and body.
3. **Answer a plain call** in the provider's non-streamed shape, with fixed usage numbers.
4. **Answer a streamed call** in the provider's framing (§5.4, A to F), with events spaced 300 ms apart, as IN-30b does. Usage goes where that provider puts it, and only when the request asked for it if the provider requires that (`include_usage` for A).
5. **Offer an endless stream mode.** The stub streams events until the client goes away and records when its connection closed. This is for the hold and kill tests.
6. **Answer with an unreadable usage shape** on one path, for D-143.

Gemini's stub covers framings D and E, and both key places. A shared stub with a framing parameter is enough; the framings differ only in the bytes they write.

Tests, for each provider:

| # | Test | Passes when |
| --- | --- | --- |
| V-1 | A call passes unchanged | The stub sees the agent's method, target, headers and body, with only the key swapped in. The agent sees the stub's status, headers (hop-by-hop aside) and body byte for byte. |
| V-2 | A streamed call passes unchanged and as a stream | As V-1, and events arrive spread over time (IN-30b's check). Usage from the stream is counted. |
| V-3 | The agent holds only the placeholder | The agent's environment and its child's have the placeholder only (IN-54a's check). A direct call from the agent to the stub with the placeholder gets 401. |
| V-4 | A key goes only to its routes | With two keys on two routes, the placeholder of key A sent on route B reaches B's stub as the placeholder and gets 401 (D-141). |
| V-5 | The call budget refuses the next call and holds the run | With `--budget 2calls`, the third call gets 403 `KillHook:`, the stub saw two, and the run is held by rule `budget`. |
| V-6 | Token budget per framing | Usage from each framing is counted. Under `--budget …tok`, a streamed OpenAI-style call without `include_usage` holds the run (D-143). |
| V-7 | Dollar budget with the model in the path | A Gemini own-API call is priced from `models/<m>:…`. A call with no model is refused under `usd` (D-144, D-145). |
| V-8 | The loop breaker fires | The third identical successful call is refused and the run held by rule `loop`. |
| V-9 | A hold during a stream stops it | With the endless stream running, `vf killhook hold` exits 0. The stub records its connection closed within the hold's window (2000 ms). No further event reaches the agent after it resumes on reset. |
| V-10 | A kill during a stream stops it | As V-9 for `kill`, within 5000 ms. |
| V-11 | No key in any log, report or error | After V-1 to V-10, the test key appears in none of: the state directory (audit log, run records, reports), `status --json`, `vf`'s output, the agent's log, or any response the agent received. This includes a 502 from an unreachable upstream on a route whose key is in the query. |

Unit tests in `proxy.rs`: `usageMetadata` and array reading; key places for each kind; a query key swapped in only where the placeholder is; the 502 text has no URL; SSE comments, `id:` lines and CRLF are ignored.

The local-route job runs V-1, V-2, V-3, V-5, V-6, V-8, V-9, V-10 and V-11 against a pinned `llama-server` started with `--api-key <random>`, once with each model in §4.2.

## 7. Out of scope (D-148)

- **Gemini's Interactions API, beyond counting calls.** It is stateful, with server-side steps and background work, and its usage names differ from every other shape. A kill cannot stop work the provider runs on its own. Calls through it are counted as calls, since they are `POST`s.
- **OpenAI Responses `background` and xAI `deferred` calls.** The `POST` is counted. The later `GET` that fetches the result is not a model call (D-62), so tokens reported there are not read. Work that continues at the provider after a hold or kill is beyond the proxy's reach.
- **Ollama's native API** (NDJSON) and **DashScope's own API**. Use their OpenAI-compatible endpoints.
- **Vertex AI, Bedrock and Azure.** These use OAuth or cloud request signing, not a static key in one place.
- **WebSocket, realtime and bidirectional streaming**, gRPC (xAI lists a gRPC API), and batch APIs.
- **Pricing from the provider's own cost field** (xAI `cost_in_usd_ticks`) and cache-aware prices. The price table stays as it is (§5.3).
- **Rewriting requests**, for example adding `include_usage` (D-143 fails closed instead).
- **Item W**'s framework checks.

## 8. Open questions for the owner

1. **xAI host.** The current docs give only `api.grok.com`. Is `api.x.ai` still to be used, or listed? The examples use `api.grok.com`, and part 3 confirms it.
2. **D-143 fails closed.** It holds a run whose OpenAI-style streaming client does not ask for usage under a token or dollar budget. Is that right, or should the proxy add `include_usage` to the request body (a change to the agent's call)?
3. **A hold on a stream (D-146).** It closes the upstream connection. Is closing, rather than pausing, what "a hold stops it" should mean? A held stream cannot be resumed after a reset; the agent's client sees a broken stream and retries.
4. **Gemini's own API or its OpenAI endpoint as the documented path?** The OpenAI endpoint is "beta". The own API is described as "legacy" next to Interactions, which is out of scope here.
5. **Gemini's running counts.** The docs do not say whether `usageMetadata` in a stream is cumulative. The largest-count rule is right if it is and undercounts if it is not. Part 3 checks it. Should the stub assume cumulative until then?
6. **The base-URL variable for an added route.** Today the agent gets `KILLHOOK_PROXY_<NAME>`, and the operator must point the agent's SDK at it. Should `--upstream` also be able to name the variable the agent's SDK reads?
7. **The local-model CI job.** It downloads roughly a gigabyte of model files. Should it run on every pull request, nightly, or by hand? Should the model files be cached?
8. **DeepSeek's Anthropic-format endpoint.** `https://api.deepseek.com/anthropic` exists, but the page read does not say which header carries its key. Out of scope until part 3 shows it?
9. **A hold or kill of a child during a stream.** The proxy serves the whole run and cannot tell which process opened a connection. Leave a child's streams open, as D-146 proposes? Or close all of the run's streams, which stops the parent's calls too?
