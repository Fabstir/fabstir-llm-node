# Fabstir SDK → Fabstir-LLM-Node Communication Protocol Report

  Overview

  This report details how the Fabstir SDK (TypeScript) communicates with fabstir-llm-node (Rust) for LLM inference, maintaining user
  data ownership while leveraging stateless host infrastructure.

  Core Architecture Principles

  1. User Data Ownership: Users store all conversation data in their decentralized S5 storage
  2. Stateless Hosts: Hosts maintain conversation only in memory during active sessions
  3. Resilience: Full recovery capability if host crashes mid-session
  4. Privacy: Hosts never persist user conversations

  Communication Protocols

  1. WebSocket Protocol (Primary - For Sessions)

  Session Initialization

  // User connects to discovered host
  WebSocket URL: ws://host-address:8080/ws/session

  // Initial handshake message
  {
    "type": "session_init",
    "session_id": "user-generated-uuid",
    "job_id": 12345,  // From blockchain job creation
    "conversation_context": [  // Previous messages if resuming
      {"role": "user", "content": "What is AI?"},
      {"role": "assistant", "content": "AI is..."}
    ]
  }

  During Active Session

  // User sends only new prompt (host has context in memory)
  {
    "type": "prompt",
    "session_id": "user-generated-uuid",
    "content": "Tell me more about machine learning",
    "message_index": 5  // For ordering/verification
  }

  // Host responds with inference result
  {
    "type": "response",
    "session_id": "user-generated-uuid",
    "content": "Machine learning is a subset of AI...",
    "tokens_used": 45,
    "message_index": 6
  }

  Session Termination and Payment Settlement (v5+)

  // When the last WebSocket on a session closes, the node settles it.
  // v8.81.0+: a CARD CHAT (vault paid, a chat frame sent, no render, training
  // or transcode) whose connection closed WITHOUT leaving on purpose is kept
  // for SESSION_CLOSE_GRACE_SECS (default 900 s; /v1/version
  // capabilities.sessionCloseGraceSecs, marker session-close-grace) first.
  // An encrypted init on the same job in that time, with the same key,
  // cancels the wait and the session goes on; nobody back: settled at its end.
  // Leaving on purpose (settled at once): send this frame, or close the
  // socket with code 1000 or no code. A browser unload (1001, or no close
  // frame) is not a deliberate leave.
  {
    "type": "session_end",  // Plaintext, no answer; any session_id is ignored; send it bare (a frame over 1 KiB is not read as a goodbye)
    "session_id": "user-generated-uuid"
  }
  // The encrypted session_init_ack carries "settled": true when the host has
  // settled the session or decided to; absent otherwise.

  // Node automatically when it settles:
  // 1. Submits pending checkpoints (100+ tokens)
  // 2. Calls completeSessionJob() on blockchain
  // 3. Distributes payments:
  //    - 90% to HostEarnings contract
  //    - 10% to Treasury
  //    - Refunds unused deposit to user

  Session Recovery (After Host Crash)

  // User reconnects to new host with full history
  {
    "type": "session_resume",
    "session_id": "same-uuid",
    "job_id": 12345,
    "conversation_context": [  // Full history from S5
      {"role": "user", "content": "What is AI?"},
      {"role": "assistant", "content": "AI is..."},
      {"role": "user", "content": "Tell me more about ML"},
      {"role": "assistant", "content": "Machine learning..."},
      // ... all previous messages
    ],
    "last_message_index": 8
  }

  2. HTTP/1.1 Protocol (Fallback - Stateless Queries)

  NOTE (v8.54.0+): a host configured with FIAT_VAULT_ADDRESSES refuses POST /v1/inference
  with 403 SESSION_AUTH_DENIED — it carries a job_id past no session gate. On such a host
  billed inference is WebSocket-only. Wallet-only hosts are unchanged.

  Single Inference Request

  POST /v1/inference HTTP/1.1
  Content-Type: application/json

  {
    "model": "llama-2-7b",
    "prompt": "What is the capital of France?",
    "conversation_context": [  // Optional context for stateless request
      {"role": "user", "content": "Let's talk about European cities"},
      {"role": "assistant", "content": "Sure, I'd be happy to discuss European cities"}
    ],
    "session_id": "optional-tracking-id",
    "max_tokens": 100,
    "temperature": 0.7
  }

  Data Flow Architecture

  ┌─────────────────┐                    ┌──────────────────┐
  │   User (SDK)    │                    │  Host (Rust Node)│
  │                 │                    │                  │
  │ ┌─────────────┐ │   WebSocket       │  ┌────────────┐  │
  │ │ S5 Storage  │ │◄──────────────────►│  │  Memory    │  │
  │ │ (Permanent) │ │                    │  │  (Session) │  │
  │ └─────────────┘ │                    │  └────────────┘  │
  │                 │                    │                  │
  │ Stores:         │                    │  Caches:         │
  │ • Full history  │   Send: prompt     │  • Current conv  │
  │ • All sessions  │   ───────────────► │  • During session│
  │ • Encrypted     │                    │  • Cleared after │
  │                 │   Recv: response   │                  │
  │                 │ ◄─────────────────  │                  │
  └─────────────────┘                    └──────────────────┘

  Sequence Flows

  Normal Session Flow

  1. User discovers host via P2P/registry
  2. User creates blockchain job (payment escrow in USDC)
  3. User connects WebSocket to host
  4. User sends session_init with any prior context
  5. Host creates in-memory conversation cache
  6. For each prompt:
     a. User sends prompt only
     b. Host adds to memory cache
     c. Host sends cache + prompt to LLM
     d. Host returns response
     e. User stores prompt + response in S5
     f. Host adds response to memory cache
  7. Session ends:
     - Host automatically settles payment on disconnect (v5+); from v8.81.0 a card chat
       closed without leaving on purpose is settled when its close grace ends instead
     - Host clears memory (at settlement)
     - User has full history in S5

  Recovery Flow (Host Crash or Connection Loss)

  1. WebSocket connection drops
  2. Previous host automatically settles payment (v5+):
     - Submits any pending checkpoints
     - Calls completeSessionJob() on blockchain
     - Payments distributed (90% host, 10% treasury, refund to user)
  3. User discovers new host
  4. User loads full conversation from S5
  5. User connects to new host (new job/payment if needed)
  6. User sends session_resume with full context
  7. New host rebuilds memory cache
  8. Session continues normally

  Message Format Specifications

  WebSocket Message Envelope

  interface WSMessage {
    type: 'session_init' | 'session_resume' | 'prompt' | 'response' | 'error' | 'session_end';
    session_id: string;
    timestamp: number;
    payload: any;  // Type-specific content
  }

  Conversation Context Format

  interface Message {
    role: 'user' | 'assistant' | 'system';
    content: string;
    timestamp?: number;
    tokens?: number;  // For assistant messages
  }

  interface ConversationContext {
    messages: Message[];
    total_tokens: number;
    session_metadata?: {
      model: string;
      created_at: number;
      checkpoint_count: number;
    };
  }

  Host Memory Management

  The host (fabstir-llm-node) should:

  1. On session_init/resume: Build conversation cache from provided context
  2. On each prompt: Append to cache, maintain last N messages based on token limit
  3. On response generation: Add to cache for context continuity
  4. On session_end/disconnect:
     - Automatically trigger payment settlement (v5+); from v8.81.0 a card chat
       closed without leaving on purpose is settled when its close grace ends,
       unless its page joins it again first (the conversation is kept until then)
     - Call completeSessionJob() on blockchain
     - Distribute payments (90% host, 10% treasury)
     - Clear all session data from memory
  5. Never persist: No disk storage of conversation data

  SDK Responsibilities

  The SDK (TypeScript) must:

  1. Generate session IDs: Unique UUID per session
  2. Store every message: Immediately persist to S5 after send/receive
  3. Track message ordering: Use indices for verification
  4. Handle reconnection: Automatic recovery with full context
  5. Manage token budget: Track usage against job limits

  Security Considerations

  1. WebSocket Authentication: Include job_id for payment verification
  2. Message Signing: Optional ECDSA signatures for high-value sessions
  3. Encryption: S5 handles encryption at rest, TLS for transport
  4. Rate Limiting: Host enforces based on payment/tokens
  5. Payment Protection: Automatic settlement on disconnect ensures hosts get paid (v5+)

  Performance Optimizations

  1. Context Truncation: Host limits to last 10-20 messages (configurable)
  2. Compression: Optional gzip for large conversation_context
  3. Streaming: Support for token-by-token response streaming
  4. Batching: Multiple prompts in single WebSocket frame when applicable

● This report clarifies the communication protocol where:
  - Users own and persist all data in S5 storage
  - Hosts only cache in memory during active sessions
  - Full recovery is possible since users have complete history
  - WebSocket maintains efficiency by sending only new prompts during active sessions
  - HTTP provides fallback for simple stateless queries
  - Payment settlement is automatic on disconnect (v5+; a card chat after its close grace from v8.81.0), ensuring hosts are always compensated

  The key insight is that hosts act as stateless compute providers with temporary memory cache and guaranteed payment settlement,
  while users maintain full data sovereignty through decentralized storage. The automatic payment mechanism (v5+) ensures hosts
  receive compensation even if connections drop unexpectedly, with 90% going to the host via HostEarnings contract, 10% to
  treasury, and unused deposits refunded to users.
---

## Session job completion (v8.62.0+, feature `session-job-completion`)

A node listing `"session-job-completion"` in `GET /v1/version` → `features` implements all of the following. Clients key on that string, not on a version comparison; against a node without it, keep the older behaviour (one job per session, a closed socket ends a transcode).

1. **Completion belongs to the job, not the socket.** The node completes a session when the job's last unit of work ends with no live connection, or (for a session that only ever ran transcodes) 60 s after a billed transcode under a connection that stays open. Closing one socket no longer settles a session while work runs on another. A connection that only fetches results never completes its session.
2. **Session keys are per connection.** Each connection's `encrypted_session_init` stores its key for that connection alone; two sockets on one session each decrypt with their own key, and a key is removed when its connection closes. Re-send `encrypted_session_init` on every new connection (the SDK already does).
3. **Liveness.** Every loop that reads a socket pings after 30 s idle and closes when that Ping is unanswered for 60 s. Since v8.62.3 a chat stream also closes the connection when a write stays parked for 90 s (a client that holds the socket but stops reading), stopping generation; read the stream as it arrives. Browsers and standard WebSocket libraries answer Pings themselves; a client must keep reading its socket.
4. **Transcodes are gated at accept, billed in steps and released only once paid**, and a transcode whose client disconnects runs to the end, bills and keeps its result for 7 days. Only `transcode_cancel` stops a run. See [API.md, Session transcodes](./API.md#session-transcodes-billing-in-steps-dropped-connections-and-the-result-fetch-v8620-feature-session-job-completion) for the refusal codes, the `billing.provenTokens` field and the fetch: `{action: "transcode_result", taskId}` on a new connection initialised for the same job by the same signing key.
5. **Expiry sweeper.** A session the node holds proven work on and that nobody completes is completed by the node itself (`completeSessionJob`, never `triggerSessionTimeout`) once the chain's clock is past its expiry plus 300 s and its dispute window.

## Image input (v8.67.2+, features `image-input-capability`, `image-input-refused-without-vision`)

1. **Advert.** `GET /v1/version` carries `capabilities.imageInput` (boolean). `true` only when the host has a vision path (a VLM sidecar client configured). It is a host property, not a model property. An older node has no `capabilities` field: report that as unknown, not as false. Check it before funding a session that will send images.
2. **Refusal instead of a silent drop.** A chat message (plaintext `prompt` / `inference`, or an encrypted chat frame) that carries one or more images is refused BEFORE inference when the host has no vision path: an `error` frame with `code: "IMAGE_INPUT_UNAVAILABLE"` and the request `id`, then `stream_end` with `reason: "error"`, `tokens_used: 0`. Nothing is billed and no checkpoint tokens are recorded. Before 8.67.2 such a node dropped the images and answered as if none were sent. **Breaking** for clients that relied on the drop.
3. **Unreadable image.** On a host with a vision path, if any attached image cannot be read (OCR and description both fail, or the entry has no base64 `data` string), the message is refused with `code: "IMAGE_INPUT_FAILED"` in the same two frames, nothing billed (the sidecar tokens spent on the other images included). The node does not answer without the image.
3a. **Per-message cap.** At most `MAX_IMAGES_PER_MESSAGE` images per message (host setting, default 8). Over the cap: `code: "IMAGE_INPUT_TOO_MANY"` in the same two frames, refused before any sidecar call, nothing billed. Entries with no base64 `data` string are also refused before any sidecar call, and reading stops at the first image the sidecar fails on.
3b. **Where images go.** On an encrypted session the `images` array must be inside the encrypted payload; an `images` field on the outer `encrypted_message` frame is ignored. On plaintext frames the frame's `images` is used, and the nested `request.images` only when the frame has none (never both).
4. **REST.** `POST /v1/inference` never reads images; a body with a non-empty `images` field gets `400 {"error":"IMAGE_INPUT_UNAVAILABLE"}`.
5. The session stays open after either refusal; resend without the images or choose a host advertising `imageInput: true`. See [API.md, Image input](./API.md#image-input-v8672) for what counts as an image.

## Tool calling (v8.71.0+, feature `tool-calling-capability`; marker `tool-calling-v1` on a host that offers it)

The whole of it is specified in [TOOL-CALLING-WIRE-CONTRACT.md](./TOOL-CALLING-WIRE-CONTRACT.md) (contract version 1), with test vectors in `docs/tool-calling-vectors/`. In short:

1. **Advert.** `GET /v1/version` carries `capabilities.toolCalling` (boolean, on every host from 8.71.0). `true` only when the host turned the feature on and its loaded chat model passed the node's check at load; the `features` list then also carries `tool-calling-v1`.
2. **Request.** Inside the encrypted payload of an `encrypted_message`: `messages` and optional `tools`, `tool_choice`, `parallel_tool_calls`, in place of `prompt`. The outer frame's `id` is required. Images belong to a user message by index (`images[].message`).
3. **Response.** The raw stream is that of a `prompt` turn. Added: an encrypted `parsed` object on a chunk (changes to display) and an encrypted `message` object on the `encrypted_response` (the final message; act on tool calls only from it). Every encrypted object of such a turn is bound to the request id by its AAD.
4. **Refusals** (an `error` frame, then `stream_end` with `tokens_used` 0; nothing billed): `TOOL_CALLING_UNAVAILABLE`, `TOOL_CALLING_INVALID_REQUEST`, the `IMAGE_INPUT_*` codes, and `TOKEN_LIMIT_EXCEEDED` for a conversation that no longer fits the context.
5. A client that meets a host with `toolCalling: false` keeps its own way of working with that host, as before.

## Cancelled turns and the client-held mark (v8.72.0+, features `cancelled-turn-bills-sent`, `client-held-conversation-mark`)

1. **A cancelled turn bills what was sent.** After `stream_cancel`, what was sent, what is stored and what is billed end at the same frame, and `tokens_used` in the cancelled `stream_end` is the billed count for the reply (plus `vlm_tokens` where image reading was billed before generation). Read that frame: it is the true figure for a stopped reply.
2. **`client_held_conversation: true`** in the encrypted payload of a `prompt` request says the client holds the whole conversation: no stored history is added and nothing of the turn is stored. Absent or `false`: unchanged. Not a boolean: `INVALID_REQUEST`, nothing billed. A host without the marker ignores the field.
3. Detail: [API.md](./API.md), "Stream Cancellation" and "A conversation the client holds"; [TOOL-CALLING-WIRE-CONTRACT.md](./TOOL-CALLING-WIRE-CONTRACT.md) version 1.1.


## A summary on request (v8.79.0+, feature `conversation-summary-request`; marker `conversation-summary-v1` on a host that offers it)

1. **Advert.** The feature `conversation-summary-request` is in the list of every 8.79.0 node and does NOT mean the host offers it. `GET /v1/version` carries `capabilities.conversationSummary` (boolean, on every host from 8.79.0): `true` when the host summarises (`SESSION_HISTORY_COMPACTION`), offers tool calling for its chat model, and that model's window is 8,192 tokens or more; the `features` list then also carries `conversation-summary-v1`. **Ask only a host that says `true`:** from 8.71.0 another host refuses the request, nothing billed; a host before 8.71.0 would answer the payload as a prompt and bill it.
2. **Request.** A `messages` request (section above) whose encrypted payload carries `"history_compaction": {"summary": true}`, with no `tools` and no `images`. The conversation may end with any role. `max_tokens`, the sampling fields and `seed` are not read: the host's own settings apply.
3. **Response.** The stream of a `messages` turn, unchanged: the summary is the final message's `content`, `tool_calls` is `[]`, `finish_reason` is `stop` or `length`. Billed as the reply it is, at most `summary_max_tokens` (2,048 on a 131,072 token window).
4. **Refusals** as for any `messages` request; a conversation that leaves no room for the summary gets `TOKEN_LIMIT_EXCEEDED` before anything is generated, nothing billed.
5. Detail: [TOOL-CALLING-WIRE-CONTRACT.md](./TOOL-CALLING-WIRE-CONTRACT.md) version 1.2, section 3a; [API.md](./API.md), "A summary on request"; example in `docs/tool-calling-vectors/summary-request.json`.

## The host's tokens-left figure and ending a dead card chat (v8.80.0+, feature `host-credits-left-and-dead-chat-end`; markers `deposit-tokens-left`, `session-end-on-request`)

1. **Advert.** `GET /v1/version` carries `capabilities.sessionDepositLeft` (boolean, on every host from 8.80.0): `true` once the host has a checkpoint manager; the `features` list then also carries `deposit-tokens-left`. A host that says `true` can still send no figure for a session it holds no count of. Test the exact marker strings (or the capability), never the static feature name, which is in the list of every 8.80.0 node.
2. **The field.** `deposit_tokens_left`, a whole number of tokens, at the TOP of `stream_end` (not inside `usage`) of every chat turn that ran: complete, cut by the deposit (`0`), cancelled (can be one token low). Also in the encrypted `session_init_ack` when the host holds a count for the session and has not begun to settle it. Absent: no count held (new session, first contact after a host restart, a host without a manager), any refusal's `stream_end`, the end frames of broken turns, REST. Keep the last figure through these; `0` means the next prompt is refused `DEPOSIT_EXHAUSTED`. Before a session's first claim the figure does not show that claim's minimum (the proof interval, 1,000 tokens for a card chat): it falls by the difference when the claim is made. Pass it up as it is: `undefined` when absent, `0` kept as `0`. The page turns tokens into credits with the session's price.
3. **`POST /v1/session-end`** is called by the payment service only (signed with its session-auth key over `keccak256("FC1-SESSION-END:<sessionId>:<issuedAt>")`); the SDK does not call it. Its marker `session-end-on-request` tells the service the host can end a card session that nothing holds.
4. Detail: [API.md](./API.md), "The host's tokens-left figure" and "Ending a card chat that nothing holds".

## Thinking levels (v8.82.0+, feature `thinking-levels`)

1. **Advert.** `GET /v1/version` carries `capabilities.thinking`: `supported` (boolean), `default` (the level that sending no `thinking` value gives on this host, or `null` when no value the client can send gives it), `levels` (the values this host's model tells apart, in the order `disabled`, `low`, `medium`, `high`, `enabled`) and `sameAs` (each other value with the level it equals). On a host where `capabilities.toolCalling` is true, `capabilities.thinking.messages` says the same four things for `messages` turns, when the host could work it out (absent: unknown); the outer four are for `prompt` turns.
2. **What a client does with it.** Show the host's level before the user picks one ("Low (host default)"), offer only `levels`, hide the choice where `supported` is false, and show a saved value that is in `sameAs` as the level it equals. Sending no value, or any of the five, works as before, except on a GLM-4 host, where `enabled` now opens the think block and a host default now applies to both halves of the prompt ([API.md](./API.md), the `thinking` row).
3. **When to trust it.** When `supported` is true, `levels` is not empty and holds only the five values without repeats; each value is either in `levels` or a key of `sameAs` whose value is in `levels`; `default` is `null` or in `levels`. No marker, or the marker with no `capabilities.thinking`: unknown, as for an older node.
4. Detail: [API.md](./API.md), "Thinking levels".
