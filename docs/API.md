# Fabstir LLM Node API Documentation

## Overview

The Fabstir LLM Node provides a RESTful HTTP API and WebSocket interface for interacting with the P2P LLM marketplace. This API enables clients to request inference from available models, monitor node health, stream real-time responses, and verify results with cryptographic proofs (EZKL).

## Base URL

```
http://localhost:8080
```

Default configuration uses `127.0.0.1:8080`. This can be modified in the API configuration.

## Authentication

The API supports optional API key authentication. When enabled, requests must include an API key in the header.

### Headers

```http
X-API-Key: your-api-key-here
```

### Configuration

API authentication is configured through `ApiConfig`:

```rust
ApiConfig {
    require_api_key: true,
    api_keys: vec!["key1", "key2"],
    // ... other settings
}
```

## Rate Limiting

Default rate limit: **60 requests per minute per IP address**

When rate limit is exceeded, the API returns:
- Status Code: `429 Too Many Requests`
- Header: `Retry-After: 60`

## Endpoints

### Health Check

Check the health status of the node.

#### Request

```http
GET /health
```

Also available as `GET /v1/health` (an alias with the same handler and response),
kept for consistency with the rest of the `/v1/*` surface; the SDK browser build
probes `/v1/health` for host-health checks and node discovery.

#### Response

```json
{
  "status": "healthy",
  "issues": null
}
```

Or when issues are present:

```json
{
  "status": "degraded",
  "issues": ["High memory usage", "Model cache full"]
}
```

#### Status Codes

- `200 OK` - Node is operational
- `503 Service Unavailable` - Node is experiencing issues

---

### Version Information

Get detailed version information and feature flags for the node.

#### Request

```http
GET /v1/version
```

#### Response

```json
{
  "version": "8.28.0",
  "build": "v8.28.0-hls-passthrough-2026-04-11",
  "date": "2026-04-11",
  "features": [
    "multi-chain",
    "base-sepolia",
    "opbnb-testnet",
    "chain-aware-sessions",
    "auto-settlement",
    "websocket-compression",
    "rate-limiting",
    "job-auth",
    "dual-pricing",
    "native-stable-pricing",
    "end-to-end-encryption",
    "ecdh-key-exchange",
    "xchacha20-poly1305",
    "encrypted-sessions",
    "session-key-management",
    "ecdsa-authentication",
    "perfect-forward-secrecy",
    "replay-protection",
    "gpu-stark-proofs",
    "risc0-zkvm",
    "cuda-acceleration",
    "zero-knowledge-proofs",
    "s5-proof-storage",
    "off-chain-proofs",
    "proof-hash-cid",
    "host-side-rag",
    "session-vector-storage",
    "384d-embeddings",
    "cosine-similarity-search",
    "chat-templates",
    "model-specific-formatting",
    "s5-vector-loading",
    "encrypted-vector-database-paths",
    "cpu-ocr",
    "paddleocr-onnx",
    "cpu-vision",
    "florence-2-onnx",
    "image-to-text",
    "image-description",
    "vision-20mb-body-limit",
    "host-side-web-search",
    "brave-search-api",
    "duckduckgo-fallback",
    "bing-search-api",
    "search-caching",
    "search-rate-limiting",
    "inference-web-search",
    "streaming-web-search",
    "websocket-web-search",
    "audit-f4-compliance",
    "model-id-signature",
    "cross-model-replay-protection",
    "session-model-query",
    "audit-remediation",
    "model-validation",
    "dynamic-model-discovery",
    "sha256-model-verification",
    "host-authorization-cache",
    "image-generation",
    "websocket-image-generation",
    "http-image-generation",
    "diffusion-sidecar",
    "prompt-safety-classifier",
    "output-safety-classifier",
    "image-generation-billing",
    "image-content-hashes",
    "auto-image-routing",
    "thinking-mode",
    "per-request-thinking",
    "default-thinking-mode-env",
    "glm4-default-thinking",
    "new-jobmarketplace-proxy",
    "dispute-window-fix",
    "contract-dispute-window-query",
    "dispute-window-buffer",
    "glm4-context-aware-system-prompt",
    "set-token-pricing",
    "per-token-erc20-pricing",
    "token-pricing-usdc-env",
    "transcoder-sidecar",
    "video-audio-transcoding",
    "transcoder-rest-client",
    "transcoder-jwt-auth",
    "transcoder-billing",
    "transcoder-rate-limiter",
    "websocket-transcode-handler",
    "transcode-progress-streaming",
    "http-transcode-endpoints",
    "docker-transcoder-sidecar",
    "transcoding-quality-metrics",
    "transcoding-gop-proofs",
    "transcoding-merkle-tree",
    "transcoding-proof-checkpoints",
    "transcoding-job-validation"
  ],
  "chains": [84532, 5611],
  "breaking_changes": [
    "BREAKING: Proof signatures now include modelId as 4th parameter (AUDIT-F4, v8.13.0)",
    "BREAKING: Signature format changed from 84 bytes to 116 bytes (v8.13.0)",
    "FEAT: Node queries sessionModel(sessionId) from JobMarketplace before signing (v8.13.0)",
    "FEAT: Prevents cross-model replay attacks (v8.13.0)",
    "FEAT: Model validation enforces host authorization at startup (v8.14.0)",
    "FEAT: Dynamic model discovery from ModelRegistry contract (v8.14.0)",
    "FEAT: SHA256 hash verification of model files (v8.14.0)",
    "FEAT: REQUIRE_MODEL_VALIDATION env var for gradual rollout (v8.14.0)",
    "CONTRACT: Updated to remediated contracts - JobMarketplace: 0x9513..., ProofSystem: 0xE8DC... (v8.13.0)",
    "SECURITY: Implements AUDIT-F4 recommendation from pre-report security audit (v8.13.0)",
    "FEAT: Web search now works in streaming mode (HTTP streaming and WebSocket) (v8.7.5)",
    "FEAT: Added host-side web search for decentralized AI inference (v8.7.0+)",
    "FEAT: Added POST /v1/search endpoint for direct web search",
    "FEAT: Added web_search, max_searches, search_queries fields to InferenceRequest",
    "FEAT: Added web_search_performed, search_queries_count, search_provider to InferenceResponse",
    "FEAT: Support Brave Search API, Bing Search API, and DuckDuckGo (no API key) providers",
    "FEAT: Added TTL-based search result caching (default 1 hour)",
    "FEAT: Added search rate limiting (configurable via SEARCH_RATE_LIMIT_PER_MINUTE)",
    "FEAT: Added WEB_SEARCH_ENABLED, BRAVE_API_KEY, BING_API_KEY environment variables",
    "FEAT: Added WebSocket message types: SearchRequest, SearchStarted, SearchResults, SearchError",
    "Added POST /v1/ocr endpoint for OCR using PaddleOCR (CPU-only)",
    "Added POST /v1/describe-image endpoint for image description using Florence-2",
    "Added word spacing post-processing for English OCR output (v8.6.6)",
    "Increased body limit to 20MB for vision endpoints to support large images (v8.6.7)",
    "FEAT: Text-to-image generation via SGLang Diffusion sidecar (v8.16.0)",
    "FEAT: Encrypted WebSocket image generation with E2E encryption (v8.16.0)",
    "FEAT: POST /v1/images/generate HTTP endpoint (v8.16.0)",
    "FEAT: Three-layer content safety pipeline for image generation (v8.16.0)",
    "FEAT: Per-session rate limiting for image generation (v8.16.0)",
    "FEAT: Node-side image intent detection with AUTO_IMAGE_ROUTING env var (v8.16.1)",
    "FEAT: Auto-routes image prompts to diffusion sidecar when intent detected (v8.16.1)",
    "FEAT: Per-request thinking/reasoning mode via 'thinking' field (v8.17.0)",
    "FEAT: Harmony maps thinking to Reasoning: none/low/medium/high in system prompt (v8.17.0)",
    "FEAT: GLM-4 maps thinking to /think or /no_think prefix (v8.17.0)",
    "FIX: Dispute window now queried from contract disputeWindow() at startup (v8.17.5)",
    "FEAT: Transcoder sidecar integration for video/audio transcoding via REST API (v8.25.0)",
    "FEAT: POST /v1/transcode and GET /v1/transcode/:task_id HTTP endpoints (v8.25.0)",
    "FEAT: Encrypted WebSocket transcoding with progress streaming via action: transcode (v8.25.0)",
    "FEAT: Transcoding billing (duration x resolution x codec x encryption factors) (v8.25.0)",
    "FEAT: Per-session transcoding rate limiter (3 per 5-min window) (v8.25.0)",
    "FEAT: TRANSCODER_ENDPOINT and FABSTIR_TRANSCODER_JWT env vars (v8.25.0)",
    "FEAT: Transcoding trustless verification with quality metrics, GOP proofs, Merkle tree (v8.26.0)",
    "FEAT: isEncrypted default changed from false to true for transcoding (v8.26.0)",
    "FEAT: transcode_progress gains gopInfo field; transcode_complete gains proofTreeCID, proofTreeRootHash, qualityMetrics (v8.26.0)",
    "FIX: GLM-4 default system prompt now context-aware for RAG (v8.17.6)",
    "CONTRACT: JobMarketplace fresh proxy 0xD067...adA4 (v8.17.4)",
    "FEAT: Node calls setTokenPricing(USDC, price) after registerNode() (v8.18.0, F202614977)",
    "FEAT: TOKEN_PRICING_USDC env var for custom USDC pricing (v8.18.0)",
    "CONTRACT: NodeRegistry getNodePricing() reverts for ERC20 without setTokenPricing (v8.18.0)",
    "FEAT: Stream cancellation via stream_cancel WebSocket message (v8.19.0)",
    "FEAT: True token-by-token streaming at generation speed (v8.19.1)",
    "BREAKING: setTokenPricing removed — use setModelTokenPricing(bytes32,address,uint256) (v8.20.0)",
    "FEAT: Context usage reporting with prompt_tokens, completion_tokens in responses (v8.21.0)",
    "FIX: finish_reason correctly returns 'length' when max_tokens is hit (v8.21.0)",
    "FEAT: Configurable penalties via REPEAT_PENALTY, FREQUENCY_PENALTY, PRESENCE_PENALTY env vars (v8.21.3)",
    "FIX: GLM-4 default system prompt simplified — removed RAG instruction (v8.22.0)",
    "FIX: Added <|endoftext|> to GLM-4 stop tokens to match Ollama template (v8.22.3)",
    "FIX: Removed auto /think injection for GLM-4 — must be explicitly requested (v8.22.4)"
  ]
}
```

#### Response Fields

| Field | Type | Description |
|-------|------|-------------|
| `version` | String | Semantic version number (e.g., "8.6.7") |
| `build` | String | Full build string with feature tag and date |
| `date` | String | Build date (YYYY-MM-DD) |
| `features` | Array<String> | List of supported features |
| `chains` | Array<Integer> | Supported blockchain network IDs |
| `breaking_changes` | Array<String> | Notable changes from previous version |
| `contentChecks` | Object | LTX content checks: mode, pinned bundle hash and breaker state (dynamic) |
| `capabilities` | Object | Runtime host capabilities (v8.67.2+). A field absent here (older node) means unknown, not false |
| `capabilities.imageInput` | Boolean | `true` only when this host has a vision path configured: a VLM sidecar client (`VLM_ENDPOINT` non-blank), or (v8.69.0+) a vision projector loaded with a model (`LLAMA_MMPROJ_PATH`, see [Native image input](#native-image-input-v8690)). It is a host property, not a model property: a text-only model can read images through the host's sidecar. When `false`, a chat message carrying images is refused with `IMAGE_INPUT_UNAVAILABLE` (see [Image input](#image-input-v8672)) |
| `capabilities.sessionContextReuse` | Boolean | v8.67.4+. `true` exactly when this host has `LLAMA_SESSION_CONTEXT_REUSE` on (see [Session context reuse](#session-context-reuse-v8673)). A client must not send context-compaction prompts to such a host: the node keeps the conversation inside the context itself. `false` when the setting is off or no model engine is loaded |
| `capabilities.sessionHistoryCompaction` | Boolean | v8.68.0+. `true` exactly when this host has `SESSION_HISTORY_COMPACTION` on (see [History compaction](#history-compaction-v8680)): once a chat no longer fits the model's window, the model's input starts with a summary of the oldest messages, written by the host. `false` when the setting is off. A client's own compaction stays off on every host that lists `session-conversation-history`, whatever this says |
| `capabilities.sessionHistoryKeptDocuments` | Boolean | v8.78.0+. `true` exactly when this host summarises (`SESSION_HISTORY_COMPACTION`) and keeps attached documents through it (`SESSION_HISTORY_KEEP_ATTACHMENTS` not `false`); see [Attached documents and images](#attached-documents-and-images-v8780). Whether a given turn kept them is said by that turn's `stream_end.usage` |
| `capabilities.sessionHistoryKeptImages` | Boolean | v8.78.0+. `sessionHistoryKeptDocuments`, and the host reads chat images natively (a model with a projector): held images are kept as documents are |
| `capabilities.conversationSummary` | Boolean | v8.79.0+. `true` exactly when this host summarises (`SESSION_HISTORY_COMPACTION`), offers tool calling for its chat model, and that model's window is 8,192 tokens or more; then `features` also carries the marker `conversation-summary-v1`. A client may then ask for a summary of a conversation it holds (see [A summary on request](#a-summary-on-request-v8790)) |
| `capabilities.sessionDepositLeft` | Boolean | v8.80.0+. `true` once the host has a checkpoint manager (so it can be `false` in the first moments after start, or for good on a host whose manager could not be built); then `features` also carries the marker `deposit-tokens-left`. Such a host sends `deposit_tokens_left` for the sessions it holds a count of (see [The host's tokens-left figure](#the-hosts-tokens-left-figure-v8800)); a host that says `true` can still send no figure for a given session. Where the field is absent, a client keeps its own count |
| `capabilities.sessionCloseGraceSecs` | Number | v8.81.0+. How long, in seconds, this host keeps a card chat after its last connection closed without leaving on purpose (see [A reloaded card chat keeps its session](#a-reloaded-card-chat-keeps-its-session-v8810-marker-session-close-grace)): the host setting `SESSION_CLOSE_GRACE_SECS` (default 900) on a host that serves card sessions, else `0`. When above 0, `features` also carries the run-time marker `session-close-grace`. Test the marker or this number, never the static feature name `reload-grace`, which every 8.81.0 node lists |
| `capabilities.thinking` | Object | v8.82.0+ (feature `thinking-levels`). Which thinking level a chat on this host uses when the client sends no `thinking` value, whether the model takes the value at all, and which values differ: `supported`, `default`, `levels`, `sameAs`, plus `messages` with the same four fields for tool calling turns on a host where `toolCalling` is true. Worked out by the node from its own templates and settings. See [Thinking levels](#thinking-levels-v8820). Absent on an older node, and on a node that could not work it out: unknown |

#### History compaction (v8.68.0+)

A host setting, off by default: `SESSION_HISTORY_COMPACTION=true` (unset, empty or `false` leaves the node as it was in
8.67.12; any other value stops the node at start). Every node from 8.68.0 lists the feature
`session-history-compaction` in `GET /v1/version`; whether a host has it on is
`capabilities.sessionHistoryCompaction`. It applies to encrypted WebSocket chats, the ones the host keeps the
conversation for.

- **What it does.** A host keeps a chat's whole stored conversation in the model's input while it fits (the window
  rule of 8.67.6: nothing leaves until the prompt passes seven eighths of the context, then the oldest messages leave
  in steps of half that). Without this setting the messages that leave are simply gone from the model's view. With it,
  the host writes a summary of them and the model's input becomes: the summary, then the recent messages word for
  word. The summary sits inside the first user turn of the prompt, between two label lines.
- **When.** Once per step of the window, inside the turn that causes it: about every half window of new conversation
  (57,000 tokens on a 131,072 token host). Between steps the same summary is used and nothing is written. At the
  next step the old summary and the messages that left since are summarised together.
- **Cost.** The summary's tokens are not billed, are not part of the job's proof and are not published in
  checkpoints. `prompt_tokens` in the usage report includes the summary, as it includes all history; prompt tokens
  are never billed. Room for the summary (context / 64 tokens, between 256 and 2,048, plus 64) is kept free when the
  window is chosen, so a chat reaches its first step that much sooner.
- **The wait.** The turn that writes a summary starts later: the host reads the messages that left and writes the
  summary before it reads the turn's own prompt. Before it starts it sends
  `{"type":"history_compaction","state":"started","limit_secs":90,"session_id":"...","id":...}` (plain JSON, no
  content), so a client can say so. There is no "done" frame: the first token is the sign. The work has a time limit,
  `SESSION_HISTORY_COMPACTION_MAX_SECS` (default 90, between 10 and 600), counted from the moment the host starts
  preparing the turn, so before the frame is sent. From 8.68.1 the frame carries that limit as `limit_secs`: the
  summary is written or abandoned within `limit_secs` of the frame arriving, and the host then reads the turn's own
  prompt. A client's first-token wait from the frame should be `limit_secs` plus its usual allowance for a turn's
  read. On 8.68.0 the field is absent.
- **If it cannot be written** (the time limit, an engine error, an empty reply), the turn runs without a summary,
  exactly as in 8.67.12, and the host does not try again until the window moves on. A failed summary never fails a
  turn.
- **What a client is told.** `stream_end.usage.history_messages_summarised`: how many stored messages the summary in
  this turn's input stands for. Present whenever `history_messages_held` is. `0` means no summary was used (the
  setting is off, it was switched off for the prompt, nothing has left the window yet, or it could not be written).
  `summarised + used <= held`; when a summary is in use the first `summarised` stored messages are summarised and the
  last `used` are word for word, and the three add up.
- **Attached documents.** On 8.68.0 to 8.77.0, and on any turn without the arrays of the next section, a summary
  says what a document was and its key points; it does not keep its text, and a client should go on sending a
  document again when the message that carried it is not among the *used* ones. From 8.78.0 see the next section.
- **Going back.** The stored messages are kept; the summary is only how the model sees the old ones. When the client
  goes back to before the summarised part, the summary is dropped; if the shorter conversation fits the window the
  model sees the real messages again.
- **Per-prompt switch.** A prompt may carry `history_compaction` (boolean; read from the encrypted payload first,
  then from the outer message). `false`: no summary for this turn and no room kept for one, as on a host with the
  setting off. `true` or absent: the host's setting. It cannot turn compaction on where the host has it off. The
  host keeps no per-chat state for it: a client that has it off for a chat sends `false` on each prompt of that chat.
- **Not covered.** A client that sends the whole conversation itself (8.67.9), an aside, the REST route and the
  unencrypted WebSocket request: none of them uses the host's stored conversation. From 8.79.0 a client that holds
  its conversation as `messages` can ask the host for a summary of it instead (see
  [A summary on request](#a-summary-on-request-v8790)); that summary is a billed reply, this one is free.
- **Restart.** The summary lives in memory with the conversation, leaves with it when the job settles, and is lost
  with it at a restart (`history_messages_held: 0` in the next acknowledgement).

#### Attached documents and images (v8.78.0+)

On a host that summarises, the documents the user attached and the images the host still holds stay in the model's
input when their messages leave the window. Setting `SESSION_HISTORY_KEEP_ATTACHMENTS`: unset, empty or `true` = on
wherever `SESSION_HISTORY_COMPACTION` is on; `false` = off (8.77.0 exactly); any other value stops the node at start.
It needs a model window of 65,536 tokens or more. Feature marker `session-history-kept-attachments`; capabilities
`sessionHistoryKeptDocuments` and `sessionHistoryKeptImages`.

- **What a document is.** A block inside a user message, on lines of their own: an opening line
  `=== FILE: <name> ===` (a `User: ` label directly in front of it on the same line is allowed and is not part of the
  block), the text, and a closing line `=== END OF FILE ===`. When a line is compared, a `\r`, spaces and tabs at its
  END are ignored; nothing is ignored at its start. A closing line pairs with the NEAREST opening line before it; an
  opening line met while another waits replaces it; a closing line with none waiting is ordinary text. In a whole
  transcript stored as one message, marker lines after a line beginning `Assistant: ` are ordinary text until a line
  beginning `User: `. At most 64 blocks are recognised in one message. Two blocks are the same document when their
  text, name line included, is byte for byte the same. A document whose own text holds a line that is exactly a
  marker is cut at that line: a client should alter such a line inside a document's text when it builds the block.
  Assistant messages are never searched.
- **What the model sees.** The summary, then one block holding every live document of the summarised messages word
  for word (and one image per held image), then the recent messages exactly as stored. Messages are never
  rewritten. Between steps of the window the block does not change, so consecutive prompts still extend one another.
- **The cap.** Attachments in view may take up to three quarters of the usable window (86,016 tokens of a 131,072
  window). Past that the least recently sent go first (a document sent again is the most recent). A dropped
  attachment is summarised as before, and the model is told in its input that it is no longer in view, by name for
  the six most recent documents; a message whose attachment was dropped leaves the window with it.
- **What a client is told.** On every turn this applies to, `stream_end.usage` carries four arrays beside the
  history counts, each always present, empty when it has no entry:
  `history_documents_kept`, `history_documents_dropped`, `history_images_kept`, `history_images_dropped`. Each entry
  is `[message, ordinal]`: `message` is the index of a stored message (0 is the first the host holds; the numbering
  `history_messages_held` counts), `ordinal` counts that message's FILE blocks as the rule above finds them, in text
  order (or its images in the order they were sent), from 0. Every FILE block and image of every stored message
  BEFORE the window is in exactly one array of its kind: `kept` when the model's input holds it in full on this
  turn, `dropped` when it does not. Numbers only: no name, text or digest (the frame is not encrypted). The arrays
  are absent when it does not apply (the setting off, the prompt's `history_compaction: false`, a window under
  65,536, a new message that cannot run on its own, a client-held conversation, an aside, a tool-calling turn, the
  last-10 fallback when the host cannot count tokens, REST, the plaintext WebSocket); a client then follows the
  8.77.0 rule above.
- **A client's rule.** A document of a message that is not among the used ones is in the model's view exactly when
  its position is in `history_documents_kept`; anything else (listed dropped, or not listed at all because the host
  did not recognise the block) was not. Sending a document again makes it the most recent, so when they do not all
  fit, send again only what the user still needs.
- **Cost.** Nothing new is billed, proven or published; `prompt_tokens` includes the kept block. No document name,
  text or digest is logged.

#### Native image input (v8.69.0+)

A host setting, off by default: `LLAMA_MMPROJ_PATH` (with `LLAMA_MMPROJ_SHA256`, required; the node hashes the file at
start and refuses to start on a mismatch). With it, the model at `MODEL_PATH` reads images attached to a chat message
through its own vision projector: no VLM sidecar and no text description in between. `capabilities.imageInput` is
`true`; every node from 8.69.0 lists the feature marker `native-image-input`. A host without the setting behaves as
before (the VLM sidecar if `VLM_ENDPOINT` is set, else `IMAGE_INPUT_UNAVAILABLE`).

- **Encrypted WebSocket chats only.** Images travel as today, `images: [{data, format}]` (base64) inside the encrypted
  payload. The bytes decide the format (PNG, JPEG, WebP, GIF first frame); `format` is ignored. An image is decoded in
  memory, never written to disk, and downscaled to what the model uses (`LLAMA_IMAGE_MAX_TOKENS` x 1,024 pixels).
- **Later turns.** The images stay with their message while it is in the model's window (sent once; a follow-up can
  ask about them). A regenerate of an image message (same text, no `images`) keeps its images (`images_carried`); an
  edit does not; new images replace them. Past the chat's budget (`LLAMA_IMAGE_SESSION_MAX_BYTES`, default 128 MiB)
  the host releases images of messages already out of the window, which then show the model
  `[An image was attached here; the host no longer holds it.]`. Images leave memory with the session (cut, clear,
  settlement). An aside reads its images and keeps none; a client-held conversation gets the new message's images only.
- **Limits and refusals** (an `error` frame then `stream_end` with `tokens_used: 0`; nothing billed):

| Case | Code |
|---|---|
| Images on the plaintext WebSocket of such a host | `IMAGE_INPUT_UNAVAILABLE` ("only on encrypted sessions") |
| Images for another model than the one with the projector | `IMAGE_INPUT_UNAVAILABLE` |
| Images in a session with a LoRA adapter | `IMAGE_INPUT_UNAVAILABLE` |
| More than `MAX_IMAGES_PER_MESSAGE` (default 8) | `IMAGE_INPUT_TOO_MANY` |
| More than `LLAMA_IMAGE_MESSAGE_MAX_BYTES` (default 40 MB, decimal) of decoded images on one message | `IMAGE_INPUT_TOO_MANY` (size form) |
| An image that cannot be read | `IMAGE_INPUT_FAILED` (the whole message) |
| The chat holds its budget of images (in-window images are never released) | `IMAGE_INPUT_TOO_MANY` (start a new chat) |
| The host holds its budget (`LLAMA_IMAGE_HOST_MAX_BYTES`, default 1 GiB) | `IMAGE_INPUT_TOO_MANY` (try later) |
| The host is busy reading other chats' images (no decode slot within 60 s; two images are decoded at once host-wide) | `IMAGE_INPUT_BUSY` ("This host is busy reading other images. Nothing was billed. Try again in a moment.") |

  The checks run in that order: projector for the model, adapter, count, the message total, decoding.
  `IMAGE_INPUT_BUSY` is new in this release; a client that does not know it shows it as any other error (the SDK
  passes unknown codes through). A message whose images wait for the model behind another chat's reply is not
  refused: it waits, as a text message does.
- **Start-up.** A malformed `LLAMA_IMAGE_*` or `LLAMA_MMPROJ_*` setting (or `WS_MAX_MESSAGE_BYTES`) refuses the start
  on every host, with or without a projector. So does `LLAMA_MMPROJ_PATH` when the node will not load the model at
  `MODEL_PATH` (`DISABLE_LLM` set, or no file there): a configured projector is never silently unused.
- **Transport.** From 8.69.0, on every host, `/v1/ws` accepts messages and frames up to `WS_MAX_MESSAGE_BYTES`
  (default 128 MiB; before, 64 MiB per message and 16 MiB per frame, which closed the connection on about 6 MB of
  images sent as base64 inside hex). A larger message still closes the connection.
- **Billing.** Images are prompt input and are not billed; only generated reply tokens are, as before.
  `stream_end.usage` of a turn whose prompt holds images gains `image_tokens` (context cells the images take, never
  billed) and `images_carried` (images taken over by a regenerate); both absent otherwise. `vlm_tokens` never appears.
- **Proof commitment.** A prompt with images commits (the same keyed HMAC as any prompt) the bytes:
  `"fabstir-prompt-images-v1"`, the byte length of the text as u64 big-endian, the rendered prompt with each image
  marker replaced by `<image>`, the image count as u32 big-endian, then the SHA-256 of each image's original bytes
  (what the client sent, after base64 decoding), in render order (earlier messages' images first, then the new
  message's; within a message, the order sent). A prompt with no image commits its text exactly as before.
- **Privacy.** No image byte, hash, format or file name is logged, published in a checkpoint or written to disk;
  the checkpoint's user text never carries an image or marker.

#### Session context reuse (v8.67.3+)

A host setting, off by default: `LLAMA_SESSION_CONTEXT_REUSE=true` (unset, empty or `false` leaves the node as it was
before 8.67.3). Every node from 8.67.3 lists the feature `session-context-reuse` in `GET /v1/version`, whether the
setting is on or off: the tag says the node has the code and the extraction change below, not that reuse is on.
From 8.67.4 `capabilities.sessionContextReuse` in `GET /v1/version` says whether the setting is on.

- **What it does.** The node keeps one llama context alive between the turns of one encrypted WebSocket chat session,
  so a follow-up turn decodes only its new tokens instead of the whole conversation. One context is kept at a time, for
  one owner: the connection, the session id, the job id and a tag derived from the session key must all match. A request
  from anyone else (another session, REST, a session with no key, a LoRA session) never uses it and causes it to be
  dropped first.
- **What a client sees.** Nothing changes on the wire. Follow-up turns start sooner. For a given prompt, `tokens_used`,
  the context usage figures (`prompt_tokens` is the whole prompt, reused or not), `finish_reason`, cancellation and
  billing are computed exactly as without reuse.
- **History window when on.** The prompt is built from all the session's stored history that fits, not the last 10
  messages: everything is kept while it fits `n_ctx - n_ctx/8`; past that the oldest whole exchanges are dropped in steps
  of half that budget, so the start of the prompt moves rarely (one full prefill each time it does). From 8.67.6 this
  window is used on every host, whatever the setting (before, a host without it rendered the last 10 messages).
- **Going back, when on.** The node reads a labelled transcript (`User: ...` / `Assistant: ...`, the Platformless
  UI's form) against its stored conversation, using the stored replies as anchors (each directly after an `Assistant:`
  label and before a `User:` label, in order). When the last stored reply is in the transcript the turn is an ordinary
  one, even if older messages were replaced by a summary. When it is not, but earlier stored replies are, the client
  has regenerated or edited a message or branched: the stored history is cut after the last reply the transcript
  still holds, and everything after it is the new message. The first message sent again on its own restarts the
  history. A client that sends only its new message is not affected, with one exception: after a single exchange,
  the first message sent again word for word restarts the history. From 8.67.6 every host follows the client back,
  whatever the setting. A message that is itself a labelled transcript beginning with `User:` and holding some but
  not the last of the stored replies is read as going back and cuts the stored history.
- **Every host from v8.67.6.** The history window, going back and asides described here no longer depend on the
  setting: every host with a loaded model builds an encrypted WebSocket chat's prompt from all the stored history that
  fits, follows the client when it goes back, and answers an aside on its own. Before 8.67.6 a host without the setting
  rendered the last 10 stored messages, so a document in the first message left the model's view after five
  exchanges. Only the kept context itself (the quick follow-up) still needs the setting; without it each turn reads the
  whole conversation.
- **What the model saw (v8.67.6).** On an encrypted session `stream_end.usage` carries `history_messages_held` and `history_messages_used`.
  A message is one stored user turn or one stored reply (an exchange is two). *Held* is what the host has stored for
  the session when it builds the prompt: after any cut on going back, before the new turn is added; `0` means the
  host holds nothing for this session (a new session, or the host restarted). *Used* is how many of those are in the
  model's input: always the most recent ones, in one unbroken run, so the first `held - used` stored messages were
  not seen. Both are absent for an aside (it is answered without the stored conversation by design) and when the
  request names no session. The encrypted `session_init_ack` carries `history_messages_held` as well, so a client
  knows before its first prompt. A client that attached a document earlier should send its text again, in the new
  message, when the message that carried it is not among the used ones. Text sent before the host's last stored
  reply is ignored, and prompt tokens are never billed.
- **How far back is quick (v8.67.5).** Going back is quick only to a point the node has a snapshot for. It keeps
  three: the starts of the three most recent replies in the conversation. So a regenerate of any of the last three
  replies, or an edit of either of the last two messages, decodes at most one earlier reply and the new message.
  Going further back, or editing the first message of a chat, reads the whole conversation again. Going back drops
  the snapshots after the point restored, so straight after a step back there are fewer than three until the chat
  has grown again. From 8.67.5 the three exist after a full read as well (the first turn after an idle drop, a
  thinking change, a restart or another chat taking the context): before, a full read left one snapshot, and an
  edit of the message just sent paid the full read again.
- **Capability (v8.67.4).** `GET /v1/version` carries `capabilities.sessionContextReuse`: `true` exactly when the
  setting is on for the loaded engine, `false` otherwise. It is read at request time, like `imageInput`. A client
  should not send context-compaction prompts (a hidden "summarise the older messages" prompt on the chat session) to
  a host that reports `true`: the history window above already keeps the prompt inside the context, and a
  compaction prompt costs the chat its kept context. A hidden prompt of any kind must be sent only after the reply
  in progress has finished.
- **Asides (v8.67.4).** A prompt that holds stored replies but is not written in the chat shape (a compaction
  prompt is one: it opens with an instruction, not with a turn or a `[...]` block) is an aside: it is answered on
  its own, with no stored history in front of it and no kept context; neither the prompt nor its reply is stored in
  the session's history; and the stored history is left untouched. (Like any prompt, it is still part of the
  session's encrypted recovery record.) A step back (the cut described above) needs the chat shape: nothing stands
  before the first turn except `[...]` blocks (`[Instructions]`, `[Response style]`, `[Conversation summary]`). The
  history is then cut after the last reply the transcript still holds and everything after it is taken as the new
  message, so nothing the client sent is lost and the node agrees with the client again from the next turn. A
  reply the client holds only in part (a dropped connection) still anchors the transcript, wherever it stands; an
  empty copy does not. The first message sent again on its own restarts the history only for a client known to
  send transcripts (its later turns carry the `User:` label, or there is only one exchange so far).
- **When the kept context is dropped.** WebSocket close, settlement of the job, `LLAMA_SESSION_CONTEXT_IDLE_SECS`
  seconds without use (default 600), a request from another owner, model unload and an orderly stop. On drop the
  context's cache buffers are cleared and the kept token list and state snapshots are zeroised (logits, compute
  buffers and a request's own working copies are freed, not zeroised). Nothing is written to disk.
- **Extraction change, on every host (setting on or off).** Clients that send the conversation as one transcript have
  the latest user message extracted by finding the previous stored reply in it. From 8.67.3 the node first walks the
  stored conversation through the transcript in order (each stored message after the one before; a stored reply is
  looked for as stored and then without its `<think>...</think>` block, since a client may inline it either way) and
  splits after the last reply found that way. When the transcript does not hold the stored conversation in order, the
  rule before 8.67.3 applies (the first occurrence of the last reply), now also tried without the thinking block.
  Before, a short reply that occurred earlier in the conversation ("Yes.") returned part of the transcript as the new
  message, and a reply inlined without its thinking was not found, so the whole transcript was taken as the new
  message.

#### Settled sessions leave memory (v8.67.4)

On every host, with no setting: when the node settles a job, that job's conversation is removed from the node's
memory. That is the session's entry in the session store (history, vectors and settings, for the session id as a
number with or without the SDK's trailing `n`) and the messages buffered for its next encrypted checkpoint. A sweep
each minute removes anything a settled job still has there. Before 8.67.4 an entry stayed until the process stopped,
and the store refused new sessions once it held 1,000, after which a new chat had no node-side history.

A client sees nothing new. New work on a settled job was already refused with `SESSION_SETTLED`, so nothing reads
what is dropped. `encrypted_session_init` on a settled session still succeeds (it is how a dropped transcode's result
is fetched) and is followed by the `session_settled` notice as before. A session that is not settled is untouched: a
reconnect finds its history. A session whose id names no job is never removed this way. Feature tag:
`settled-history-release`.

#### Image input (v8.67.2+)

Chat messages may carry `images` (an array of `{ "data": "<base64>", "format": "png" }`) on the WebSocket
(`prompt`, `inference` and encrypted chat frames). The node reads each image through its VLM sidecar (OCR plus a
brief description) and adds the result to the prompt. Before 8.67.2 a node with no sidecar dropped the images
silently and answered as if none were sent. From 8.67.2 a message that carries images is refused BEFORE inference:

| Code | When | Billing |
|------|------|---------|
| `IMAGE_INPUT_UNAVAILABLE` | The host has no vision path (`capabilities.imageInput` is `false`), or the request came over `POST /v1/inference`, which never reads images | Nothing billed, no checkpoint tokens |
| `IMAGE_INPUT_FAILED` | The host has a vision path but could not read at least one of the images (both OCR and description failed, or the entry has no base64 `data` string). Entries with no `data` string are found before any sidecar call; reading stops at the first image the sidecar fails on | Nothing billed, including the sidecar tokens spent on images read before it |
| `IMAGE_INPUT_TOO_MANY` | More images on one message than the host's cap, `MAX_IMAGES_PER_MESSAGE` (default 8; unset, blank, 0 or not a number = 8). Checked before any sidecar call | Nothing billed |

On the WebSocket the refusal is an `error` frame `{ "type": "error", "code": ..., "message": ..., "session_id": ..., "id": <request id> }`
followed by `{ "type": "stream_end", "reason": "error", "tokens_used": 0, "id": <request id> }`, sent in the clear like the
other pre-inference refusals (the message never contains user content). The session stays open: resend without the images,
or pick a host whose `capabilities.imageInput` is `true`.

#### Tools on a `qwen4` host (v8.70.0+)

From 8.70.0 a host whose `MODEL_CHAT_TEMPLATE` is `qwen4` does not take tools yet. A conversation that carries tool
definitions, tool calls or tool results is refused BEFORE inference with `TOOL_CALLING_UNAVAILABLE`, and before any
attached image is read. It is refused wherever the conversation comes from:

- a client that sends the whole conversation itself as the prompt (8.67.9, for example the orchestrator's OpenAI daemon);
- a `conversation_context` that the client sends with the request (`POST /v1/inference` and the plaintext WebSocket; the
  encrypted WebSocket builds its history from the host's own store and takes no client context).

A conversation carries tools when any one of these holds: a `system` message holds a `<tools>` ... `</tools>` block; a
message has the role `tool` or `observation`; an `assistant` message holds a `<tool_call>`. A whole-conversation prompt
that the host cannot split into turns (for example a tool result that itself contains `<|im_end|>`) is refused as well
when it begins with `<|im_start|>` and either has a `tool` or `observation` turn or opens with a `system` turn that holds
a `<tools>` ... `</tools>` block. The refusal is the image refusals' pair on the
WebSocket, encrypted and plaintext: an `error` frame with the code, then `stream_end` with `tokens_used` 0. On
`POST /v1/inference` it is `400 {"error":"TOOL_CALLING_UNAVAILABLE","message":...}`. Nothing is billed, nothing is
stored in the session and nothing reaches the model. The message never contains user content and reads (from 8.71.0; 8.70.0 said "does not take tools yet" and named no form): "This host's model does not take tools written into a prompt, so a conversation that carries tool definitions, tool calls or tool results in that form was not run. Nothing was billed. Send the tools as `messages` and `tools` to a host whose /v1/version says capabilities.toolCalling is true, or send the conversation without tools." Only a `qwen4` host sends this code: a `chatml` host serves the same conversation exactly as before, and a
`qwen4` conversation without tools is served as usual.

#### A conversation the client holds: `client_held_conversation` (v8.72.0+, feature `client-held-conversation-mark`)

On the encrypted WebSocket the host keeps a chat's history and puts it in front of each new message, unless the
`prompt` is a conversation the client holds. Since 8.67.9 the host recognises that by shape (a ChatML conversation with
a system message or an earlier assistant turn). A client whose whole conversation is ONE user message, or plain text,
cannot be recognised that way: its independent requests would be answered as one growing chat. From 8.72.0 it can say so.

- **The field.** `client_held_conversation`, a boolean, in the ENCRYPTED PAYLOAD (never the outer frame).
- **`true`.** The `prompt` is the whole conversation. The host puts no stored history in front of the turn and stores
  nothing of the turn in the session history afterwards. A prompt already recognised by shape is handled as before. A
  single ChatML user turn or plain text is rendered exactly as the first message of a new chat. Asides, going back and
  summaries do not apply; images on the request belong to that message and are not kept; context reuse is unchanged (by
  token match); the user message still goes to the session's encrypted recovery record. On a host whose template is
  neither ChatML nor Qwen4 the prompt is one user message, as every prompt is there.
- **`false` or absent.** Today's behaviour, unchanged.
- **Not a boolean.** Refused before anything is read or billed: an `error` frame with the code `INVALID_REQUEST`, then
  `stream_end` with `tokens_used` 0.
- **Where.** Read on the encrypted WebSocket only. On a `messages` request a boolean is accepted and changes nothing
  (such a request is client-held by contract). The plaintext WebSocket and `POST /v1/inference` take the conversation
  from the client already and ignore the field.
- **Older hosts** ignore the field: check the feature marker before relying on it.

#### Tool calling (v8.71.0+)

From 8.71.0 a host can offer tool calling for its chat model, by the model's own chat template. The whole of it is
specified in **`docs/TOOL-CALLING-WIRE-CONTRACT.md`** (contract version 1), with test vectors in
`docs/tool-calling-vectors/`. In short:

- **Discovery.** `GET /v1/version` carries `capabilities.toolCalling` (always present, `true` or `false`) and, when it
  is `true`, the feature marker `tool-calling-v1`. It is `true` only when the host set `LLAMA_TOOL_CALLING=true` AND
  the loaded chat model passed the node's check at load (its file has a chat template of its own, the template
  supports tools, a call written by the template is read back token by token, the turn ends on an end token, and text
  from a caller cannot become one of the model's control tokens). A model that fails is served as before, without
  tool calling.
- **Request.** Inside the encrypted payload of an `encrypted_message`: `messages` (OpenAI chat messages) and optional
  `tools`, `tool_choice`, `parallel_tool_calls`, in place of `prompt`. The outer frame's `id` is required. Not taken
  on the plaintext WebSocket or `POST /v1/inference` (400 there), and not in a session opened with a LoRA adapter.
- **Response.** The raw stream is exactly today's (same frames, same billing, same `output_hash`). Two encrypted
  objects are added: `payload.parsed` on a chunk (changes to show: reasoning, content, tool calls being written) and
  `payload.message` on the `encrypted_response` (the final message: `content`, `reasoning_content`, `tool_calls`,
  `finish_reason`, `parse`, `deltas_match`). A client acts on a tool call only when it is in the final message.
- **Refusals.** `TOOL_CALLING_UNAVAILABLE` (this host or this session does not take the request) and
  `TOOL_CALLING_INVALID_REQUEST` (the request breaks a rule of the contract; the message names the field), each
  followed by `stream_end` with `tokens_used` 0; nothing is billed and nothing reaches the model. A conversation that
  no longer fits the model's context is refused with `TOKEN_LIMIT_EXCEEDED` before anything is generated.
- **Images.** On a host where `capabilities.imageInput` is also `true` and the model reads images itself, each entry
  of the payload's `images` array may carry `"message": N`, the index of the `user` message it belongs to (without it:
  the last `user` message). The client sends every image on every request, as it does the text. Limits: 8 per message
  (`MAX_IMAGES_PER_MESSAGE`), 16 per request (`MAX_IMAGES_PER_REQUEST`), 40 MB decoded per request
  (`LLAMA_IMAGE_MESSAGE_MAX_BYTES`). Images are not billed; `usage.image_tokens` says how many context cells they fill.
  Any other host refuses a `messages` request with images with `IMAGE_INPUT_UNAVAILABLE`.

The refusal of the section above stays as it is: a whole conversation with tool markup sent AS A `prompt` to a `qwen4`
host is still refused, also on a host that offers tool calling. Tools go in `messages` and `tools`.

An entry counts as an image unless it is `null`, an empty string, or an object whose fields other than `format` are all
null or empty. An `images` value that is not an array but is not empty (for example one object) counts as one image.
Where images go:
- **Encrypted sessions:** inside the encrypted payload (`{"prompt": ..., "images": [...]}` before sealing). An `images` field on the outer `encrypted_message` frame is ignored.
- **Plaintext frames:** the frame's top-level `images`; the nested `request.images` is used only when the frame carries none (a client sending both is read and billed once, from the frame list).

#### A summary on request (v8.79.0+)

From 8.79.0 a client that holds its conversation (tool calling's `messages`) can ask the host to summarise it instead
of answering it: OpenCode's Compact session does this through the orchestrator. The rules are in
**`docs/TOOL-CALLING-WIRE-CONTRACT.md`, section 3a** (contract version 1.2), with a worked example in
`docs/tool-calling-vectors/summary-request.json`. In short:

- **Discovery.** `capabilities.conversationSummary` (above) and the marker `conversation-summary-v1`. No new host
  setting: a host that summarises its own chats and offers tool calling offers this too. Never send the request to a
  host that does not say `true`: from 8.71.0 such a host refuses it, nothing billed; a host before 8.71.0 would answer
  the payload's text as a prompt and bill it.
- **Request.** A `messages` request whose encrypted payload carries `"history_compaction": {"summary": true}`. The
  conversation may end with any role; `tools` and `images` on it are refused (`TOOL_CALLING_INVALID_REQUEST`);
  `max_tokens`, the sampling fields and `seed` are not read.
- **What the host does.** It writes the conversation out as a transcript (no system message, no reasoning, tool
  arguments and results quoted line by line and shortened to their two ends past 8,000 characters), puts it inside
  one question of its own (HC1's summarising instruction with one paragraph more, then a closing line), and runs that
  as an ordinary `messages` turn with its own settings: thinking off, at most `summary_max_tokens` tokens (context / 64,
  between 256 and 2,048), temperature 0.3, a fixed seed.
- **Response.** The stream of a `messages` turn, unchanged: the summary is the final message's `content`,
  `tool_calls` is `[]`, `finish_reason` is `stop` or `length`.
- **Cost.** Billed as the reply it is, per frame written (at most 2,048 tokens on a 131,072 token window). Reading the
  conversation is not billed. The host's own summaries of chats it holds (History compaction, above) stay free: they
  never leave the host, while this one is handed to the client.
- **Too long.** A conversation whose question would not leave room for the summary is refused before anything is
  generated, `TOKEN_LIMIT_EXCEEDED` with `prompt_tokens` and `context_window_size`, nothing billed.
- **Data.** Nothing of the conversation or the summary is stored, logged or written to the checkpoint records; the
  host logs the number of messages and of shortened tool texts only.

#### Thinking levels (v8.82.0+)

Until 8.82.0 a page that sent no `thinking` value could not say which level replies were written at, because the
host applies its own setting (`DEFAULT_THINKING_MODE`) and never said what it was. From 8.82.0 `GET /v1/version`
carries `capabilities.thinking`, with the feature marker `thinking-levels` in `features`:

```json
"thinking": {
  "supported": true,
  "default": "low",
  "levels": ["disabled", "low", "medium", "high"],
  "sameAs": { "enabled": "medium" },
  "messages": {
    "supported": true,
    "default": "low",
    "levels": ["disabled", "low", "medium", "high"],
    "sameAs": { "enabled": "medium" }
  }
}
```

- `supported` (boolean): `false` = the model's template ignores `thinking`; then `default` is `null` and `levels` and
  `sameAs` are empty.
- `default` (string or `null`): the value in `levels` that gives the same reply as sending no value. It can be any
  entry of `levels`, `enabled` and `disabled` included. `null` = no value the client can send does (today: a ChatML
  host with no `DEFAULT_THINKING_MODE`, where no value starts the reply bare and every other value opens a think block,
  `disabled` an empty, closed one).
- `levels` (array): the values that differ from each other on this host, from `disabled`, `low`, `medium`, `high`,
  `enabled`, in that order. `enabled` appears only where the model has a single "on" state (the list is then
  `disabled`, `enabled`).
- `sameAs` (object): each of the five values that is not in `levels`, with the level it is the same as.
- `messages`: the same four fields for tool calling (`messages`) turns. The outer four describe `prompt` turns, and a
  client that sends `prompt` turns reads only those. Present only where `capabilities.toolCalling` is true and the
  host could work it out. The two can differ on one host: a `messages` turn is rendered by the model file's own
  template, and a host default that is not one of the five values counts as unset there.
- **What a client can rely on:** when `supported` is true, `levels` is not empty and holds only values of the five,
  without repeats; each of the five is either in `levels` or a key of `sameAs` whose value is in `levels`, never both;
  `default` is `null` or an entry of `levels`. The node tests this over every possible grouping.
- No marker, or the marker with no `capabilities.thinking`: unknown, as for an older node.
- The values a client sends, and what the host does with them, do not change, except on a GLM-4 host: there
  `enabled` now opens the think block and a host default now applies to both halves of the prompt (see the
  `thinking` row of the inference request). Sending no value still means the host default.

**How the node knows.** It keeps no table of templates. It renders two short chats of its own (a first message, and a
user, assistant, user chat) once with no value and once with each of the five values, with the same code that builds a
real chat's prompt; values whose prompts are the same, byte for byte, are the same level. On a `prompt` turn the value
changes nothing but the prompt, so the same prompt gives the same reply. For `messages` the model's own template is
rendered the same way when the model is loaded, and two values count as the same only when the template arguments
the reply's reader is built from are also the same. The `prompt` answer is worked out at the first `/v1/version` after
a start, so that request logs `🧠 Injecting thinking directive` lines no chat caused: up to 14 per pass, none on a
`qwen4` host; a pass repeats, at most three times, only when a render changed while it ran (a Harmony prompt carries
the date, so a pass across midnight). A real chat's line is `🧠 Thinking mode:`.

Two cases on Harmony fall outside those chats, which carry no system message (the page's chat stores user and
assistant turns only): a conversation that brings its own system message keeps it, and with no value no `Reasoning:`
line is added to it where `medium` adds one; and a system message that already carries a `Reasoning:` line makes every
value do nothing.

**A `DEFAULT_THINKING_MODE` that is not one of the five values.** The node starts as before and prints one warning
line at start naming the value. The capability reports what it does truthfully:

| Host default | `qwen4`, `prompt` turns | `chatml`, `prompt` turns | Harmony, `prompt` turns | GLM-4, `prompt` turns | `messages` turns |
|---|---|---|---|---|---|
| `xhigh` | `high` | `high` | `medium` | off | unset |
| `none`, or a value in capitals | `medium` | `medium` | `medium` | off | unset |

Use one of the five values: `high` is the top level on every template that has levels.

#### Status Codes

- `200 OK` - Successfully retrieved version info

---

### Active Sessions (v8.67.0+)

Read-only count for operator tooling (the UK host's `uk-host stop` warns before stopping while chats are open).
**Off unless the operator sets `ACTIVE_SESSIONS_TOKEN`** (non-empty): without it the route answers `404 Not Found`,
so hosts that do not set it expose nothing new. With it, the request must carry the token:

```http
GET /v1/sessions/active
Authorization: Bearer <ACTIVE_SESSIONS_TOKEN>
```

```json
{ "active_sessions": 2 }
```

A missing or wrong token gets `401 Unauthorized` (the token is compared in constant time).
`active_sessions` is the number of session keys the node holds (one per encrypted connection and session, so two
sockets on one session count twice). The body carries nothing else: no session ids, job ids or addresses.

### Node Status

Get current node status, capabilities, and configuration.

#### Request

```http
GET /status
```

#### Response

```json
{
  "status": "active",
  "node_id": "12D3KooWRj7G...",
  "peer_id": "QmYxRc...",
  "uptime_seconds": 86400,
  "active_sessions": 5,
  "total_jobs_completed": 342,
  "capabilities": {
    "inference": true,
    "encryption": true,
    "rag": true,
    "s5_vector_loading": true,
    "proof_generation": "risc0"
  },
  "models_loaded": ["tinyllama", "tiny-vicuna"],
  "chain_id": 84532,
  "version": "8.13.0"
}
```

#### Response Fields

| Field | Type | Description |
|-------|------|-------------|
| `status` | String | Node status: "active", "busy", "maintenance" |
| `node_id` | String | Libp2p node identifier |
| `peer_id` | String | P2P peer identifier |
| `uptime_seconds` | Integer | Seconds since node started |
| `active_sessions` | Integer | Current active WebSocket sessions |
| `total_jobs_completed` | Integer | Lifetime completed jobs |
| `capabilities` | Object | Node feature support flags |
| `capabilities.inference` | Boolean | LLM inference support |
| `capabilities.encryption` | Boolean | End-to-end encryption available |
| `capabilities.rag` | Boolean | RAG vector storage support |
| `capabilities.s5_vector_loading` | Boolean | S5 vector database loading |
| `capabilities.proof_generation` | String | Proof type: "risc0", "simple", "none" |
| `models_loaded` | Array<String> | Currently loaded models |
| `chain_id` | Integer | Active blockchain network ID |
| `version` | String | Node version |

#### Status Codes

- `200 OK` - Successfully retrieved status
- `503 Service Unavailable` - Node is offline or unreachable

---

### List Supported Chains

Get all blockchain networks supported by this node.

#### Request

```http
GET /chains
```

#### Response

```json
{
  "chains": [
    {
      "chain_id": 84532,
      "chain_name": "Base Sepolia",
      "native_token": "ETH",
      "rpc_url": "https://sepolia.base.org",
      "contracts": {
        "node_registry": "0x8BC0Af4aAa2dfb99699B1A24bA85E507de10Fd22",
        "job_marketplace": "0xD067719Ee4c514B5735d1aC0FfB46FECf2A9adA4",
        "payment_escrow": "0x...",
        "host_earnings": "0xE4F33e9e132E60fc3477509f99b9E1340b91Aee0"
      },
      "active": true
    },
    {
      "chain_id": 5611,
      "chain_name": "opBNB Testnet",
      "native_token": "BNB",
      "rpc_url": "https://opbnb-testnet-rpc.bnbchain.org",
      "contracts": {
        "node_registry": "0x...",
        "job_marketplace": "0x...",
        "payment_escrow": "0x...",
        "host_earnings": "0x..."
      },
      "active": false
    }
  ],
  "default_chain_id": 84532
}
```

#### Response Fields

| Field | Type | Description |
|-------|------|-------------|
| `chains` | Array | List of supported blockchain networks |
| `chains[].chain_id` | Integer | Network chain ID |
| `chains[].chain_name` | String | Human-readable network name |
| `chains[].native_token` | String | Native token symbol (ETH, BNB, etc.) |
| `chains[].rpc_url` | String | RPC endpoint URL |
| `chains[].contracts` | Object | Deployed contract addresses |
| `chains[].active` | Boolean | Whether chain is currently active |
| `default_chain_id` | Integer | Default chain when not specified |

#### Status Codes

- `200 OK` - Successfully retrieved chains

---

### Get Chain Configuration

Get detailed configuration for a specific blockchain network.

#### Request

```http
GET /chain/{chain_id}
```

#### Path Parameters

| Parameter | Type | Description |
|-----------|------|-------------|
| `chain_id` | Integer | Network chain ID (84532, 5611) |

#### Response

```json
{
  "chain_id": 84532,
  "chain_name": "Base Sepolia",
  "native_token": "ETH",
  "rpc_url": "https://sepolia.base.org",
  "contracts": {
    "node_registry": "0x8BC0Af4aAa2dfb99699B1A24bA85E507de10Fd22",
    "job_marketplace": "0xD067719Ee4c514B5735d1aC0FfB46FECf2A9adA4",
    "payment_escrow": "0x...",
    "host_earnings": "0x..."
  },
  "pricing": {
    "native_min": "2272727273",
    "native_max": "22727272727273",
    "stable_min": "10",
    "stable_max": "100000",
    "decimals_native": 18,
    "decimals_stable": 6
  },
  "active": true,
  "block_time_ms": 2000,
  "confirmation_blocks": 1
}
```

#### Status Codes

- `200 OK` - Successfully retrieved chain config
- `404 Not Found` - Chain ID not supported

---

### List Available Models

Retrieve a list of models available on this node. With the new model governance system, only approved models from the ModelRegistry are available. Models can be queried for specific blockchain networks.

#### Request

```http
GET /v1/models?chain_id={chain_id}
```

#### Query Parameters

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `chain_id` | Integer | No | 84532 | Blockchain network ID (84532 for Base Sepolia, 5611 for opBNB Testnet) |

#### Response

```json
{
  "models": [
    {
      "id": "0x1234...abcd",
      "name": "tiny-vicuna-1b.q4_k_m.gguf",
      "huggingface_repo": "CohereForAI/TinyVicuna-1B-32k-GGUF",
      "sha256_hash": "329d002bc20d4e7baae25df802c9678b5a4340b3ce91f23e6a0644975e95935f",
      "approval_tier": 1,
      "description": "TinyVicuna 1B model with 32k context, Q4_K_M quantization"
    },
    {
      "id": "0x5678...efgh",
      "name": "tinyllama-1b.Q4_K_M.gguf",
      "huggingface_repo": "TheBloke/TinyLlama-1.1B-Chat-v1.0-GGUF",
      "sha256_hash": "45b71fe98efe5f530b825dce6f5049d738e9c16869f10be4370ab81a9912d4a6",
      "approval_tier": 1,
      "description": "TinyLlama 1.1B Chat model, Q4_K_M quantization"
    }
  ],
  "chain_id": 84532,
  "chain_name": "Base Sepolia"
}
```

#### Response Fields

| Field | Type | Description |
|-------|------|-------------|
| `models` | Array | List of available models approved by ModelRegistry |
| `models[].id` | String | Keccak256 hash of repo/filename (model ID) |
| `models[].name` | String | Model filename (GGUF format) |
| `models[].huggingface_repo` | String | HuggingFace repository path |
| `models[].sha256_hash` | String | SHA256 hash for integrity verification |
| `models[].approval_tier` | Integer | Approval level (1=trusted, 2=community) |
| `models[].description` | String? | Optional model description |
| `chain_id` | Integer | Chain ID for which models are available |
| `chain_name` | String | Human-readable chain name |

#### Status Codes

- `200 OK` - Successfully retrieved models
- `500 Internal Server Error` - Failed to retrieve models

---

### Inference Request

Submit a text generation request to a specific model.

> **Refused on hosts serving vault-paid sessions (v8.54.0+).** A host configured with
> `FIAT_VAULT_ADDRESSES` answers `403 {"error":"SESSION_AUTH_DENIED"}` on this route: it takes a
> `job_id` with no session gate and bills against it, so billed inference on such a host goes over
> the authenticated WebSocket (`/v1/ws`) only. Wallet-only hosts are unchanged. Use `/v1/version`
> for a post-deploy smoke test on a vault host, not this route.
>
> **Images (v8.67.2+).** This route never reads images. A body carrying a non-empty `images` field is refused with
> `400 {"error":"IMAGE_INPUT_UNAVAILABLE"}` before inference, nothing billed (before 8.67.2 the field was ignored).
>
> **Tools on a `qwen4` host (v8.70.0+).** A `prompt` that is a whole conversation, or a `conversation_context`,
> carrying tool definitions, tool calls or tool results is refused on a `qwen4` host with `400 {"error":"TOOL_CALLING_UNAVAILABLE"}` before inference,
> nothing billed (see [Tools on a `qwen4` host](#tools-on-a-qwen4-host-v8700)).

#### Request

```http
POST /v1/inference
Content-Type: application/json
```

```json
{
  "model": "llama-2-7b",
  "prompt": "Explain quantum computing in simple terms",
  "max_tokens": 500,
  "temperature": 0.7,
  "stream": false,
  "request_id": "req-12345",
  "chain_id": 84532,
  "job_id": 123,
  "web_search": false,
  "max_searches": 5,
  "search_queries": null,
  "thinking": "medium"
}
```

#### Request Parameters

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `model` | String | Yes | - | Model ID to use for inference |
| `prompt` | String | Yes | - | Input text prompt |
| `max_tokens` | Integer | Yes | - | Maximum tokens to generate |
| `temperature` | Float | No | 0.7 | Sampling temperature (0.0-2.0) |
| `stream` | Boolean | No | false | Enable streaming response |
| `request_id` | String | No | Auto-generated | Client-provided request ID for tracking |
| `job_id` | Integer | No | - | Blockchain job ID for payment |
| `session_id` | String | No | - | Session identifier |
| `chain_id` | Integer | No | 84532 | Blockchain network ID (84532 for Base Sepolia, 5611 for opBNB Testnet) |
| `web_search` | Boolean | No | absent | Enable web search before inference. Works with both streaming and non-streaming modes (v8.7.0+, streaming support v8.7.5+). Opt-in since v8.66.0 (marker `web-search-opt-in`): only an explicit `true` searches; an absent field or `false` never does, on every path (REST and WebSocket, encrypted and plaintext). The node no longer detects search intent from the prompt. |
| `max_searches` | Integer | No | 5 | Maximum number of search queries (1-20) |
| `search_queries` | Array<String> | No | null | Custom search queries (if null, derived from prompt) |
| `thinking` | String | No | null | Thinking/reasoning mode (v8.17.0+). Values: `"enabled"`, `"disabled"`, `"low"`, `"medium"`, `"high"`. Harmony template maps to `Reasoning: none/low/medium/high` in system prompt. GLM-4 template maps `enabled`, `low`, `medium` and `high` to a `/think` prefix with the think block opened, and `disabled` or no mode to a closed think block (v8.22.4: no longer auto-injected; v8.82.0: one rule for both halves, so `enabled` and a host default now open the think block too). ChatML template maps to Qwen's own reasoning-effort instruction at the head of the system message — `low` and `high` (= Qwen's `xhigh`) inject a sentence, `medium`/`enabled` inject nothing (matching Qwen's template, which sets no instruction for medium), and `disabled` prefills an empty `<think></think>` on the assistant turn (v8.46.0+). The `qwen4` template (v8.70.0+) states the effort in a system turn of its own, `Reasoning effort is set to {effort}.`, at the head of the prompt: `disabled` maps to `off` (the assistant turn then opens with an empty `<think></think>`), `low` to `low`, `medium`, `enabled` or no mode to `high` (the model's own default), and `high` to `xhigh`. The value is validated on every path, the encrypted and plaintext WebSocket chats included: any other string, the empty string and `xhigh` included, is refused. Only the host default `DEFAULT_THINKING_MODE` can hold another string (empty means unset; for any other, see [Thinking levels](#thinking-levels-v8820)). Which level no value gives on this host, and which values differ, is `capabilities.thinking` (v8.82.0+). With thinking on, the reasoning opener the client receives at the front of the first chunk is `<think>` with no newline on `qwen4` (a ChatML host sends `<think>` and a newline). Can also set globally via `DEFAULT_THINKING_MODE` env var. |
| `repeat_penalty` | Float | No | 1.1 | Repetition penalty (v8.21.3+). 1.0 = disabled. Penalizes tokens already seen in the last `penalty_last_n` tokens. Also configurable via `REPEAT_PENALTY` env var. |
| `frequency_penalty` | Float | No | 0.0 | Frequency-based penalty (v8.21.3+). Subtracts `frequency_penalty * token_count` from logits. Also configurable via `FREQUENCY_PENALTY` env var. |
| `presence_penalty` | Float | No | 0.0 | Presence-based penalty (v8.21.3+). Subtracts a flat value for any previously seen token. Also configurable via `PRESENCE_PENALTY` env var. |
| `min_p` | Float | No | 0.0 | Minimum probability sampling (v8.15.0+). Filters tokens below `min_p * max_probability`. 0.0 = disabled. |

#### Non-Streaming Response

```json
{
  "model": "llama-2-7b",
  "content": "Quantum computing is a revolutionary approach to computation that harnesses quantum mechanical phenomena...",
  "tokens_used": 245,
  "finish_reason": "stop",
  "usage": {
    "prompt_tokens": 15,
    "completion_tokens": 245,
    "total_tokens": 260,
    "context_window_size": 202752
  },
  "request_id": "req-12345",
  "chain_id": 84532,
  "chain_name": "Base Sepolia",
  "native_token": "ETH",
  "web_search_performed": true,
  "search_queries_count": 1,
  "search_provider": "duckduckgo"
}
```

#### Streaming Response (SSE)

When `stream: true`, the response is sent as Server-Sent Events:

```http
HTTP/1.1 200 OK
Content-Type: text/event-stream
Cache-Control: no-cache
Connection: keep-alive

data: {"content": "Quantum", "tokens": 1, "finish_reason": null, "chain_id": 84532, "chain_name": "Base Sepolia", "native_token": "ETH"}

data: {"content": " computing", "tokens": 2, "finish_reason": null, "chain_id": 84532, "chain_name": "Base Sepolia", "native_token": "ETH"}

data: {"content": " is", "tokens": 3, "finish_reason": null, "chain_id": 84532, "chain_name": "Base Sepolia", "native_token": "ETH"}

data: {"content": "", "tokens": 245, "finish_reason": "complete", "chain_id": 84532, "chain_name": "Base Sepolia", "native_token": "ETH"}
```

#### Response Fields

| Field | Type | Description |
|-------|------|-------------|
| `model` | String | Model used for generation |
| `content` | String | Generated text content |
| `tokens_used` | Integer | Number of tokens generated (non-streaming) |
| `tokens` | Integer | Number of tokens in chunk (streaming) |
| `finish_reason` | String | Reason for completion: "complete", "max_tokens", "stop_sequence" |
| `request_id` | String | Request identifier for tracking |
| `chain_id` | Integer | Blockchain network ID used for this request |
| `chain_name` | String | Human-readable chain name |
| `native_token` | String | Native token symbol (ETH or BNB) |
| `web_search_performed` | Boolean | Whether web search was performed (v8.7.0+, null if not requested) |
| `search_queries_count` | Integer | Number of search queries executed (v8.7.0+, null if not searched) |
| `search_provider` | String | Search provider used: "brave", "duckduckgo", "bing", "mojeek" (v8.7.0+, null if not searched) |

#### Status Codes

- `200 OK` - Successful inference
- `400 Bad Request` - Invalid request parameters
- `404 Not Found` - Model not found
- `429 Too Many Requests` - Rate limit exceeded
- `500 Internal Server Error` - Inference failed
- `503 Service Unavailable` - Node or model unavailable

---

### Chat Templates (v8.3.13+)

**Status**: Production Ready
**Feature**: Model-specific prompt formatting with automatic template detection

The node automatically formats prompts using model-specific chat templates to ensure optimal inference quality. Templates are detected based on model metadata and applied transparently.

#### Supported Templates

| Template | Models | Format |
|----------|--------|--------|
| **Harmony** | Harmony models | `<\|im_start\|>system\n{system}<\|im_end\|>\n<\|im_start\|>user\n{user}<\|im_end\|>\n<\|im_start\|>assistant\n` |
| **Llama** | Llama 2/3 models | `[INST] {system}\n\n{user} [/INST]` |
| **ChatML** | GPT-style models | `<\|im_start\|>user\n{user}<\|im_end\|>\n<\|im_start\|>assistant\n` |
| **Vicuna** | Vicuna models | `USER: {user}\nASSISTANT:` |
| **Plain** | Fallback | No special formatting |
| **Qwen4** (v8.70.0+) | Qwen4 models | `<\|im_start\|>system\nReasoning effort is set to {effort}.<\|im_end\|>\n<\|im_start\|>user\n{user}<\|im_end\|>\n<\|im_start\|>assistant\n<think>` |

The host sets its template with `MODEL_CHAT_TEMPLATE`: `default`, `llama2`, `vicuna`, `harmony`, `chatml`, `glm4` or
(v8.70.0+) `qwen4`.

For `qwen4` user, system and tool text, and the history summary, lose the model's special-token strings (every token
its tokenizer marks as special, among them `<|im_start|>`, `<|im_end|>`, `<|endoftext|>`, `<think>`, `</think>`,
`<tool_call>` and `<tool_response>`) before the prompt is built, so message text can never become a control token. The
cleaning first drops the control characters that the host deletes before tokenising (U+0000 to U+001F apart from tab,
line feed and carriage return), so a token cannot be put together from pieces split by such a character, and it
removes nested forms such as `<|im_<|im_start|>start|>` as well. Assistant replies held in the history keep only their
own think block: a reply that begins with `<think>` keeps that tag and its first `</think>`, every other special-token
string is removed from its reasoning and its answer, and whitespace is kept exactly; a reply without a think block gets
an empty `<think></think>` in front. A message whose role the template does not know is left out, and the rest of the
conversation is kept. A user who types such a string literally loses it: the model does not see it, where the model's
own reference encoder would keep it as plain text.

On every template (v8.70.0+) each of these chat markers is removed from message text wherever it appears: Harmony
`<|start|>`, `<|message|>`, `<|end|>`, `<|channel|>`; ChatML `<|im_start|>`, `<|im_end|>`; GLM-4 `<|system|>`, `<|user|>`,
`<|assistant|>`, `<|observation|>`. That includes forms that only become a marker once something else is removed: a
marker nested inside another, or one split by a control character that the tokenizer step deletes. Before 8.70.0 such
forms passed, and a lone `<|channel|>` or `<|assistant|>` was kept. Text that holds none of these markers is unchanged,
byte for byte.

#### Automatic Template Detection

The node detects templates based on model name patterns:

```javascript
// Model name → Template mapping
{
  "harmony": "Harmony template",
  "llama": "Llama template",
  "vicuna": "Vicuna template",
  "chatml": "ChatML template",
  "default": "Plain template"
}
```

#### Example: Harmony Template

**Input Prompt**:
```json
{
  "model": "harmony-1b",
  "prompt": "What is machine learning?",
  "system_prompt": "You are a helpful AI assistant."
}
```

**Formatted for Model** (automatic):
```
<|im_start|>system
You are a helpful AI assistant.<|im_end|>
<|im_start|>user
What is machine learning?<|im_end|>
<|im_start|>assistant
```

#### Multi-Turn Conversations

Templates handle conversation history automatically:

```json
{
  "model": "harmony-1b",
  "conversation": [
    {"role": "system", "content": "You are a helpful AI assistant."},
    {"role": "user", "content": "What is AI?"},
    {"role": "assistant", "content": "AI is artificial intelligence..."},
    {"role": "user", "content": "Tell me more."}
  ]
}
```

**Formatted** (automatic):
```
<|im_start|>system
You are a helpful AI assistant.<|im_end|>
<|im_start|>user
What is AI?<|im_end|>
<|im_start|>assistant
AI is artificial intelligence...<|im_end|>
<|im_start|>user
Tell me more.<|im_end|>
<|im_start|>assistant
```

#### Configuration

Templates are configured per model in the node's model registry:

```rust
// Automatic detection based on model metadata
let template = detect_template(&model_name);
let formatted_prompt = template.apply(prompt, conversation_history);
```

**No client-side formatting required** - the node handles all template formatting internally based on the model being used.

---

### Metrics

Retrieve node performance and usage metrics.

#### Request

```http
GET /metrics
```

#### Response

```json
{
  "node_id": "12D3KooWExample",
  "uptime_seconds": 86400,
  "total_requests": 15234,
  "active_connections": 5,
  "models_loaded": 2,
  "gpu_utilization": 0.75,
  "memory_usage_gb": 12.5,
  "inference_queue_size": 3,
  "average_response_time_ms": 250,
  "total_tokens_generated": 5234123
}
```

#### Status Codes

- `200 OK` - Successfully retrieved metrics
- `500 Internal Server Error` - Failed to retrieve metrics

---

### List Supported Chains

Get list of all supported blockchain networks.

#### Request

```http
GET /v1/chains
```

#### Response

```json
{
  "chains": [
    {
      "chain_id": 84532,
      "name": "Base Sepolia",
      "native_token": "ETH",
      "rpc_url": "https://sepolia.base.org",
      "contracts": {
        "job_marketplace": "0xD067719Ee4c514B5735d1aC0FfB46FECf2A9adA4",
        "node_registry": "0x8BC0Af4aAa2dfb99699B1A24bA85E507de10Fd22",
        "proof_system": "0x2ACcc60893872A499700908889B38C5420CBcFD1",
        "host_earnings": "0xE4F33e9e132E60fc3477509f99b9E1340b91Aee0",
        "model_registry": "0x92b2De840bB2171203011A6dBA928d855cA8183E",
        "usdc_token": "0x036CbD53842c5426634e7929541eC2318f3dCF7e"
      }
    },
    {
      "chain_id": 5611,
      "name": "opBNB Testnet",
      "native_token": "BNB",
      "rpc_url": "https://opbnb-testnet.binance.org",
      "contracts": {
        "job_marketplace": "0x...",
        "node_registry": "0x...",
        "proof_system": "0x...",
        "host_earnings": "0x...",
        "model_registry": "0x...",
        "usdc_token": "0x..."
      }
    }
  ],
  "default_chain": 84532
}
```

#### Status Codes

- `200 OK` - Successfully retrieved chains

---

### Get Chain Statistics

Retrieve aggregated statistics for all chains.

#### Request

```http
GET /v1/chains/stats
```

#### Response

```json
{
  "chains": [
    {
      "chain_id": 84532,
      "chain_name": "Base Sepolia",
      "total_sessions": 150,
      "active_sessions": 5,
      "total_tokens_processed": 45000,
      "total_settlements": 120,
      "failed_settlements": 2,
      "average_settlement_time_ms": 1500,
      "last_activity": "2024-01-15T12:30:00Z"
    },
    {
      "chain_id": 5611,
      "chain_name": "opBNB Testnet",
      "total_sessions": 80,
      "active_sessions": 2,
      "total_tokens_processed": 25000,
      "total_settlements": 70,
      "failed_settlements": 1,
      "average_settlement_time_ms": 1200,
      "last_activity": "2024-01-15T12:25:00Z"
    }
  ],
  "total": {
    "total_sessions": 230,
    "active_sessions": 7,
    "total_tokens_processed": 70000
  }
}
```

#### Status Codes

- `200 OK` - Successfully retrieved statistics

---

### Get Specific Chain Statistics

Retrieve statistics for a specific chain.

#### Request

```http
GET /v1/chains/{chain_id}/stats
```

#### Path Parameters

| Parameter | Type | Required | Description |
|-----------|------|----------|-------------|
| `chain_id` | Integer | Yes | Chain ID (84532 or 5611) |

#### Response

```json
{
  "chain_id": 84532,
  "chain_name": "Base Sepolia",
  "total_sessions": 150,
  "active_sessions": 5,
  "total_tokens_processed": 45000,
  "total_settlements": 120,
  "failed_settlements": 2,
  "average_settlement_time_ms": 1500,
  "last_activity": "2024-01-15T12:30:00Z"
}
```

#### Status Codes

- `200 OK` - Successfully retrieved statistics
- `404 Not Found` - Chain not found

---

### Get Session Information

Retrieve information about a specific session.

#### Request

```http
GET /v1/session/{session_id}/info
```

#### Path Parameters

| Parameter | Type | Required | Description |
|-----------|------|----------|-------------|
| `session_id` | Integer | Yes | Session ID |

#### Response

```json
{
  "session_id": 123,
  "chain_id": 84532,
  "chain_name": "Base Sepolia",
  "native_token": "ETH",
  "status": "active",
  "tokens_used": 500
}
```

#### Status Codes

- `200 OK` - Successfully retrieved session info
- `404 Not Found` - Session not found

---

### Get Checkpoint Index

Retrieve the checkpoint index for a session, enabling SDK conversation recovery after session timeout. The SDK cannot directly access the node's S5 storage, so this endpoint provides HTTP access to checkpoint data.

#### Request

```http
GET /v1/checkpoints/{session_id}
```

#### Path Parameters

| Parameter | Type | Required | Description |
|-----------|------|----------|-------------|
| `session_id` | String | Yes | Session ID for checkpoint retrieval |

#### Response

```json
{
  "sessionId": "abc123",
  "hostAddress": "0x1234567890abcdef1234567890abcdef12345678",
  "checkpoints": [
    {
      "index": 0,
      "proofHash": "0xabcd1234...",
      "proofCid": "bafybeig...",
      "deltaCid": "bafybeih...",
      "tokenRange": [0, 1000],
      "timestamp": 1704067200
    }
  ],
  "messagesSignature": "0x...",
  "checkpointsSignature": "0x..."
}
```

#### Response Fields

| Field | Type | Description |
|-------|------|-------------|
| `sessionId` | String | Session identifier |
| `hostAddress` | String | Node's Ethereum address (lowercase, 0x-prefixed) |
| `checkpoints` | Array | List of checkpoint entries |
| `checkpoints[].index` | Integer | Sequential checkpoint number (0-based) |
| `checkpoints[].proofHash` | String | Keccak256 hash of proof data (matches on-chain) |
| `checkpoints[].proofCid` | String | S5 CID of full proof data |
| `checkpoints[].deltaCid` | String | S5 CID of conversation delta JSON |
| `checkpoints[].tokenRange` | [Integer, Integer] | [startToken, endToken] - token range this checkpoint covers |
| `checkpoints[].timestamp` | Integer | Unix timestamp of checkpoint creation |
| `messagesSignature` | String | EIP-191 signature over messages JSON |
| `checkpointsSignature` | String | EIP-191 signature over checkpoints array |

#### Status Codes

- `200 OK` - Successfully retrieved checkpoint index
- `404 Not Found` - No checkpoints found for session
- `500 Internal Server Error` - S5 storage or parsing error
- `503 Service Unavailable` - Checkpoint service not configured

#### Usage Notes

- Checkpoint indices are stored in S5 at `home/checkpoints/{hostAddress}/{sessionId}/index.json`
- The SDK should verify signatures using the node's public address
- Delta CIDs can be fetched from S5 to reconstruct conversation history
- Proof hashes can be verified against on-chain `submitProofOfWork` transactions

---

### Generate Embeddings

Generate 384-dimensional text embeddings using host-side ONNX models. This endpoint provides **zero-cost embeddings** as an alternative to expensive external APIs (OpenAI, Cohere), enabling efficient vector database operations and semantic search.

#### Request

```http
POST /v1/embed
Content-Type: application/json
```

```json
{
  "texts": [
    "Machine learning is a subset of artificial intelligence",
    "Deep learning uses neural networks with multiple layers"
  ],
  "model": "all-MiniLM-L6-v2",
  "chainId": 84532
}
```

#### Request Parameters

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `texts` | Array<String> | Yes | - | Array of texts to embed (1-96 texts) |
| `model` | String | No | "all-MiniLM-L6-v2" | Embedding model to use (or "default") |
| `chainId` | Integer | No | 84532 | Blockchain network ID (84532 for Base Sepolia, 5611 for opBNB Testnet) |

#### Request Validation

- **Text Count**: 1-96 texts per request
- **Text Length**: 1-8192 characters per text
- **No Empty/Whitespace-Only**: All texts must contain non-whitespace characters
- **Supported Chains**: 84532 (Base Sepolia) or 5611 (opBNB Testnet)

#### Response

```json
{
  "embeddings": [
    {
      "embedding": [0.123, -0.456, 0.789, ...],
      "text": "Machine learning is a subset of artificial intelligence",
      "tokenCount": 12
    },
    {
      "embedding": [0.234, -0.567, 0.891, ...],
      "text": "Deep learning uses neural networks with multiple layers",
      "tokenCount": 10
    }
  ],
  "model": "all-MiniLM-L6-v2",
  "provider": "host",
  "totalTokens": 22,
  "cost": 0.0,
  "chainId": 84532,
  "chainName": "Base Sepolia",
  "nativeToken": "ETH"
}
```

#### Response Fields

| Field | Type | Description |
|-------|------|-------------|
| `embeddings` | Array | Array of embedding results, one per input text |
| `embeddings[].embedding` | Array<Float> | 384-dimensional embedding vector |
| `embeddings[].text` | String | Original input text |
| `embeddings[].tokenCount` | Integer | Number of tokens in this text (excluding padding) |
| `model` | String | Actual model name used for generation |
| `provider` | String | Always "host" for node-generated embeddings |
| `totalTokens` | Integer | Sum of all token counts |
| `cost` | Float | Always 0.0 (zero-cost embeddings) |
| `chainId` | Integer | Chain ID used for this request |
| `chainName` | String | Human-readable chain name |
| `nativeToken` | String | Native token symbol (ETH or BNB) |

#### Embedding Dimensions

All embeddings are **exactly 384 dimensions** to match the vector database requirements. This is validated at runtime:

- Model outputs are verified to be 384-dimensional
- Dimension mismatches return HTTP 500 with error details
- Compatible with Fabstir Vector DB (384D indexes)

#### Model Selection

Request "default" model or specify by name:

```json
{
  "texts": ["Example text"],
  "model": "default"  // Uses default model
}
```

```json
{
  "texts": ["Example text"],
  "model": "all-MiniLM-L6-v2"  // Specific model
}
```

Available models can be discovered via `GET /v1/models?type=embedding`.

#### Status Codes

- `200 OK` - Successfully generated embeddings
- `400 Bad Request` - Invalid request parameters (see error codes below)
- `404 Not Found` - Model not found or not loaded
- `500 Internal Server Error` - Embedding generation failed or dimension mismatch
- `503 Service Unavailable` - Embedding service not available (model manager not initialized)

#### Error Codes

| Code | HTTP Status | Description | Example |
|------|-------------|-------------|---------|
| `VALIDATION_ERROR` | 400 | Invalid request parameters | Empty texts array, text too long |
| `INVALID_CHAIN_ID` | 400 | Unsupported chain ID | Using chain_id other than 84532 or 5611 |
| `MODEL_NOT_FOUND` | 404 | Requested model not available | Typo in model name |
| `DIMENSION_MISMATCH` | 500 | Model outputs wrong dimensions | Model not configured for 384D |
| `SERVICE_UNAVAILABLE` | 503 | Embedding manager not loaded | Node started without embedding support |
| `INFERENCE_FAILED` | 500 | ONNX inference error | Model file corrupted |

#### Error Response Format

```json
{
  "error": {
    "code": "VALIDATION_ERROR",
    "message": "Validation error: Text length exceeds maximum of 8192 characters (got 10000)",
    "field": "texts",
    "details": "Text at index 0 is too long"
  }
}
```

#### Performance Characteristics

**Single Text Embedding:**
- **CPU**: <100ms per embedding (typical: 76ms)
- **GPU** (optional): <50ms per embedding
- **Memory**: ~90MB model size (all-MiniLM-L6-v2)

**Batch Embedding:**
- **Batch 10**: <500ms total (CPU)
- **Batch 96** (max): <3s total (CPU)
- **Throughput**: ~500 embeddings/second (CPU)

**Model Specs:**
- **Model**: all-MiniLM-L6-v2 (sentence-transformers)
- **Size**: 90MB ONNX format
- **Dimensions**: 384 (fixed)
- **Max Input**: 128 tokens (truncated if longer)
- **Runtime**: ONNX Runtime (CPU optimized)

---

### List Embedding Models

Discover available embedding models on the node. This extends the existing `/v1/models` endpoint with a `type` query parameter.

#### Request

```http
GET /v1/models?type=embedding&chain_id=84532
```

#### Query Parameters

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `type` | String | No | "inference" | Model type: "embedding" or "inference" |
| `chain_id` | Integer | No | 84532 | Chain ID (84532 or 5611) |

#### Response

```json
{
  "models": [
    {
      "name": "all-MiniLM-L6-v2",
      "dimensions": 384,
      "available": true,
      "is_default": true
    }
  ],
  "chain_id": 84532,
  "chain_name": "Base Sepolia"
}
```

#### Response Fields

| Field | Type | Description |
|-------|------|-------------|
| `models` | Array | List of available embedding models |
| `models[].name` | String | Model identifier (e.g., "all-MiniLM-L6-v2") |
| `models[].dimensions` | Integer | Embedding vector dimensions (always 384) |
| `models[].available` | Boolean | Whether model is currently loaded |
| `models[].is_default` | Boolean | Whether this is the default model |
| `chain_id` | Integer | Chain ID for this response |
| `chain_name` | String | Human-readable chain name |

#### Default Behavior

Without `type` parameter, endpoint returns inference models (backward compatible):

```bash
# Returns inference models (Llama, TinyVicuna, etc.)
curl "http://localhost:8080/v1/models"

# Returns embedding models
curl "http://localhost:8080/v1/models?type=embedding"

# Explicit inference models
curl "http://localhost:8080/v1/models?type=inference"
```

#### Empty Models Array

If no embedding models are loaded, the endpoint returns an empty array (not an error):

```json
{
  "models": [],
  "chain_id": 84532,
  "chain_name": "Base Sepolia"
}
```

#### Status Codes

- `200 OK` - Successfully retrieved models (even if empty array)
- `400 Bad Request` - Invalid query parameters

---

### OCR - Extract Text from Images

Extract text from images using PaddleOCR (CPU-based). This endpoint provides optical character recognition without requiring GPU resources.

#### Request

```http
POST /v1/ocr
Content-Type: application/json
```

```json
{
  "image": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==",
  "format": "png",
  "language": "en",
  "chainId": 84532
}
```

#### Request Parameters

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `image` | String | Yes | - | Base64-encoded image data |
| `format` | String | No | "png" | Image format hint: "png", "jpg", "webp", "gif" |
| `language` | String | No | "en" | OCR language: "en" (English), "ch" (Chinese) |
| `chainId` | Integer | No | 84532 | Blockchain network ID (84532 or 5611) |

#### Request Validation

- **Image**: Required, non-empty base64 string
- **Format**: One of "png", "jpg", "jpeg", "webp", "gif"
- **Language**: One of "en", "ch"
- **Chain ID**: 84532 (Base Sepolia) or 5611 (opBNB Testnet)

#### Response

```json
{
  "text": "Hello World!\nThis is extracted text.",
  "confidence": 0.95,
  "regions": [
    {
      "text": "Hello World!",
      "bbox": [10, 20, 200, 50],
      "confidence": 0.98
    },
    {
      "text": "This is extracted text.",
      "bbox": [10, 60, 250, 90],
      "confidence": 0.92
    }
  ],
  "processingTimeMs": 245,
  "model": "paddleocr",
  "provider": "host",
  "chainId": 84532,
  "chainName": "Base Sepolia",
  "nativeToken": "ETH"
}
```

#### Response Fields

| Field | Type | Description |
|-------|------|-------------|
| `text` | String | Full extracted text (newline-separated) |
| `confidence` | Float | Overall confidence score (0.0-1.0) |
| `regions` | Array | Individual text regions detected |
| `regions[].text` | String | Text extracted from this region |
| `regions[].bbox` | Array<Int> | Bounding box [x, y, width, height] |
| `regions[].confidence` | Float | Confidence for this region |
| `processingTimeMs` | Integer | Processing time in milliseconds |
| `model` | String | Model used ("paddleocr") |
| `provider` | String | Always "host" for CPU-based OCR |
| `chainId` | Integer | Chain ID for this request |
| `chainName` | String | Human-readable chain name |
| `nativeToken` | String | Native token symbol |

#### Status Codes

- `200 OK` - Successfully extracted text
- `400 Bad Request` - Invalid request (missing image, invalid format/language)
- `500 Internal Server Error` - OCR processing failed
- `503 Service Unavailable` - OCR model not loaded

#### Environment Variables

| Variable | Default | Description |
|----------|---------|-------------|
| `OCR_MODEL_PATH` | `./models/paddleocr-onnx` | Path to PaddleOCR ONNX models |

#### Notes

- **Word Spacing**: The OCR automatically inserts spaces at word boundaries for English text:
  - Between lowercase and uppercase letters (e.g., "HelloWorld" → "Hello World")
  - Between letters and numbers (e.g., "Text123Data" → "Text 123 Data")
  - After punctuation marks (e.g., "Title:Text" → "Title: Text")
- **Model**: Uses PP-OCRv5 English ONNX models (detection + recognition)
- **Input Height**: Recognition model expects 48px height (dynamic width)
- **CPU-Only**: Runs entirely on CPU to avoid GPU VRAM competition with LLM
- **Body Limit**: Maximum request body size is 20MB to support large images (v8.6.7+)

---

### Describe Image - Generate Image Descriptions

Generate natural language descriptions of images using Florence-2 vision model (CPU-based). Provides image captioning and analysis without GPU requirements.

#### Request

```http
POST /v1/describe-image
Content-Type: application/json
```

```json
{
  "image": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==",
  "format": "png",
  "detail": "detailed",
  "prompt": "Describe the main objects in this image",
  "maxTokens": 150,
  "chainId": 84532
}
```

#### Request Parameters

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `image` | String | Yes | - | Base64-encoded image data |
| `format` | String | No | "png" | Image format hint: "png", "jpg", "webp", "gif" |
| `detail` | String | No | "detailed" | Detail level: "brief", "detailed", "comprehensive" |
| `prompt` | String | No | null | Custom prompt for description |
| `maxTokens` | Integer | No | 150 | Maximum tokens in response (10-500) |
| `chainId` | Integer | No | 84532 | Blockchain network ID |

#### Request Validation

- **Image**: Required, non-empty base64 string
- **Format**: One of "png", "jpg", "jpeg", "webp", "gif"
- **Detail**: One of "brief", "detailed", "comprehensive"
- **Max Tokens**: 10-500 range
- **Chain ID**: 84532 or 5611

#### Detail Levels

| Level | Description | Typical Length |
|-------|-------------|----------------|
| `brief` | Single sentence summary | ~20 tokens |
| `detailed` | Multi-sentence description | ~100 tokens |
| `comprehensive` | Full analysis with details | ~300 tokens |

#### Response

```json
{
  "description": "The image shows a red sports car parked on a city street. The vehicle appears to be a modern design with aerodynamic styling. In the background, there are tall buildings and pedestrians.",
  "objects": [],
  "analysis": {
    "width": 1920,
    "height": 1080,
    "dominantColors": ["#FF0000", "#333333", "#FFFFFF"],
    "sceneType": "urban"
  },
  "processingTimeMs": 4523,
  "model": "florence-2",
  "provider": "host",
  "chainId": 84532,
  "chainName": "Base Sepolia",
  "nativeToken": "ETH"
}
```

#### Response Fields

| Field | Type | Description |
|-------|------|-------------|
| `description` | String | Generated text description |
| `objects` | Array | Detected objects (reserved for future) |
| `analysis` | Object | Image metadata |
| `analysis.width` | Integer | Image width in pixels |
| `analysis.height` | Integer | Image height in pixels |
| `analysis.dominantColors` | Array<String> | Dominant colors as hex codes |
| `analysis.sceneType` | String | Scene classification (if available) |
| `processingTimeMs` | Integer | Processing time in milliseconds |
| `model` | String | Model used ("florence-2") |
| `provider` | String | Always "host" |
| `chainId` | Integer | Chain ID |
| `chainName` | String | Chain name |
| `nativeToken` | String | Native token symbol |

#### Status Codes

- `200 OK` - Successfully generated description
- `400 Bad Request` - Invalid request parameters
- `500 Internal Server Error` - Description generation failed
- `503 Service Unavailable` - Florence model not loaded

#### Environment Variables

| Variable | Default | Description |
|----------|---------|-------------|
| `FLORENCE_MODEL_PATH` | `./models/florence-2-onnx` | Path to Florence-2 ONNX models |

#### Performance Notes

- Florence-2 model loads ~700MB into CPU memory
- First inference takes ~5 seconds (model warm-up)
- Subsequent inferences: 2-5 seconds depending on image size
- Recommended image size: 512x512 to 1024x1024 pixels
- Larger images are automatically resized
- **Body Limit**: Maximum request body size is 20MB to support large images (v8.6.7+)

---

### List Vision Models

Discover available vision models (OCR and Florence) on the node.

#### Request

```http
GET /v1/models?type=vision&chain_id=84532
```

#### Response

```json
{
  "models": [
    {
      "name": "paddleocr",
      "model_type": "ocr",
      "available": true
    },
    {
      "name": "florence-2",
      "model_type": "vision",
      "available": true
    }
  ],
  "chain_id": 84532,
  "chain_name": "Base Sepolia"
}
```

#### Response Fields

| Field | Type | Description |
|-------|------|-------------|
| `models` | Array | List of available vision models |
| `models[].name` | String | Model identifier |
| `models[].model_type` | String | Type: "ocr" or "vision" |
| `models[].available` | Boolean | Whether model is loaded |

---

### Generate Image (v8.16.0+)

**Status**: Production Ready
**Feature**: Text-to-image generation via SGLang Diffusion sidecar (FLUX.2 Klein 4B)

Generate images from text prompts. For production use, prefer the [encrypted WebSocket transport](./WEBSOCKET_API_SDK_GUIDE.md#image-generation-over-encrypted-websocket-v8160) — the HTTP endpoint transmits images as plaintext Base64.

#### Request

```http
POST /v1/images/generate
Content-Type: application/json
```

```json
{
  "prompt": "A serene mountain lake at golden hour, photorealistic",
  "size": "1024x1024",
  "steps": 4,
  "seed": 42,
  "negativePrompt": "blurry, low quality",
  "guidanceScale": 3.5,
  "safetyLevel": "strict",
  "chainId": 84532
}
```

#### Request Parameters

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `prompt` | String | Yes | - | Text description of desired image (max 2000 characters) |
| `size` | String | No | "1024x1024" | Output dimensions (see allowed sizes below) |
| `steps` | Integer | No | 4 | Inference steps 1-100 (higher = better quality, slower) |
| `seed` | Integer | No | Random | Random seed for reproducibility |
| `negativePrompt` | String | No | - | What to avoid in the image |
| `guidanceScale` | Float | No | 3.5 | Classifier-free guidance strength |
| `safetyLevel` | String | No | "strict" | Safety filter level: "strict", "moderate", "permissive" |
| `chainId` | Integer | No | 84532 | Blockchain network ID for billing context |
| `sessionId` | String | No | - | Session ID for rate limiting tracking |
| `jobId` | Integer | No | - | Job ID for billing integration |

#### Allowed Sizes

| Size | Megapixels | Aspect Ratio |
|------|-----------|--------------|
| `256x256` | 0.065 | 1:1 |
| `512x512` | 0.25 | 1:1 |
| `768x768` | 0.56 | 1:1 |
| `1024x1024` | 1.0 | 1:1 |
| `1024x768` | 0.75 | 4:3 |
| `768x1024` | 0.75 | 3:4 |

#### Response

```json
{
  "image": "<base64-encoded PNG>",
  "model": "flux2-klein-4b",
  "size": "1024x1024",
  "steps": 4,
  "seed": 42,
  "processingTimeMs": 823,
  "safety": {
    "promptSafe": true,
    "outputSafe": true,
    "safetyLevel": "strict"
  },
  "billing": {
    "generationUnits": 0.2,
    "modelMultiplier": 1.0,
    "megapixels": 1.0,
    "steps": 4
  },
  "provider": "host",
  "chainId": 84532,
  "chainName": "Base Sepolia",
  "nativeToken": "ETH"
}
```

#### Response Fields

| Field | Type | Description |
|-------|------|-------------|
| `image` | String | Base64-encoded PNG image data |
| `model` | String | Model used for generation |
| `size` | String | Output image dimensions |
| `steps` | Integer | Inference steps used |
| `seed` | Integer | Random seed (for reproducibility) |
| `processingTimeMs` | Integer | Server-side generation time in milliseconds |
| `safety.promptSafe` | Boolean | Whether prompt passed safety checks |
| `safety.outputSafe` | Boolean | Whether output passed safety checks |
| `safety.safetyLevel` | String | Safety level used |
| `billing.generationUnits` | Float | Total billing units consumed |
| `billing.modelMultiplier` | Float | Model-specific cost multiplier |
| `billing.megapixels` | Float | Output image megapixels |
| `billing.steps` | Integer | Inference steps used |
| `provider` | String | Always "host" |
| `chainId` | Integer | Blockchain chain ID |
| `chainName` | String | Human-readable chain name |
| `nativeToken` | String | Native token symbol |

#### Billing Formula

```
generationUnits = (width * height / 1,048,576) * (steps / 20) * modelMultiplier
```

#### Status Codes

- `200 OK` - Image generated successfully
- `400 Bad Request` - Invalid request (empty prompt, invalid size, prompt blocked by safety filter)
- `500 Internal Server Error` - Sidecar generation failure
- `503 Service Unavailable` - Diffusion sidecar not configured or unavailable

#### Performance Notes

- FLUX.2 Klein 4B uses ~6.6GB VRAM with CPU offloading enabled
- Generation at 1024x1024 with 4 steps: ~0.5-2 seconds on modern GPUs
- Rate limited to 5 requests per minute per session (configurable via `IMAGE_GEN_RATE_LIMIT`)
- Safety keyword check adds < 1 ms overhead
- **Auto-routing (v8.16.1+)**: Set `AUTO_IMAGE_ROUTING=true` to auto-detect image intent from normal chat messages and route to the diffusion sidecar (default: off)

---

### Video/Audio Transcoding (v8.25.0+)

**Status**: Production Ready
**Feature**: Video/audio transcoding via ffmpeg + NVIDIA NVENC transcoder sidecar

Transcode video and audio files to multiple formats/resolutions. Source files are referenced by S5/IPFS CID; outputs are stored back to S5. For production use, prefer the [encrypted WebSocket transport](./WEBSOCKET_API_SDK_GUIDE.md#videoaudio-transcoding-over-encrypted-websocket-v8250) which provides progress streaming and E2E encryption. Over HTTP only the capacity endpoint remains (v8.66.0+).

#### Submit and Status over REST: removed (v8.66.0)

`POST /v1/transcode` and `GET /v1/transcode/:task_id` were removed in v8.66.0. They were unauthenticated: the status route returned task outputs that the WebSocket path sends only encrypted, and the submit route started a transcode with no payment gate. Both now return `404`. Submit transcodes and read their results over the [encrypted WebSocket transport](./WEBSOCKET_API_SDK_GUIDE.md#videoaudio-transcoding-over-encrypted-websocket-v8250). `GET /v1/transcode/capacity` (below) is unchanged.

#### Billing Formula

```
generationUnits = (width * height / 1,048,576) * (steps / 20) * modelMultiplier
```

#### Status Codes

- `200 OK` - Image generated successfully
- `400 Bad Request` - Invalid request (empty prompt, invalid size, prompt blocked by safety filter)
- `500 Internal Server Error` - Sidecar generation failure
- `503 Service Unavailable` - Diffusion sidecar not configured or unavailable

#### Performance Notes

- FLUX.2 Klein 4B uses ~6.6GB VRAM with CPU offloading enabled
- Generation at 1024x1024 with 4 steps: ~0.5-2 seconds on modern GPUs
- Rate limited to 5 requests per minute per session (configurable via `IMAGE_GEN_RATE_LIMIT`)
- Safety keyword check adds < 1 ms overhead
- **Auto-routing (v8.16.1+)**: Set `AUTO_IMAGE_ROUTING=true` to auto-detect image intent from normal chat messages and route to the diffusion sidecar (default: off)

---

### Video/Audio Transcoding (v8.25.0+)

**Status**: Production Ready
**Feature**: Video/audio transcoding via ffmpeg + NVIDIA NVENC transcoder sidecar

Transcode video and audio files to multiple formats/resolutions. Source files are referenced by S5/IPFS CID; outputs are stored back to S5. For production use, prefer the [encrypted WebSocket transport](./WEBSOCKET_API_SDK_GUIDE.md#videoaudio-transcoding-over-encrypted-websocket-v8250) which provides progress streaming and E2E encryption. Over HTTP only the capacity endpoint remains (v8.66.0+).

#### Submit Transcode Job

```http
POST /v1/transcode
Content-Type: application/json
```

```json
{
  "sourceCid": "uEiBkxyz...",
  "mediaFormats": [
    {
      "id": 1, "ext": "mp4", "label": "1080p", "type": "video",
      "vcodec": "h264_nvenc", "acodec": "aac", "preset": "fast",
      "vf": "scale=1920x1080", "b_v": "5M", "ar": "48k", "ch": 2,
      "dest": "s5", "encrypt": true
    },
    {
      "id": 2, "ext": "mp4", "label": "preview",
      "vcodec": "h264_nvenc", "acodec": "aac", "preset": "fast",
      "vf": "scale=1280x720", "b_v": "2M", "ar": "48k", "ch": 2,
      "dest": "s5", "encrypt": false, "trim_percent": 20
    }
  ],
  "isEncrypted": true,
  "isGpu": true
}
```

**HLS example** (v8.28.0+) — segmented fMP4 output with per-segment encryption:

```json
{
  "sourceCid": "uEiBkxyz...",
  "mediaFormats": [
    {
      "id": 1, "ext": "mp4", "vcodec": "av1_nvenc", "acodec": "aac",
      "preset": "p4", "vf": "scale=1920x1080", "b_v": "3M",
      "ar": "48k", "ch": 2, "dest": "s5",
      "hls": true, "hls_time": 6
    },
    {
      "id": 2, "ext": "mp4", "vcodec": "av1_nvenc", "acodec": "aac",
      "preset": "p4", "vf": "scale=1280x720", "b_v": "1.5M",
      "ar": "48k", "ch": 2, "dest": "s5",
      "hls": true, "hls_time": 6
    }
  ],
  "previewPercent": 15,
  "isEncrypted": true,
  "isGpu": true
}
```

When `hls: true`, the `encrypt` and `trim_percent` fields on that format are ignored — encryption is per-segment via `previewPercent`. See [SDK HLS Integration Guide](./sdk-reference/SDK_HLS_INTEGRATION.md) for full details.

#### Request Parameters

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `sourceCid` | String | Yes | - | S5/IPFS CID of the source video |
| `mediaFormats` | Array | Yes | - | Array of VideoFormat objects (at least 1) |
| `isEncrypted` | Boolean | No | true | Encrypt transcoded outputs |
| `isGpu` | Boolean | No | true | Use GPU acceleration (NVENC) |
| `previewPercent` | Integer | No | 0 | First N% of HLS segments uploaded unencrypted (v8.28.0+) |
| `chainId` | Integer | No | 84532 | Blockchain network ID for billing context |
| `sessionId` | String | No | - | Session ID for rate limiting tracking |
| `jobId` | Integer | No | - | Job ID for billing integration |

#### VideoFormat HLS Fields (v8.28.0+)

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `hls` | Boolean | false | When `true`, output fMP4 segments instead of a single file |
| `hls_time` | Integer | 6 | Target segment duration in seconds |

#### Response

```json
{
  "taskId": "abc-123-def",
  "status": "accepted",
  "message": "ok"
}
```

#### Check Transcode Status

```http
GET /v1/transcode/:task_id
```

Non-HLS response:

```json
{
  "taskId": "abc-123-def",
  "progress": 100,
  "status": "completed",
  "outputs": [
    {"id": 1, "ext": "mp4", "cid": "uEiBk...", "vcodec": "h264_nvenc"}
  ],
  "duration": 120.5
}
```

HLS response (v8.28.0+) — when any format has `hls: true`:

```json
{
  "taskId": "abc-123-def",
  "progress": 100,
  "status": "completed",
  "outputs": [
    {
      "id": 1, "hls": true,
      "initSegmentCid": "zInitSeg1080p...",
      "segments": [
        {"index": 0, "cid": "zSeg0...", "duration": 6.006, "encrypted": false},
        {"index": 15, "cid": "uSeg15...", "duration": 6.006, "encrypted": true}
      ],
      "previewSegments": 15, "totalSegments": 100, "totalDuration": 598.764
    }
  ],
  "duration": 598.764
}
```

#### Status Response Fields

| Field | Type | Description |
|-------|------|-------------|
| `taskId` | String | Unique task identifier |
| `progress` | Integer | Progress 0-100 |
| `status` | String | `"in_progress"` or `"completed"` |
| `outputs` | Array | Present when completed — format metadata with CIDs (see HLS shape above) |
| `duration` | Float | Source video duration in seconds |

#### Billing Formula

```
billingUnits = duration × resolutionFactor × codecFactor × encryptionFactor
tokens = ceil(billingUnits × 1000)
```

Resolution factors: ≤480p = 0.25×, ≤720p = 0.5×, ≤1080p = 1.0×, >1080p = 2.0×.
Codec factors: H.264 = 1.0×, HEVC = 1.2×, AV1 = 1.5×. Encryption: +10%.

#### Check Transcode Capacity (v8.27.0+)

```http
GET /v1/transcode/capacity
```

Returns real-time capacity from the transcoder sidecar's `GET /status` endpoint (cached for 2 seconds).

```json
{
  "active": 1,
  "max": 3,
  "queued": 0,
  "available": 2,
  "sidecarConnected": true
}
```

When the sidecar is unreachable or not configured:

```json
{
  "active": 0,
  "max": 0,
  "queued": 0,
  "available": 0,
  "sidecarConnected": false
}
```

| Field | Type | Description |
|-------|------|-------------|
| `active` | Integer | Currently running transcode jobs on sidecar |
| `max` | Integer | Maximum concurrent jobs (sidecar's `MAX_CONCURRENT_TRANSCODES`) |
| `queued` | Integer | Jobs queued in sidecar waiting for a slot |
| `available` | Integer | `max - active` (slots available) |
| `sidecarConnected` | Boolean | Whether the sidecar responded to the status query |

#### Status Codes

- `200 OK` - Job submitted or status/capacity returned
- `400 Bad Request` - Empty `sourceCid` or `mediaFormats`
- `429 Too Many Requests` - Sidecar capacity full (`TRANSCODE_CAPACITY_FULL`)
- `502 Bad Gateway` - Transcoder sidecar error

#### Session transcodes: billing in steps, dropped connections and the result fetch (v8.62.0+, feature `session-job-completion`)

These rules apply to an encrypted WebSocket transcode on a session job (a `jobId` from an `encrypted_session_init`). A node that implements them lists `"session-job-completion"` in the `features` array of `GET /v1/version`; key on that string, not on a version comparison.

**Accept gate.** Before the sidecar is called the node reads the session on chain and refuses with a `transcode_error` when it cannot be paid safely:

| Code | Meaning |
|------|---------|
| `SESSION_NOT_ACTIVE` | The session is not `Active` on chain |
| `PROOF_WINDOW_TOO_SHORT` | `proofTimeoutWindow` is under `TRANSCODE_MIN_PROOF_WINDOW_SECS` (300) |
| `SESSION_LIFETIME_TOO_SHORT` | Less than `TRANSCODE_MIN_LIFETIME_SECS` (600) of the session's lifetime is left |
| `DEPOSIT_EXHAUSTED` | Nothing left to bill against |
| `SESSION_UNREADABLE` | The session could not be read (fails closed) |
| `BILLING_UNAVAILABLE` | The host has no chain connection |
| `SESSION_INIT_REQUIRED` | No encrypted `session_init` on this connection, so there is no owner for the result |
| `RESULT_STORE_UNAVAILABLE` | The host cannot keep results (see `TRANSCODE_RESULT_DIR`) |
| `SESSION_SETTLED` / `SESSION_CLOSING` | The session is settled, or its completion has been decided; open a new session |

**Source CID (v8.62.1).** `sourceCid` must name its storage network, as in `s5://<cid>`. A bare CID is refused before the sidecar: `transcode_error` `VALIDATION_FAILED` on the WebSocket (and `400` on `POST /v1/transcode` until that route was removed in v8.66.0). Earlier nodes passed it on, and the sidecar dropped it while reporting the task in progress until the 30 minute `TIMEOUT`.

**Billing in steps.** Once the sidecar reports the source duration, the node proves the work as it runs (at each quarter of progress, or when half the session's `proofTimeoutWindow` has passed and work done is still unproven, including while progress holds at 99), every proof awaited to a confirmed receipt, and re-reads the session every 20 s. `transcode_complete` is sent only after the final proof is confirmed. Its `billing` block is `{units, tokens, provenTokens}`: `tokens` is what the run cost, `provenTokens` what is proven on chain for it. They differ when the session's first proof is padded up to the contract minimum (on chain more) or the run is capped by the deposit (on chain less; the result is still released). Progress frames carry no billing.

**The final claim (v8.62.2).** The contract lets one proof claim at most the model's rate limit times the seconds since the last proof. The final claim therefore waits until it can claim everything owed in one proof, or until half the proof window (less 10 s) has passed since the last proof, whichever comes first, so the session can never be timed out while it waits. The wait is bounded by the time the rate needs for what is owed plus 120 s, with no fixed limit since v8.62.6 (8.62.2 to 8.62.5 capped it at an hour). Earlier nodes claimed every second or so (a 2 minute 1080p job took 34 proofs) and gave up after a flat 120 s, which withheld the result of longer jobs as `BILLING_FAILED`.

**Errors during or after a run** (`transcode_error`): `SESSION_NOT_BILLABLE` (the session stopped being payable or was completed by someone else, during the run or, since v8.62.2, during the final claim; proven steps stay paid), `VALIDATION_FAILED` / `TRANSCODE_FAILED` (v8.62.2: the transcoder reported the job failed for good, 400 for bad input such as an invalid source CID, anything else for any other failure; the run ends at once and nothing more is billed), `SESSION_EXPIRED` (the session expired before the work finished: a run still going is stopped, a run that finished after `startTime + maxDuration` is not billed; outputs withheld either way, steps proven before expiry stay paid), `BILLING_FAILED` (the final proof did not land; outputs withheld), `OUTPUTS_NOT_READY` (v8.62.1: the run reached 100% but the sidecar did not list its outputs within `TRANSCODE_OUTPUT_WAIT_SECS`; not billed), `CANCELLED` (after `transcode_cancel`), `TIMEOUT`, `POLL_FAILED` (the sidecar unreachable for `TRANSCODE_POLL_GRACE_SECS`, 120 by default), and the moderation hold codes.

**A dropped connection does not stop the run.** Only `transcode_cancel` does. The run finishes, bills and stores its outcome, and the node completes the session itself once the work ends with no live connection (or 60 s after a billed transcode on a connection left open, `TRANSCODE_COMPLETE_GRACE_SECS`).

**Fetching the result.** Open a new connection, send the ordinary signed `encrypted_session_init` for the same job, then an encrypted message whose plaintext is:

```json
{"action": "transcode_result", "taskId": "<taskId from transcode_accepted>"}
```

The answer is an `encrypted_response` under the new connection's session key, with your `id` echoed:

| Plaintext `type` | When |
|------------------|------|
| `transcode_complete` | Paid: the stored completion, byte for byte as the original connection would have received it |
| `transcode_result_pending` | `{type, taskId}`: still running; ask again later |
| `transcode_error` | `{type, taskId, error: {code, message}}` with `RESULT_NOT_FOUND`, `RESULT_EXPIRED`, `NOT_OWNER`, `RESULT_STORE_UNAVAILABLE`, `VALIDATION_FAILED`, or the code the run ended with (including `INTERRUPTED` when the node stopped mid-run, and moderation holds re-checked at fetch time) |

Only the identity that ordered the work may fetch it: the signer the node recovered from the submitting connection's `session_init` (on a vault-paid session, the authorised vault client) must equal the signer recovered from the fetching connection's `session_init`. The fetch never bills, never re-runs the job, works on a session that has already completed, and a connection that only fetches does not complete the session when it closes. One exception: if nothing else carries the job when the fetch arrives (no live connection on it and no work in flight, for example a transcode the node was running when it restarted), the node completes that session at the fetch rather than leaving it for the expiry sweeper; it settles exactly what is proven on chain. Results are kept for `TRANSCODE_RESULT_RETENTION_DAYS` (7); after that the first fetch answers `RESULT_EXPIRED` and the record is deleted, so later ones answer `RESULT_NOT_FOUND`. Save the output CIDs as soon as you have them. The fetch protects the CID list, not the content: anyone holding an output CID can fetch it from S5.

**Host configuration.**

| Variable | Default | Meaning |
|----------|---------|---------|
| `TRANSCODE_MIN_PROOF_WINDOW_SECS` | 300 | Shortest `proofTimeoutWindow` a session transcode is accepted on |
| `TRANSCODE_MIN_LIFETIME_SECS` | 600 | Least remaining session lifetime a session transcode is accepted with |
| `TRANSCODE_POLL_GRACE_SECS` | 120 | How long the sidecar may be unreachable before a run fails with `POLL_FAILED` |
| `TRANSCODE_RESULT_DIR` | `./data/transcode-results` | Result store; created 0700. Unwritable means session transcodes are refused |
| `TRANSCODE_RESULT_RETENTION_DAYS` | 7 | Retention of every record |
| `TRANSCODE_RESULT_MAX_ENTRIES` | 5000 | Store cap (oldest finished records evicted first) |
| `TRANSCODE_OUTPUT_WAIT_SECS` | 120 | v8.62.1: how long a run at 100% waits for the sidecar to list its outputs (they appear only after the S5 upload). Capped at half of `TRANSCODE_MIN_PROOF_WINDOW_SECS` less 20 s, never below 10 s, so the wait cannot outlast the proof window |
| `TRANSCODE_COMPLETE_GRACE_SECS` | 60 | Wait before a billed transcode's session is completed under a connection left open |
| `SESSION_CLOSE_GRACE_SECS` | 900 | v8.81.0: how long a card chat is kept after its last connection closed without leaving on purpose, so a reloaded page can join it again. `0` = off (settled at the close, as before); at most 3600; blank or not a number = 900. Read once at start. Card chats only: see "A reloaded card chat keeps its session" |
| `WS_PING_AFTER_SECS` / `WS_PING_UNANSWERED_CLOSE_SECS` | 30 / 60 | Idle socket: one Ping, then close if unanswered (floor 10 s each) |
| `CHAT_WS_WRITE_TIMEOUT_SECS` | 90 | v8.62.3: longest a chat stream write may stay parked (a client that stopped reading). Past it the node stops generation and closes the connection; the session is then settled as at any close that is not a deliberate leave (from v8.81.0 a card chat is kept for `SESSION_CLOSE_GRACE_SECS` first). LTX (300 s) and training (900 s) writes keep their own bounds |
| `SESSION_SWEEP_INTERVAL_SECS` / `SESSION_SWEEP_MARGIN_SECS` | 300 / 300 | Expiry sweeper cadence (floor 30 s), and margin past expiry before it completes a stranded session |
| `SESSION_SWEEP_ENABLED` | true | `false` turns the expiry sweeper off |
| `SESSION_SETTLE_TURN_WAIT_SECS` | 900 | v8.74.0: longest a settlement waits for a reply (or an image generation) already running on the session to end and be counted |

Records are encrypted at rest under a key derived from `HOST_PRIVATE_KEY` (never written to disk); rotating that key makes existing records unreadable, and they are deleted at the next start.
- `503 Service Unavailable` - Transcoder sidecar not configured

#### Settled sessions: the notice and the refusal (v8.63.0+, feature `session-settled-notice`)

The node settles a session on its own: when its last connection closes (from v8.81.0 a card chat whose page did not leave on purpose is kept for `SESSION_CLOSE_GRACE_SECS` first, see "A reloaded card chat keeps its session"), 60 s after a billed transcode under a connection left open, at the end of an LTX clip or a training run, on the expiry sweep, or when a chain read finds it already ended. From v8.63.0 every connection carrying that session is told, the moment the node decides, with one plaintext frame (it carries no secret):

```json
{"type": "session_settled", "session_id": "<session id>", "job_id": "1482", "reason": "work_finished"}
```

`job_id` is a decimal string. `reason` is one of `last_connection_closed` (also for a card chat settled when its close grace ended), `work_finished` (the transcode grace), `ltx_finished`, `training_finished`, `expired` (the sweeper), `settled_on_chain` (a chain read found it Completed or TimedOut) or `completion` (any other node path). It is sent once per connection and job, including straight after an init on a session the node has already settled. A connection busy relaying an LTX clip or a training run gets it when that relay ends. The decision is final: if the completion transaction fails, the node retries it (in the end through the expiry sweeper) and the session stays refused meanwhile. The node keeps this record in memory only: after a node restart, rely on your own chain read.

After that, new work on the session gets a plaintext error, with your `id` echoed, and is not answered:

```json
{"type": "error", "code": "SESSION_SETTLED", "session_id": "<session id>", "message": "session 1482 has been settled; open a new session for new work", "id": "<your id>"}
```

The session checked is the one the work would bill: the connection's job, else the request's own `job_id`, else its `session_id` (a trailing `n` stripped), the same rule the inference core uses. This covers plaintext `prompt`, `inference`, `uploadVectors`, `searchVectors` and `searchRequest`, and every `encrypted_message` (prompts, image generation, LTX, training, relight, vectors). A prompt also gets `{"type": "stream_end", "reason": "error", "tokens_used": 0}` with its `id`. Since v8.63.1 a refusal also echoes the frame's `requestId` when it has one (vector requests correlate by it). A transcode keeps the encrypted `transcode_error` `SESSION_SETTLED` it already had. Not refused: `session_init` and `encrypted_session_init` (a result fetch inits on a completed session; the init succeeds and the notice follows it), `{"action": "transcode_result"}`, and `transcode_cancel`, `ltx_cancel`, `train_cancel` (named by `action` or by `type`).

**REST (v8.63.1, feature `session-settled-rest`).** `POST /v1/inference` naming a settled session (by `job_id`, or by `session_id`) answers HTTP 409 with `{"error": "SESSION_SETTLED", "code": "SESSION_SETTLED", "job_id": "1482", "message": ...}`. On a host serving vault-paid sessions the route is refused for every call anyway (HTTP 403 `SESSION_AUTH_DENIED`). No other REST route bills a session.

**A reply in progress is finished first (v8.74.0, feature `settles-after-reply`).** When the node decides to settle a session while work is running on it inline (a `prompt` or `inference` reply, an `encrypted_message` chat or tool-calling turn, an image generation, or a `POST /v1/inference` call), new work is refused from that moment as above, but the running work goes on to its end and is counted, and only then does the node take its final proof and complete the session: the whole reply is billed (by the usual rule: a last remainder under 100 tokens after a first checkpoint is not charged). The `session_settled` notice for the connection carrying the reply follows that reply's `stream_end`; another connection on the same session gets it at once. The wait is at most `SESSION_SETTLE_TURN_WAIT_SECS` (900; `0` = no wait, as before v8.74.0); past it the node settles anyway and the rest of that reply is not billed. Before v8.74.0 the reply also ran to its end, but what it produced after the final proof was never billed. A training run or an LTX clip is not counted as such work (each completes its own session); a completion of such a session still waits for any chat reply running on the same session. The host's stored chat history of the session is released at the decision, as before, so the reply that finishes during the wait is billed but not stored: the session takes no further turns.

#### A session's deposit: the stop and the refusal (v8.75.0+, feature `deposit-guard`)

**The rule: a token is served only if it can be claimed.** At a session's first billed turn the host reads the session once from the chain (deposit, price, tokens already used, `proofInterval`) and from then on holds its own count of the session to that deposit: `deposit x 1000 / pricePerToken` tokens, less what the chain had already billed. Every frame of a reply is checked against what is left before it is sent. Before v8.75.0 a host went on serving after the deposit was used up; those tokens were never paid, and the proofs for them were refused by the contract. Nothing changes for a session that never reaches its deposit.

**A reply that reaches the deposit is cut at the last token the deposit pays for.** The stream ends as every stream does: `stream_end` with `reason: "complete"`, `tokens_used` (the billed count for the reply), `finish_reason: "length"` and a new field `deposit_exhausted: true`:

```json
{"type": "stream_end", "reason": "complete", "tokens_used": 412, "finish_reason": "length", "deposit_exhausted": true, "id": "<your id>"}
```

`deposit_exhausted` is present only on such a reply, and `finish_reason` is then `"length"` whatever the engine itself reported. On an encrypted session the sealed word of the final `encrypted_response` is `stop`, as always. On a tool-calling turn the final message is that of a cut reply (`finish_reason: "length"`, the partial parse). The cut reply is a normal reply: sent, stored and billed to the same frame. The last tokens of a deposit that could not make up the contract's smallest proof (100 tokens) are not served; they stay in the deposit and are refunded when the session is completed. The session is NOT settled by the host when its deposit runs out: it stays open until the client completes it, leaves, or it expires, and frames that bill nothing go on working.

**A turn that cannot be paid is refused before any work**, with a plaintext error, your `id` echoed:

```json
{"type": "error", "code": "DEPOSIT_EXHAUSTED", "session_id": "<session id>", "job_id": "1843", "message": "This session's deposit is used up. Open a new session to continue.", "id": "<your id>"}
```

| Code | Meaning | `POST /v1/inference` |
|------|---------|----------------------|
| `DEPOSIT_EXHAUSTED` | Nothing the turn sent could be claimed: `This session's deposit is used up. Open a new session to continue.` | 402 |
| `DEPOSIT_CHECK_FAILED` | `The session's deposit could not be read from the chain.` Nothing is kept: the host reads again on the next turn, so a client may try again | 503 |
| `DEPOSIT_BELOW_MINIMUM` | A new session whose deposit does not cover its own first charge (`proofInterval` tokens): `This session's deposit does not cover its minimum first charge of N tokens. Open a session with a larger deposit.` | 402 |

This covers plaintext `prompt` and `inference`, an `encrypted_message` chat or tool-calling turn, encrypted image generation, and `POST /v1/inference`. A prompt also gets `{"type": "stream_end", "reason": "error", "tokens_used": 0}` with its `id`, as with `SESSION_SETTLED`; an encrypted frame that names an `action` gets the `error` alone. Image generation is refused when the deposit cannot pay for the whole picture (its cost is worked out from the request), with the same plaintext `error` frame and nothing generated; a prompt the host routed to image generation gets the `stream_end` as well. `POST /v1/inference` answers with the status above and `{"error": "<code>", "code": "<code>", "job_id": "1843", "message": ...}`; a REST reply near the end of a deposit is generated with `max_tokens` cut to what the deposit pays for, and so ends with `finish_reason: "length"`. A session that has already ended on chain is refused `SESSION_SETTLED` (409 on REST) where before it was served unpaid. LTX clips, training runs and transcodes keep their own checks. A host with no chain key bills nothing and is unchanged.

#### The host's tokens-left figure (v8.80.0+, capability `sessionDepositLeft`, marker `deposit-tokens-left`)

From v8.80.0 a host tells the client how many tokens it will still serve on a session's deposit, by its own count. One field, a whole number of tokens, `deposit_tokens_left`, exactly the number the host's own gate uses (the deposit guard above). A page turns it into credits with the session's price, which it has.

- **At the top of `stream_end`** (never inside `usage`, which can be missing) of every chat turn that ran: a complete reply, a reply cut by the deposit (where it is `0`), and a cancelled reply. Both encrypted and plaintext sessions; the session is the frame's own (a connection can carry more than one session).
- **In the encrypted `session_init_ack`**, when the host already holds a count for the session and has not begun to settle it. Absent for a new session, on first contact after a host restart, and for a session being settled (its first prompt would be refused `SESSION_SETTLED`). The plaintext acknowledgement does not carry it. A figure read while another connection's reply is running can be low by that reply's reservation (one token on the chat path).
- **From v8.81.0 the encrypted `session_init_ack` also carries `settled: true`** when the host has settled the session or has decided to (its completion has begun), as far as this host has recorded it: a session whose completion is starting at that very moment can still be acknowledged without it and then receive `session_settled`. Then send no new work on it: offer a new session. Absent otherwise (never `false`): this host has not settled the session and does not know it to be over. A first prompt can still be refused `SESSION_SETTLED` in the rare case that the session was ended on the chain by someone else. The `session_settled` notice still follows such an acknowledgement.
- **Absent** wherever the host holds no count for the session (no deposit read yet, or a host with no checkpoint manager), on the `stream_end` of a refused turn (`DEPOSIT_EXHAUSTED`, `SESSION_SETTLED` and the other refusals), on the end frames of turns that broke (an inference start error, a failed chunk encryption), and on REST (`POST /v1/inference` has no `stream_end`). A client keeps its last figure through these.

```json
{"type": "stream_end", "reason": "complete", "tokens_used": 250, "finish_reason": "stop", "deposit_tokens_left": 199750, "id": "<your id>"}
```

What the number means, exactly:

- **`0`: the next prompt is refused `DEPOSIT_EXHAUSTED`.** That includes the case where, after the session's first claim, under 100 tokens can be reached (the contract takes no smaller proof: those tokens stay in the deposit and are refunded at completion), and a count the host closed while it reads the chain again after a refused proof (from which the figure can come back).
- **Before a new session's first claim the figure does not yet show that claim's minimum.** The first claim is padded to the session's proof interval (1,000 tokens for a card chat). When that claim is made the figure falls by the difference between the proof interval and the tokens claimed (at most 900 tokens beyond what the replies used, once per session), and it moves back and down again by the same amount if that claim fails and is sent again. Example (deposit of 200,000 tokens, interval 1,000): after a first reply of 250 tokens, 199,750, or 199,000 if the claim was made before the frame was built; after a later reply of 100 tokens, 198,900.
- **On a cancelled reply it can be one token low** (a token reserved for a frame that will not be sent); the next figure is right.
- **A session that also runs a transcode or a render** is charged for those on the chain without this count knowing: its figure is too high until a proof is refused. A card chat session does chat only.
- The figure is held to 9,007,199,254,740,991 (the largest whole number a page holds exactly).

Nothing is billed, claimed or refunded differently: the number is read from the host's count and written into frames that already exist.

#### A reloaded card chat keeps its session (v8.81.0+, marker `session-close-grace`)

Before v8.81.0 a host settled a session the moment its last connection closed, so a page that reloaded lost its card chat: the first prompt after the reload was refused `SESSION_SETTLED`. From v8.81.0 the host waits before it settles a **card chat** whose last connection closed **without leaving on purpose**, for `SESSION_CLOSE_GRACE_SECS` (900 s by default; `capabilities.sessionCloseGraceSecs` says how long). A connection that inits again on the same job in that time, with a key the host admits as always (the depositor itself or the client the payment service authorised), cancels the wait and goes on in the SAME session: the same deposit, the same count, the conversation the host holds (`history_messages_held`). The grace adds no claim: nothing is settled at the close or at the rejoin, and a reply's own end-of-turn claim runs as always. If nobody comes back, the host settles the session when the grace ends, exactly as it would have at the close (reason `last_connection_closed`).

- **A card chat** is a session paid by a configured vault (its init passed the card gate), on which a chat frame passed the encrypted gate (a frame with no `action` that is not a cancel, or `image_generation`), and that carried no `ltx_generate`, `train` or `transcode` frame. Every other session settles at its last close as before: wallet paid sessions, renders, training runs, transcodes, and a card session closed before its first message.
- **Leaving on purpose settles at once, as before.** A connection has left on purpose when it sent the plaintext frame `{"type": "session_end"}` (any time, also during a reply; any `session_id` in it is ignored; send it bare: a text frame over 1 KiB is not read as a goodbye; it gets no answer, is not refused on a settled session, and is not work) or closed the socket in the ordinary way: a close frame with code 1000 or with no code. A close with any other code (a browser sends 1001, "going away", when it unloads a page), no close frame at all, an error or the host's own liveness close is not a deliberate leave. An init that passes clears an earlier `session_end`.
- **`POST /v1/session-end`** still ends a held session at once, and the end of the session's lifetime (the expiry sweep) still ends it. The grace never extends a session's lifetime.
- **What a page reads after its init** (no prompt needed): an acknowledgement with `settled: true` means the session is over; one without it means this host has not settled it. `SESSION_AUTH_DENIED` may be a chain read that failed just then (try once more), or a host that restarted and no longer knows the session. No connection at all may be a network fault: the session may still be in its grace.
- **A rejoin must send what the first init sent**, an adapter's `lora` above all (an adapter is unloaded at every close). The first reply after a rejoin starts more slowly: the host reads the conversation into the model again.
- **A host stop** ends every grace with it: the session stays open on the chain and its hold returns as for any session open at a stop.
- The host logs each decision at a close with its reason (`[RG1]`): held, cancelled by a rejoin, ended, or settled at once and by which sign.

#### Ending a card chat that nothing holds: `POST /v1/session-end` (v8.80.0+, marker `session-end-on-request`)

For the payment service, not for pages or the SDK. When a page reports a card chat session dead, the payment service asks the session's own host to settle it. The host does so only if nothing is connected to the session and no work is counted on it, through its ordinary completion: the session is announced as settled before anything else (every later prompt is refused `SESSION_SETTLED`, and a connection that arrives meanwhile is told `work_finished`), a turn admitted a moment before is finished and billed, what the host still holds a count of is claimed, and then the session is completed on the chain. The refund reaches the depositor by the contract's own figure. A count the host lost in a crash is not recovered by this (nor by anything).

```json
POST /v1/session-end
{"sessionId": "1897", "issuedAt": 1797144873, "scheme": "fc1-session-end-v1", "signature": "0x<65 bytes r||s||v>"}
```

The signature is by the key the host already trusts for card sessions (`FIAT_BACKEND_AUTH_ADDRESS`, the session-auth key), over the raw digest `keccak256("FC1-SESSION-END:<sessionId decimal>:<issuedAt unix seconds decimal>")` with no prefix: a text of its own, so a session-auth signature can never be replayed as an end request, nor the reverse. Vector: session 1897 at 1797144873 gives `0x47ed1ead72de3ce17541f8e50175090314d382ea494d54d7aec042ebeacab323`. Answers, in this order:

| Case | Answer |
|---|---|
| no backend auth address configured (a node before 8.80.0 has no route and answers the same) | 404 |
| a body that is not this request, another scheme, a `sessionId` that is not decimal, a signature that is not hex | 400 |
| the signature does not recover to a configured backend auth address | 401 |
| `issuedAt` more than 300 s from the host's clock, either way | 409 `{"status": "stale"}` |
| the host has no checkpoint manager | 503 |
| a connection is registered for the job, or work is counted on it (answered with no read of the chain) | 409 `{"status": "in_use"}` |
| the session record cannot be read (one bounded read: 4 s, one retry after 0.5 s, so up to about 8.5 s; a caller that waits less simply asks again later) | 503 |
| no such session, a session of another host, or a depositor that is not a configured vault | 403 |
| the session is not Active | 200 `{"status": "settled"}` |
| the completion was started | 202 `{"status": "settling"}` |
| the job was already being settled (a repeated request) | 200 `{"status": "settling"}` |
| a connection arrived while the record was read | 409 `{"status": "in_use"}` |

"In use" means a registered connection: a tab still inside its own init when the request arrives is not yet one, and can find its session settled and its first prompt refused (nothing is served unpaid). If the completion fails for good (the chain unreachable through all its retries), the session stays Active and later requests answer `settling`: the deposit then returns by the payment service's ordinary timeout, as before 8.80.0. The host logs the job and the answer, nothing else (a request whose signature is not a configured key is answered and not logged). The completion itself is logged by the node's ordinary completion step, whose line still reads "its connection moved to another job and nothing else carries it" (that step is unchanged): the `[CL1] session-end` lines beside it say which request it was, and the SCI-C metric `completed_unowned` counts these completions too. The marker `session-end-on-request` is in `features` only when a backend auth address is configured and a checkpoint manager is installed.

#### A host's own access rule (v8.76.0+, feature `host-access-rule`)

A host may state in its own NodeRegistry metadata who may use it: `"access": {"mode": "private", "accounts": ["0x...", ...]}` (only the host's key can write it, with `updateMetadata`; no key, or `"mode": "public"`, means anyone; a rule that is present but malformed admits nobody). From v8.76.0 the host applies two checks at a session's first billed turn, at the same time as the deposit check above (the session's record gives the host and the depositor; the rule is read from the registry and held for 30 s), before any work:

- **The session must name this host (every host).** A session whose on-chain record names another host is refused `SESSION_WRONG_HOST`: the host could never claim for it.
- **A private host serves only sessions funded by an account on its list.** The account is the session's on-chain depositor. A card session (funded by a configured platform vault) is admitted, because the card service applied the same rule to the user before it funded the session. Others are refused `HOST_PRIVATE`.

| Code | Meaning | `POST /v1/inference` |
|------|---------|----------------------|
| `HOST_PRIVATE` | `This host is private and does not admit this session's account.` | 403 |
| `SESSION_WRONG_HOST` | `This session was opened for another host.` | 403 |
| `DEPOSIT_CHECK_FAILED` | Also when the host's own registry entry could not be read for a wallet-paid session: `This host's access rule could not be read from the chain.` Try again | 503 |

The frames are those of the deposit refusals above: the plaintext `error` with your `id`, and for a prompt the `stream_end` with `tokens_used` 0. Nothing is generated or billed. **The deposit of a refused session stays locked until the client completes the session or it times out; the host does not complete a session it refused.** A client that meets `HOST_PRIVATE` should complete the session to have its deposit back at once, and should not retry on the same host. While its reads succeed the host reads its rule at most every 30 s (a changed list applies to new sessions within that time; a session already being served is not read again). If the rule cannot be read, the host does not try again for 5 s, and the last rule read is used for up to 10 minutes; after that a wallet-paid session's first turn is refused `DEPOSIT_CHECK_FAILED` (card sessions are not affected).

Not covered by the rule: requests that name no session (`/v1/embed`, `/v1/ocr`, `/v1/describe-image`, `/v1/search`, `/v1/images/generate`, plaintext vector frames), LTX clips, training runs and transcodes (their own checks), and, in v8.76.0, a connection by anyone other than the depositor to a session the rule admitted: the host checks who FUNDED a session, not who is connected to it.

The notice can arrive immediately after the init's acknowledgement, before any other frame, so have the connection's frame handler in place before sending the init.

The node cannot see a session settled on chain by someone else (the depositor calling `completeSessionJob`, or anyone calling `triggerSessionTimeout`) until it next reads it, so keep a chain read for those, for example after an error or a long idle.

#### Performance Notes

- Transcoding is long-running (seconds to minutes depending on file size)
- NVENC encoder uses separate silicon from CUDA compute cores (concurrent with LLM inference)
- Rate limited to 3 requests per 5-minute window per session (WebSocket only; configurable via `TRANSCODE_RATE_LIMIT`)
- Default polling interval: 2s, timeout: 30 min (configurable via `TRANSCODE_POLL_INTERVAL_MS`, `TRANSCODE_TIMEOUT_SECONDS`)
- For the full SDK integration guide with VideoFormat spec, format presets, and progress streaming, see [SDK Transcoding Integration Guide](./sdk-reference/SDK_TRANSCODING_INTEGRATION.md)
- For HLS adaptive bitrate streaming (v8.28.0+), see [SDK HLS Integration Guide](./sdk-reference/SDK_HLS_INTEGRATION.md)

---

### Web Search (v8.7.0+)

**Status**: Production Ready
**Feature**: Host-side web search for decentralized AI inference

The node provides web search capabilities that allow clients to retrieve real-time information from the web. This enables LLMs to access current data without requiring the client to perform searches directly.

#### Supported Providers

| Provider | API Key Required | Priority | Features |
|----------|------------------|----------|----------|
| **Brave** | Yes (`BRAVE_API_KEY`) | 100 (highest) | Best quality, rate-limited API |
| **Bing** | Yes (`BING_API_KEY`) | 80 | Good quality, Microsoft API |
| **DuckDuckGo** | No | 50 (fallback) | No API key needed, HTML scraping |

DuckDuckGo is always available as a fallback provider, making web search work out of the box without any configuration.

**Search in region only: Mojeek (v8.73.0+).** With `SEARCH_PROVIDER=mojeek` and `MOJEEK_API_KEY` the node searches through [Mojeek](https://www.mojeek.com/services/search/web-search-api/) ALONE: the three providers above are not built, a failed search is never passed to another provider, and results are not kept in the shared result cache. Mojeek runs its own index on its own servers in the UK, and returns a title, an address and a snippet for each result (at most 10 results). `search_provider` is then `"mojeek"`.

A node with `FABSTIR_REGION=uk` refuses to start with web search enabled, except in exactly this configuration: `SEARCH_PROVIDER=mojeek`, `MOJEEK_API_KEY` set, and `CONTENT_FETCH_ENABLED=false` (result pages are not fetched in a region, so the model works from the snippets).

`GET /v1/version` says what a host offers: `capabilities.webSearch` (the host searches the web at all) and `capabilities.webSearchInRegion` (`true` only on a regional host whose search is the in-region one). The feature marker is `web-search-in-region`.

#### Request

```http
POST /v1/search
Content-Type: application/json
```

```json
{
  "query": "What is the capital of France?",
  "numResults": 5,
  "chainId": 84532,
  "requestId": "search-12345"
}
```

#### Request Parameters

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `query` | String | Yes | - | Search query (max 500 characters) |
| `numResults` | Integer | No | 10 | Number of results to return (1-20) |
| `chainId` | Integer | No | 84532 | Blockchain network ID for billing context |
| `requestId` | String | No | Auto-generated | Client-provided request ID for tracking |

#### Response

```json
{
  "query": "What is the capital of France?",
  "results": [
    {
      "title": "Paris - Wikipedia",
      "url": "https://en.wikipedia.org/wiki/Paris",
      "snippet": "Paris is the capital and most populous city of France, with an estimated population of 2,165,423 residents...",
      "source": "duckduckgo"
    },
    {
      "title": "Paris | Definition, Map, Population, Facts, & History | Britannica",
      "url": "https://www.britannica.com/place/Paris",
      "snippet": "Paris, city and capital of France, located along the Seine River, in the north-central part of the country...",
      "source": "duckduckgo"
    }
  ],
  "resultCount": 5,
  "searchTimeMs": 1136,
  "provider": "duckduckgo",
  "cached": false,
  "chainId": 84532,
  "chainName": "Base Sepolia"
}
```

#### Response Fields

| Field | Type | Description |
|-------|------|-------------|
| `query` | String | Original search query |
| `results` | Array | Array of search results |
| `results[].title` | String | Result title |
| `results[].url` | String | Result URL |
| `results[].snippet` | String | Text snippet/description |
| `results[].source` | String | Provider that returned this result |
| `results[].published_date` | String | Publication date (if available) |
| `resultCount` | Integer | Number of results returned |
| `searchTimeMs` | Integer | Search time in milliseconds |
| `provider` | String | Search provider used |
| `cached` | Boolean | Whether result was served from cache |
| `chainId` | Integer | Chain ID |
| `chainName` | String | Chain name |

#### Status Codes

- `200 OK` - Search successful
- `400 Bad Request` - Invalid query or parameters
- `429 Too Many Requests` - Rate limited
- `500 Internal Server Error` - Search failed
- `503 Service Unavailable` - Search disabled or no providers available

#### Environment Variables

| Variable | Default | Description |
|----------|---------|-------------|
| `WEB_SEARCH_ENABLED` | `true` | Enable/disable the search service. When enabled, a request is searched only if it sends `web_search: true` (v8.66.0+) |
| `BRAVE_API_KEY` | - | Brave Search API key (optional) |
| `SEARCH_PROVIDER` | `brave` | `mojeek` = search through Mojeek alone, with no fallback (v8.73.0+); any other value keeps the chain above |
| `MOJEEK_API_KEY` | - | Mojeek Search API key; used only with `SEARCH_PROVIDER=mojeek` (v8.73.0+) |
| `BING_API_KEY` | - | Bing Search API key (optional) |
| `SEARCH_PROVIDER` | `brave` | Preferred provider (brave, bing, duckduckgo) |
| `SEARCH_CACHE_TTL_SECS` | `3600` | Cache TTL in seconds |
| `SEARCH_RATE_LIMIT_PER_MINUTE` | `60` | Rate limit per minute |
| `MAX_SEARCHES_PER_REQUEST` | `20` | Max searches per single request |
| `MAX_SEARCHES_PER_SESSION` | `200` | Max searches per session |

#### Usage with Inference

Web search can be combined with inference to provide LLMs with real-time information:

```bash
curl -X POST http://localhost:8080/v1/inference \
  -H 'Content-Type: application/json' \
  -d '{
    "model": "llama-2-7b",
    "prompt": "What are the latest developments in AI?",
    "max_tokens": 500,
    "web_search": true,
    "max_searches": 3
  }'
```

When `web_search: true`, the node:
1. Extracts search queries from the prompt (or uses `search_queries` if provided)
2. Performs web searches using the configured provider
3. Prepends search results to the prompt as context
4. Runs inference with the enhanced prompt
5. Returns results with `web_search_performed`, `search_queries_count`, and `search_provider` metadata

#### Caching

Search results are cached with a configurable TTL (default 1 hour):
- Same query within TTL returns cached results (`cached: true`)
- Cache is per-query, case-insensitive
- Cache can be cleared by restarting the node

---

## WebSocket API (Production Ready - Phases 8.7-8.12)

For real-time bidirectional communication and conversation management, connect via WebSocket. The WebSocket API has been completely rebuilt with production features including stateless memory caching, compression, rate limiting, JWT authentication, Ed25519 signatures, and **automatic payment settlement on disconnect (v5+; from v8.81.0 a card chat is kept for its close grace first)**.

### Connection Endpoints

#### Main WebSocket Endpoint (Active)
```javascript
ws://localhost:8080/v1/ws
```

This endpoint is integrated with the main HTTP server and supports streaming inference with proof generation.

### Who owns a session's state (v8.77.0+, feature `session-state-owned`)

A host keeps a session's state in memory: the conversation it holds for the model, its images and summary, the document vectors uploaded for it, and the buffer and recovery key of its conversation backup. From v8.77.0 that state belongs to the party that opened the session, as the host verified it:

- **An encrypted session**: the job number in the signed init payload and the client address recovered from the init's signature. The same client key opening the same job again (a reconnect, a second tab, another device) finds the same state; any other key on the same job gets state of its own, starting empty.
- **A plaintext session, or an encrypted one whose `jobId` is not a number**: the connection. Its state is private to that connection and goes when the connection closes or a later session start on it replaces it.

The `session_id` a client sends is a label: it is echoed in frames and says which of this connection's sessions a frame is for. It never selects state, and on the encrypted path it is never read as a job number. A session start that sends no `session_id` takes its job number as its label (echoed in the ack, where `"unknown"` was echoed before). The ack's `history_messages_held` counts the caller's own state. Clients that use the job number as `session_id`, as sdk-core does, see no change.

Three frames need a session on the connection: `uploadVectors` and `searchVectors` sent before any session start that passed are refused with `SESSION_AUTH_DENIED` (the frame's `requestId` and `id` echoed; there is no shared store), and `stream_cancel` stops only replies of sessions this connection opened (one naming a session this connection did not open acts on the connection's current session; with no session on the connection it is ignored). Settling a job removes the state of every party on that job. The conversation backup is published under the job number of the proofs it rides on (`GET /v1/checkpoints/{jobId}`), and the image, transcode and LTX rate limits count per job.

### End-to-End Encryption (Recommended)

**Status**: Production Ready (January 2025)
**Security**: 111 tests passing, no vulnerabilities found

The WebSocket API supports end-to-end encryption using ECDH + XChaCha20-Poly1305 AEAD. Encryption provides:
- ✅ **Confidentiality**: Messages encrypted with 256-bit keys
- ✅ **Authenticity**: ECDSA signatures verify client identity
- ✅ **Integrity**: Poly1305 MAC detects all tampering
- ✅ **Perfect Forward Secrecy**: Ephemeral keys per session

**See**: `docs/ENCRYPTION_SECURITY.md` for comprehensive security guide
**See**: `docs/sdk-reference/NODE_ENCRYPTION_GUIDE.md` for SDK integration

#### Encrypted Session Initialization

```json
{
  "type": "encrypted_session_init",
  "session_id": "uuid-v4",
  "job_id": 12345,
  "chain_id": 84532,
  "payload": {
    "ephPubHex": "0x02...",      // Client ephemeral public key (33 bytes compressed)
    "ciphertextHex": "0x...",    // Encrypted session data
    "signatureHex": "0x...",     // ECDSA signature (65 bytes)
    "nonceHex": "0x...",         // XChaCha20 nonce (24 bytes)
    "aadHex": "0x..."            // Additional authenticated data
  }
}
```

**Encrypted Session Data** (decrypted by node):
```json
{
  "session_key": "0x...",        // 32-byte session key (hex)
  "job_id": "12345",             // Job ID as string
  "model_name": "tinyllama",     // Model to use
  "price_per_token": "0.0001",   // Pricing agreement
  "timestamp": 1737000000        // Unix timestamp
}
```

**Response**:
```json
{
  "type": "session_init_ack",
  "session_id": "uuid-v4",
  "job_id": 12345,
  "chain_id": 84532,
  "status": "success"
}
```

#### Encrypted Message (Prompt)

```json
{
  "type": "encrypted_message",
  "session_id": "uuid-v4",
  "id": "msg-123",                // Message ID for correlation
  "payload": {
    "ciphertextHex": "0x...",    // Encrypted prompt
    "nonceHex": "0x...",         // Unique 24-byte nonce
    "aadHex": "0x..."            // AAD with message index (e.g., "message_0")
  }
}
```

#### Encrypted Response Streaming

**Streaming Chunks**:
```json
{
  "type": "encrypted_chunk",
  "session_id": "uuid-v4",
  "id": "msg-123",
  "tokens": 5,                    // Token count
  "payload": {
    "ciphertextHex": "0x...",    // Encrypted response chunk
    "nonceHex": "0x...",         // Unique nonce per chunk
    "aadHex": "0x...",           // AAD with chunk index (e.g., "chunk_0")
    "index": 0                    // Chunk sequence number
  }
}
```

**Final Message**:
```json
{
  "type": "encrypted_response",
  "session_id": "uuid-v4",
  "id": "msg-123",
  "payload": {
    "ciphertextHex": "0x...",    // Encrypted finish_reason
    "nonceHex": "0x...",         // Unique nonce
    "aadHex": "0x..."            // AAD for final message
  }
}
```

#### Encryption Error Codes

| Code | Description | Action |
|------|-------------|--------|
| `ENCRYPTION_NOT_SUPPORTED` | Node lacks HOST_PRIVATE_KEY | Configure key or use plaintext |
| `DECRYPTION_FAILED` | Invalid ciphertext/nonce/AAD | Check encryption parameters |
| `INVALID_SIGNATURE` | Signature verification failed | Verify client private key |
| `SESSION_KEY_NOT_FOUND` | Session not initialized | Send encrypted_session_init first |
| `INVALID_NONCE_SIZE` | Nonce not 24 bytes | Use XChaCha20 nonce size |
| `INVALID_HEX_ENCODING` | Malformed hex string | Verify hex encoding |
| `MISSING_PAYLOAD` | Payload object missing | Include payload in message |

#### Cryptographic Primitives

- **Key Exchange**: ECDH on secp256k1 (Ethereum curve)
- **Symmetric Encryption**: XChaCha20-Poly1305 AEAD
- **Key Derivation**: HKDF-SHA256
- **Signatures**: ECDSA secp256k1 with address recovery
- **Nonce Generation**: CSPRNG (24 bytes)

#### Security Properties

- ✅ **256-bit security**: XChaCha20 with 32-byte keys
- ✅ **Perfect Forward Secrecy**: Ephemeral keys per session
- ✅ **Replay Protection**: AAD with message/chunk indices
- ✅ **Tamper Detection**: Poly1305 authentication tags
- ✅ **Non-Repudiation**: ECDSA signatures
- ✅ **Session Isolation**: Unique keys per session

#### Client Example (TypeScript)

See `docs/sdk-reference/NODE_ENCRYPTION_GUIDE.md` for complete implementation.

```typescript
import { secp256k1 } from '@noble/curves/secp256k1';
import { xchacha20poly1305 } from '@noble/ciphers/chacha';
import { hkdf } from '@noble/hashes/hkdf';
import { sha256 } from '@noble/hashes/sha256';

// 1. Generate ephemeral keypair
const clientEphemeral = secp256k1.utils.randomPrivateKey();
const clientEphemeralPub = secp256k1.getPublicKey(clientEphemeral, true);

// 2. ECDH with node public key
const sharedSecret = secp256k1.getSharedSecret(clientEphemeral, nodePublicKey);

// 3. Derive session key
const sessionKey = hkdf(sha256, sharedSecret, undefined, undefined, 32);

// 4. Encrypt session data
const nonce = crypto.getRandomValues(new Uint8Array(24));
const cipher = xchacha20poly1305(sessionKey, nonce);
const ciphertext = cipher.encrypt(
  new TextEncoder().encode(JSON.stringify(sessionData)),
  aad
);

// 5. Sign and send
const signature = await wallet.signMessage(sha256(ciphertext));
ws.send(JSON.stringify({
  type: 'encrypted_session_init',
  session_id: sessionId,
  payload: {
    ephPubHex: bytesToHex(clientEphemeralPub),
    ciphertextHex: bytesToHex(ciphertext),
    signatureHex: signature,
    nonceHex: bytesToHex(nonce),
    aadHex: bytesToHex(aad)
  }
}));
```

#### Backward Compatibility

- **Plaintext Support**: Node accepts both encrypted and plaintext messages
- **Automatic Detection**: Message type determines protocol
- **Deprecation Warnings**: Plaintext messages log warnings
- **Default Mode**: SDK Phase 6.2+ uses encryption by default

### RAG (Retrieval-Augmented Generation)

**Status**: Production Ready (v8.3.0+, Enhanced in v8.4.0+)
**Feature**: Host-Side RAG with session-scoped vector storage and S5 vector loading

The WebSocket API supports RAG functionality for document-based context retrieval. Vectors are stored in session memory and automatically cleared on disconnect.

**See**: `docs/RAG_SDK_INTEGRATION.md` for comprehensive integration guide

#### Upload Vectors

Upload document embeddings to session storage for semantic search.

**Request**:
```json
{
  "type": "uploadVectors",
  "sessionId": "session-123",
  "requestId": "upload-456",
  "vectors": [
    {
      "id": "chunk-0",
      "vector": [0.12, 0.45, ..., 0.89],
      "metadata": {
        "text": "Machine learning is a subset of AI.",
        "page": 1,
        "source": "ml_guide.pdf"
      }
    }
  ],
  "replace": false
}
```

**Response**:
```json
{
  "type": "uploadVectorsResponse",
  "requestId": "upload-456",
  "uploaded": 1,
  "rejected": 0,
  "errors": []
}
```

#### Search Vectors

Search uploaded vectors using semantic similarity.

**Request**:
```json
{
  "type": "searchVectors",
  "sessionId": "session-123",
  "requestId": "search-789",
  "queryVector": [0.23, 0.56, ..., 0.78],
  "k": 5,
  "threshold": 0.7
}
```

**Response**:
```json
{
  "type": "searchVectorsResponse",
  "requestId": "search-789",
  "results": [
    {
      "id": "chunk-0",
      "score": 0.95,
      "metadata": {
        "text": "Machine learning is a subset of AI.",
        "page": 1
      }
    }
  ],
  "totalVectors": 10,
  "searchTimeMs": 2.3
}
```

**Requirements**:
- Embeddings must be 384-dimensional (from `POST /v1/embed`)
- Maximum 100,000 vectors per session
- Vectors cleared automatically on disconnect
- Session must be created before upload

### S5 Vector Database Loading (v8.4.0+)

**Status**: Production Ready (v8.4.1+)
**Feature**: Load pre-built vector databases from S5 decentralized storage

The WebSocket API supports loading complete vector databases from S5 storage, enabling efficient distribution of large document collections without manual upload. Supports both plaintext and encrypted CID paths.

**See**: `docs/sdk-reference/S5_VECTOR_LOADING.md` for SDK integration guide

#### Load Vector Database

Load a complete vector database from S5 storage using a CID (Content Identifier).

**Request**:
```json
{
  "type": "LoadVectorDatabase",
  "sessionId": "session-123",
  "requestId": "load-001",
  "cid": "z4QmX7Kd9...",
  "metadata": {
    "source": "legal_docs_corpus",
    "version": "v1.2.0",
    "documentCount": 5000
  }
}
```

**Request with Encrypted Path** (v8.4.0+):
```json
{
  "type": "LoadVectorDatabase",
  "sessionId": "session-123",
  "requestId": "load-001",
  "vector_database": "enc:0x4a7b2c...",  // Encrypted CID
  "metadata": {
    "source": "private_corpus",
    "encrypted": true
  }
}
```

**Success Response**:
```json
{
  "type": "VectorDatabaseLoaded",
  "requestId": "load-001",
  "sessionId": "session-123",
  "vectorsLoaded": 5000,
  "loadTimeMs": 234,
  "metadata": {
    "source": "legal_docs_corpus",
    "version": "v1.2.0"
  }
}
```

**Progress Updates** (during load):
```json
{
  "type": "VectorLoadProgress",
  "requestId": "load-001",
  "sessionId": "session-123",
  "stage": "downloading",  // downloading | parsing | indexing
  "progress": 45,          // Percentage (0-100)
  "message": "Downloading vectors from S5..."
}
```

**Error Response**:
```json
{
  "type": "VectorDatabaseError",
  "requestId": "load-001",
  "sessionId": "session-123",
  "error": "S5_FETCH_FAILED",
  "message": "Failed to fetch CID z4QmX7Kd9... from S5 network",
  "details": {
    "cid": "z4QmX7Kd9...",
    "retries": 3
  }
}
```

#### Error Codes

| Code | Description | Recovery Action |
|------|-------------|-----------------|
| `S5_FETCH_FAILED` | Failed to download from S5 | Verify CID exists and S5 network is accessible |
| `INVALID_CID_FORMAT` | Malformed CID | Use valid base58btc CID format (z...) |
| `PARSE_ERROR` | Invalid vector data format | Verify vectors match expected schema |
| `DIMENSION_MISMATCH` | Vectors not 384D | Regenerate with correct embedding model |
| `SESSION_NOT_FOUND` | Invalid session ID | Create session before loading |
| `DECRYPTION_FAILED` | Failed to decrypt vector_database | Verify session has correct decryption key |
| `VECTOR_LIMIT_EXCEEDED` | Too many vectors (>100K) | Split into smaller databases |

#### Vector Database Format

S5 vector databases must be JSON arrays with this schema:

```json
[
  {
    "id": "chunk-0",
    "vector": [0.12, 0.45, ..., 0.89],  // 384 dimensions
    "metadata": {
      "text": "Document content...",
      "page": 1,
      "source": "document.pdf"
    }
  }
]
```

**Requirements**:
- Each vector must be exactly 384 dimensions
- `id` field must be unique within the database
- `metadata` is optional but recommended
- Maximum 100,000 vectors per database
- S5 CID must be in base58btc format (starts with 'z')

**Integration with Enhanced S5.js**:
- Uses HTTP bridge API at `ENHANCED_S5_URL` (default: http://localhost:5522)
- Falls back to native S5 network if bridge unavailable
- Automatic retry with exponential backoff
- Supports encrypted `vector_database` paths from job parameters

### Simple Inference (No Auth Required)

For basic inference without job management:

```json
{
  "type": "inference",
  "request": {
    "model": "tinyllama",
    "prompt": "What is machine learning?",
    "max_tokens": 100,
    "stream": true,
    "chain_id": 84532
  }
}
```

Response format:
```json
{
  "type": "stream_chunk",
  "content": "Machine learning is",
  "tokens": 3,
  "chain_id": 84532,
  "chain_name": "Base Sepolia",
  "native_token": "ETH",
  "proof": {
    "proof_type": "EZKL",
    "proof_data": "0xEF...",
    "model_hash": "sha256:...",
    "timestamp": 1737000000
  }
}
```

### Authentication (For Job-Based Sessions)

The WebSocket server supports authentication via job ID and JWT tokens:

#### Initial Authentication
```json
{
  "type": "auth",
  "job_id": 12345,
  "chain_id": 84532,
  "token": "jwt_token_here"  // Optional JWT token
}
```

#### JWT Token Structure
```typescript
interface JwtClaims {
  session_id: string;
  job_id: number;
  permissions: string[];  // ['Read', 'Write', 'Execute', 'Admin']
  exp: number;           // Expiry timestamp
  iat: number;           // Issued at timestamp
}
```

### Message Format (Enhanced Protocol with Proof Support)

#### ConversationMessage Structure (Updated)
```typescript
interface ConversationMessage {
  role: "user" | "assistant" | "system";
  content: string;
  timestamp?: number;      // Optional Unix timestamp
  tokens?: number;         // Token count for this message
  proof?: ProofData;       // Cryptographic proof (NEW - Sub-phase 8.14)
}

interface ProofData {
  hash: string;            // SHA256 hash of proof
  proof_type: string;      // "ezkl", "risc0", "simple"
  model_hash: string;      // Hash of model used
  input_hash: string;      // Keyed commitment of the input prompt (8.67.0+, see below)
  output_hash: string;     // Keyed commitment of the generated output (8.67.0+)
  timestamp: number;       // Millisecond timestamp
}
```

**Proof content commitments (8.67.0+, NP2; `/v1/version` marker `proof-content-keyed`).** The Risc0 journal's input
and output hashes (and `input_hash`/`output_hash` above) are no longer plain SHA-256 of the content. They are

```
k          = HKDF-SHA256(ikm = session key (32 bytes), salt = none,
                         info = "fabstir-proof-content-v1:" + decimal job id)   -> 32 bytes
input_hash = HMAC-SHA256(k, full prompt bytes as the node built it)
output_hash = HMAC-SHA256(k, response bytes generated so far)
```

The session key is the symmetric key of the encrypted session (`session_init` / E2EE), so the client can recompute
both values and nobody else can. A job with no session key (REST `/v1/inference`, a plaintext WebSocket session)
gets a random per-job key held only in the node's memory, so its commitments are opaque to everyone. The guest
program and its image id are unchanged. Test vectors: `tests/ukh1/proof_content.rs` (`VECTORS`).

#### Session Initialization
```json
{
  "type": "session_init",
  "session_id": "uuid-v4",
  "job_id": 12345,
  "chain_id": 84532,
  "model_config": {
    "model": "llama-2-7b",
    "max_tokens": 2048,
    "temperature": 0.7
  },
  "conversation_context": []  // Array of ConversationMessage with optional proofs
}
```

#### Session Resume (After Disconnect)
```json
{
  "type": "session_resume",
  "session_id": "existing-uuid",
  "job_id": 12345,
  "conversation_context": [
    {"role": "user", "content": "Previous question"},
    {"role": "assistant", "content": "Previous response"}
  ],
  "last_message_index": 8
}
```

#### Prompt (During Active Session)
```json
{
  "type": "prompt",
  "session_id": "active-uuid",
  "content": "What is machine learning?",
  "message_index": 5,
  "stream": true
}
```

#### Response (Non-Streaming with Proof)
```json
{
  "type": "response",
  "session_id": "active-uuid",
  "content": "Machine learning is...",
  "tokens_used": 45,
  "message_index": 6,
  "completion_time_ms": 1234,
  "proof": {
    "hash": "2ea94da64d1556f5047376f7fb680c2dba5417831b6badab0b7f6e688b9d7318",
    "proof_type": "simple",
    "model_hash": "abc123...",
    "input_hash": "def456...",
    "output_hash": "ghi789...",
    "timestamp": 1757356139000
  }
}
```

#### Streaming Response with Final Proof
```json
// Intermediate chunks
{
  "type": "stream_chunk",
  "session_id": "active-uuid",
  "content": "Machine",
  "chunk_index": 0,
  "is_final": false,
  "proof": null
}

// Final chunk with proof
{
  "type": "stream_chunk",
  "session_id": "active-uuid",
  "content": "",
  "chunk_index": 42,
  "is_final": true,
  "tokens_used": 150,
  "proof": {
    "hash": "3fa85f64d1556f5047376f7fb680c2dba5417831b6badab0b7f6e688b9d7319",
    "proof_type": "simple",
    "model_hash": "abc123...",
    "input_hash": "def456...",
    "output_hash": "xyz890...",
    "timestamp": 1757356140500
  }
}

### Production Features

#### EZKL Proof Generation (Enhanced - Sub-phases 8.14-8.15)
- **Cryptographic Proofs**: Verify inference without re-running
- **Payment Security**: Funds released only after verification
- **Multiple Proof Types**: EZKL, Risc0, Simple
- **Hash Verification**: Model, input, and output integrity
- **Concurrent Generation**: Efficient batch processing
- **ProofManager with LRU Cache**: Intelligent caching with eviction
- **ProofConfig**: Environment-based configuration
- **Streaming Integration**: Proofs in final stream tokens

#### ProofManager Configuration
The ProofManager handles proof generation with intelligent caching:

```typescript
// Environment Variables for Proof Configuration
ENABLE_PROOF_GENERATION=true     // Enable/disable proof generation
PROOF_TYPE=Simple                // Proof type: EZKL, Risc0, Simple
PROOF_MODEL_PATH=./models/model.gguf  // Model path for proof
PROOF_CACHE_SIZE=100             // Maximum cached proofs (LRU eviction)
PROOF_BATCH_SIZE=10              // Batch size for concurrent generation
```

**LRU Cache Features:**
- Maintains insertion order with VecDeque
- Automatic eviction of oldest entries when cache is full
- O(1) lookup performance with HashMap
- Millisecond timestamp precision for cache freshness

#### Message Compression
The WebSocket server supports per-message deflate compression:
- **Gzip**: For maximum compression
- **Deflate**: For lower latency
- **Threshold**: Messages > 1KB are automatically compressed
- **Bandwidth Savings**: >40% reduction on average

#### Rate Limiting
- **Default**: 100 requests per minute per session
- **Burst Capacity**: 200 tokens
- **Token Bucket Algorithm**: Smooth traffic shaping
- **Per-Session**: Each session_id has independent limits

#### Stateless Memory Cache
The server maintains conversation context in memory during active sessions:
- **No Persistence**: All data cleared on disconnect
- **Automatic Truncation**: Based on model context window
- **Token Limits**: Enforced per model configuration
- **Session Timeout**: 30 minutes of inactivity
- **Memory Cap**: 10MB per session

#### Health Monitoring
- **Circuit Breakers**: Automatic failure detection
- **Health Checks**: `/health` and `/ready` endpoints
- **Metrics**: Prometheus-compatible (structure ready)
- **Connection Pooling**: Efficient resource management

#### Security Features
- **JWT Authentication**: HS256 algorithm
- **Ed25519 Signatures**: Optional message signing
- **Session Tokens**: Time-limited with refresh
- **Permission System**: Role-based access control
- **EZKL Proof Generation**: Cryptographic verification of inference (NEW)

#### Connection Maintenance
- Ping interval: 30 seconds
- Pong timeout: 10 seconds
- Automatic reconnection recommended on disconnect
- Session recovery with full context rebuild

### Message Types (Extended)

| Type | Direction | Description |
|------|-----------|-------------|
| `auth` | Client → Server | Authentication with job_id/token |
| `session_init` | Client → Server | Start new conversation session |
| `session_resume` | Client → Server | Resume session with full context |
| `prompt` | Client → Server | Send user prompt (minimal data) |
| `response` | Server → Client | Non-streaming complete response |
| `stream_chunk` | Server → Client | Streaming response token |
| `session_end` | Client → Server | Plaintext. This connection is leaving on purpose: its close settles the session at once if nothing else carries it (v8.81.0+; no answer; send it bare, a frame over 1 KiB is not read as a goodbye). A close with code 1000 or no code says the same. Any other close of a card chat is kept for `SESSION_CLOSE_GRACE_SECS` first |
| `error` | Server → Client | Error message with code |
| `token_refresh` | Server → Client | New JWT token |
| `rate_limit` | Server → Client | Rate limit warning |
| `ping` | Bidirectional | Keep-alive |
| `pong` | Bidirectional | Keep-alive response |
| `stream_cancel` | Client → Server | Cancel active streaming inference (v8.19.0+) |
| `searchRequest` | Client → Server | Web search request (v8.7.0+) |
| `searchStarted` | Server → Client | Search started acknowledgment (v8.7.0+) |
| `searchResults` | Server → Client | Search results (v8.7.0+) |
| `searchError` | Server → Client | Search error (v8.7.0+) |
| `encrypted_message` (action: `transcode`) | Client → Server | Submit transcoding job (v8.25.0+) |
| `transcode_cancel` | Client → Server | Cancel transcoding progress stream (v8.25.0+) |
| `encrypted_response` (type: `transcode_accepted`) | Server → Client | Transcode job accepted (v8.25.0+) |
| `encrypted_response` (type: `transcode_progress`) | Server → Client | Transcode progress update (v8.25.0+, gopInfo added v8.26.0) |
| `encrypted_response` (type: `transcode_complete`) | Server → Client | Transcode completed with output CIDs (v8.25.0+, proofTreeCID/proofTreeRootHash/qualityMetrics added v8.26.0) |
| `encrypted_response` (type: `transcode_error`) | Server → Client | Transcode error (v8.25.0+) |

#### Web Search Messages (v8.7.0+)

**searchRequest** - Request a web search:
```json
{
  "type": "searchRequest",
  "query": "latest AI developments",
  "num_results": 5,
  "request_id": "search-123"
}
```

**searchStarted** - Acknowledgment that search is in progress:
```json
{
  "type": "searchStarted",
  "query": "latest AI developments",
  "request_id": "search-123",
  "provider": "duckduckgo"
}
```

**searchResults** - Successful search results:
```json
{
  "type": "searchResults",
  "query": "latest AI developments",
  "results": [
    {
      "title": "AI News - Latest developments",
      "url": "https://example.com/ai-news",
      "snippet": "Recent breakthroughs in artificial intelligence..."
    }
  ],
  "result_count": 5,
  "search_time_ms": 850,
  "provider": "duckduckgo",
  "cached": false,
  "request_id": "search-123"
}
```

**searchError** - Search failure:
```json
{
  "type": "searchError",
  "error": "Rate limit exceeded",
  "error_code": "rate_limited",
  "request_id": "search-123"
}
```

Search error codes:
- `search_disabled` - Web search is disabled on this host
- `invalid_query` - Query is empty or too long
- `rate_limited` - Too many requests
- `provider_error` - Search provider returned an error
- `timeout` - Search request timed out
- `no_providers` - No search providers available

#### Stream Cancellation (v8.19.0+)

**stream_cancel** - Cancel an active streaming inference:
```json
{
  "type": "stream_cancel",
  "session_id": "session-abc-123",
  "reason": "user_cancelled"
}
```

- **Always plaintext** — never encrypted, even during encrypted sessions
- Processed before other message types in the WebSocket handler
- Sets the turn's cancel flag (an `AtomicBool`), which stops the generation loop between tokens. From 8.72.0 every turn has its own flag: a cancel reaches the turn it was sent for and no later one
- Safe to send when no stream is active (no-op)
- Safe to send multiple times (idempotent)

**Enhanced stream_end** (v8.19.0+) — now includes `reason` and `tokens_used`:
```json
{
  "type": "stream_end",
  "reason": "complete",
  "tokens_used": 42
}
```

| `reason` value | Description |
|----------------|-------------|
| `"complete"` | Inference finished normally |
| `"cancelled"` | Stopped by `stream_cancel` message |
| `"error"` | Inference encountered an error |

A `stream_end` with `reason: "complete"` can also carry `finish_reason` (the engine's: `stop`, `length`, `cancelled`) and `usage`. From v8.75.0 a reply cut because the session's deposit is used up carries `finish_reason: "length"` and `deposit_exhausted: true` (see "A session's deposit: the stop and the refusal"). From v8.80.0 a `stream_end` of a turn that ran (`complete` or `cancelled`) carries `deposit_tokens_left` at its top where the host holds a count for the session (see "The host's tokens-left figure").

After cancellation the session is ready for new prompts — the next turn starts with its own cancel flag. From 8.72.0 the host first finishes counting the cancelled turn (normally at once, a few seconds at most) before it reads the next message on that connection.

**What a cancelled turn is billed (v8.72.0+, feature `cancelled-turn-bills-sent`).** What was sent, what the host stores of the reply and what is billed end at the same frame, and `tokens_used` in the cancelled `stream_end` is the billed count for the reply. A frame counts as sent when the host's write to the socket returned without error, which means the host's network stack took it: tokens written to a client that has stopped reading are billed, and a peer that vanished without closing is found when a write reaches its time limit. A turn cancelled before its first frame bills nothing for the reply (the session's first-proof minimum is unchanged). On a host that reads images with a sidecar, image reading billed before generation stays billed, and the cancelled `stream_end` carries `vlm_tokens` as the complete one does. A closed socket stops generation as `stream_cancel` does. Before 8.72.0 a token was counted when it was generated: one in flight at the cancel was billed although its frame was not sent.

### Error Codes (WebSocket)

| Code | Description | Recovery Action |
|------|-------------|----------------|
| `AUTH_FAILED` | Authentication/authorization failure | Refresh token or re-authenticate |
| `RATE_LIMIT` | Rate limit exceeded | Exponential backoff |
| `SESSION_EXPIRED` | Session token expired | Create new session |
| `INVALID_JOB` | Job verification failed | Check blockchain job status |
| `MODEL_UNAVAILABLE` | Requested model not loaded | Try alternative model |
| `CONTEXT_TOO_LARGE` | Conversation exceeds limits | Truncate context |
| `CIRCUIT_OPEN` | Service temporarily unavailable | Wait and retry |
| `IMAGE_INPUT_UNAVAILABLE` | The message carries images and this host has no vision path (v8.67.2+); nothing billed | Resend without images, or use a host with `capabilities.imageInput: true` |
| `IMAGE_INPUT_FAILED` | The host's vision sidecar could not read an attached image (v8.67.2+); nothing billed | Retry later, or resend without that image |
| `IMAGE_INPUT_TOO_MANY` | More images on one message than the host's `MAX_IMAGES_PER_MESSAGE` (default 8) (v8.67.2+); nothing billed | Split the images over several messages |
| `TOOL_CALLING_UNAVAILABLE` | A `qwen4` host was sent a whole conversation that carries tool definitions, tool calls or tool results (v8.70.0+); followed by `stream_end` with `tokens_used` 0, 400 on REST; nothing billed | Send it to a host that offers tool calling, or send the conversation without tools |
| `TOOL_CALLING_UNAVAILABLE` (v8.71.0+) | Also: `messages` or `tools` sent to a host whose `capabilities.toolCalling` is not `true`, in a session opened with a LoRA adapter, or outside an encrypted WebSocket session; nothing billed | Send it to a host whose `/v1/version` says `capabilities.toolCalling: true` |
| `TOOL_CALLING_INVALID_REQUEST` | A `messages` request breaks a rule of `docs/TOOL-CALLING-WIRE-CONTRACT.md` (v8.71.0+); the message names the field and quotes no content; nothing billed | Correct the request |
| `INVALID_REQUEST` | A request field has the wrong type: on the encrypted WebSocket, `client_held_conversation` that is not `true` or `false` (v8.72.0+); followed by `stream_end` with `tokens_used` 0; nothing billed | Correct the request |
| `DEPOSIT_EXHAUSTED` | The session's deposit is used up (v8.75.0+); a prompt is followed by `stream_end` with `tokens_used` 0, 402 on REST; nothing billed | Open a new session |
| `DEPOSIT_CHECK_FAILED` | The host could not read the session's deposit from the chain (v8.75.0+), or, from v8.76.0, its own registry entry for a wallet-paid session (the message says which); a prompt is followed by `stream_end` with `tokens_used` 0, 503 on REST; nothing billed | Try again |
| `DEPOSIT_BELOW_MINIMUM` | A new session's deposit does not cover its minimum first charge (v8.75.0+); a prompt is followed by `stream_end` with `tokens_used` 0, 402 on REST; nothing billed | Open a session with a larger deposit |
| `HOST_PRIVATE` | This host is private and its access rule does not admit the session's depositor (v8.76.0+); a prompt is followed by `stream_end` with `tokens_used` 0, 403 on REST; nothing billed; the deposit stays locked until the session is completed | Complete the session; use another host |
| `SESSION_WRONG_HOST` | The session's on-chain record names another host (v8.76.0+); a prompt is followed by `stream_end` with `tokens_used` 0, 403 on REST; nothing billed | Connect to the host the session was opened for |
| `SESSION_AUTH_DENIED` | A session start was refused (vault-paid sessions, FC1.6); or (v8.77.0+) `uploadVectors` or `searchVectors` arrived on a connection with no session start that passed (`requestId` and `id` echoed) | Start a session on this connection first |

---

## Zero-Knowledge Proof Generation (v8.1.0+)

**Status**: Production Ready (Risc0 zkVM v3.0 with CUDA acceleration)

The node generates cryptographic proofs for all inference results to ensure payment security and enable trustless verification. Proofs are generated using **GPU-accelerated STARK proofs** and stored off-chain in the S5 decentralized network.

### Proof System Architecture (v8.1.2+)

**Production Configuration**:
- **Proof Engine**: Risc0 zkVM v3.0 (enabled with `--features real-ezkl` build flag)
- **Acceleration**: CUDA GPU acceleration (0.2-2.3s per proof)
- **Proof Size**: ~221KB per proof
- **Storage**: Off-chain in S5 network (737x size reduction on-chain)
- **On-Chain Submission**: Only hash + CID (hash: 32 bytes, CID: ~50 bytes)
- **Contract Function**: `submitProofOfWork(jobId, tokensClaimed, proofHash, proofCID)`
- **Contract Address**: `0xD067719Ee4c514B5735d1aC0FfB46FECf2A9adA4` (Base Sepolia, UUPS Proxy)

**🚨 CRITICAL**: Nodes built without `--features real-ezkl` generate **mock proofs** (126 bytes) which are NOT valid for production use!

### Proof Types

The system supports multiple proof types:

| Type | Status | Size | Use Case |
|------|--------|------|----------|
| **Risc0** | ✅ Production (Default) | ~221KB | GPU-accelerated STARK proofs with S5 storage |
| Simple | ⚠️ Development Only | ~126 bytes | Testing and development (mock proofs) |
| EZKL | 🚧 Deprecated | N/A | Legacy support only |

**Production Deployment**:
```bash
# ✅ CORRECT - Real Risc0 STARK proofs
cargo build --release --features real-ezkl -j 4

# ❌ WRONG - Mock proofs (not production-ready!)
cargo build --release
```

### Proof-Enhanced Response

When proof generation is enabled, responses include cryptographic verification:

```json
{
  "type": "response",
  "session_id": "active-uuid",
  "content": "Machine learning is...",
  "tokens_used": 45,
  "message_index": 6,
  "completion_time_ms": 1234,
  "proof": {
    "job_id": 123,
    "model_hash": "sha256:abc123...",
    "input_hash": "sha256:def456...",
    "output_hash": "sha256:ghi789...",
    "proof_type": "risc0",
    "proof_hash": "0x7f3a...",     // SHA256 hash of proof
    "proof_cid": "z5bmX...",       // S5 CID where proof is stored
    "proof_size": 221184,          // Proof size in bytes (~221KB)
    "timestamp": 1737000000,       // Unix timestamp
    "tokens_claimed": 45
  }
}
```

**Note**: The full proof (~221KB) is stored in S5 decentralized storage. Only the `proof_hash` and `proof_cid` are submitted on-chain, achieving 737x size reduction.

### Automatic Checkpoint Submission (v8.1.0+)

**Trigger**: Every 50 tokens generated during inference

The node automatically generates and submits checkpoints to verify work progress:

1. **Token Tracking**: Node counts tokens in both streaming and non-streaming inference
2. **Checkpoint Trigger**: Every 50 tokens, checkpoint submission is triggered
3. **Proof Generation**: Risc0 zkVM generates ~221KB STARK proof (0.2-2.3s with CUDA)
4. **S5 Upload**: Proof uploaded to S5 decentralized network, receives CID
5. **Hash Calculation**: SHA256 hash computed for proof integrity
6. **On-Chain Submission**: `submitProofOfWork(jobId, tokensClaimed, proofHash, proofCID)`
7. **Gas Optimization**: Only ~82 bytes submitted on-chain (hash: 32 bytes, CID: ~50 bytes)

**Log Messages to Watch**:
```
📊 Tracking: job_id=123, tokens=25, total=25
🚨 TRIGGERING checkpoint: job_id=123, tokens_claimed=50
🔐 Generating real Risc0 STARK proof for job 123
✅ Checkpoint submitted: job_id=123, hash=0x7f3a..., cid=z5bmX...
```

**Contract Integration**:
```solidity
// JobMarketplace contract function (v8.1.2+)
function submitProofOfWork(
    uint256 jobId,
    uint256 tokensClaimed,
    bytes32 proofHash,      // SHA256 hash of proof
    string memory proofCID  // S5 CID for off-chain retrieval
) external;
```

**S5 Proof Retrieval**:
```javascript
// Retrieve full proof from S5 for verification
const proofCID = "z5bmX7Kd9...";
const s5Url = `https://s5.platformlessai.ai/s5/blob/${proofCID}`;
const proofBytes = await fetch(s5Url).then(r => r.arrayBuffer());

// Verify hash matches on-chain submission
const calculatedHash = sha256(proofBytes);
assert(calculatedHash === onChainProofHash);
```

### Proof Verification

Clients can verify proofs by retrieving them from S5 and checking the hash:

```javascript
// Example verification (client-side)
async function verifyProof(jobId, proofHash, proofCID) {
  // 1. Retrieve proof from S5
  const s5Url = `https://s5.platformlessai.ai/s5/blob/${proofCID}`;
  const proofBytes = await fetch(s5Url).then(r => r.arrayBuffer());

  // 2. Verify hash matches on-chain submission
  const calculatedHash = sha256(proofBytes);
  if (calculatedHash !== proofHash) {
    throw new Error('Proof hash mismatch - tampered data');
  }

  // 3. Verify proof with Risc0 zkVM verifier
  const isValid = await risc0Verifier.verify(proofBytes);
  if (!isValid) {
    throw new Error('Invalid Risc0 STARK proof');
  }

  return true;
}

// Monitor checkpoint submissions
const filter = jobMarketplace.filters.ProofOfWorkSubmitted(jobId);
const events = await jobMarketplace.queryFilter(filter);
console.log(`Checkpoints submitted: ${events.length}`);
```

### Payment Security Flow

1. **Job Request**: Client submits job with payment escrow
2. **Inference**: Node processes request
3. **Proof Generation**: Node creates cryptographic proof
4. **Result Delivery**: Node sends result with proof
5. **Verification**: Client/Contract verifies proof
6. **Payment Release**: Funds released only after verification

### Automatic Payment Settlement (v5+, September 2024)

**WebSocket Disconnect Triggers Settlement**

Starting with v5, payment settlement is automatic when WebSocket disconnects:

1. **Connection Closes**: Any disconnect reason (user action, network, timeout). From v8.81.0 a card chat whose last connection closed without leaving on purpose (no `session_end`, and no close code 1000 or empty close) is kept for `SESSION_CLOSE_GRACE_SECS` (900 s) first, so a reloaded page can join it again; it is settled when that ends if nobody does (see "A reloaded card chat keeps its session")
2. **Node Action**: Automatically calls `completeSessionJob()`
3. **Blockchain Transaction**: Submits settlement to JobMarketplace contract
4. **Payment Distribution**:
   - Host: 90% sent to HostEarnings contract (0xE4F33e9e132E60fc3477509f99b9E1340b91Aee0)
   - Treasury: 10% fee
   - User: Unused deposit refunded

**No User Action Required**: Sessions settle automatically, ensuring hosts always get paid for completed work.

**Monitoring Settlement**:
```javascript
// SDK developers should monitor blockchain events
// Transaction will emit SessionCompleted event
const filter = jobMarketplace.filters.SessionCompleted(jobId);
jobMarketplace.on(filter, (jobId, host, tokensUsed, event) => {
  console.log(`Session ${jobId} settled: ${tokensUsed} tokens`);
});
```

**Requirements**:
- Node must have `HOST_PRIVATE_KEY` configured
- Node version v5-payment-settlement or later
- JobMarketplace: 0xD067719Ee4c514B5735d1aC0FfB46FECf2A9adA4 (v8.13.0+ AUDIT-F4 remediated)

### Proof Configuration

Configure proof generation in node settings:

```toml
[proof]
enabled = true
type = "EZKL"
max_proof_size = 10000
model_path = "./models/tinyllama-1.1b.gguf"
settings_path = "./ezkl/settings.json"
```

### Benefits

- **Payment Security**: Funds only released for verified work
- **Interruption Recovery**: Prove partial completion
- **Dispute Prevention**: Cryptographic evidence
- **Trust Minimization**: No blind trust required
- **Audit Trail**: Verifiable computation history

---

## Checkpoint Publishing (v8.11.0+)

**Status**: Production Ready - Enables SDK conversation recovery after session timeout

The node publishes signed conversation checkpoints to S5 storage BEFORE submitting proofs on-chain. This enables the SDK to recover conversation state up to the last proven checkpoint when sessions timeout or disconnect unexpectedly.

### Architecture Overview

```
At each proof submission (~1000 tokens):

┌──────────────┐     ┌──────────────┐     ┌──────────────┐
│ 1. Generate  │ ──► │ 2. Upload    │ ──► │ 3. Update    │
│    Delta     │     │    to S5     │     │    Index     │
└──────────────┘     └──────────────┘     └──────────────┘
        │                    │                    │
        ▼                    ▼                    ▼
┌──────────────┐     ┌──────────────┐     ┌──────────────┐
│ 4. Sign with │ ──► │ 5. Submit    │ ──► │ 6. Proof     │
│    Host Key  │     │    Proof     │     │    Verified  │
└──────────────┘     └──────────────┘     └──────────────┘

CRITICAL: Steps 1-4 MUST complete BEFORE step 5 (proof submission)
```

**Key Flow:**
1. Generate proof data (existing)
2. Compute proofHash = keccak256(proof_data) (existing)
3. Upload proof to S5 (existing)
4. Create delta JSON with messages since last checkpoint ← NEW
5. Sign delta with EIP-191 ← NEW
6. Upload delta to S5 ← NEW
7. Update checkpoint index ← NEW
8. Sign and upload index ← NEW
9. Submit proof to chain (existing)

**Critical Requirement**: If S5 upload fails, do NOT submit proof. Retry S5 upload first.

**Encrypted only (v8.66.0+, marker `checkpoint-deltas-encrypted-only`)**: a delta is published only for a session that supplied a `recoveryPublicKey`, and it is always uploaded encrypted to that key. A session without a key (REST `/v1/inference`, plaintext WebSocket, an encrypted session that omits the key) buffers no messages and uploads no delta and no index entry; its proof is still submitted, with an empty `deltaCID`. A key set mid-session covers only messages tracked after it. Earlier nodes uploaded such deltas as plaintext JSON; clients should refuse a plaintext delta from a host that lists this marker.

### S5 Path Convention

#### Checkpoint Index Path
```
home/checkpoints/{hostAddress}/{sessionId}/index.json
```

#### Delta Storage
Deltas are content-addressed. The CID is recorded in the index.

#### Path Examples
```
# Index for session 123 from host 0xABC...
home/checkpoints/0xabc123def456789012345678901234567890abcd/123/index.json

# Delta CID (stored separately, referenced in index)
bafybeig123...  (content-addressed, raw CID without prefix)
```

**Important**: Host addresses in paths MUST be lowercase.

### Checkpoint Delta Format

Each delta contains only the NEW messages since the last checkpoint. From v8.66.0 this structure exists only inside the encrypted envelope; it is never uploaded as plaintext:

```json
{
  "sessionId": "123",
  "checkpointIndex": 0,
  "proofHash": "0x1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef",
  "startToken": 0,
  "endToken": 1000,
  "messages": [
    {
      "content": "Explain quantum computing",
      "role": "user",
      "timestamp": 1704844800000
    },
    {
      "content": "Quantum computing uses quantum mechanical phenomena...",
      "metadata": {
        "partial": true
      },
      "role": "assistant",
      "timestamp": 1704844805000
    }
  ],
  "hostSignature": "0x..."
}
```

#### Delta Field Descriptions

| Field | Type | Description |
|-------|------|-------------|
| `sessionId` | string | Session ID (matches on-chain session) |
| `checkpointIndex` | number | 0-based index of this checkpoint |
| `proofHash` | string | bytes32 keccak256 hash of proof data (matches on-chain) |
| `startToken` | number | Token count at start of this delta |
| `endToken` | number | Token count at end of this delta |
| `messages` | array | Messages added since last checkpoint |
| `hostSignature` | string | EIP-191 signature of messages array |

#### Message Object

| Field | Type | Description |
|-------|------|-------------|
| `role` | string | "user" or "assistant" |
| `content` | string | Message content |
| `timestamp` | number | Unix timestamp in milliseconds |
| `metadata` | object | Optional. Set `partial: true` if message continues in next delta |

### Checkpoint Index Format

The index lists all checkpoints for a session:

```json
{
  "sessionId": "123",
  "hostAddress": "0xabc123def456789012345678901234567890abcd",
  "checkpoints": [
    {
      "index": 0,
      "proofHash": "0x1234...",
      "deltaCID": "bafybeig1...",
      "tokenRange": [0, 1000],
      "timestamp": 1704844800000
    },
    {
      "index": 1,
      "proofHash": "0x5678...",
      "deltaCID": "bafybeig2...",
      "tokenRange": [1000, 2000],
      "timestamp": 1704844860000
    }
  ],
  "hostSignature": "0x..."
}
```

#### Index Field Descriptions

| Field | Type | Description |
|-------|------|-------------|
| `sessionId` | string | Session ID |
| `hostAddress` | string | Host's Ethereum address (lowercase) |
| `checkpoints` | array | List of checkpoint entries |
| `hostSignature` | string | EIP-191 signature of checkpoints array |

#### Checkpoint Entry

| Field | Type | Description |
|-------|------|-------------|
| `index` | number | 0-based checkpoint index |
| `proofHash` | string | bytes32 proof hash (matches on-chain) |
| `deltaCID` | string | S5 CID where delta is stored (raw, no prefix) |
| `tokenRange` | [number, number] | [startToken, endToken] tuple |
| `timestamp` | number | Unix timestamp when checkpoint was created |

### Signature Requirements

**Standard**: EIP-191 (Ethereum Signed Message)
**Curve**: secp256k1
**Hash**: keccak256

#### What to Sign

**Delta Signature**: Sign the JSON-stringified messages array with alphabetically sorted keys:

```javascript
// SDK verification example
const messages = delta.messages;
const sortedJson = JSON.stringify(messages, Object.keys(messages[0]).sort());
const messageHash = ethers.hashMessage(sortedJson);
const recoveredAddress = ethers.recoverAddress(messageHash, delta.hostSignature);
assert(recoveredAddress.toLowerCase() === delta.hostAddress.toLowerCase());
```

**Index Signature**: Sign the JSON-stringified checkpoints array with sorted keys.

#### Signature Format
- 65 bytes: r (32) + s (32) + v (1)
- Hex string with 0x prefix: `0x` + 130 hex characters
- Example: `0x1234...abcd` (132 characters total)

### SDK Compatibility Requirements

These requirements are **essential for signature verification**:

#### 1. JSON Key Ordering (Signature Breaking if Wrong)

The node MUST produce JSON with:
- Alphabetically sorted keys (recursive)
- Compact format (no spaces)

```javascript
// Example - messages array MUST serialize as:
'[{"content":"Hello","role":"user","timestamp":123}]'

// NOT (wrong key order):
'[{"role":"user","content":"Hello","timestamp":123}]'
```

#### 2. Proof Hash Verification

- SDK compares `checkpoint.proofHash === onChainProof.proofHash` (case-insensitive)
- SDK does NOT recompute hash from proof_data
- Node must use same hash for both checkpoint and on-chain submission

#### 3. Session Resumption

- Node MUST fetch existing index from S5 on session resume
- Continue checkpoint numbering from last checkpoint
- Prevents duplicate checkpoint indices after node restart

#### 4. CID Format

- Use raw CID without prefix: `bafybeig...`
- NOT: `s5://bafybeig...`

### Cleanup Policy

TTL-based cleanup policy for checkpoint data:

| Session State | TTL | Description |
|---------------|-----|-------------|
| `Completed` | 7 days | Successfully completed sessions |
| `Timeout` | 30 days | Sessions that timed out (may need recovery) |
| `Cancelled` | Immediate | Cancelled sessions - clean up immediately |

#### Cleanup Operations

The node marks checkpoints for cleanup based on session state. S5 handles actual deletion based on TTL policies.

```rust
// Internal cleanup flow
match session_state {
    SessionState::Completed => {
        mark_for_cleanup(session_id, Duration::from_days(7));
    }
    SessionState::Timeout => {
        mark_for_cleanup(session_id, Duration::from_days(30));
    }
    SessionState::Cancelled => {
        delete_all_checkpoints(session_id);
    }
}
```

### SDK Conversation Recovery

Example SDK code to recover conversation after session timeout:

```javascript
async function recoverConversation(sessionId, hostAddress) {
  // 1. Fetch checkpoint index from S5
  const indexPath = `home/checkpoints/${hostAddress.toLowerCase()}/${sessionId}/index.json`;
  const indexData = await s5Client.get(indexPath);
  const index = JSON.parse(indexData);

  // 2. Verify index signature
  const checkpointsJson = JSON.stringify(index.checkpoints, Object.keys(index.checkpoints[0]).sort());
  const recoveredSigner = ethers.verifyMessage(checkpointsJson, index.hostSignature);
  if (recoveredSigner.toLowerCase() !== hostAddress.toLowerCase()) {
    throw new Error('Invalid index signature');
  }

  // 3. Fetch each delta and verify signatures
  const messages = [];
  for (const checkpoint of index.checkpoints) {
    const deltaData = await s5Client.getByCID(checkpoint.deltaCID);
    const delta = JSON.parse(deltaData);

    // Verify delta signature
    const messagesJson = JSON.stringify(delta.messages, Object.keys(delta.messages[0]).sort());
    const deltaSigner = ethers.verifyMessage(messagesJson, delta.hostSignature);
    if (deltaSigner.toLowerCase() !== hostAddress.toLowerCase()) {
      throw new Error(`Invalid delta signature for checkpoint ${checkpoint.index}`);
    }

    // Verify proofHash matches on-chain
    const onChainProof = await getOnChainProof(sessionId, checkpoint.index);
    if (delta.proofHash.toLowerCase() !== onChainProof.proofHash.toLowerCase()) {
      throw new Error(`Proof hash mismatch for checkpoint ${checkpoint.index}`);
    }

    // Add messages to conversation
    messages.push(...delta.messages);
  }

  // 4. Filter out partial messages if needed
  return messages.filter(m => !m.metadata?.partial);
}
```

### Troubleshooting

#### Checkpoint Not Found in S5

**Symptoms:**
- SDK cannot find checkpoint index at expected path
- `getCheckpointIndex` returns 404

**Causes:**
1. Session had no proof submissions (short conversation)
2. S5 upload failed before proof submission
3. TTL expired (cleanup occurred)

**Solutions:**
1. Verify session had at least 1000 tokens (proof threshold)
2. Check node logs for S5 upload errors
3. For expired checkpoints, data is no longer recoverable

#### Signature Verification Failed

**Symptoms:**
- `recoverAddress` returns different address than hostAddress
- SDK throws "Invalid signature" error

**Causes:**
1. JSON key ordering mismatch
2. Incorrect signature format
3. Different message content during signing

**Solutions:**
1. Verify node uses alphabetically sorted JSON keys
2. Check signature is 65 bytes with correct r, s, v encoding
3. Verify messages array content matches signed data

#### Proof Hash Mismatch

**Symptoms:**
- `checkpoint.proofHash !== onChainProof.proofHash`
- SDK throws "Proof hash mismatch" error

**Causes:**
1. Different proof data used for checkpoint vs on-chain submission
2. Node submitted proof before checkpoint upload completed

**Solutions:**
1. This indicates a node bug - proofHash must be identical
2. Report to node operator for investigation

#### Checkpoint Index Out of Order

**Symptoms:**
- Missing checkpoint indices (e.g., 0, 1, 3 - missing 2)
- Duplicate checkpoint indices

**Causes:**
1. Node restart without session resumption
2. Concurrent proof submissions

**Solutions:**
1. Verify node fetches existing index on session resume
2. Report to node operator

### Log Messages

Watch for these log patterns to monitor checkpoint publishing:

```
# Successful checkpoint publishing
✅ Checkpoint delta uploaded: session=123, index=0, cid=bafybeig...
✅ Checkpoint index updated: session=123, checkpoints=1
📦 Checkpoint published BEFORE proof submission

# Errors
❌ S5 upload failed for checkpoint delta - blocking proof submission
⚠️ Checkpoint publishing failed, retrying (attempt 2/3)
```

### Environment Variables

| Variable | Default | Description |
|----------|---------|-------------|
| `CHECKPOINT_PUBLISH_ENABLED` | `true` | Enable checkpoint publishing |
| `CHECKPOINT_S5_RETRY_ATTEMPTS` | `3` | S5 upload retry attempts |
| `CHECKPOINT_S5_RETRY_DELAY_MS` | `1000` | Delay between retries |

---

## Training Endpoints (v8.52.0+)

LoRA/QLoRA fine-tuning as a marketplace job.

**Confidentiality, stated plainly:** the dataset is encrypted in transit and at rest, and the
adapter is returned encrypted, but **the host decrypts the dataset to train on it and
produces the adapter in the clear**. Do not build UI copy claiming the host cannot read a
customer's training data. All three routes return **404** when
`TRAIN_ENABLED` is not set on the host, which is the capability statement: a 404 here means
this host does not offer training, not that the URL is wrong.

The training job itself runs over the WebSocket session; these are the pre-escrow routes a
client reads *before* creating a session.

### Training Capacity Hint (v8.49.0+)

```http
GET /v1/training/capacity
```

```json
{ "available": true }
```

`available` is true only when the trainer sidecar reports a free slot **and** a GPU permit
is free. Cached for 2 seconds: this is a public unauthenticated route and must never open a
sidecar connection per request.

### Training Advert (v8.52.0+)

```http
GET /v1/training/advert
```

Everything a client needs before escrow. The LTX allow-list bundle cannot carry these
fields — it is built from ComfyUI workflow graphs, and the training template is a different
shape — so training has an advert of its own.

```json
{
  "allowListVersion": 1,
  "modelId": "0x892310a3...",
  "pricePerToken": "904",
  "rateLimitTokensPerSec": 10000,
  "template": {
    "templateId": "train-qlora-qwen38-27b-v1",
    "templateHash": "0x43e1efbd...",
    "tokenizerSha256": "0x0997f410...",
    "baseServingModelId": "0x892310a3...",
    "ranks": [8, 16, 32],
    "alphas": [16, 32, 64],
    "seqLens": [1024, 2048, 4096],
    "lrs": ["0.0001", "0.0002", "0.0005"],
    "maxEpochs": 5,
    "maxTotalTokens": 15000000,
    "sliceTokens": 1000000,
    "countingRecipe": "count-v1",
    "specialsPerSample": 1
  },
  "bounds": {
    "maxDatasetBytes": 1610350592,
    "maxShardBytes": 25161728,
    "maxShards": 64,
    "maxManifestBytes": 1048576,
    "maxBytesPerToken": 8
  },
  "tokenizer": { "available": true, "url": "/v1/training/tokenizer", "sha256": "0x0997f410...", "bytes": 11423963 }
}
```

Types are deliberate and differ: **`pricePerToken` is a decimal STRING**, matching
`train_accepted.billing`; every token count is a JSON **number**, because counts are maths
inputs and sit inside the JS safe-integer range.

`bounds` sits at the **root**, a sibling of `template`, and holds *node-enforced* limits.
The template's own training bounds (`maxEpochs`, `maxTotalTokens`, `sliceTokens`) stay
inside `template`. `maxBytesPerToken` is the C.6 plausibility gate (`totalBytes` must not
exceed `declaredTokens × 8`) and it rejects **after** escrow, so check it client-side.

`specialsPerSample` cannot be inferred. Guessing 0 mis-counts every sample and surfaces as
`DECLARED_TOKENS_MISMATCH` on a funded job.

`lrs` is omitted entirely when the template constrains nothing — it is never `null`, so
"unconstrained" cannot be misread as "constrained to nothing".

When the host serves no verified tokenizer:

```json
"tokenizer": { "available": false, "reason": "notServed" }
```

### Training Tokenizer (v8.52.0+)

```http
GET /v1/training/tokenizer
```

The tokenizer this host counts with, verified against the template's `tokenizerSha256` at
boot and held resident, so the bytes cannot change after the advertised hash was computed.

**The client MUST hash what it receives and compare it against the advert's
`tokenizer.sha256` before use.** The pin is what makes the bytes safe, not this route. A
client that counts with a different tokenizer than the host bills with gets an
`ESTIMATE_MISMATCH` on a funded session.

Carries a strong `ETag` and `Cache-Control: public, max-age=31536000, immutable`, and
answers `If-None-Match` (including a comma-separated list) with **304**. It is a public
unauthenticated route serving roughly 12 MB, so revalidation matters.

| Status | Meaning |
|---|---|
| 200 | The verified tokenizer bytes. |
| 304 | Your `If-None-Match` matched; nothing changed. |
| 404 | Training is not enabled on this host. |
| 503 | Training is enabled but this host serves **no verified tokenizer** — the route exists and has nothing to serve. Not a wrong URL. |

`TRAINING_TOKENIZER_PATH` is optional: serve-back counts nothing, so a host that only serves
adapters is not required to carry a 12 MB counting asset.

## Content Moderation Endpoints (v8.42.0+)

The node carries a deterministic content-moderation layer for the media
pipeline: sampled keyframes from every transcode are matched against
operator-loaded block lists (SHA-256 exact match on source files, PDQ
perceptual match on keyframes). Full behaviour and operator setup live in
`CONTENT-MODERATION.md` (public overview) and `DEPLOYMENT.md` ("Operator
moderation lists" — the `MODERATION_LIST_FILE` / `MODERATION_OWNHASH_FILE` /
`MODERATION_PDQ_MAX_DISTANCE` environment variables).

Three endpoints under `/v1/moderate` (all POST, JSON, 20 MB body cap):

| Endpoint | Caller | Auth |
|---|---|---|
| `/v1/moderate/frames` | The transcoder sidecar only (service-internal): submits sampled keyframes + optional `sourceSha256` for a job, in batches of at most 200 frames | Shared secret `ingestToken` **body field** (`MODERATION_INGEST_TOKEN`); unset server-side secret rejects everything |
| `/v1/moderate/asset` | Host-local asset checks (images/subtitles) | None (host-local use) |
| `/v1/moderate/review` | Human reviewer actions on quarantined matches | Reviewer token |

`/v1/moderate/frames` responses: `200 {"verdict": "cleared"|"blocked"|"flagged", "reason"?, "reportId": null}`
(`reason` omitted on cleared; treat it as an opaque display string), `400`
malformed (writes no verdict), `401` bad/missing token, `404` unknown task,
`503` fail-closed hold (list unavailable / preservation failure — retryable
infrastructure state, no verdict written). Verdicts are **monotonic** per
job: once blocked, a job cannot be re-cleared.

Client-visible surfaces (documented in `WEBSOCKET_API_SDK_GUIDE.md`): the
top-level `moderation {verdict, reason}` field on `transcode_complete`
(omitted when no verdict exists — absence means *not moderated*, never
*clean*), and the hold error codes `CONTENT_BLOCKED` / `CONTENT_FLAGGED` /
`MODERATION_UNAVAILABLE` when enforcement is enabled.

Observability: a set-but-unloadable list degrades the node visibly — a
`moderation list degraded: …` entry appears in `/health` issues, and the
`moderation_holds_total` counter at `/metrics` moves on every fail-closed
hold.

## Error Handling

### Error Response Format

```json
{
  "error": {
    "code": "VALIDATION_ERROR",
    "message": "Invalid temperature value",
    "field": "temperature",
    "details": "Temperature must be between 0.0 and 2.0"
  }
}
```

### Common Error Codes

| Code | HTTP Status | Description |
|------|-------------|-------------|
| `VALIDATION_ERROR` | 400 | Invalid request parameters |
| `MODEL_NOT_FOUND` | 404 | Requested model not available |
| `RATE_LIMIT_EXCEEDED` | 429 | Too many requests |
| `INSUFFICIENT_RESOURCES` | 503 | Node lacks resources |
| `INFERENCE_FAILED` | 500 | Model inference error |
| `CONNECTION_ERROR` | 503 | P2P network issue |
| `TIMEOUT` | 504 | Request timeout |
| `UNAUTHORIZED` | 401 | Invalid or missing API key |

---

## Configuration

### API Server Configuration

The API server can be configured with the following options:

```rust
ApiConfig {
    // Network
    listen_addr: "127.0.0.1:8080",
    max_connections: 1000,
    max_connections_per_ip: 10,
    
    // Timeouts
    request_timeout: Duration::from_secs(30),
    connection_idle_timeout: Duration::from_secs(60),
    shutdown_timeout: Duration::from_secs(30),
    
    // Security
    require_api_key: false,
    api_keys: vec![],
    cors_allowed_origins: vec!["*"],
    
    // Rate Limiting
    rate_limit_per_minute: 60,
    
    // Features
    enable_websocket: true,
    enable_http2: false,
    enable_auto_retry: false,
    max_retries: 3,
    
    // Circuit Breaker
    enable_circuit_breaker: false,
    circuit_breaker_threshold: 5,
    circuit_breaker_timeout: Duration::from_secs(30),
    
    // WebSocket
    websocket_ping_interval: Duration::from_secs(30),
    websocket_pong_timeout: Duration::from_secs(10),
    
    // Performance
    max_concurrent_streams: 100,
    connection_retry_count: 3,
    connection_retry_backoff: Duration::from_millis(100),
    
    // Health Checks
    enable_connection_health_checks: false,
    health_check_interval: Duration::from_secs(10),
    
    // Debugging
    enable_error_details: false,
}
```

### Smart Contract Addresses

**Single Source of Truth**: `.env.contracts` file

All contract addresses are defined in the `.env.contracts` file at the repository root. This file serves as the single source of truth for all deployments.

#### Base Sepolia (Chain ID: 84532)

**Current Deployment** (v8.13.0+ AUDIT-F4 Remediated Contracts, February 2026):

| Contract | Address | Version | Features |
|----------|---------|---------|----------|
| **NodeRegistry** | `0x8BC0Af4aAa2dfb99699B1A24bA85E507de10Fd22` | v8.5.0+ | UUPS Proxy, dual pricing + PRICE_PRECISION=1000, setTokenPricing (v8.18.0+) |
| **JobMarketplace** | `0xD067719Ee4c514B5735d1aC0FfB46FECf2A9adA4` | v8.13.0+ | AUDIT-F4 remediated, S5 proof storage, modelId signatures |
| **HostEarnings** | `0xE4F33e9e132E60fc3477509f99b9E1340b91Aee0` | v8.5.0+ | UUPS Proxy, host earnings accumulator (90% share) |
| **ProofSystem** | `0xE8DCa89e1588bbbdc4F7D5F78263632B35401B31` | v8.13.0+ | AUDIT-F4 remediated, 4-parameter signature verification |
| **ModelRegistry** | `0x1a9d91521c85bD252Ac848806Ff5096bBb9ACDb2` | v8.5.0+ | UUPS Proxy, model governance |

**Deprecated Addresses** (Do not use):
- JobMarketplace (pre-AUDIT-F4): `0x3CaCbf3f448B420918A93a88706B26Ab27a3523E` (deprecated Jan 31, 2026)
- ProofSystem (pre-AUDIT-F4): `0x5afB91977e69Cc5003288849059bc62d47E7deeb` (deprecated Jan 31, 2026)
- Old JobMarketplace: `0xeebEEbc9BCD35e81B06885b63f980FeC71d56e2D` (pre-Security Audit, v8.5.0-v8.9.1)
- Old NodeRegistry: `0x906F4A8Cb944E4fe12Fb85Be7E627CeDAA8B8999` (pre-UUPS, v8.4.22)
- Old JobMarketplace: `0xfD764804C5A5808b79D66746BAF4B65fb4413731` (pre-UUPS, v8.4.22)
- Old NodeRegistry: `0xDFFDecDfa0CF5D6cbE299711C7e4559eB16F42D6` (pre-v8.4.22, no PRICE_PRECISION)
- Old JobMarketplace: `0xc6D44D7f2DfA8fdbb1614a8b6675c78D3cfA376E` (pre-v8.4.22, no PRICE_PRECISION)

#### opBNB Testnet (Chain ID: 5611)

**Status**: Supported but currently inactive

Contract addresses for opBNB Testnet are defined in `.env.contracts` but the chain is not actively used in production deployments.

#### Contract Features by Version

**NodeRegistry (v8.4.22+)**:
- Dual pricing: `minPricePerTokenNative` and `minPricePerTokenStable`
- PRICE_PRECISION=1000 multiplier for sub-$1/million token pricing
- Pricing validation against contract constants
- Native: MIN=227,273 wei, MAX=22,727,272,727,273,000 wei
- Stable: MIN=1, MAX=100,000,000 (×1000 precision)
- Payment formula: `(tokens * pricePerToken) / 1000`

**NodeRegistry — setTokenPricing (v8.18.0+, F202614977)**:
- **Breaking**: `getNodePricing()` / `getModelPricing()` now **revert** with `"No token pricing"` for ERC20 tokens if `setTokenPricing(token, price)` has not been called
- Registration is now two steps: `registerNode()` then `setTokenPricing(usdcAddress, price)`
- Node automatically calls `setTokenPricing(USDC, price)` after `registerNode()` succeeds
- If `setTokenPricing` tx fails, registration is NOT rolled back — host can retry via `cast` or node restart
- Native ETH sessions are unaffected (only ERC20 tokens require explicit pricing)
- `TOKEN_PRICING_USDC` env var: override USDC price (default: 10,000 = $10/M tokens)
- On-chain range: MIN=1, MAX=100,000,000 (validated by `stable::validate_price()`)
- New implementation address: `0xeeB3ABad9d27Bb3a5D7ACA3c282CDD8C80aAD24b`
- Manual call for already-registered hosts:
  ```bash
  cast send 0x8BC0Af4aAa2dfb99699B1A24bA85E507de10Fd22 \
    "setTokenPricing(address,uint256)" \
    0x036CbD53842c5426634e7929541eC2318f3dCF7e 10000 \
    --private-key $HOST_PRIVATE_KEY \
    --rpc-url "https://sepolia.base.org" --legacy
  ```

**JobMarketplace (v8.1.2+)**:
- Off-chain proof storage in S5 network
- `submitProofOfWork(jobId, tokensClaimed, proofHash, proofCID)` function
- 737x size reduction on-chain (221KB → ~82 bytes)
- Proof retrieval from S5 using CID

#### Environment Configuration

```bash
# From .env.local.test (v8.13.0+ AUDIT-F4 Remediated)
CONTRACT_NODE_REGISTRY=0x8BC0Af4aAa2dfb99699B1A24bA85E507de10Fd22
CONTRACT_JOB_MARKETPLACE=0xD067719Ee4c514B5735d1aC0FfB46FECf2A9adA4
CONTRACT_HOST_EARNINGS=0xE4F33e9e132E60fc3477509f99b9E1340b91Aee0
CONTRACT_PROOF_SYSTEM=0xE8DCa89e1588bbbdc4F7D5F78263632B35401B31
CONTRACT_MODEL_REGISTRY=0x1a9d91521c85bD252Ac848806Ff5096bBb9ACDb2

# Test accounts (from .env.test.local)
TEST_USER_1_ADDRESS=<from .env.test.local>
TEST_USER_1_PRIVATE_KEY=<from .env.test.local>
TEST_HOST_1_ADDRESS=<from .env.test.local>
TEST_HOST_1_PRIVATE_KEY=<from .env.test.local>
```

#### Contract ABIs

Contract ABIs are located in:
- `contracts/` - Full contract ABIs (used by `abigen!` for Rust bindings)
- `docs/compute-contracts-reference/client-abis/` - Client-optimized ABIs
  - `JobMarketplaceWithModels-CLIENT-ABI.json`
  - `NodeRegistryWithModelsUpgradeable-CLIENT-ABI.json` — includes `setTokenPricing`, `customTokenPricing`, `TokenPricingUpdated` (v8.18.0+)

#### Documentation References

- **Host Registration**: `docs/compute-contracts-reference/HOST_REGISTRATION_GUIDE.md`
- **JobMarketplace**: `docs/compute-contracts-reference/JobMarketplace.md`
- **S5 Integration**: `docs/compute-contracts-reference/S5_NODE_INTEGRATION_GUIDE.md`
- **Dual Pricing**: `docs/NODE_DUAL_PRICING_UPDATE_v7.0.29.md`

---

## Client Examples

### cURL

#### Basic Inference Request

```bash
curl -X POST http://localhost:8080/v1/inference \
  -H "Content-Type: application/json" \
  -d '{
    "model": "llama-2-7b",
    "prompt": "What is the capital of France?",
    "max_tokens": 50,
    "temperature": 0.5
  }'
```

#### Streaming Request

```bash
curl -X POST http://localhost:8080/v1/inference \
  -H "Content-Type: application/json" \
  -H "Accept: text/event-stream" \
  -d '{
    "model": "llama-2-7b",
    "prompt": "Tell me a story",
    "max_tokens": 200,
    "stream": true
  }'
```

#### Generate Embeddings

```bash
# Single text embedding
curl -X POST http://localhost:8080/v1/embed \
  -H "Content-Type: application/json" \
  -d '{
    "texts": ["What is machine learning?"]
  }'

# Batch embedding with explicit model
curl -X POST http://localhost:8080/v1/embed \
  -H "Content-Type: application/json" \
  -d '{
    "texts": [
      "Machine learning is a subset of AI",
      "Deep learning uses neural networks",
      "Neural networks mimic biological neurons"
    ],
    "model": "all-MiniLM-L6-v2",
    "chainId": 84532
  }'

# List available embedding models
curl "http://localhost:8080/v1/models?type=embedding"
```

### Python

```python
import requests
import json

# Non-streaming request
def inference_request(prompt, model="llama-2-7b"):
    url = "http://localhost:8080/v1/inference"
    payload = {
        "model": model,
        "prompt": prompt,
        "max_tokens": 100,
        "temperature": 0.7
    }
    
    response = requests.post(url, json=payload)
    if response.status_code == 200:
        return response.json()
    else:
        raise Exception(f"Error: {response.status_code} - {response.text}")

# Streaming request
def streaming_inference(prompt, model="llama-2-7b"):
    url = "http://localhost:8080/v1/inference"
    payload = {
        "model": model,
        "prompt": prompt,
        "max_tokens": 100,
        "stream": True
    }
    
    with requests.post(url, json=payload, stream=True) as response:
        for line in response.iter_lines():
            if line:
                if line.startswith(b'data: '):
                    data = json.loads(line[6:])
                    print(data['content'], end='', flush=True)
                    if data.get('finish_reason'):
                        break

# Generate embeddings
def generate_embeddings(texts, model="all-MiniLM-L6-v2", chain_id=84532):
    """Generate embeddings for multiple texts"""
    url = "http://localhost:8080/v1/embed"
    payload = {
        "texts": texts,
        "model": model,
        "chainId": chain_id
    }

    response = requests.post(url, json=payload)
    if response.status_code == 200:
        return response.json()
    else:
        raise Exception(f"Embedding error: {response.status_code} - {response.text}")

# List embedding models
def list_embedding_models(chain_id=84532):
    """Get available embedding models"""
    url = f"http://localhost:8080/v1/models?type=embedding&chain_id={chain_id}"
    response = requests.get(url)
    return response.json()

# Example usage
texts = [
    "Machine learning is a subset of AI",
    "Deep learning uses neural networks",
    "Transformers revolutionized NLP"
]

result = generate_embeddings(texts)
print(f"Generated {len(result['embeddings'])} embeddings")
print(f"Total tokens: {result['totalTokens']}")
print(f"Cost: ${result['cost']} (zero-cost!)")
print(f"Dimensions: {len(result['embeddings'][0]['embedding'])}")

# List available models
models = list_embedding_models()
print(f"Available models: {[m['name'] for m in models['models']]}")
```

### JavaScript/TypeScript

```javascript
// Non-streaming request
async function inferenceRequest(prompt, model = 'llama-2-7b') {
  const response = await fetch('http://localhost:8080/v1/inference', {
    method: 'POST',
    headers: {
      'Content-Type': 'application/json',
    },
    body: JSON.stringify({
      model,
      prompt,
      max_tokens: 100,
      temperature: 0.7,
    }),
  });

  if (!response.ok) {
    throw new Error(`HTTP error! status: ${response.status}`);
  }

  return await response.json();
}

// Streaming request using EventSource
function streamingInference(prompt, model = 'llama-2-7b') {
  const eventSource = new EventSource(
    `http://localhost:8080/v1/inference?` + 
    new URLSearchParams({
      model,
      prompt,
      max_tokens: '100',
      stream: 'true',
    })
  );

  eventSource.onmessage = (event) => {
    const data = JSON.parse(event.data);
    process.stdout.write(data.content);
    
    if (data.finish_reason) {
      eventSource.close();
    }
  };

  eventSource.onerror = (error) => {
    console.error('EventSource error:', error);
    eventSource.close();
  };
}

// Generate embeddings
async function generateEmbeddings(texts, model = 'all-MiniLM-L6-v2', chainId = 84532) {
  const response = await fetch('http://localhost:8080/v1/embed', {
    method: 'POST',
    headers: {
      'Content-Type': 'application/json',
    },
    body: JSON.stringify({
      texts,
      model,
      chainId,
    }),
  });

  if (!response.ok) {
    throw new Error(`Embedding error! status: ${response.status}`);
  }

  return await response.json();
}

// List embedding models
async function listEmbeddingModels(chainId = 84532) {
  const response = await fetch(
    `http://localhost:8080/v1/models?type=embedding&chain_id=${chainId}`
  );
  return await response.json();
}

// Example usage with TypeScript types
interface EmbeddingResult {
  embedding: number[];  // 384-dimensional vector
  text: string;
  tokenCount: number;
}

interface EmbedResponse {
  embeddings: EmbeddingResult[];
  model: string;
  provider: string;
  totalTokens: number;
  cost: number;
  chainId: number;
  chainName: string;
  nativeToken: string;
}

async function example() {
  const texts = [
    "Machine learning is a subset of AI",
    "Deep learning uses neural networks",
    "Transformers revolutionized NLP"
  ];

  try {
    const result: EmbedResponse = await generateEmbeddings(texts);
    console.log(`Generated ${result.embeddings.length} embeddings`);
    console.log(`Total tokens: ${result.totalTokens}`);
    console.log(`Cost: $${result.cost} (zero-cost!)`);
    console.log(`Dimensions: ${result.embeddings[0].embedding.length}`);

    // Use embeddings for similarity search, RAG, etc.
    const embeddings = result.embeddings.map(e => e.embedding);

    // List available models
    const models = await listEmbeddingModels();
    console.log(`Available models: ${models.models.map(m => m.name).join(', ')}`);
  } catch (error) {
    console.error('Error generating embeddings:', error);
  }
}
```

### WebSocket Client (JavaScript - Updated for Session Management)

```javascript
// Modern session-based WebSocket client
class FabstirWebSocketClient {
  constructor(endpoint = 'ws://localhost:8080/ws/session') {
    this.endpoint = endpoint;
    this.ws = null;
    this.sessionId = null;
    this.conversationHistory = [];
  }

  async connect(jobId) {
    this.ws = new WebSocket(this.endpoint);
    
    return new Promise((resolve, reject) => {
      this.ws.onopen = () => {
        // Authenticate
        this.ws.send(JSON.stringify({
          type: 'auth',
          job_id: jobId
        }));
        
        // Initialize session
        this.sessionId = crypto.randomUUID();
        this.ws.send(JSON.stringify({
          type: 'session_init',
          session_id: this.sessionId,
          job_id: jobId,
          model_config: {
            model: 'llama-2-7b',
            max_tokens: 2048,
            temperature: 0.7
          }
        }));
        
        resolve();
      };
      
      this.ws.onerror = reject;
    });
  }

  async sendPrompt(content) {
    const messageIndex = this.conversationHistory.length;
    
    this.ws.send(JSON.stringify({
      type: 'prompt',
      session_id: this.sessionId,
      content: content,
      message_index: messageIndex,
      stream: true
    }));
    
    // Store in history
    this.conversationHistory.push({
      role: 'user',
      content: content
    });
  }

  async resumeSession(jobId) {
    // Reconnect with full context
    await this.connect(jobId);
    
    this.ws.send(JSON.stringify({
      type: 'session_resume',
      session_id: this.sessionId,
      job_id: jobId,
      conversation_context: this.conversationHistory,
      last_message_index: this.conversationHistory.length - 1
    }));
  }

  handleMessage(callback) {
    this.ws.onmessage = (event) => {
      const message = JSON.parse(event.data);
      
      if (message.type === 'response' || message.type === 'stream_chunk') {
        callback(message);
        
        // Store complete responses with proof
        if (message.type === 'response' || message.is_final) {
          this.conversationHistory.push({
            role: 'assistant',
            content: message.content,
            proof: message.proof  // Store cryptographic proof
          });
          
          // Verify proof if present
          if (message.proof) {
            this.verifyProof(message.proof);
          }
        }
      }
    };
  }
  
  async verifyProof(proof) {
    // Basic proof verification
    console.log(`Proof received: Type=${proof.proof_type}, Hash=${proof.hash.substring(0, 16)}...`);
    
    // Verify hashes match expected values
    // In production, this would involve cryptographic verification
    if (proof.proof_type === 'ezkl' || proof.proof_type === 'risc0') {
      console.log('Cryptographic proof verified');
    }
    
    return true;
  }

  disconnect() {
    // Note: a close with code 1000 (or no code) settles the session at once (v5+);
    // from v8.81.0 a card chat closed any other way is kept for the close grace first.
    // No need to explicitly call completeSessionJob
    if (this.ws) {
      this.ws.close(1000);
      console.log('WebSocket closed on purpose - payment settlement triggered automatically');
    }
  }
}

// Usage example
const client = new FabstirWebSocketClient();
await client.connect(12345);

client.handleMessage((message) => {
  if (message.type === 'stream_chunk') {
    process.stdout.write(message.content);
  }
});

await client.sendPrompt('Explain quantum computing');
```

### Legacy WebSocket Client (Deprecated)

```javascript
const ws = new WebSocket('ws://localhost:8080/v1/ws');

ws.onopen = () => {
  console.log('Connected to Fabstir LLM Node');
  
  // Send inference request
  ws.send(JSON.stringify({
    type: 'inference_request',
    payload: {
      model: 'llama-2-7b',
      prompt: 'Explain blockchain in one sentence',
      max_tokens: 50,
      temperature: 0.7,
    }
  }));
};

ws.onmessage = (event) => {
  const message = JSON.parse(event.data);
  
  if (message.type === 'inference_response') {
    process.stdout.write(message.payload.content);
    
    if (message.payload.finish_reason) {
      console.log('\nInference complete');
      ws.close();
    }
  } else if (message.type === 'error') {
    console.error('Error:', message.payload);
    ws.close();
  }
};

ws.onerror = (error) => {
  console.error('WebSocket error:', error);
};

ws.onclose = () => {
  console.log('Disconnected from Fabstir LLM Node');
};
```

---

## P2P Discovery API

The Fabstir LLM Node provides P2P discovery endpoints for finding and connecting to other nodes in the decentralized network. This enables clients to discover nodes offering specific models and capabilities.

### Discovery Mechanisms

The node supports three discovery mechanisms:

1. **mDNS (Local Discovery)** - Automatically discovers peers on the same local network
2. **Kademlia DHT (Global Discovery)** - Distributed hash table for global peer discovery
3. **Bootstrap Nodes** - Initial nodes for joining the P2P network

---

### List Discovered Peers

Get a list of all discovered peers in the network.

#### Request

```http
GET /v1/peers
```

#### Response

```json
{
  "peers": [
    {
      "peer_id": "12D3KooWLRPJbXzZ7yYcQvcVn8RaKNrLQxmFrKxKVXqP4tz9HeBq",
      "addresses": [
        "/ip4/192.168.1.100/tcp/9000",
        "/ip4/192.168.1.100/udp/9001/quic"
      ],
      "capabilities": ["llama-2-7b", "mistral-7b"],
      "discovered_via": "mdns",
      "last_seen": 1708123456789,
      "connection_status": "connected"
    },
    {
      "peer_id": "12D3KooWBXzZ8yYcQvcVn9RbKNsLQxnFsKyKVXqQ5uz8HeCs",
      "addresses": [
        "/ip4/89.45.23.100/tcp/9000"
      ],
      "capabilities": ["vicuna-13b"],
      "discovered_via": "dht",
      "last_seen": 1708123450000,
      "connection_status": "disconnected"
    }
  ],
  "total_peers": 2,
  "connected_peers": 1
}
```

#### Response Fields

| Field | Type | Description |
|-------|------|-------------|
| `peers` | Array | List of discovered peers |
| `peers[].peer_id` | String | Unique peer identifier |
| `peers[].addresses` | Array | Network addresses for the peer |
| `peers[].capabilities` | Array | Models/services offered by the peer |
| `peers[].discovered_via` | String | Discovery mechanism: "mdns", "dht", "bootstrap" |
| `peers[].last_seen` | Integer | Unix timestamp of last contact |
| `peers[].connection_status` | String | "connected", "disconnected", "connecting" |
| `total_peers` | Integer | Total number of discovered peers |
| `connected_peers` | Integer | Number of currently connected peers |

---

### Get Peer Information

Retrieve detailed information about a specific peer.

#### Request

```http
GET /v1/peers/{peer_id}
```

#### Parameters

| Parameter | Type | Required | Description |
|-----------|------|----------|-------------|
| `peer_id` | String | Yes | The peer ID to query |

#### Response

```json
{
  "peer_id": "12D3KooWLRPJbXzZ7yYcQvcVn8RaKNrLQxmFrKxKVXqP4tz9HeBq",
  "addresses": [
    "/ip4/192.168.1.100/tcp/9000",
    "/ip4/192.168.1.100/udp/9001/quic"
  ],
  "capabilities": ["llama-2-7b", "mistral-7b"],
  "metadata": {
    "node_version": "0.1.0",
    "gpu_info": "NVIDIA RTX 4090",
    "max_batch_size": 8,
    "pricing": {
      "per_token": "0.0001",
      "currency": "ETH"
    }
  },
  "connection_info": {
    "status": "connected",
    "latency_ms": 45,
    "bandwidth_mbps": 100,
    "established_at": 1708123400000
  },
  "reputation": {
    "total_jobs": 1523,
    "success_rate": 0.998,
    "average_response_time_ms": 250
  }
}
```

---

### Trigger Peer Discovery

Manually trigger peer discovery process.

#### Request

```http
POST /v1/peers/discover
```

```json
{
  "method": "all",
  "timeout_ms": 5000
}
```

#### Request Parameters

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `method` | String | No | "all" | Discovery method: "all", "mdns", "dht", "bootstrap" |
| `timeout_ms` | Integer | No | 5000 | Maximum time to wait for discovery |

#### Response

```json
{
  "discovered_count": 5,
  "new_peers": 2,
  "discovery_results": {
    "mdns": {
      "discovered": 2,
      "duration_ms": 120
    },
    "dht": {
      "discovered": 3,
      "duration_ms": 890
    }
  }
}
```

---

### List Node Capabilities

Get the capabilities (models and services) advertised by this node.

#### Request

```http
GET /v1/capabilities
```

#### Response

```json
{
  "capabilities": [
    {
      "type": "model",
      "id": "llama-2-7b",
      "name": "Llama 2 7B",
      "version": "1.0.0",
      "enabled": true,
      "performance": {
        "tokens_per_second": 50,
        "max_context_length": 4096
      }
    },
    {
      "type": "model",
      "id": "mistral-7b",
      "name": "Mistral 7B",
      "version": "0.1.0",
      "enabled": true,
      "performance": {
        "tokens_per_second": 60,
        "max_context_length": 8192
      }
    }
  ],
  "announced_to_network": true,
  "last_announcement": 1708123456789
}
```

---

### Announce Capabilities

Announce this node's capabilities to the P2P network.

#### Request

```http
POST /v1/capabilities/announce
```

```json
{
  "capabilities": ["llama-2-7b", "mistral-7b"],
  "metadata": {
    "gpu_info": "NVIDIA RTX 4090",
    "max_batch_size": 8,
    "pricing": {
      "per_token": "0.0001",
      "currency": "ETH"
    }
  },
  "ttl_seconds": 3600
}
```

#### Request Parameters

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `capabilities` | Array | No | Current | Models/services to announce |
| `metadata` | Object | No | {} | Additional node metadata |
| `ttl_seconds` | Integer | No | 3600 | Time-to-live for the announcement |

#### Response

```json
{
  "announced": true,
  "capabilities_count": 2,
  "propagation_estimate_ms": 1500,
  "next_refresh": 1708127056789
}
```

---

### Search for Capabilities

Find nodes in the network offering specific capabilities.

#### Request

```http
POST /v1/capabilities/search
```

```json
{
  "capability": "llama-2-7b",
  "max_results": 10,
  "filters": {
    "min_success_rate": 0.95,
    "max_latency_ms": 100,
    "required_gpu": "RTX"
  }
}
```

#### Request Parameters

| Parameter | Type | Required | Description |
|-----------|------|----------|-------------|
| `capability` | String | Yes | The capability/model to search for |
| `max_results` | Integer | No | Maximum number of results (default: 10) |
| `filters` | Object | No | Optional filters for peer selection |
| `filters.min_success_rate` | Float | No | Minimum job success rate (0-1) |
| `filters.max_latency_ms` | Integer | No | Maximum network latency |
| `filters.required_gpu` | String | No | GPU type requirement |

#### Response

```json
{
  "results": [
    {
      "peer_id": "12D3KooWLRPJbXzZ7yYcQvcVn8RaKNrLQxmFrKxKVXqP4tz9HeBq",
      "addresses": ["/ip4/192.168.1.100/tcp/9000"],
      "capability_info": {
        "id": "llama-2-7b",
        "version": "1.0.0",
        "performance": {
          "tokens_per_second": 50,
          "success_rate": 0.998
        }
      },
      "network_info": {
        "latency_ms": 45,
        "connection_status": "connected"
      },
      "score": 0.95
    }
  ],
  "total_found": 3,
  "search_duration_ms": 750
}
```

---

### Network Topology

Get the current P2P network topology from this node's perspective.

#### Request

```http
GET /v1/network/topology
```

#### Response

```json
{
  "local_peer_id": "12D3KooWLocal...",
  "bootstrap_nodes": [
    {
      "peer_id": "12D3KooWBootstrap1...",
      "status": "connected"
    }
  ],
  "routing_table": {
    "size": 20,
    "buckets": 4
  },
  "network_stats": {
    "total_discovered": 45,
    "currently_connected": 8,
    "average_latency_ms": 65,
    "bandwidth_usage": {
      "upload_mbps": 10.5,
      "download_mbps": 25.3
    }
  },
  "discovery_status": {
    "mdns": {
      "enabled": true,
      "last_discovery": 1708123456789,
      "peers_found": 3
    },
    "dht": {
      "enabled": true,
      "bootstrap_status": "completed",
      "last_refresh": 1708123000000,
      "peers_found": 42
    }
  }
}
```

---

### P2P Configuration

Configure P2P discovery settings at runtime.

#### Request

```http
PUT /v1/network/config
```

```json
{
  "enable_mdns": true,
  "enable_dht": true,
  "max_peers": 50,
  "discovery_interval_seconds": 60,
  "capability_refresh_interval_seconds": 300
}
```

#### Response

```json
{
  "updated": true,
  "config": {
    "enable_mdns": true,
    "enable_dht": true,
    "max_peers": 50,
    "discovery_interval_seconds": 60,
    "capability_refresh_interval_seconds": 300
  },
  "restart_required": false
}
```

---

### P2P Configuration Options

When starting the node, P2P discovery can be configured with:

```rust
NodeConfig {
    // Discovery settings
    enable_mdns: true,                    // Enable local network discovery
    enable_dht: true,                     // Enable DHT participation
    enable_rendezvous: false,             // Enable rendezvous protocol
    
    // Bootstrap configuration
    bootstrap_peers: vec![                // Initial peers for network join
        (peer_id, "/ip4/89.45.23.100/tcp/9000"),
    ],
    bootstrap_interval: Duration::from_secs(300),
    
    // DHT settings
    dht_replication_factor: 20,          // Number of replicas in DHT
    dht_republish_interval: Duration::from_secs(3600),
    dht_record_ttl: Duration::from_secs(7200),
    
    // Capability announcement
    capabilities: vec![                   // Models this node provides
        "llama-2-7b".to_string(),
        "mistral-7b".to_string(),
    ],
    capability_ttl: Duration::from_secs(3600),
    
    // Network limits
    max_peers: 50,                       // Maximum connected peers
    max_discovered_peers: 200,           // Maximum discovered peers to track
    
    // Discovery intervals
    peer_discovery_interval: Duration::from_secs(60),
    capability_announcement_interval: Duration::from_secs(300),
}
```

---

## Best Practices

### 1. Connection Management

- Implement connection pooling for multiple requests
- Reuse WebSocket connections for multiple inference requests
- Handle connection timeouts and implement retry logic

### 2. Error Handling

- Always check response status codes
- Implement exponential backoff for retries
- Parse error responses for detailed information

### 3. Streaming

- Use streaming for long-form content generation
- Implement proper stream parsing and buffering
- Handle partial responses and connection interruptions

### 4. Rate Limiting

- Respect rate limits to avoid 429 errors
- Implement client-side rate limiting
- Use the `Retry-After` header when rate limited

### 5. Model Selection

- Query `/v1/models` to verify model availability
- Cache model list with appropriate TTL
- Handle model unavailability gracefully

---

## Troubleshooting

### Common Issues

#### Connection Refused

```
Error: connect ECONNREFUSED 127.0.0.1:8080
```

**Solution**: Ensure the Fabstir LLM Node is running and listening on the correct port.

#### Model Not Found

```json
{
  "error": {
    "code": "MODEL_NOT_FOUND",
    "message": "Model 'gpt-4' not found on this node"
  }
}
```

**Solution**: Use `/v1/models` to list available models.

#### Rate Limit Exceeded

```json
{
  "error": {
    "code": "RATE_LIMIT_EXCEEDED",
    "message": "Rate limit exceeded. Please retry after 60 seconds"
  }
}
```

**Solution**: Implement rate limiting on the client side or wait for the specified retry period.

#### Timeout Errors

```json
{
  "error": {
    "code": "TIMEOUT",
    "message": "Request timeout after 30 seconds"
  }
}
```

**Solution**: 
- Reduce `max_tokens` for faster responses
- Increase client timeout settings
- Use streaming for long generations

### P2P Discovery Issues

#### Node Not Discoverable

```
Error: Node is not being discovered by peers
```

**Solution**:
- Ensure P2P ports (default 9000-9001) are open in firewall
- Check that mDNS is enabled for local discovery: `enable_mdns: true`
- Verify bootstrap nodes are reachable and configured correctly
- Announce capabilities explicitly: `POST /v1/capabilities/announce`
- Check NAT configuration - may need port forwarding for external peers

#### Bootstrap Failure

```json
{
  "error": {
    "code": "BOOTSTRAP_FAILED",
    "message": "Failed to connect to bootstrap nodes"
  }
}
```

**Solution**:
- Verify bootstrap node addresses are correct
- Check network connectivity to bootstrap nodes
- Try alternative bootstrap nodes
- Start with mDNS discovery on local network first
- Ensure DHT is enabled: `enable_dht: true`

#### No Peers Found

```json
{
  "peers": [],
  "total_peers": 0
}
```

**Solution**:
- Wait 30-60 seconds after node startup for discovery
- Manually trigger discovery: `POST /v1/peers/discover`
- Check if running behind restrictive NAT/firewall
- Verify at least one discovery mechanism is enabled
- Join a known bootstrap node or use a relay server temporarily

#### Capability Search Returns Empty

```json
{
  "results": [],
  "total_found": 0
}
```

**Solution**:
- Ensure nodes are announcing their capabilities
- Wait for DHT propagation (can take 1-2 minutes)
- Check capability ID matches exactly (case-sensitive)
- Remove overly restrictive filters in search query
- Verify network has nodes offering the requested capability

---

## P2P Client Examples

### Python - Discovering Peers

```python
import requests
import json
import time

class P2PDiscoveryClient:
    def __init__(self, base_url="http://localhost:8080"):
        self.base_url = base_url
    
    def discover_peers(self, method="all", timeout_ms=5000):
        """Trigger peer discovery"""
        response = requests.post(
            f"{self.base_url}/v1/peers/discover",
            json={"method": method, "timeout_ms": timeout_ms}
        )
        return response.json()
    
    def get_peers(self):
        """Get list of discovered peers"""
        response = requests.get(f"{self.base_url}/v1/peers")
        return response.json()
    
    def find_nodes_with_model(self, model_id, max_results=10):
        """Find nodes offering a specific model"""
        response = requests.post(
            f"{self.base_url}/v1/capabilities/search",
            json={
                "capability": model_id,
                "max_results": max_results,
                "filters": {
                    "min_success_rate": 0.9
                }
            }
        )
        return response.json()
    
    def announce_capabilities(self, capabilities):
        """Announce this node's capabilities"""
        response = requests.post(
            f"{self.base_url}/v1/capabilities/announce",
            json={"capabilities": capabilities}
        )
        return response.json()

# Example usage
client = P2PDiscoveryClient()

# Discover peers on the network
print("Discovering peers...")
discovery_result = client.discover_peers()
print(f"Found {discovery_result['discovered_count']} peers")

# Wait for discovery to complete
time.sleep(2)

# Get list of peers
peers = client.get_peers()
print(f"Connected to {peers['connected_peers']} of {peers['total_peers']} peers")

# Find nodes with Llama 2 7B model
llama_nodes = client.find_nodes_with_model("llama-2-7b")
if llama_nodes['results']:
    best_node = llama_nodes['results'][0]
    print(f"Best Llama 2 node: {best_node['peer_id'][:16]}...")
    print(f"  Latency: {best_node['network_info']['latency_ms']}ms")
    print(f"  Success rate: {best_node['capability_info']['performance']['success_rate']}")
```

### JavaScript/TypeScript - P2P Network Monitor

```typescript
interface Peer {
  peer_id: string;
  addresses: string[];
  capabilities: string[];
  connection_status: string;
}

interface NetworkTopology {
  local_peer_id: string;
  network_stats: {
    total_discovered: number;
    currently_connected: number;
    average_latency_ms: number;
  };
}

class P2PNetworkMonitor {
  private baseUrl: string;
  private pollInterval: number;

  constructor(baseUrl = 'http://localhost:8080', pollInterval = 30000) {
    this.baseUrl = baseUrl;
    this.pollInterval = pollInterval;
  }

  async getNetworkTopology(): Promise<NetworkTopology> {
    const response = await fetch(`${this.baseUrl}/v1/network/topology`);
    return response.json();
  }

  async getPeers(): Promise<{ peers: Peer[] }> {
    const response = await fetch(`${this.baseUrl}/v1/peers`);
    return response.json();
  }

  async monitorNetwork(callback: (topology: NetworkTopology) => void) {
    // Initial fetch
    const topology = await this.getNetworkTopology();
    callback(topology);

    // Poll for updates
    setInterval(async () => {
      try {
        const topology = await this.getNetworkTopology();
        callback(topology);
      } catch (error) {
        console.error('Failed to fetch network topology:', error);
      }
    }, this.pollInterval);
  }

  async findBestNodeForModel(
    modelId: string, 
    maxLatency = 100
  ): Promise<any> {
    const response = await fetch(`${this.baseUrl}/v1/capabilities/search`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        capability: modelId,
        max_results: 5,
        filters: {
          max_latency_ms: maxLatency,
          min_success_rate: 0.95
        }
      })
    });
    
    const result = await response.json();
    return result.results?.[0] || null;
  }
}

// Example usage
const monitor = new P2PNetworkMonitor();

// Monitor network topology
monitor.monitorNetwork((topology) => {
  console.log(`Network Status:`);
  console.log(`  Discovered peers: ${topology.network_stats.total_discovered}`);
  console.log(`  Connected peers: ${topology.network_stats.currently_connected}`);
  console.log(`  Average latency: ${topology.network_stats.average_latency_ms}ms`);
});

// Find best node for inference
async function selectNodeForInference(model: string) {
  const bestNode = await monitor.findBestNodeForModel(model);
  if (bestNode) {
    console.log(`Selected node ${bestNode.peer_id} for ${model}`);
    // Use this node for inference requests
    return bestNode;
  } else {
    console.log(`No suitable nodes found for ${model}`);
    return null;
  }
}
```

### Go - Capability Announcement

```go
package main

import (
    "bytes"
    "encoding/json"
    "fmt"
    "net/http"
    "time"
)

type CapabilityAnnouncement struct {
    Capabilities []string               `json:"capabilities"`
    Metadata     map[string]interface{} `json:"metadata"`
    TTLSeconds   int                   `json:"ttl_seconds"`
}

type P2PClient struct {
    BaseURL string
    Client  *http.Client
}

func NewP2PClient(baseURL string) *P2PClient {
    return &P2PClient{
        BaseURL: baseURL,
        Client: &http.Client{
            Timeout: 10 * time.Second,
        },
    }
}

func (c *P2PClient) AnnounceCapabilities(
    capabilities []string, 
    gpuInfo string,
) error {
    announcement := CapabilityAnnouncement{
        Capabilities: capabilities,
        Metadata: map[string]interface{}{
            "gpu_info": gpuInfo,
            "node_version": "0.1.0",
            "max_batch_size": 8,
        },
        TTLSeconds: 3600,
    }

    jsonData, err := json.Marshal(announcement)
    if err != nil {
        return err
    }

    resp, err := c.Client.Post(
        c.BaseURL+"/v1/capabilities/announce",
        "application/json",
        bytes.NewBuffer(jsonData),
    )
    if err != nil {
        return err
    }
    defer resp.Body.Close()

    if resp.StatusCode != http.StatusOK {
        return fmt.Errorf("announcement failed with status: %d", resp.StatusCode)
    }

    return nil
}

func (c *P2PClient) DiscoverPeers() (map[string]interface{}, error) {
    resp, err := c.Client.Get(c.BaseURL + "/v1/peers")
    if err != nil {
        return nil, err
    }
    defer resp.Body.Close()

    var result map[string]interface{}
    if err := json.NewDecoder(resp.Body).Decode(&result); err != nil {
        return nil, err
    }

    return result, nil
}

func main() {
    client := NewP2PClient("http://localhost:8080")

    // Announce capabilities
    capabilities := []string{"llama-2-7b", "mistral-7b"}
    err := client.AnnounceCapabilities(capabilities, "NVIDIA RTX 4090")
    if err != nil {
        fmt.Printf("Failed to announce: %v\n", err)
    } else {
        fmt.Println("Capabilities announced successfully")
    }

    // Discover peers
    peers, err := client.DiscoverPeers()
    if err != nil {
        fmt.Printf("Failed to discover peers: %v\n", err)
    } else {
        fmt.Printf("Discovered %v peers\n", peers["total_peers"])
    }
}
```

### Rust - Complete P2P Integration

```rust
use reqwest;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Serialize)]
struct CapabilitySearch {
    capability: String,
    max_results: u32,
    filters: SearchFilters,
}

#[derive(Serialize)]
struct SearchFilters {
    min_success_rate: f32,
    max_latency_ms: u32,
}

#[derive(Deserialize)]
struct SearchResult {
    results: Vec<NodeResult>,
    total_found: u32,
}

#[derive(Deserialize)]
struct NodeResult {
    peer_id: String,
    capability_info: CapabilityInfo,
    network_info: NetworkInfo,
    score: f32,
}

#[derive(Deserialize)]
struct CapabilityInfo {
    id: String,
    performance: Performance,
}

#[derive(Deserialize)]
struct Performance {
    tokens_per_second: u32,
    success_rate: f32,
}

#[derive(Deserialize)]
struct NetworkInfo {
    latency_ms: u32,
    connection_status: String,
}

pub struct P2PDiscoveryClient {
    base_url: String,
    client: reqwest::Client,
}

impl P2PDiscoveryClient {
    pub fn new(base_url: &str) -> Self {
        Self {
            base_url: base_url.to_string(),
            client: reqwest::Client::new(),
        }
    }

    pub async fn find_best_node(
        &self, 
        model: &str,
    ) -> Result<Option<String>, reqwest::Error> {
        let search = CapabilitySearch {
            capability: model.to_string(),
            max_results: 5,
            filters: SearchFilters {
                min_success_rate: 0.95,
                max_latency_ms: 100,
            },
        };

        let response = self.client
            .post(format!("{}/v1/capabilities/search", self.base_url))
            .json(&search)
            .send()
            .await?
            .json::<SearchResult>()
            .await?;

        Ok(response.results.first().map(|n| n.peer_id.clone()))
    }

    pub async fn trigger_discovery(&self) -> Result<(), reqwest::Error> {
        let mut params = HashMap::new();
        params.insert("method", "all");
        params.insert("timeout_ms", "5000");

        self.client
            .post(format!("{}/v1/peers/discover", self.base_url))
            .json(&params)
            .send()
            .await?;

        Ok(())
    }
}

// Example usage
#[tokio::main]
async fn main() {
    let client = P2PDiscoveryClient::new("http://localhost:8080");
    
    // Trigger discovery
    client.trigger_discovery().await.unwrap();
    
    // Find best node for Llama 2
    match client.find_best_node("llama-2-7b").await {
        Ok(Some(peer_id)) => {
            println!("Best node for Llama 2: {}", peer_id);
            // Use this peer_id for inference requests
        }
        Ok(None) => println!("No suitable nodes found"),
        Err(e) => eprintln!("Error: {}", e),
    }
}
```

---

## API Versioning

The API uses URL path versioning. Current version: **v1**

Future versions will maintain backward compatibility where possible. Breaking changes will be introduced in new major versions (e.g., `/v2/`).

### Version History

- **v8.28.0** (Current) - HLS Pass-Through (April 2026)
  - `hls` and `hls_time` optional fields on `VideoFormat` for segmented fMP4 output
  - `previewPercent` request-level field for per-segment encryption boundary
  - `submit_transcode()` conditionally includes `preview_percent` query param
  - HLS outputs in `transcode_complete` contain `initSegmentCid`, `segments[]`, `previewSegments`, `totalSegments`, `totalDuration`
  - Non-HLS metadata continues to pass through as opaque JSON (unchanged)
  - Fully backward compatible — omitting `hls` produces single-file output as before
  - 84 transcoder tests + 13 API tests, 0 regressions

- **v8.27.0** - Sidecar Capacity Integration (March 2026)
  - `GET /v1/transcode/capacity` returns real sidecar status (`active`, `max`, `queued`, `available`)
  - Capacity checks query sidecar `GET /status` instead of local atomic counter
  - Cached sidecar status with 2-second TTL and stale-on-error fallback
  - `429 TRANSCODE_CAPACITY_FULL` when sidecar reports no available slots
  - `MAX_CONCURRENT_TRANSCODES` env var moved from node to sidecar (docker-compose)
  - HTTP handler returns 503 before 429 (sidecar availability checked first)

- **v8.26.0** - Transcoding Trustless Verification (March 2026)
  - Quality metrics (PSNR/SSIM) parsing from ffmpeg for transcode verification
  - GOP-level progress tracking (`gopInfo` in `transcode_progress` messages)
  - Keccak256 Merkle tree over GOP proofs
  - GOP proof builder with Risc0 STARK integration (reuses 4-hash witness)
  - Transcoding checkpoint submission with billing token conversion
  - Format spec hashing for contract-compatible `modelId` generation
  - Sidecar cancel endpoint support
  - `isEncrypted` default changed from `false` to `true`
  - `transcode_complete` gains `proofTreeCID`, `proofTreeRootHash`, `qualityMetrics`
  - 81 tests (71 transcoder + 10 API), 0 regressions

- **v8.25.0** - Transcoder Sidecar Integration (March 2026)
  - Video/audio transcoding via ffmpeg + NVIDIA NVENC transcoder sidecar
  - `POST /v1/transcode` and `GET /v1/transcode/:task_id` HTTP endpoints
  - Encrypted WebSocket transcoding with `"action": "transcode"` routing
  - Real-time progress streaming (`transcode_accepted` → `transcode_progress` → `transcode_complete`)
  - Billing: `duration × resolution × codec × encryption` formula
  - Per-session rate limiting (3 per 5-min sliding window)
  - Pre-shared JWT auth via `FABSTIR_TRANSCODER_JWT` env var
  - Docker Compose wiring for sidecar service
  - 41 new tests (31 transcoder unit + 10 API handler), 0 regressions

- **v8.7.5** - Streaming Web Search Support (January 2026)
- **v8.7.4** - Host-Side Web Search, DuckDuckGo User-Agent fix (January 2026)
  - Added host-side web search for decentralized AI inference
  - `POST /v1/search` endpoint for direct web search
  - `web_search`, `max_searches`, `search_queries` fields in InferenceRequest
  - `web_search_performed`, `search_queries_count`, `search_provider` in InferenceResponse
  - Support for Brave Search API, Bing Search API, and DuckDuckGo (no API key)
  - DuckDuckGo enabled by default as fallback provider
  - TTL-based search result caching (default 1 hour)
  - Search rate limiting (configurable via `SEARCH_RATE_LIMIT_PER_MINUTE`)
  - WebSocket message types: `searchRequest`, `searchStarted`, `searchResults`, `searchError`
  - Environment variables: `WEB_SEARCH_ENABLED`, `BRAVE_API_KEY`, `BING_API_KEY`

- **v8.6.22** - OCR Improvements (January 2026)
  - Improved OCR accuracy with data URL support
  - Line merging for multi-line text blocks
  - Word segmentation improvements

- **v8.6.19** - Vision Body Limit (January 2026)
  - Increased body limit to 20MB for vision endpoints

- **v8.4.1** - S5 Vector Loading Production Ready (November 2025)
  - S5 Integration Testing Complete: All 19 tests passing (100%)
  - Enhanced S5.js bridge integration with real HTTP API
  - `LoadVectorDatabase`, `VectorDatabaseLoaded`, `VectorLoadProgress`, `VectorDatabaseError` message types
  - Support for encrypted `vector_database` paths in job parameters
  - Bridge unavailability testing and fallback handling verified
  - Production-ready S5 vector database loading from decentralized storage
  - Documentation updates across all SDK and node reference docs

- **v8.4.0** - S5 Vector Loading Feature Complete (November 2025)
  - Complete implementation of S5 vector database loading
  - Integration with Enhanced S5.js bridge (HTTP API)
  - Support for encrypted vector database paths
  - 384-dimensional vector validation and indexing
  - Progress tracking during vector load operations
  - Comprehensive error handling for S5 fetch failures
  - Session-scoped vector storage with automatic cleanup

- **v8.3.13** - Chat Templates and Harmony Support (November 2025)
  - Model-specific chat template formatting (Harmony, Llama, ChatML, Vicuna)
  - Automatic template detection based on model metadata
  - Multi-turn conversation formatting
  - Harmony chat template with `<|im_start|>` tokens
  - Improved inference quality through proper prompt formatting

- **v8.3.6** - Host-Side RAG Enhancements (November 2025)
  - Session-scoped vector storage optimizations
  - Improved cosine similarity search performance (<50ms for 10K vectors)
  - Enhanced vector upload/search WebSocket messages
  - Better memory management for large vector collections

- **v8.3.0** - Host-Side RAG Introduction (October 2025)
  - Session-scoped vector storage for document retrieval
  - 384-dimensional embeddings via `/v1/embed` endpoint
  - `uploadVectors` and `searchVectors` WebSocket messages
  - Cosine similarity search with configurable thresholds
  - Automatic cleanup on session disconnect
  - Support for up to 100,000 vectors per session

- **v8.2.0** - Production Hardening (October 2025)
  - Enhanced error handling and logging
  - Improved WebSocket stability and reconnection
  - Better metrics and monitoring
  - Performance optimizations for high-load scenarios

- **v8.1.2** - S5 Off-Chain Proof Storage (September 2025)
  - Off-chain proof storage in S5 decentralized network
  - On-chain submission of hash + CID only (737x size reduction)
  - `submitProofOfWork(jobId, tokensClaimed, proofHash, proofCID)` contract function
  - New JobMarketplace contract: `0xc6D44D7f2DfA8fdbb1614a8b6675c78D3cfA376E`
  - ~82 bytes on-chain per checkpoint (hash: 32B, CID: ~50B)
  - Full ~221KB proofs retrievable from S5 for verification

- **v8.1.0** - Risc0 zkVM Integration (September 2025)
  - GPU-accelerated STARK proof generation via Risc0 zkVM v3.0
  - CUDA support for fast proof generation (0.2-2.3s per proof)
  - Automatic checkpoint submission every 50 tokens
  - SHA256 hash calculation for proof integrity
  - Proof size: ~221KB (real Risc0) vs 126 bytes (mock)
  - **Critical**: Requires `--features real-ezkl` build flag for production

- **v8.0.0** - End-to-End Encryption (August 2025)
  - ECDH key exchange on secp256k1 (Ethereum-compatible)
  - XChaCha20-Poly1305 AEAD for symmetric encryption
  - HKDF-SHA256 for key derivation
  - ECDSA signature recovery for client authentication
  - Perfect forward secrecy via ephemeral keys
  - Session key management with TTL-based expiration
  - 111 comprehensive tests (87 unit, 14 integration, 10 security)
  - `encrypted_session_init`, `encrypted_message`, `encrypted_chunk` message types

- **v8.4.22** - PRICE_PRECISION Contract Migration (December 2025)
  - PRICE_PRECISION=1000 multiplier for sub-$1/million token pricing
  - New payment formula: `(tokens * pricePerToken) / 1000`
  - New JobMarketplace: `0xfD764804C5A5808b79D66746BAF4B65fb4413731`
  - New NodeRegistry: `0x906F4A8Cb944E4fe12Fb85Be7E627CeDAA8B8999`
  - Updated pricing ranges: Native MIN=227,273, Stable MIN=1
  - 76 PRICE_PRECISION-related tests

- **v7.0.29** - Dual Pricing System (July 2025)
  - Separate pricing for native tokens (ETH/BNB) and stablecoins (USDC)
  - `minPricePerTokenNative` and `minPricePerTokenStable` in NodeRegistry
  - Geometric mean pricing as default (MIN × MAX)^0.5
  - Pricing validation against contract constants
  - Contract: `0xDFFDecDfa0CF5D6cbE299711C7e4559eB16F42D6` (superseded by v8.4.21)

- **v1.5** - Automatic Payment Settlement on WebSocket Disconnect (September 2024)
  - WebSocket disconnect triggers `completeSessionJob()` automatically
  - Ensures payment distribution even on unexpected disconnects
  - Host earnings (90%) automatically sent to HostEarnings contract
  - Treasury fee (10%) and user refund handled automatically
  - Requires HOST_PRIVATE_KEY configuration

- **v1.3** - Model Governance and Registry Integration
  - Integration with ModelRegistry smart contract for approved models
  - Model validation with SHA256 hash verification
  - Node registration with validated model IDs
  - Support for NodeRegistryWithModels contract

- **v1.2** - Enhanced proof integration in WebSocket messages
  - ProofData structure in ConversationMessage and StreamToken
  - ProofManager with LRU cache eviction
  - Streaming integration with proofs in final tokens

- **v1.1** - Initial proof generation support
  - Cryptographic verification of inference results
  - Support for multiple proof types
  - Hash-based verification of model, input, and output

- **v1.0** - Initial API release
  - WebSocket production features
  - Session management with stateless memory cache
  - JWT authentication and Ed25519 signatures
  - Message compression and rate limiting

---

## Troubleshooting

### Common Issues and Solutions

#### Chain-Related Issues

**Problem: "Unsupported chain ID" error**
- **Cause**: Using an invalid chain ID in the request
- **Solution**: Use only supported chain IDs: 84532 (Base Sepolia) or 5611 (opBNB Testnet)
- **Example Fix**:
  ```bash
  # Correct
  curl "http://localhost:8080/v1/models?chain_id=84532"

  # Incorrect
  curl "http://localhost:8080/v1/models?chain_id=1"  # Mainnet not supported
  ```

**Problem: Model not available on specific chain**
- **Cause**: Model is not registered on the requested chain's ModelRegistry
- **Solution**: Check available models for the chain first
- **Example**:
  ```bash
  # First check available models
  curl "http://localhost:8080/v1/models?chain_id=84532"
  # Then use only listed models in inference requests
  ```

**Problem: Settlement fails on wrong chain**
- **Cause**: Job was created on a different chain than the one being used
- **Solution**: Ensure job_id and chain_id match the original job creation
- **Verification**:
  ```bash
  curl "http://localhost:8080/v1/session/{session_id}/info"
  # Check the chain_id in response matches your job's chain
  ```

#### Connection Issues

**Problem: WebSocket connection drops immediately**
- **Cause**: Invalid authentication or missing chain_id
- **Solution**: Include both job_id and chain_id in auth message
- **Example**:
  ```json
  {
    "type": "auth",
    "job_id": 123,
    "chain_id": 84532
  }
  ```

**Problem: "Connection refused" error**
- **Cause**: Node not running or incorrect port
- **Solution**: Check node is running and using correct port (default 8080)
- **Verification**:
  ```bash
  # Check if node is listening
  netstat -an | grep 8080

  # Test health endpoint
  curl "http://localhost:8080/health"
  ```

#### Inference Issues

**Problem: Inference request hangs or times out**
- **Cause**: Model not loaded or GPU memory issues
- **Solution**:
  1. Check model is downloaded: `ls models/`
  2. Check GPU memory: `nvidia-smi`
  3. Restart node with lower batch size
- **Debug Commands**:
  ```bash
  # Check logs for model loading issues
  RUST_LOG=debug cargo run

  # Monitor GPU usage
  watch -n 1 nvidia-smi
  ```

**Problem: "Model not found" despite being listed**
- **Cause**: Model file missing or corrupted
- **Solution**: Re-download model and verify hash
- **Steps**:
  ```bash
  # Download model
  ./scripts/phase_4_2_2/download_test_model.sh

  # Verify model hash matches registry
  sha256sum models/tinyllama-1b.Q4_K_M.gguf
  ```

#### Payment and Settlement Issues

**Problem: Payment not received after job completion**
- **Cause**: Settlement transaction failed on blockchain
- **Solution**: Check chain statistics and retry settlement
- **Debug**:
  ```bash
  # Check chain stats for failed settlements
  curl "http://localhost:8080/v1/chains/{chain_id}/stats"

  # Check session status
  curl "http://localhost:8080/v1/session/{session_id}/info"
  ```

**Problem: "Insufficient gas" error in logs**
- **Cause**: Node wallet has insufficient native tokens (ETH/BNB)
- **Solution**: Fund the node wallet address
- **Check Balance**:
  ```bash
  # Base Sepolia
  cast balance {node_address} --rpc-url https://sepolia.base.org

  # opBNB Testnet
  cast balance {node_address} --rpc-url https://opbnb-testnet.binance.org
  ```

#### Rate Limiting Issues

**Problem: "Rate limit exceeded" (429 error)**
- **Cause**: Too many requests in short time
- **Solution**: Implement exponential backoff
- **Example Python Retry Logic**:
  ```python
  import time
  import random

  def make_request_with_retry(url, data, max_retries=3):
      for attempt in range(max_retries):
          response = requests.post(url, json=data)
          if response.status_code == 429:
              # Exponential backoff with jitter
              wait = (2 ** attempt) + random.uniform(0, 1)
              time.sleep(wait)
          else:
              return response
      raise Exception("Max retries exceeded")
  ```

#### Performance Issues

**Problem: Slow inference response times**
- **Cause**: Model too large for available GPU memory
- **Solution**: Use smaller quantized models or adjust batch size
- **Model Sizes**:
  - TinyLlama Q4_K_M: ~700MB VRAM
  - Llama-2-7B Q4_K_M: ~4GB VRAM
  - Llama-2-13B Q4_K_M: ~8GB VRAM

**Problem: High memory usage**
- **Cause**: Model cache holding too many models
- **Solution**: Configure cache size in environment
- **Configuration**:
  ```bash
  # Limit model cache to 2 models
  export MODEL_CACHE_SIZE=2
  cargo run --release
  ```

#### Embedding Issues

**Problem: "Embedding service not available" (503 error)**
- **Cause**: Embedding model manager not initialized
- **Solution**: Download embedding models and verify model path
- **Steps**:
  ```bash
  # Download embedding model
  ./scripts/download_embedding_model.sh

  # Verify model files exist
  ls -lh models/all-MiniLM-L6-v2-onnx/

  # Should see:
  # - model.onnx (~90MB)
  # - tokenizer.json (~500KB)

  # Restart node with embedding support
  cargo run --release
  ```

**Problem: "Model not found" when requesting embedding model**
- **Cause**: Model name typo or model not loaded
- **Solution**: List available models and use exact name
- **Debug**:
  ```bash
  # List available embedding models
  curl "http://localhost:8080/v1/models?type=embedding"

  # Use exact name from response
  curl -X POST http://localhost:8080/v1/embed \
    -H "Content-Type: application/json" \
    -d '{"texts": ["test"], "model": "all-MiniLM-L6-v2"}'
  ```

**Problem: "Dimension mismatch" error (500 error)**
- **Cause**: Model outputs wrong dimensions (not 384)
- **Solution**: Re-download model files or use different model
- **Verification**:
  ```bash
  # Re-download model with correct dimensions
  ./scripts/download_embedding_model.sh

  # Check model config in logs
  RUST_LOG=debug cargo run 2>&1 | grep "dimension"
  ```

**Problem: Embedding request times out**
- **Cause**: Too many texts in batch or texts too long
- **Solution**: Reduce batch size or text length
- **Limits**:
  - Maximum texts per request: 96
  - Maximum text length: 8192 characters
  - Recommended batch size: 10-20 for optimal performance
- **Example**:
  ```bash
  # Split large batch into smaller chunks
  # Bad: 200 texts at once
  # Good: 10 batches of 20 texts each
  ```

**Problem: "Text too long" validation error (400 error)**
- **Cause**: Individual text exceeds 8192 character limit
- **Solution**: Truncate or split long texts
- **Example**:
  ```python
  def chunk_text(text, max_length=8000):
      """Split long text into chunks"""
      return [text[i:i+max_length] for i in range(0, len(text), max_length)]

  # Use chunked texts
  long_text = "very long document..."
  chunks = chunk_text(long_text)
  embeddings = generate_embeddings(chunks)
  ```

**Problem: "Empty texts" validation error (400 error)**
- **Cause**: Sending empty array or whitespace-only strings
- **Solution**: Filter empty/whitespace strings before sending
- **Example**:
  ```python
  # Filter out empty and whitespace-only strings
  texts = [t.strip() for t in raw_texts if t and t.strip()]
  if texts:
      embeddings = generate_embeddings(texts)
  ```

**Problem: Slow embedding generation**
- **Cause**: CPU-only inference or large batch size
- **Solution**: Optimize batch size or consider GPU acceleration (optional)
- **Performance Tips**:
  - Optimal batch size: 10-20 texts per request
  - CPU performance: ~76ms per embedding (~13 embeddings/second)
  - Memory usage: ~90MB for model
  - Use concurrent requests for higher throughput
- **Example Parallel Processing**:
  ```python
  import asyncio
  import aiohttp

  async def embed_batch(session, texts):
      async with session.post(
          'http://localhost:8080/v1/embed',
          json={'texts': texts}
      ) as response:
          return await response.json()

  async def embed_large_dataset(all_texts, batch_size=20):
      async with aiohttp.ClientSession() as session:
          tasks = []
          for i in range(0, len(all_texts), batch_size):
              batch = all_texts[i:i+batch_size]
              tasks.append(embed_batch(session, batch))
          return await asyncio.gather(*tasks)
  ```

**Problem: Model download fails**
- **Cause**: Network issues or incorrect model repository
- **Solution**: Verify network connection and use pinned model version
- **Manual Download**:
  ```bash
  # Download from HuggingFace (if script fails)
  cd models/
  mkdir -p all-MiniLM-L6-v2-onnx
  cd all-MiniLM-L6-v2-onnx

  # Download model file
  wget https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2/resolve/refs%2Fpr%2F21/onnx/model.onnx

  # Download tokenizer
  wget https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2/raw/refs%2Fpr%2F21/tokenizer.json

  # Verify file sizes
  ls -lh
  # model.onnx should be ~90MB
  # tokenizer.json should be ~500KB
  ```

### Model Download Instructions

The embedding endpoint requires ONNX models to be downloaded before use.

#### Automatic Download (Recommended)

```bash
# Download all required embedding models
./scripts/download_embedding_model.sh

# This downloads:
# - all-MiniLM-L6-v2 ONNX model (~90MB)
# - Tokenizer files (~500KB)
# To: models/all-MiniLM-L6-v2-onnx/
```

#### Manual Download

If the automatic script fails, download manually:

```bash
cd models/
mkdir -p all-MiniLM-L6-v2-onnx
cd all-MiniLM-L6-v2-onnx

# Download model (ONNX format, 384 dimensions)
curl -L -o model.onnx \
  "https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2/resolve/refs%2Fpr%2F21/onnx/model.onnx"

# Download tokenizer
curl -L -o tokenizer.json \
  "https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2/raw/refs%2Fpr%2F21/tokenizer.json"

# Verify downloads
ls -lh
# Should see:
#   model.onnx      ~90MB
#   tokenizer.json  ~500KB
```

#### Verify Model Files

```bash
# Check file integrity
sha256sum models/all-MiniLM-L6-v2-onnx/model.onnx
sha256sum models/all-MiniLM-L6-v2-onnx/tokenizer.json

# Test embedding generation
curl -X POST http://localhost:8080/v1/embed \
  -H "Content-Type: application/json" \
  -d '{"texts": ["test embedding"]}'

# Should return 384-dimensional embedding
```

#### Alternative Models (Future)

Currently, only all-MiniLM-L6-v2 is supported. To add more models:

1. Ensure model outputs exactly 384 dimensions
2. Download ONNX format model and tokenizer
3. Add model config to embedding manager initialization
4. Restart node to load new model

**Supported Formats**:
- ONNX models only (for CPU/GPU compatibility)
- Sentence-transformer architecture
- Output dimension: 384 (required)

### Debug Commands

#### Check Node Health
```bash
# Basic health check
curl "http://localhost:8080/health"

# Detailed metrics
curl "http://localhost:8080/metrics"

# Chain-specific stats
curl "http://localhost:8080/v1/chains/stats"
```

#### Test Chain Connectivity
```bash
# Test Base Sepolia RPC
cast client --rpc-url https://sepolia.base.org

# Test opBNB Testnet RPC
cast client --rpc-url https://opbnb-testnet.binance.org

# Check contract deployment (v8.1.2+ hash+CID contract)
cast code 0xD067719Ee4c514B5735d1aC0FfB46FECf2A9adA4 --rpc-url https://sepolia.base.org
```

#### Monitor Logs
```bash
# Run with debug logging
RUST_LOG=debug cargo run

# Filter for specific modules
RUST_LOG=fabstir_llm_node::api=debug cargo run

# Monitor chain-specific logs
cargo run 2>&1 | grep -E "chain_id|Base Sepolia|opBNB"
```

### Environment Variables

Ensure these are properly set:

```bash
# Required for multi-chain support
CHAIN_ID=84532                    # Default chain (Base Sepolia)
RPC_URL=https://sepolia.base.org  # Default RPC endpoint

# Contract addresses (from .env.contracts)
JOB_MARKETPLACE_ADDRESS=0xD067719Ee4c514B5735d1aC0FfB46FECf2A9adA4
NODE_REGISTRY_ADDRESS=0x8BC0Af4aAa2dfb99699B1A24bA85E507de10Fd22

# Node wallet (must have gas on both chains)
HOST_PRIVATE_KEY=0x...

# API configuration
API_PORT=8080
P2P_PORT=9000

# Model path
MODEL_PATH=./models/tinyllama-1b.Q4_K_M.gguf

# Model validation (v8.14.0+)
REQUIRE_MODEL_VALIDATION=false    # Set to true to enforce model authorization
                                  # When enabled:
                                  # - Startup: Verifies MODEL_PATH against registered models
                                  # - SHA256 hash verification against on-chain hash
                                  # - Host authorization check via NodeRegistry
                                  # - Node refuses to start if unauthorized

# Token pricing (v8.18.0+)
TOKEN_PRICING_USDC=10000          # USDC price per token (default: 10000 = $10/M tokens)
                                  # Must be in range [1, 100000000]
                                  # Invalid values fall back to default with warning
```

### Getting Help

If issues persist after trying these solutions:

1. Check logs with `RUST_LOG=debug` for detailed error messages
2. Verify all contract addresses match deployment
3. Ensure node wallet has sufficient gas on target chain
4. Review chain-specific examples in `docs/CHAIN_EXAMPLES.md`
5. File an issue with chain_id, error message, and debug logs

---

## Support

For issues, feature requests, or questions about the API:

1. Check this documentation for common solutions
2. Review the [GitHub Issues](https://github.com/fabstir/fabstir-llm-node/issues)
3. Contact the development team through official channels

---

## License

This API is part of the Fabstir LLM Node project. See the project LICENSE file for details.